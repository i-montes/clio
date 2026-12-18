//! `clio ssh`: Clio's own ssh agent (S-75). `reload` is the person's: every key out, then in
//! again, each passphrase asked here. `serve <dir>` is internal: the broker the tool host starts
//! under `ssh-agent`.

use std::path::{Path, PathBuf};

use clio_toolhost::pending::{self, Pending};
use clio_toolhost::ssh::{self, SshCfg, agent};
use clio_vault::SecretValue;

use super::home::Dirs;
use super::{Res, now_ms};

pub fn run(dirs: &Dirs, args: Vec<String>) -> Res<()> {
    match args.as_slice() {
        [serve, dir] if serve == "serve" => agent::serve(Path::new(dir)),
        [reload] if reload == "reload" => reload_cmd(dirs),
        _ => Err(super::words::pick("uso: clio ssh reload", "usage: clio ssh reload").into()),
    }
}

/// `<runtime>/ssh` (made 0700) on Linux with a runtime folder; else `None`.
pub fn dir(dirs: &Dirs) -> Option<PathBuf> {
    let d = dirs.runtime.as_ref()?.join("ssh");
    (cfg!(target_os = "linux") && super::mkdir_private(&d).is_ok()).then_some(d)
}

/// Whether this `clio` may turn Clio's ssh agent on: a release build always; a debug build (what
/// the tests run) only when a test that built a `~/.ssh` of its own asks for it with
/// `CLIO_TEST_SSH=1`, so no other test reaches the person's real one (`ssh` reads the passwd home
/// whatever `HOME` says). A release build never reads the variable.
pub fn enabled() -> bool {
    gate(cfg!(debug_assertions), || std::env::var_os("CLIO_TEST_SSH"))
}

fn gate(debug: bool, var: impl FnOnce() -> Option<std::ffi::OsString>) -> bool {
    !debug || var().is_some_and(|v| v == "1")
}

/// Clio's agent as the tool host has it: `SshCfg::new(dir, data/host, current_exe)`; `None` where
/// it may not run (`enabled`).
pub fn cfg(dirs: &Dirs) -> Option<SshCfg> {
    if !enabled() {
        return None;
    }
    let exe = std::env::current_exe().ok()?;
    SshCfg::new(dir(dirs)?, &super::pending::state(dirs), exe)
}

/// The agent's folder for a host session's tool host (`--host-ssh`). Asked for (a runtime folder
/// on Linux) where it may not run: `None`, and `~/.ssh` (by `HOME` and by the passwd home) goes
/// in `control`, hidden from every line all the same.
pub fn host_dir(dirs: &Dirs, control: &mut Vec<PathBuf>) -> Option<PathBuf> {
    let d = dir(dirs)?;
    if enabled() {
        return Some(d);
    }
    hide(dirs, control);
    None
}

/// `cfg` for a tool host built here (`clio approve`), `~/.ssh` hidden as in `host_dir` without it.
pub fn host_cfg(dirs: &Dirs, control: &mut Vec<PathBuf>) -> Option<SshCfg> {
    let c = cfg(dirs);
    if c.is_none() && dir(dirs).is_some() {
        hide(dirs, control);
    }
    c
}

fn hide(dirs: &Dirs, control: &mut Vec<PathBuf>) {
    control.push(dirs.home.join(".ssh"));
    control.extend(ssh::jail_ssh_dir());
}

