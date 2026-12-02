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
        _ => Err("usage: clio ssh reload".into()),
    }
}

/// `<runtime>/ssh` (made 0700) on Linux with a runtime folder; else `None`.
pub fn dir(dirs: &Dirs) -> Option<PathBuf> {
    let d = dirs.runtime.as_ref()?.join("ssh");
    (cfg!(target_os = "linux") && super::mkdir_private(&d).is_ok()).then_some(d)
}

/// Clio's agent as the tool host has it: `SshCfg::new(dir, data/host, current_exe)`.
pub fn cfg(dirs: &Dirs) -> Option<SshCfg> {
    let exe = std::env::current_exe().ok()?;
    SshCfg::new(dir(dirs)?, &super::pending::state(dirs), exe)
}

/// The person's reload. Their config is read as a tool host reads it: under the launcher that
/// passed its self-test, Clio's folders hidden; with none, nothing is read.
fn reload_cmd(dirs: &Dirs) -> Res<()> {
    let mut cfg = cfg(dirs).ok_or(
        "Clio's ssh agent cannot run here (no runtime folder, or ssh does not say the passwd home)",
    )?;
    let scratch = std::env::temp_dir().join(format!("clio-ssh-reload-{}", std::process::id()));
    let jail = clio_node::HostJail::detect().and_then(|j| j.self_test(&scratch).map(|()| j));
    let _ = std::fs::remove_dir_all(&scratch);
    cfg.jail = Some(jail.map_err(|why| format!("{}: {why}", clio_toolhost::ssh::hosts::NO_JAIL))?);
    cfg.control.extend(dirs.control());
    let askpass = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut ask = |key: &Path| {
        let typed = super::vault::read_secret(&format!(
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
/// `clio`), never to the vault, one try; `None` declines. The note for the model.
pub fn answer_unlock(dirs: &Dirs, p: &Pending, v: Option<&SecretValue>) -> Res<String> {
    let name = p.args["name"].as_str().unwrap_or_default();
    let st = super::pending::state(dirs);
    let Some(v) = v else {
        pending::reject(&st, &p.id)?;
        return Ok(format!(
            "the person declined ssh key {name}: it stays locked until the agent's next start"
        ));
    };
    let mut unlocked = false;
    pending::answer_secret(&st, &p.id, now_ms(), |p| {
        unlocked = unlock(dirs, p, v).is_ok();
        Ok(())
    })?;
    Ok(if unlocked {
        format!("the person unlocked ssh key {name}")
    } else {
        format!(
            "the passphrase for ssh key {name} did not unlock it: it stays locked until clio ssh reload"
        )
    })
}

/// Into the agent the box was asked for: one of another start loads nothing.
fn unlock(dirs: &Dirs, p: &Pending, v: &SecretValue) -> Res<()> {
    let cfg = cfg(dirs).ok_or("Clio's ssh agent cannot run here")?;
    let b = agent::running(&cfg.dir).ok_or("Clio's ssh agent is not running")?;
    if p.args["start"] != b.start_ms {
        return Err("asked for another start of Clio's ssh agent".into());
    }
    let key = PathBuf::from(p.args["key"].as_str().unwrap_or_default());
    let askpass = std::env::current_exe().map_err(|e| e.to_string())?;
    ssh::unlock(&cfg, &key, v, &askpass)
}