/// The person's reload. Their config is read as a tool host reads it: under the launcher that
/// passed its self-test, Clio's folders hidden; with none, nothing is read.
fn reload_cmd(dirs: &Dirs) -> Res<()> {
    let mut cfg = cfg(dirs).ok_or(super::words::pick(
        "el agente ssh de Clio no puede correr aquí (no hay carpeta de ejecución, o ssh no dice el home de passwd)",
        "Clio's ssh agent cannot run here (no runtime folder, or ssh does not say the passwd home)",
    ))?;
    // The self-test makes its own fresh folder in Clio's (runtime, else data) and removes it.
    let jail = clio_node::HostJail::detect()
        .and_then(|j| j.self_test(&dirs.self_test_parent()).map(|()| j));
    cfg.jail = Some(jail.map_err(|why| format!("{}: {why}", clio_toolhost::ssh::hosts::NO_JAIL))?);
    cfg.control.extend(dirs.control());
    let askpass = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut ask = |key: &Path| {
        let typed = super::vault::read_secret(&crate::tr!(
            "contraseña de {} (no se muestra; vacía la deja cerrada)",
            "passphrase of {} (not shown; empty leaves it locked)",
            key.display()
        ))
        .ok()?;
        (!typed.is_empty()).then(|| SecretValue::new(typed))
    };
    for line in ssh::reload(&cfg, &mut ask, &askpass)? {
        println!("{line}");
    }
    Ok(())
}

/// The person's answer in the unlock box `p`: a passphrase goes to Clio's agent (askpass = this
/// `clio`), never to the vault, one try; `None` declines. The note for the model, and what the
/// person is shown.
pub fn answer_unlock(dirs: &Dirs, p: &Pending, v: Option<&SecretValue>) -> Res<(String, String)> {
    use super::setup::text::Lang;
    let name = p.args["name"].as_str().unwrap_or_default();
    let st = super::pending::state(dirs);
    let both = |say: &dyn Fn(Lang) -> String| (say(Lang::En), say(super::words::lang()));
    let Some(v) = v else {
        pending::reject(&st, &p.id)?;
        return Ok(both(&|l| {
            crate::tr!(@l;
                "rechazaste la llave ssh {name}: sigue bloqueada hasta el próximo arranque del agente",
                "the person declined ssh key {name}: it stays locked until the agent's next start"
            )
        }));
    };
    let mut done = None;
    pending::answer_secret(&st, &p.id, now_ms(), |p| {
        done = Some(unlock(dirs, p, v));
        Ok(())
    })?;
    Ok(both(&|l| match &done {
        Some(Ok(true)) => crate::tr!(@l;
            "desbloqueaste la llave ssh {name}",
            "the person unlocked ssh key {name}"
        ),
        Some(Ok(false)) => crate::tr!(@l;
            "el recuadro de la llave ssh {name} lo pidió un arranque del agente ssh de Clio que ya terminó, así que la frase no se usó",
            "the box for ssh key {name} was asked by a start of Clio's ssh agent that has ended, so the passphrase was not used"
        ),
        _ => crate::tr!(@l;
            "la frase de la llave ssh {name} no la desbloqueó: sigue bloqueada hasta clio ssh reload",
            "the passphrase for ssh key {name} did not unlock it: it stays locked until clio ssh reload"
        ),
    }))
}

/// Into the agent the box was asked for. `Ok(false)`: that start has ended (the box is stale);
/// nothing is loaded.
fn unlock(dirs: &Dirs, p: &Pending, v: &SecretValue) -> Res<bool> {
    let cfg = cfg(dirs).ok_or("Clio's ssh agent cannot run here")?;
    match agent::running(&cfg.dir) {
        Some(b) if p.args["start"] == b.start_ms => {}
        _ => return Ok(false),
    }
    let key = PathBuf::from(p.args["key"].as_str().unwrap_or_default());
    let askpass = std::env::current_exe().map_err(|e| e.to_string())?;
    ssh::unlock(&cfg, &key, v, &askpass).map(|()| true)
}

#[cfg(test)]
mod tests {
    use super::gate;

    // S-75: a release build turns the agent on without reading CLIO_TEST_SSH; a debug build only
    // when it is exactly 1.
    #[test]
    fn only_a_debug_build_reads_the_tests_switch() {
        assert!(gate(false, || panic!("a release build read CLIO_TEST_SSH")));
        assert!(!gate(true, || None));
        assert!(!gate(true, || Some("0".into())));
        assert!(!gate(true, || Some("yes".into())));
        assert!(gate(true, || Some("1".into())));
    }
}
