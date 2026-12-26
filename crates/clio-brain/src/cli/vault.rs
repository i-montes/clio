//! `clio vault ...`: a thin wrapper that starts and talks to the `clio-vault` binary through its
//! sockets in `$XDG_RUNTIME_DIR/clio/`. Values and the passphrase come from stdin (echo off on a
//! terminal) and are never printed.

use std::io::{BufRead, IsTerminal, Read, Write};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use clio_vault::proto::Request;
use clio_vault::{Dest, Kind, SecretValue, VaultClient, VaultError};

use super::home::Dirs;
use super::vault_seal;
use super::words::pick;
use super::{Res, io_err, mkdir_private, write_private};
use crate::tr;
use clio_brain::connector::Connector;
use clio_brain::pi::launch::Secret;

/// The person's socket, inside `$XDG_RUNTIME_DIR/clio/` (`clio doctor` asks the vault through it).
pub(super) const PERSON_SOCK: &str = "vault-person.sock";

/// The binary that receives the master passphrase on its input: next to `clio`, or the absolute path
/// in `CLIO_VAULT_BIN`. Never searched in the PATH: whatever came first there would get the passphrase.
fn vault_bin() -> Res<PathBuf> {
    vault_bin_from(
        std::env::var_os("CLIO_VAULT_BIN"),
        std::env::current_exe().ok(),
    )
}

fn vault_bin_from(env: Option<std::ffi::OsString>, exe: Option<PathBuf>) -> Res<PathBuf> {
    if let Some(p) = env {
        let p = PathBuf::from(p);
        return if p.is_absolute() && p.is_file() {
            Ok(p)
        } else {
            Err(format!(
                "CLIO_VAULT_BIN must be the absolute path of a file ({})",
                p.display()
            ))
        };
    }
    exe.and_then(|e| e.parent().map(|d| d.join("clio-vault")))
        .filter(|p| p.is_file())
        .ok_or_else(|| {
            pick(
                "no encuentro `clio-vault` junto a `clio`: instala los dos juntos (`just install`); no se busca en el PATH, porque recibe tu contraseña maestra",
                "cannot find `clio-vault` next to `clio`: install both together (`just install`); it is not searched in the PATH, because it receives your master passphrase",
            )
            .into()
        })
}

/// One line from stdin; with echo off when stdin is a terminal.
/// `stty` acts on its input, the terminal: on purpose (a prompt, before or outside the chat).
#[allow(clippy::disallowed_methods)]
pub(crate) fn read_secret(prompt: &str) -> Res<String> {
    let tty = std::io::stdin().is_terminal();
    if tty {
        eprint!("{prompt}: ");
        let _ = std::io::stderr().flush();
        let _ = Command::new("stty").arg("-echo").status();
    }
    let mut s = String::new();
    let r = std::io::stdin().lock().read_line(&mut s);
    if tty {
        let _ = Command::new("stty").arg("echo").status();
        eprintln!();
    }
    r.map_err(|e| e.to_string())?;
    Ok(s.trim_end_matches(['\n', '\r']).to_owned())
}

struct Paths {
    dir: PathBuf,
    vault: PathBuf,
    gateway: PathBuf,
    person: PathBuf,
    pid: PathBuf,
}

/// The gateway socket of the vault: where a secret is asked for and text is scrubbed.
pub fn gateway_socket(dirs: &Dirs) -> Res<PathBuf> {
    Ok(paths(dirs)?.gateway)
}

fn paths(dirs: &Dirs) -> Res<Paths> {
    let dir = dirs.need_runtime()?.to_path_buf();
    Ok(Paths {
        vault: dirs.data.join("vault.bin"),
        gateway: dir.join("vault-gateway.sock"),
        person: dir.join(PERSON_SOCK),
        pid: dir.join("vault.pid"),
        dir,
    })
}

/// The model key of connector `c`: its variable if set and not empty (tests, bench and CI), else
/// the vault, which sends it only to `model:<domain>`. Errors never carry the key.
pub fn model_key(dirs: &Dirs, c: &Connector) -> Res<Secret> {
    key_from(std::env::var(c.key_env).ok(), dirs, c)
}

fn key_from(env: Option<String>, dirs: &Dirs, c: &Connector) -> Res<Secret> {
    if let Some(v) = env.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty()) {
        return Ok(Secret::new(v));
    }
    if own_session(dirs, c) {
        return super::own_claude::key(dirs);
    }
    let not_running = || {
        tr!(
            "el baúl no está en marcha: clio vault start (y luego clio connect {} si aún no guardaste la llave)",
            "the vault is not running: clio vault start (and then clio connect {} if you have not stored the key yet)",
            c.name
        )
    };
    let p = paths(dirs).map_err(|_| not_running())?;
    if running(&p).is_none() {
        return Err(not_running());
    }
    VaultClient::new(&p.gateway)
        .with_timeout(Duration::from_secs(2))
        .resolve(c.secret, "model", c.domain, "")
        .map(|v| Secret::new(v.expose()))
        .map_err(|e| match e {
            VaultError::Locked => locked_words().to_owned(),
            VaultError::NotFound
            | VaultError::Denied(_)
            | VaultError::Revoked
            | VaultError::Expired => {
                tr!(
                    "la llave de {0} no está en el baúl: clio connect {0}",
                    "the key for {0} is not in the vault: clio connect {0}",
                    c.name
                )
            }
            _ => not_running(),
        })
}

/// Runs `clio-vault` with `args`, feeding `stdin` to it. Its output goes straight to the terminal.
fn call(args: &[String], stdin: Option<&str>) -> Res<()> {
    let bin = vault_bin()?;
    let mut c = clio_core::child::command(&bin);
    // Without a value it reads nothing (status, list, revoke): never the terminal.
    c.args(args).stdin(if stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    let mut child = c.spawn().map_err(|e| format!("{}: {e}", bin.display()))?;
    if let (Some(text), Some(mut si)) = (stdin, child.stdin.take()) {
        let _ = writeln!(si, "{text}");
    }
    let st = child.wait().map_err(|e| e.to_string())?;
    if st.success() {
        Ok(())
    } else {
        Err(format!("clio-vault exited with {st}"))
    }
}

fn running(p: &Paths) -> Option<u32> {
    let pid: u32 = std::fs::read_to_string(&p.pid).ok()?.trim().parse().ok()?;
    (clio_core::sys::process_name(pid)? == "clio-vault").then_some(pid)
}

/// Whether the running server is another program than the one installed: an update replaces the
/// file, not the server. `false` where the system does not tell.
pub(crate) fn outdated(dirs: &Dirs) -> bool {
    let told = || {
        let runs = clio_core::sys::process_program(running(&paths(dirs).ok()?)?)?;
        let installed = std::fs::File::open(vault_bin().ok()?).ok()?;
        differ(runs, installed).ok()
    };
    told().unwrap_or(false)
}

fn differ(mut a: std::fs::File, mut b: std::fs::File) -> std::io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let (x, y) = (a.metadata()?, b.metadata()?);
    // The same file, as it is but after an update: nothing to read (the page asks every 5 s).
    if (x.dev(), x.ino()) == (y.dev(), y.ino()) {
        return Ok(false);
    }
    if x.len() != y.len() {
        return Ok(true);
    }
    let (mut x, mut y) = (Vec::new(), Vec::new());
    a.read_to_end(&mut x)?;
    b.read_to_end(&mut y)?;
    Ok(x != y)
}

/// Where the vault is: `clio setup` decides from this whether to ask for a new passphrase or the
/// existing one, or nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// No vault file yet.
    Missing,
    /// The file, and no server.
    Stopped,
    Locked,
    Open,
}

pub fn state(dirs: &Dirs) -> State {
    let Ok(p) = paths(dirs) else {
        return if dirs.data.join("vault.bin").exists() {
            State::Stopped
        } else {
            State::Missing
        };
    };
    if running(&p).is_some() {
        return match locked(&p) {
            Some(false) => State::Open,
            _ => State::Locked,
        };
    }
    if p.vault.exists() {
        State::Stopped
    } else {
        State::Missing
    }
}

fn start(dirs: &Dirs) -> Res<()> {
    let p = paths(dirs)?;
    if let Some(pid) = running(&p)
        && locked(&p) != Some(true)
    {
        return Err(tr!(
            "el baúl ya está en marcha (pid {pid}) y desbloqueado",
            "the vault is already running (pid {pid}) and unlocked"
        ));
    }
    if !p.vault.exists() {
        println!(
            "{}",
            tr!(
                "creando un baúl nuevo en {}",
                "creating a new vault at {}",
                p.vault.display()
            )
        );
    }
    let pass = SecretValue::new(read_secret(pick(
        "contraseña del baúl",
        "vault passphrase",
    ))?);
    let pid = start_with(dirs, &pass).map_err(start_said)?;
    println!(
        "{}",
        tr!(
            "baúl en marcha (pid {pid}), desbloqueado",
            "vault running (pid {pid}), unlocked"
        )
    );
    Ok(())
}

/// Before the chat opens: a vault that is there but stopped or locked asks for its passphrase at
/// the terminal, so the chat does not open without its keys and a new conversation in place of
/// the last one. An empty answer goes on without it, and so do three wrong ones: the chat then
/// says what is missing. With no vault yet nothing is asked: making one is `clio setup`'s.
pub fn start_before_chat(dirs: &Dirs) {
    ask_to_start(dirs, || {
        read_secret(pick(
            "contraseña del baúl (Enter para saltar)",
            "vault passphrase (Enter to skip)",
        ))
    });
}

fn ask_to_start(dirs: &Dirs, read: impl FnMut() -> Res<String>) {
    ask_to_start_with(dirs, read, start_sealed);
}

/// `sealed` opens the vault with the passphrase sealed to this machine: tried once, before the
/// first question. A seal that fails says why once, and the chat asks as it always did.
fn ask_to_start_with(
    dirs: &Dirs,
    mut read: impl FnMut() -> Res<String>,
    mut sealed: impl FnMut(&Dirs) -> Res<bool>,
) {
    let mut tried = false;
    for _ in 0..3 {
        // A vault that answers unlocked on its socket is open, with or without its pid file.
        if !matches!(state(dirs), State::Stopped | State::Locked) || open_now(dirs).is_ok() {
            return;
        }
        if !std::mem::replace(&mut tried, true) {
            match sealed(dirs) {
                Ok(true) => return,
                Ok(false) => {}
                Err(e) => eprintln!("{}", start_said(e)),
            }
        }
        let Ok(pass) = read() else { return };
        if pass.is_empty() {
            return;
        }
        if let Err(e) = start_with(dirs, &SecretValue::new(pass)) {
            eprintln!("{}", start_said(e));
        }
    }
}

const WRONG_PASSPHRASE: &str = "could not unlock the vault (wrong passphrase?): clio vault start";
const NO_VAULT_SEALED: &str =
    "there is a sealed passphrase but no vault to open: clio vault seal --remove";
const STALE_SEAL: &str =
    "the vault no longer opens with it (was its passphrase changed?): clio vault seal";

/// A start's error (`start_with`, `start_sealed`) for the person, in the screen's language. Those
/// keep English: `run-due` leaves them in a notice when the vault does not open by itself.
pub fn start_said(e: String) -> String {
    if super::words::lang() != super::setup::text::Lang::Es {
        return e;
    }
    let sealed = "la contraseña sellada no abre en esta máquina";
    match e.as_str() {
        WRONG_PASSPHRASE => {
            "no se pudo desbloquear el baúl (¿contraseña equivocada?): clio vault start".into()
        }
        NO_VAULT_SEALED => {
            "hay una contraseña sellada pero ningún baúl que abrir: clio vault seal --remove".into()
        }
        _ => match e.strip_prefix(vault_seal::UNSEAL_FAILED) {
            Some(rest) => {
                let stale = format!(": {STALE_SEAL}");
                if rest == stale {
                    format!(
                        "{sealed}: el baúl ya no abre con ella (¿cambió su contraseña?): clio vault seal"
                    )
                } else {
                    format!("{sealed}{rest}")
                }
            }
            None => e,
        },
    }
}

/// Opens the vault with the passphrase sealed to this machine (S-80): `Ok(false)` when nothing is
/// sealed, `Ok(true)` when it is open (an open vault is left as it is, nothing decrypted). A seal
/// that does not open on this machine, or a passphrase the vault refuses, is the error, and the
/// vault is not touched by the first.
pub fn start_sealed(dirs: &Dirs) -> Res<bool> {
    if open_now(dirs).is_ok() {
        return Ok(true);
    }
    let Some(pass) = vault_seal::unseal(dirs)? else {
        return Ok(false);
    };
    // `start_with` would make a new vault with the old passphrase of a vault that is gone.
    if state(dirs) == State::Missing {
        return Err(NO_VAULT_SEALED.into());
    }
    // Nobody typed this passphrase: a stale seal (the vault's was changed) says how to mend it.
    start_with(dirs, &pass).map_err(|e| {
        if e == WRONG_PASSPHRASE {
            format!("{}: {STALE_SEAL}", vault_seal::UNSEAL_FAILED)
        } else {
            e
        }
    })?;
    Ok(true)
}

/// What `open_unattended` asks of the machine; the tests answer for it.
struct Unattended<'a> {
    state: &'a dyn Fn(&Dirs) -> State,
    sealed: &'a dyn Fn(&Dirs) -> Res<bool>,
    ready: &'a dyn Fn(&Dirs) -> bool,
    pause: &'a dyn Fn(),
}

/// `clio services run-due` opens a sealed vault by itself (S-80), first thing after a boot: a
/// locked server is opened here, a stopped one by `clio vault start --sealed` in a scope of its
/// own (out of the timer's unit), waited for up to 20 s. Nothing when nothing is sealed or the vault
/// is open. A failure is told once (a notice) and not tried again until the next boot: its marker
/// is in the runtime folder, which a restart clears. The line `run-due` prints, if any.
pub fn open_unattended(
    dirs: &Dirs,
    systemd_run: Option<&std::path::Path>,
    exe: &std::path::Path,
) -> Option<String> {
    open_unattended_with(
        dirs,
        systemd_run,
        exe,
        &Unattended {
            state: &state,
            sealed: &start_sealed,
            ready: &|d| open_now(d).is_ok(),
            pause: &|| std::thread::sleep(Duration::from_millis(250)),
        },
    )
}

fn open_unattended_with(
    dirs: &Dirs,
    systemd_run: Option<&std::path::Path>,
    exe: &std::path::Path,
    io: &Unattended<'_>,
) -> Option<String> {
    let failed = dirs.runtime.as_ref()?.join("vault-seal-failed");
    if !vault_seal::sealed(dirs) || failed.exists() {
        return None;
    }
    let tried: Res<()> = match (io.state)(dirs) {
        State::Locked => match (io.sealed)(dirs) {
            Ok(true) => Ok(()),
            Ok(false) => return None,
            Err(e) => Err(e),
        },
        State::Stopped => (|| {
            let sr = systemd_run.ok_or_else(super::services::no_scope)?;
            super::outside::start_detached(sr, None, exe, &["vault", "start", "--sealed"])?;
            for _ in 0..80 {
                if (io.ready)(dirs) {
                    return Ok(());
                }
                (io.pause)();
            }
            Err("it did not open in 20 s: run clio vault start --sealed to see why".to_owned())
        })(),
        State::Missing | State::Open => return None,
    };
    Some(match tried {
        Ok(()) => "vault: open, with the passphrase sealed to this machine".to_owned(),
        Err(e) => {
            let why = format!("the vault could not open by itself: {e}");
            let marked = failed
                .parent()
                .map_or(Ok(()), mkdir_private)
                .and_then(|()| write_private(&failed, why.as_bytes()));
            let root = super::services::root(dirs);
            // With the marker written the failure is this boot's only (a restart clears it): a
            // later boot's same failure is told again. Without it, every minute would try again,
            // and the notice is kept to one.
            match marked {
                Ok(()) => super::services::notice(&root, "vault", &why),
                Err(e) => {
                    eprintln!("clio vault: {e}");
                    super::services::notice_once(&root, "vault", &why);
                }
            }
            format!("vault: {why}")
        }
    })
}

fn start_sealed_cmd(dirs: &Dirs) -> Res<i32> {
    if start_sealed(dirs).map_err(start_said)? {
        println!("{}", pick("baúl abierto", "vault open"));
        return Ok(0);
    }
    eprintln!("{}", nothing_sealed());
    Ok(3)
}

/// Why `start --sealed` and `recovery` find nothing to open.
fn nothing_sealed() -> &'static str {
    pick(
        "no hay ninguna contraseña sellada en esta máquina: clio vault seal",
        "no passphrase is sealed on this machine: clio vault seal",
    )
}

const NOT_A_TERMINAL: &str = "this is the person's own command: it works only at a terminal (stdin and stdout), and nothing was changed";

fn at_terminal() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}

/// `clio vault seal [--remove]`.
fn seal_cmd(dirs: &Dirs, args: &[String]) -> Res<()> {
    let remove = match args {
        [] => false,
        [a] if a == "--remove" => true,
        _ => {
            return Err(pick(
                "uso: clio vault seal [--remove]",
                "usage: clio vault seal [--remove]",
            )
            .into());
        }
    };
    if remove && let Some(why) = only_copy(dirs) {
        return Err(why);
    }
    if !at_terminal() {
        return Err(NOT_A_TERMINAL.into());
    }
    if remove {
        println!(
            "{}",
            if vault_seal::forget(dirs)? {
                pick(
                    "la contraseña sellada se borró: el baúl vuelve a pedirla después de un reinicio",
                    "the sealed passphrase is deleted: the vault asks for it again after a restart",
                )
            } else {
                pick(
                    "no había ninguna contraseña sellada",
                    "no passphrase was sealed",
                )
            }
        );
        return Ok(());
    }
    if !vault_seal::available() {
        return Err(vault_seal::unavailable().into());
    }
    let pass = SecretValue::new(read_secret(pick(
        "contraseña del baúl",
        "vault passphrase",
    ))?);
    seal_checked(dirs, &pass, vault_seal::seal)?;
    println!(
        "{}",
        tr!(
            "sellada a esta máquina y a este usuario: {} (el baúl se abre solo; `clio vault recovery` muestra la contraseña)",
            "sealed to this machine and this user: {} (the vault opens by itself; `clio vault recovery` shows the passphrase)",
            dirs.vault_sealed().display()
        )
    );
    Ok(())
}

/// Why the sealed passphrase may not be deleted: it was generated (a new install) and the person
/// has not seen it (`clio vault recovery`), so it is its only copy.
fn only_copy(dirs: &Dirs) -> Option<String> {
    use super::setup::questions::{answers_unreadable, phrase_unseen};
    if answers_unreadable(dirs) {
        return Some(pick(
            "answers.json no se puede leer, así que Clio no sabe si la contraseña sellada es la única copia de la del baúl: arréglalo o restáuralo, o ejecuta clio vault recovery y guarda la frase; no se borró nada",
            "answers.json cannot be read, so Clio cannot tell whether the sealed passphrase is the only copy of the vault's: fix or restore it, or run clio vault recovery and keep the phrase; nothing was deleted",
        ).into());
    }
    phrase_unseen(dirs).then(|| {
        pick(
            "la contraseña sellada es la única copia de la del baúl: ejecuta antes clio vault recovery y guárdala en un lugar seguro; no se borró nada",
            "the sealed passphrase is the only copy of the vault's: run clio vault recovery first and keep it somewhere safe; nothing was deleted",
        ).into()
    })
}

/// Seals `pass` only after the vault opens with it: a wrong one is never sealed.
pub(crate) fn seal_checked(
    dirs: &Dirs,
    pass: &SecretValue,
    seal: impl FnOnce(&Dirs, &SecretValue) -> Res<()>,
) -> Res<()> {
    if state(dirs) == State::Missing {
        return Err(no_vault());
    }
    start_with(dirs, pass).map_err(start_said)?;
    seal(dirs, pass)
}

fn no_vault() -> String {
    pick(
        "aún no hay baúl: clio vault start crea uno",
        "there is no vault yet: clio vault start makes one",
    )
    .into()
}

/// `clio vault recovery`: shows the sealed passphrase, to take the vault to another machine.
fn recovery_cmd(dirs: &Dirs) -> Res<()> {
    if !at_terminal() {
        return Err(NOT_A_TERMINAL.into());
    }
    let Some(pass) = vault_seal::unseal(dirs)? else {
        return Err(nothing_sealed().into());
    };
    show_recovery(dirs, &pass, &mut |l| println!("{l}"), || {
        eprint!(
            "{}",
            pick("Pulsa Enter para verla. ", "Press Enter to show it. ")
        );
        let _ = std::io::stdin().lock().read_line(&mut String::new());
    });
    Ok(())
}

/// Says what it is, waits for Enter, shows `pass`, and notes that the person has seen it.
fn show_recovery(
    dirs: &Dirs,
    pass: &SecretValue,
    say: &mut impl FnMut(&str),
    enter: impl FnOnce(),
) {
    say(pick(
        "Esta es la contraseña de tu baúl: quien la tenga junto con el archivo de tu baúl puede abrirlo. Guárdala en un lugar seguro, lejos de esta máquina.",
        "This is your vault's passphrase: whoever has it and your vault file can open the vault. Keep it somewhere safe, away from this machine.",
    ));
    enter();
    say(pass.expose());
    if let Err(e) = super::setup::questions::try_note(
        dirs,
        vec![(
            "vault.recovery",
            super::setup::questions::Record::new("seen"),
        )],
    ) {
        say(&e);
    }
}

fn start_lock(dir: &std::path::Path) -> Res<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    let path = dir.join("vault-start.lock");
    let f = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(&path)
        .map_err(|e| io_err(&path, &e))?;
    // A start takes up to 10 s to come up (20 s when its scope fails) and 30 s to unlock: past
    // that is a lock gone wrong.
    if clio_toolhost::locks::try_lock(&f, false, Duration::from_secs(60)) {
        Ok(f)
    } else {
        Err(pick(
            "otro clio vault start sigue en curso: inténtalo de nuevo",
            "another clio vault start is still going: try again",
        )
        .into())
    }
}

/// Creates the vault if there is none, starts its server if it is not running and unlocks it,
/// all with `pass`, which goes from this process to the vault's file or its socket and nowhere
/// else (no argument, no other process's input). Returns the server's pid.
pub fn start_with(dirs: &Dirs, pass: &SecretValue) -> Res<u32> {
    let p = paths(dirs)?;
    mkdir_private(&p.dir)?;
    // Two starts at once (two `run-due` after a boot, `run-due` and the chat) would each find no
    // server and spawn one, and `clio-vault` rebinds its sockets without asking: one stays alive
    // out of reach. Held from the check below to the pid file; the second then finds the first.
    let _one_start = start_lock(&p.dir)?;
    start_held(&p, pass)
}

/// Stops the vault's server and starts the installed one, open with `pass`. The passphrase is
/// checked first, against the server and against the file the new one will read: with a wrong one
/// the server goes on as it was, because a vault stopped with a passphrase nobody remembers is
/// its keys lost. Never makes a vault. Returns the server's pid.
pub fn restart_with(dirs: &Dirs, pass: &SecretValue) -> Res<u32> {
    let p = paths(dirs)?;
    let before = running(&p);
    mkdir_private(&p.dir)?;
    let _one_start = start_lock(&p.dir)?;
    if !p.vault.exists() {
        return Err(no_vault());
    }
    // Another pid by now is a server someone else just started: it is opened, not stopped.
    if before.is_some() && running(&p) == before {
        unlock(&p.person, pass).map_err(|_| WRONG_PASSPHRASE.to_owned())?;
        clio_vault::Vault::open(&p.vault, std::sync::Arc::new(clio_core::SystemClock))
            .and_then(|v| v.unlock_lazy(pass.expose(), &[]))
            .map_err(|e| {
                tr!(
                    "el archivo del baúl no abre con esa contraseña ({e}): el baúl sigue como estaba",
                    "the vault's file does not open with that passphrase ({e}): the vault is as it was"
                )
            })?;
        vault_bin()?;
        stop_held(&p)?;
    }
    start_held(&p, pass)
}

/// `start_with`, by who holds the start's lock.
fn start_held(p: &Paths, pass: &SecretValue) -> Res<u32> {
    let wrong = || WRONG_PASSPHRASE.to_owned();
    if let Some(pid) = running(p) {
        // Running but locked (a mistyped passphrase, a `lock`): unlock it here, so every "the vault
        // is locked: clio vault start" is an answer.
        unlock(&p.person, pass).map_err(|_| wrong())?;
        return Ok(pid);
    }
    let bin = vault_bin()?;
    let s = |x: &std::path::Path| x.display().to_string();
    if !p.vault.exists() {
        if let Some(d) = p.vault.parent() {
            mkdir_private(d)?;
        }
        clio_vault::Vault::init(
            Some(&p.vault),
            pass.expose(),
            std::sync::Arc::new(clio_core::SystemClock),
        )
        .map_err(|e| {
            tr!(
                "no se pudo crear el baúl: {e}",
                "could not create the vault: {e}"
            )
        })?;
    }
    for sock in [&p.gateway, &p.person] {
        let _ = std::fs::remove_file(sock); // stale socket of a dead server
    }
    let log = p.dir.join("vault.log");
    write_private(&log, b"")?;
    let logf = std::fs::OpenOptions::new()
        .append(true)
        .open(&log)
        .map_err(|e| io_err(&log, &e))?;
    // A server that did not come up or did not unlock is stopped: no locked orphan stays behind.
    let abort = |mut child: Child, why: String| {
        let _ = child.kill();
        let _ = child.wait();
        for f in [&p.gateway, &p.person, &p.pid] {
            let _ = std::fs::remove_file(f);
        }
        why
    };
    let serve = |mut cmd: clio_core::child::Command| -> Res<Child> {
        let mut child = cmd
            .args([
                "serve",
                "--vault",
                &s(&p.vault),
                "--gateway-sock",
                &s(&p.gateway),
                "--person-sock",
                &s(&p.person),
            ])
            .stdin(Stdio::null())
            .stdout(logf.try_clone().map_err(|e| e.to_string())?)
            .stderr(logf.try_clone().map_err(|e| e.to_string())?)
            .spawn()
            .map_err(|e| format!("starting {}: {e}", bin.display()))?;
        write_private(&p.pid, child.id().to_string().as_bytes())?;
        let t = Instant::now();
        // Up means it accepts: the socket file exists a moment before the server listens on it.
        while !answers(p) {
            if t.elapsed() > Duration::from_secs(10) || !matches!(child.try_wait(), Ok(None)) {
                return Err(abort(
                    child,
                    tr!(
                        "el baúl no arrancó; mira {}",
                        "the vault did not come up; see {}",
                        log.display()
                    ),
                ));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(child)
    };
    // The server must outlive this terminal: a session of its own (`child::command`: setsid(1) on
    // Linux; macOS has none, so there its own process group, out of reach of Ctrl-C and hangup).
    let plain = || serve(clio_core::child::command(&bin));
    // And outlive the service that starts it (the page's). Without its scope it starts all the
    // same: better a vault that goes with the service than none.
    let mut child = match super::outside::out_of_service(&bin) {
        Some(scoped) => serve(scoped).or_else(|_| plain()),
        None => plain(),
    }?;
    if unlock(&p.person, pass).is_err() {
        return Err(abort(child, wrong()));
    }
    let pid = child.id();
    // Reaped when it ends: the page and the chat live on, and a dead child nobody waited for still
    // has its name, so `running` would count it.
    std::thread::spawn(move || child.wait());
    Ok(pid)
}

/// Whether a server takes connections on the person's socket.
fn answers(p: &Paths) -> bool {
    std::os::unix::net::UnixStream::connect(&p.person).is_ok()
}

/// Unlocks the vault on `sock` with `pass`; the request is wiped once sent.
fn unlock(sock: &std::path::Path, pass: &SecretValue) -> Res<()> {
    let mut req = Request::Unlock {
        passphrase: pass.expose().to_owned(),
        eager: Vec::new(),
    };
    let r = VaultClient::new(sock)
        .with_timeout(Duration::from_secs(30))
        .call(&req);
    if let Request::Unlock { passphrase, .. } = &mut req {
        clio_vault::wipe(passphrase);
    }
    match r {
        Ok(resp) if resp.ok => Ok(()),
        Ok(resp) => Err(resp.error.unwrap_or_else(|| "refused".into())),
        Err(e) => Err(e.to_string()),
    }
}

fn stop(dirs: &Dirs) -> Res<()> {
    // Clio's ssh agent too (S-75), from the folder it was started in, whatever the vault does.
    if let Some(d) = dirs.runtime.as_ref().map(|r| r.join("ssh"))
        && clio_toolhost::ssh::agent::stop(&d)
    {
        println!(
            "{}",
            pick(
                "el agente ssh de Clio se detuvo",
                "Clio's ssh agent stopped"
            )
        );
    }
    if stop_server(dirs)? {
        println!("{}", pick("baúl detenido", "vault stopped"));
    } else {
        println!(
            "{}",
            pick("el baúl no está en marcha", "the vault is not running")
        );
    }
    Ok(())
}

/// Stops the vault's server when it runs; returns whether it did.
pub fn stop_server(dirs: &Dirs) -> Res<bool> {
    let p = paths(dirs)?;
    if running(&p).is_none() {
        return Ok(false);
    }
    // Not in the middle of a start or a restart: it would take away the new server's sockets.
    let _one_start = start_lock(&p.dir)?;
    stop_held(&p)
}

/// `stop_server`, by who holds the start's lock.
fn stop_held(p: &Paths) -> Res<bool> {
    let Some(pid) = running(p) else {
        return Ok(false);
    };
    let _ = clio_core::child::command("kill")
        .arg(pid.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let t = Instant::now();
    // One that died and nobody reaped still has its name, but takes no connections.
    while clio_core::sys::process_name(pid).is_some() && answers(p) {
        if t.elapsed() > Duration::from_secs(5) {
            return Err(tr!(
                "el baúl (pid {pid}) no se detuvo",
                "the vault (pid {pid}) did not stop"
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    for f in [&p.gateway, &p.person, &p.pid] {
        let _ = std::fs::remove_file(f);
    }
    Ok(true)
}

fn running_paths(dirs: &Dirs) -> Res<Paths> {
    let p = paths(dirs)?;
    if running(&p).is_none() {
        return Err(pick(
            "el baúl no está en marcha (clio vault start)",
            "the vault is not running (clio vault start)",
        )
        .into());
    }
    Ok(p)
}

/// Runs `clio-vault` against the person's socket. The vault must be running; it may be locked.
fn person_call(dirs: &Dirs, sub: &str, args: Vec<String>, stdin: Option<&str>) -> Res<()> {
    let p = running_paths(dirs)?;
    let mut full = vec![
        "--sock".to_owned(),
        p.person.display().to_string(),
        sub.into(),
    ];
    full.extend(args);
    call(&full, stdin)
}

/// Stores `value` as the secret `name` (replacing one of that name), allowed only for `dest`
/// (`TOOL:DOMAIN`): from this process straight to the vault's person socket, never in an argument
/// or another process's input.
pub fn put(dirs: &Dirs, name: &str, dest: &str, value: &SecretValue) -> Res<()> {
    let p = running_paths(dirs)?;
    let d = Dest::parse(dest).ok_or_else(|| not_dest(dest))?;
    VaultClient::new(&p.person)
        .with_timeout(Duration::from_secs(10))
        .put(name, value, Kind::ApiKey, vec![d])
        .map_err(|e| match e {
            VaultError::Locked => locked_words().into(),
            VaultError::InvalidValue => too_short().into(),
            other => not_stored(&other),
        })
}

/// Every secret by name, where each may go (`TOOL:DOMAIN`) and whether it is still given (not
/// revoked): never a value. The vault must be running and open.
pub(crate) fn names(dirs: &Dirs) -> Res<Vec<(String, Vec<String>, bool)>> {
    let r = VaultClient::new(&paths(dirs)?.person)
        .with_timeout(Duration::from_secs(5))
        .call(&Request::List)
        .map_err(|e| e.to_string())?;
    if !r.ok {
        return Err(locked_words().into());
    }
    let list: Vec<clio_vault::Meta> =
        serde_json::from_value(r.data.unwrap_or_default()).map_err(|e| e.to_string())?;
    Ok(list
        .into_iter()
        .map(|m| {
            let dest = m
                .destinations
                .iter()
                .map(|d| format!("{}:{}", d.tool, d.domain))
                .collect();
            (m.name, dest, m.state == clio_vault::State::Active)
        })
        .collect())
}

/// The vault's person socket (whether or not the vault runs): `request_secret` asks it, at request
/// time, only whether it is open and which names it has.
pub fn person_socket(dirs: &Dirs) -> Res<PathBuf> {
    Ok(paths(dirs)?.person)
}

/// Stores a secret the model asked for (`request_secret`) the way `clio vault put` does, a `Put`
/// on the person's socket, but from this process: the value goes from `value` to the socket and
/// nowhere else (no other process, no argument, no file). It never replaces a secret of that name.
pub fn store_requested(dirs: &Dirs, name: &str, dest: &str, value: &SecretValue) -> Res<()> {
    let d = Dest::parse(dest).ok_or_else(|| not_dest(dest))?;
    let c = VaultClient::new(&paths(dirs)?.person).with_timeout(Duration::from_secs(10));
    let not_running = |_| {
        pick(
            "el baúl no está en marcha: arráncalo (clio vault start) y responde de nuevo",
            "the vault is not running: start it (clio vault start) and answer again",
        )
    };
    let locked_now = || {
        pick(
            "el baúl está bloqueado: desbloquéalo (clio vault start) y responde de nuevo",
            "the vault is locked: unlock it (clio vault start) and answer again",
        )
    };
    let list = c.call(&Request::List).map_err(not_running)?;
    if !list.ok {
        return Err(locked_now().into());
    }
    if let Some(m) = list
        .data
        .and_then(|d| d.as_array().cloned())
        .and_then(|a| a.into_iter().find(|m| m["name"] == name))
    {
        let to: Vec<String> = m["destinations"]
            .as_array()
            .map(|a| {
                a.iter()
                    .map(|d| {
                        format!(
                            "{}:{}",
                            d["tool"].as_str().unwrap_or("?"),
                            d["domain"].as_str().unwrap_or("?")
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        return Err(tr!(
            "ya existe un secreto llamado {name} (para {}): no se guardó nada",
            "a secret named {name} already exists (for {}): nothing was stored",
            to.join(", ")
        ));
    }
    c.put(name, value, Kind::ApiKey, vec![d])
        .map_err(|e| match e {
            VaultError::Locked => locked_now().into(),
            VaultError::InvalidValue => too_short().into(),
            other => not_stored(&other),
        })
}

/// What the person is told when the vault is locked, in the screen's language.
fn locked_words() -> &'static str {
    pick(
        "el baúl está bloqueado: clio vault start",
        "the vault is locked: clio vault start",
    )
}

fn too_short() -> &'static str {
    pick(
        "eso es demasiado corto para ser un secreto: no se guardó nada",
        "that is too short to be a secret: nothing was stored",
    )
}

fn not_stored(e: &VaultError) -> String {
    tr!(
        "el baúl no lo guardó: {e}",
        "the vault did not store it: {e}"
    )
}

fn not_dest(dest: &str) -> String {
    tr!(
        "{dest} no es HERRAMIENTA:DOMINIO",
        "{dest} is not TOOL:DOMAIN"
    )
}

/// Ok only if the vault is running AND unlocked; the error says which of the two it is, to the
/// person (the chat, the page, `clio connect`).
pub fn unlocked(dirs: &Dirs) -> Res<()> {
    let not_running = || {
        pick(
            "el baúl no está en marcha: clio vault start",
            "the vault is not running: clio vault start",
        )
        .to_owned()
    };
    let p = paths(dirs).map_err(|_| not_running())?;
    if running(&p).is_none() {
        return Err(not_running());
    }
    match locked(&p) {
        None => Err(not_running()),
        Some(false) => Ok(()),
        Some(true) => Err(locked_words().into()),
    }
}

/// Ok only if the vault answers on its socket and is unlocked (`unlocked` also wants its pid
/// file): what a round needs.
pub fn open_now(dirs: &Dirs) -> Res<()> {
    let not_running = || "the vault is not running: clio vault start".to_owned();
    match locked(&paths(dirs).map_err(|_| not_running())?) {
        Some(false) => Ok(()),
        Some(true) => Err("the vault is locked: clio vault start".into()),
        None => Err(not_running()),
    }
}

/// Whether the running vault is locked; `None` when it does not answer.
fn locked(p: &Paths) -> Option<bool> {
    let status = VaultClient::new(&p.person)
        .with_timeout(Duration::from_secs(2))
        .call(&Request::Status)
        .ok()?;
    Some(status.data.and_then(|d| d["locked"].as_bool()) != Some(false))
}

/// Connector `c` thinks with the session of the person's own Claude Code (S-97): no key of it is in
/// the vault.
fn own_session(dirs: &Dirs, c: &Connector) -> bool {
    c.name == "claude" && super::own_claude::session_on(dirs)
}

/// Whether the vault already lets `model` send connector `c`'s secret to its domain. The
/// connector's variable does not count: this is about the vault.
pub fn has_model_key(dirs: &Dirs, c: &Connector) -> bool {
    if own_session(dirs, c) {
        return super::own_claude::signed_in(&dirs.home);
    }
    allows(dirs, c.secret, "model", c.domain)
}

/// Whether the running, open vault lets `tool` send secret `name` to `host`.
pub fn allows(dirs: &Dirs, name: &str, tool: &str, host: &str) -> bool {
    lets(dirs, name, tool, host).unwrap_or(false)
}

/// `allows`, telling a vault that cannot answer (locked, not running: why, in Clio's words) from
/// one that answers no (no such secret, or not for that host).
pub fn lets(dirs: &Dirs, name: &str, tool: &str, host: &str) -> Res<bool> {
    let p = paths(dirs).map_err(|_| "the vault is not running".to_owned())?;
    match VaultClient::new(&p.gateway)
        .with_timeout(Duration::from_secs(2))
        .check(name, tool, Some(host), "")
    {
        Ok(()) => Ok(true),
        Err(VaultError::Locked) => Err("the vault is locked".into()),
        Err(VaultError::Io(_)) => Err("the vault is not running".into()),
        Err(_) => Ok(false),
    }
}

/// The value of secret `name` as the vault gives it to `tool` for `host` (the person's own `clio`,
/// on the gateway's socket); `None` when it has none for that host.
pub fn value(dirs: &Dirs, name: &str, tool: &str, host: &str) -> Res<Option<SecretValue>> {
    let p = paths(dirs).map_err(|_| "the vault is not running".to_owned())?;
    match VaultClient::new(&p.gateway)
        .with_timeout(Duration::from_secs(5))
        .resolve(name, tool, host, "")
    {
        Ok(v) => Ok(Some(v)),
        Err(VaultError::Locked) => Err("the vault is locked: clio vault start".into()),
        Err(VaultError::Io(_)) => Err("the vault is not running: clio vault start".into()),
        Err(_) => Ok(None),
    }
}

/// Forgets secret `name` the vault's own way (`clio vault revoke`, from this process): it is never
/// given again. Whether there was one.
pub fn forget(dirs: &Dirs, name: &str) -> Res<bool> {
    let c = VaultClient::new(&paths(dirs)?.person).with_timeout(Duration::from_secs(10));
    let r = c
        .call(&Request::Revoke { name: name.into() })
        .map_err(|_| "the vault is not running: clio vault start".to_owned())?;
    match r.error.as_deref() {
        None if r.ok => Ok(true),
        Some("NotFound") => Ok(false),
        Some("Locked") => Err("the vault is locked: clio vault start".into()),
        _ => Err(format!("the vault did not forget {name}")),
    }
}

/// Puts `value` in the vault as `name`, for `dest` only, in place of one of that name: the old one
/// is forgotten first (`forget`), then the new one stored from this process (`put`'s way, on the
/// person's socket). For the names that are Clio's own (`mcp-<server>-...`), never a model's.
pub fn replace(dirs: &Dirs, name: &str, dest: &str, value: &SecretValue) -> Res<()> {
    let d = Dest::parse(dest).ok_or_else(|| format!("{dest} is not TOOL:DOMAIN"))?;
    forget(dirs, name)?;
    VaultClient::new(&paths(dirs)?.person)
        .with_timeout(Duration::from_secs(10))
        .put(name, value, Kind::ApiKey, vec![d])
        .map_err(|e| match e {
            VaultError::Locked => "the vault is locked: clio vault start".into(),
            VaultError::InvalidValue => {
                "that is too short to be a secret: nothing was stored".into()
            }
            other => format!("the vault did not store it: {other}"),
        })
}

/// The exit code: 0, or 3 for `start --sealed` when nothing is sealed.
pub fn run(dirs: &Dirs, mut args: Vec<String>) -> Res<i32> {
    if args.is_empty() {
        return Err(tr!(
            "uso: {}",
            "usage: {}",
            "clio vault start [--sealed]|stop|status|put NAME --dest TOOL:DOMAIN|list|revoke NAME|upgrade-kdf|seal [--remove]|recovery"
        ));
    }
    let sub = args.remove(0);
    if sub == "start" && args.as_slice() == ["--sealed"] {
        return start_sealed_cmd(dirs);
    }
    run_sub(dirs, &sub, args).map(|()| 0)
}

fn run_sub(dirs: &Dirs, sub: &str, args: Vec<String>) -> Res<()> {
    match sub {
        "start" => start(dirs),
        "stop" => stop(dirs),
        "seal" => seal_cmd(dirs, &args),
        "recovery" => recovery_cmd(dirs),
        "status" | "list" | "revoke" | "put" | "upgrade-kdf" => {
            running_paths(dirs)?; // before asking for a value that would go nowhere
            // For `put` the value is read here (echo off) so the child never touches the terminal.
            let value = match sub {
                "put" => Some(read_secret(pick("valor", "value"))?),
                "upgrade-kdf" => Some(read_secret(pick(
                    "contraseña del baúl",
                    "vault passphrase",
                ))?),
                _ => None,
            };
            person_call(dirs, sub, args, value.as_deref())
        }
        other => Err(tr!(
            "orden del baúl desconocida {other:?}",
            "unknown vault command {other:?}"
        )),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use clio_brain::connector::by_name;
    use std::ffi::OsString;
    use std::path::Path;

    fn dirs_in(root: &Path) -> Dirs {
        let data = root.join("data");
        Dirs {
            config: root.join("config"),
            runs: data.join("runs"),
            data,
            runtime: Some(root.join("run/clio")),
            home: root.to_path_buf(),
        }
    }

    // No child of clio inherits its input (a terminal): `clio-vault status` (which reads nothing)
    // and the `kill` that stops the server get /dev/null. Fakes stand in for both (a `clio-vault`
    // in CLIO_VAULT_BIN, a `kill` first on the PATH, each writing where its input is), and a
    // `sleep` copied as `clio-vault` is the server. The test runs again as a child of itself whose
    // input is a pipe, so that an inherited input would show as that pipe.
    // Linux only: the fakes read where their input is from /proc.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_vaults_commands_do_not_inherit_the_input() {
        let Some(sleep) = clio_brain::pi::install::find_in_path("sleep", "/usr/bin:/bin") else {
            eprintln!("SKIPPED (no sleep in /usr/bin or /bin; nothing was tested)");
            return;
        };
        let fake = |p: &Path, then: &str| {
            let marker = p.with_extension("stdin");
            let body = format!(
                "#!/bin/sh\nreadlink /proc/self/fd/0 > '{}'\n{then}\n",
                marker.display()
            );
            std::fs::write(p, body).unwrap();
            std::fs::set_permissions(p, std::os::unix::fs::PermissionsExt::from_mode(0o755))
                .unwrap();
            marker
        };
        if let Some(root) = std::env::var_os("CLIO_STDIN_ROOT") {
            let root = Path::new(&root);
            let dirs = dirs_in(root);
            call(&["status".into()], None).unwrap();
            let server = root.join("clio-vault");
            std::fs::copy(&sleep, &server).unwrap();
            let mut child = Command::new(&server)
                .arg("30")
                .stdin(Stdio::null())
                .spawn()
                .unwrap();
            std::fs::create_dir_all(dirs.runtime.as_ref().unwrap()).unwrap();
            let pid = child.id();
            // Reaped as soon as it is killed: `stop_server` waits until it is gone.
            let reaper = std::thread::spawn(move || child.wait());
            std::fs::write(paths(&dirs).unwrap().pid, pid.to_string()).unwrap();
            // `spawn` returns while the kernel is still in the child's exec: for an instant its
            // name is still the forking thread's, and a pid that is not `clio-vault` is no vault.
            // The stand-in is up once it is named so, as `start_with` waits for its server's socket.
            let t = Instant::now();
            while clio_core::sys::process_name(pid).as_deref() != Some("clio-vault") {
                assert!(
                    t.elapsed() < Duration::from_secs(10),
                    "{:?}",
                    clio_core::sys::process_name(pid)
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(stop_server(&dirs).unwrap());
            let _ = reaper.join();
            return;
        }
        let t = tempfile::tempdir().unwrap();
        let bin = t.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let vault = fake(&t.path().join("fake-vault"), "exit 0");
        let kill = fake(&bin.join("kill"), "exec /bin/kill \"$@\"");
        let name = module_path!().split_once("::").unwrap().1;
        let path = format!(
            "{}:{}",
            bin.display(),
            std::env::var("PATH").unwrap_or_default()
        );
        let o = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                &format!("{name}::the_vaults_commands_do_not_inherit_the_input"),
            ])
            .env("CLIO_STDIN_ROOT", t.path())
            .env("CLIO_VAULT_BIN", t.path().join("fake-vault"))
            .env("PATH", path)
            .stdin(Stdio::piped())
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&o.stdout);
        assert!(o.status.success() && said.contains("1 passed"), "{said}");
        for m in [vault, kill] {
            assert_eq!(
                std::fs::read_to_string(&m).unwrap().trim(),
                "/dev/null",
                "{}",
                m.display()
            );
        }
    }

    #[test]
    fn the_chat_asks_for_the_passphrase_only_of_a_vault_that_is_there() {
        let d = tempfile::tempdir().unwrap();
        let dirs = dirs_in(d.path());
        // No vault yet: nothing is asked.
        ask_to_start(&dirs, || panic!("asked with no vault"));
        std::fs::create_dir_all(&dirs.data).unwrap();
        std::fs::write(dirs.data.join("vault.bin"), b"not a vault").unwrap();
        // Stopped: it asks; an empty answer is "not now" and it does not ask again.
        let mut asked = 0;
        ask_to_start(&dirs, || {
            asked += 1;
            Ok(String::new())
        });
        assert_eq!(asked, 1);
        // A passphrase that does not open it: three tries, then the chat opens without it.
        let mut asked = 0;
        ask_to_start(&dirs, || {
            asked += 1;
            Ok("wrong".into())
        });
        assert_eq!(asked, 3);
    }

    /// A vault that is there and stopped (not a real one: nothing here starts a server).
    fn stopped_vault(dirs: &Dirs) {
        std::fs::create_dir_all(&dirs.data).unwrap();
        std::fs::write(dirs.data.join("vault.bin"), b"not a vault").unwrap();
    }

    fn sealed_vault(dirs: &Dirs) {
        stopped_vault(dirs);
        std::fs::write(dirs.vault_sealed(), b"sealed").unwrap();
    }

    fn pauses(
        dirs: &Dirs,
        sr: Option<&Path>,
        state: State,
        sealed: &dyn Fn(&Dirs) -> Res<bool>,
        ready: bool,
    ) -> Option<String> {
        open_unattended_with(
            dirs,
            sr,
            Path::new("/bin/clio"),
            &Unattended {
                state: &|_| state,
                sealed,
                ready: &|_| ready,
                pause: &|| {},
            },
        )
    }

    #[test] // S-80
    fn run_due_opens_a_sealed_vault_in_its_own_scope_before_anything_runs() {
        let t = tempfile::tempdir().unwrap();
        let dirs = dirs_in(t.path());
        sealed_vault(&dirs);
        let sr = crate::cli::services::tests::fake_systemd_run(t.path(), true);
        let line = pauses(
            &dirs,
            Some(&sr),
            State::Stopped,
            &|_| panic!("in place"),
            true,
        );
        assert!(line.unwrap().starts_with("vault: open"));
        assert_eq!(
            crate::cli::services::tests::logged(&sr),
            format!(
                "{}\n",
                crate::cli::services::tests::scope_line(None, "/bin/clio vault start --sealed")
            )
        );
        assert!(crate::cli::services::take_notices(&dirs).is_empty());
    }

    #[test] // S-80
    fn a_locked_vault_opens_in_place() {
        let t = tempfile::tempdir().unwrap();
        let dirs = dirs_in(t.path());
        sealed_vault(&dirs);
        let sr = crate::cli::services::tests::fake_systemd_run(t.path(), true);
        let opens = std::cell::Cell::new(0);
        let line = pauses(
            &dirs,
            Some(&sr),
            State::Locked,
            &|_| {
                opens.set(opens.get() + 1);
                Ok(true)
            },
            false,
        );
        assert!(line.unwrap().starts_with("vault: open"));
        assert_eq!(opens.get(), 1);
        // A seal that is gone by now (`Ok(false)`) is nothing to tell.
        assert_eq!(
            pauses(&dirs, Some(&sr), State::Locked, &|_| Ok(false), false),
            None
        );
        assert!(!Path::new(&format!("{}.log", sr.display())).exists());
    }

    #[test] // S-80
    fn a_seal_that_fails_is_told_once_and_not_tried_again_this_boot() {
        let t = tempfile::tempdir().unwrap();
        let dirs = dirs_in(t.path());
        sealed_vault(&dirs);
        let sr = crate::cli::services::tests::fake_systemd_run(t.path(), false);
        let none = |_: &Dirs| -> Res<bool> { panic!("in place") };
        let first = pauses(&dirs, Some(&sr), State::Stopped, &none, false).unwrap();
        assert!(
            first.contains("the vault could not open by itself"),
            "{first}"
        );
        assert_eq!(pauses(&dirs, Some(&sr), State::Stopped, &none, false), None);
        let log = crate::cli::services::tests::logged(&sr);
        assert_eq!(log.lines().count(), 1, "{log}");
        assert_eq!(crate::cli::services::take_notices(&dirs).len(), 1);
        // A restart clears the runtime folder, and with it the marker: tried again.
        std::fs::remove_file(dirs.runtime.as_ref().unwrap().join("vault-seal-failed")).unwrap();
        assert!(pauses(&dirs, Some(&sr), State::Stopped, &none, false).is_some());
        assert_eq!(crate::cli::services::tests::logged(&sr).lines().count(), 2);
        // Each boot's failure is told, as the marker makes it one a boot.
        assert_eq!(
            crate::cli::services::take_notices(&dirs).len(),
            1,
            "told again"
        );
    }

    // S-80: with no marker (the runtime folder cannot be written) the same failure every minute
    // is one notice, not one a minute.
    #[test]
    fn a_seal_failure_without_a_marker_is_told_once() {
        let t = tempfile::tempdir().unwrap();
        let dirs = dirs_in(t.path());
        sealed_vault(&dirs);
        std::fs::write(t.path().join("run"), b"not a folder").unwrap();
        let sr = crate::cli::services::tests::fake_systemd_run(t.path(), false);
        let none = |_: &Dirs| -> Res<bool> { panic!("in place") };
        for _ in 0..2 {
            assert!(pauses(&dirs, Some(&sr), State::Stopped, &none, false).is_some());
        }
        assert_eq!(crate::cli::services::take_notices(&dirs).len(), 1);
    }

    #[test] // S-80
    fn a_vault_that_does_not_open_in_time_is_a_failure() {
        let t = tempfile::tempdir().unwrap();
        let dirs = dirs_in(t.path());
        sealed_vault(&dirs);
        let sr = crate::cli::services::tests::fake_systemd_run(t.path(), true);
        // 80 pauses of 250 ms are the 20 s; a vault that opens on the way ends the wait.
        let waited = std::cell::Cell::new(0);
        let wait = |opens_at: u32| {
            open_unattended_with(
                &dirs,
                Some(&sr),
                Path::new("/bin/clio"),
                &Unattended {
                    state: &|_| State::Stopped,
                    sealed: &|_| panic!("in place"),
                    ready: &|_| waited.get() >= opens_at,
                    pause: &|| waited.set(waited.get() + 1),
                },
            )
        };
        assert!(wait(3).unwrap().starts_with("vault: open"));
        assert_eq!(waited.get(), 3);
        waited.set(0);
        assert!(
            wait(u32::MAX)
                .unwrap()
                .contains("did not open in 20 s: run clio vault start --sealed to see why")
        );
        assert_eq!(waited.get(), 80);
        assert!(
            dirs.runtime
                .as_ref()
                .unwrap()
                .join("vault-seal-failed")
                .exists()
        );
    }

    #[test] // S-80
    fn nothing_happens_without_a_seal() {
        let t = tempfile::tempdir().unwrap();
        let dirs = dirs_in(t.path());
        stopped_vault(&dirs);
        let sr = crate::cli::services::tests::fake_systemd_run(t.path(), true);
        let line = pauses(
            &dirs,
            Some(&sr),
            State::Stopped,
            &|_| panic!("in place"),
            true,
        );
        assert_eq!(line, None);
        assert!(!Path::new(&format!("{}.log", sr.display())).exists());
        assert!(crate::cli::services::take_notices(&dirs).is_empty());
        // Nor with a seal and a vault that is open (or missing).
        sealed_vault(&dirs);
        for s in [State::Open, State::Missing] {
            assert_eq!(
                pauses(&dirs, Some(&sr), s, &|_| panic!("in place"), true),
                None
            );
        }
        assert!(!Path::new(&format!("{}.log", sr.display())).exists());
    }

    #[test] // S-80
    fn no_systemd_run_says_why_once() {
        let t = tempfile::tempdir().unwrap();
        let dirs = dirs_in(t.path());
        sealed_vault(&dirs);
        for _ in 0..2 {
            pauses(&dirs, None, State::Stopped, &|_| panic!("in place"), true);
        }
        let told = crate::cli::services::take_notices(&dirs);
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(
            told[0].contains(&crate::cli::services::no_scope()),
            "{told:?}"
        );
    }

    #[test] // S-80
    fn the_chat_opens_a_sealed_vault_without_asking() {
        let d = tempfile::tempdir().unwrap();
        let dirs = dirs_in(d.path());
        stopped_vault(&dirs);
        let mut tried = 0;
        ask_to_start_with(
            &dirs,
            || panic!("asked for the passphrase of a vault the seal opens"),
            |_| {
                tried += 1;
                Ok(true)
            },
        );
        assert_eq!(tried, 1);
    }

    #[test]
    fn a_seal_that_fails_falls_back_to_asking_once() {
        let d = tempfile::tempdir().unwrap();
        let dirs = dirs_in(d.path());
        stopped_vault(&dirs);
        let (mut tried, mut asked) = (0, 0);
        ask_to_start_with(
            &dirs,
            || {
                asked += 1;
                Ok(String::new()) // "not now": the chat goes on
            },
            |_| {
                tried += 1;
                Err("the sealed passphrase does not open on this machine".into())
            },
        );
        assert_eq!((tried, asked), (1, 1));
        // No seal at all is no error: it asks, and the seal is not tried again on a second round.
        let (mut tried, mut asked) = (0, 0);
        ask_to_start_with(
            &dirs,
            || {
                asked += 1;
                Ok("wrong".into())
            },
            |_| {
                tried += 1;
                Ok(false)
            },
        );
        assert_eq!((tried, asked), (1, 3));
    }

    #[test] // S-80
    fn seal_refuses_a_wrong_passphrase_and_writes_nothing() {
        let d = tempfile::tempdir().unwrap();
        let dirs = dirs_in(d.path());
        stopped_vault(&dirs);
        let mut sealed = false;
        let e = seal_checked(&dirs, &SecretValue::new("wrong".into()), |dirs, _| {
            sealed = true;
            std::fs::write(dirs.vault_sealed(), b"x").unwrap();
            Ok(())
        })
        .unwrap_err();
        assert!(!sealed && !dirs.vault_sealed().exists(), "{e}");
        // With no vault there is nothing to check the passphrase against: start_with would make one.
        let none = dirs_in(&d.path().join("none"));
        let e = seal_checked(&none, &SecretValue::new("x".into()), |_, _| Ok(())).unwrap_err();
        assert!(e.contains("no vault"), "{e}");
    }

    #[test]
    fn recovery_shows_the_passphrase_only_after_enter_and_notes_it() {
        let d = tempfile::tempdir().unwrap();
        let dirs = dirs_in(d.path());
        std::fs::create_dir_all(&dirs.data).unwrap();
        let events = std::cell::RefCell::new(Vec::<String>::new());
        show_recovery(
            &dirs,
            &SecretValue::new("the-phrase".into()),
            &mut |line| events.borrow_mut().push(line.to_owned()),
            || events.borrow_mut().push("<enter>".into()),
        );
        let events = events.into_inner();
        let at = |w: &str| events.iter().position(|e| e.contains(w)).unwrap();
        assert!(at("<enter>") < at("the-phrase"), "{events:?}");
        assert!(
            events.iter().filter(|e| e.contains("the-phrase")).count() == 1,
            "{events:?}"
        );
        let said = super::super::setup::questions::load(&dirs);
        assert_eq!(said["vault.recovery"].answer, "seen");
    }

    // The phrase is shown all the same, but an `answers.json` that cannot be read is not replaced:
    // the person is told it was not noted.
    #[test]
    fn recovery_with_unreadable_answers_shows_the_phrase_and_leaves_the_file() {
        let d = tempfile::tempdir().unwrap();
        let dirs = dirs_in(d.path());
        std::fs::create_dir_all(&dirs.data).unwrap();
        let file = dirs.data.join("answers.json");
        std::fs::write(&file, b"{ not json").unwrap();
        let said = std::cell::RefCell::new(Vec::<String>::new());
        show_recovery(
            &dirs,
            &SecretValue::new("the-phrase".into()),
            &mut |line| said.borrow_mut().push(line.to_owned()),
            || {},
        );
        let said = said.into_inner();
        assert!(said.iter().any(|l| l == "the-phrase"), "{said:?}");
        assert!(said.iter().any(|l| l.contains("answers.json")), "{said:?}");
        assert_eq!(std::fs::read(&file).unwrap(), b"{ not json");
    }

    // The first conversation tells the person to keep a passphrase Clio generated and they have
    // not seen (step 8 of `first-day`), and only that one.
    #[test]
    fn the_phrase_is_unseen_only_when_generated_and_not_shown_by_recovery() {
        use super::super::setup::questions::{Record, note, phrase_unseen};
        let d = tempfile::tempdir().unwrap();
        let dirs = dirs_in(d.path());
        std::fs::create_dir_all(&dirs.data).unwrap();
        assert!(!phrase_unseen(&dirs));
        note(&dirs, vec![("vault.phrase", Record::new("chosen"))]);
        assert!(!phrase_unseen(&dirs));
        note(&dirs, vec![("vault.phrase", Record::new("generated"))]);
        assert!(phrase_unseen(&dirs));
        note(&dirs, vec![("vault.recovery", Record::new("seen"))]);
        assert!(!phrase_unseen(&dirs));
    }

    // A generated passphrase's seal is its only copy: `seal --remove` keeps it until the person
    // has seen it (`clio vault recovery`). A passphrase the person chose is theirs to unseal.
    #[test]
    fn removing_the_seal_of_a_generated_phrase_waits_for_the_recovery() {
        use super::super::setup::questions::{Record, note};
        let d = tempfile::tempdir().unwrap();
        let dirs = dirs_in(d.path());
        std::fs::create_dir_all(&dirs.data).unwrap();
        let remove = || seal_cmd(&dirs, &["--remove".to_owned()]);
        std::fs::write(dirs.vault_sealed(), b"sealed").unwrap();
        note(&dirs, vec![("vault.phrase", Record::new("generated"))]);
        let e = remove().unwrap_err();
        assert!(e.contains("clio vault recovery"), "{e}");
        assert!(dirs.vault_sealed().exists());
        assert!(only_copy(&dirs).is_some());
        // Seen: it is the person's now.
        note(&dirs, vec![("vault.recovery", Record::new("seen"))]);
        assert!(only_copy(&dirs).is_none());
        // Never generated: as before.
        let other = dirs_in(&d.path().join("other"));
        std::fs::create_dir_all(&other.data).unwrap();
        assert!(only_copy(&other).is_none());
    }

    // `answers.json` is what says a seal is the only copy: when it exists but cannot be read,
    // `seal --remove` refuses instead of guessing that nothing was generated.
    #[test]
    fn removing_the_seal_refuses_when_the_answers_cannot_be_read() {
        let d = tempfile::tempdir().unwrap();
        let dirs = dirs_in(d.path());
        std::fs::create_dir_all(&dirs.data).unwrap();
        std::fs::write(dirs.vault_sealed(), b"sealed").unwrap();
        std::fs::write(dirs.data.join("answers.json"), b"{ not json").unwrap();
        let e = seal_cmd(&dirs, &["--remove".to_owned()]).unwrap_err();
        assert!(e.contains("answers.json"), "{e}");
        assert!(dirs.vault_sealed().exists());
        // Not just a file that does not parse: one that cannot be read at all.
        std::fs::remove_file(dirs.data.join("answers.json")).unwrap();
        assert!(only_copy(&dirs).is_none());
        std::fs::create_dir(dirs.data.join("answers.json")).unwrap();
        assert!(only_copy(&dirs).is_some());
    }

    #[test]
    fn the_variable_wins_over_the_vault() {
        let d = tempfile::tempdir().unwrap();
        let c = by_name("claude").unwrap();
        // No vault is running here: the answer can only come from the variable.
        let k = key_from(Some("  var-value \n".into()), &dirs_in(d.path()), c).unwrap();
        assert_eq!(k.expose(), "var-value");
        // An empty variable is as good as none.
        assert!(key_from(Some("  ".into()), &dirs_in(d.path()), c).is_err());
    }

    #[test]
    fn no_vault_says_how_to_start_it() {
        let d = tempfile::tempdir().unwrap();
        for dirs in [
            dirs_in(d.path()),
            Dirs {
                runtime: None,
                ..dirs_in(d.path())
            },
        ] {
            let e = key_from(None, &dirs, by_name("opencode").unwrap()).unwrap_err();
            assert!(e.contains("clio vault start"), "{e}");
            assert!(e.contains("clio connect opencode"), "{e}");
            assert!(!e.contains("sk-"), "{e}");
        }
    }

    fn exe_dir_with(vault: bool) -> (tempfile::TempDir, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let exe = d.path().join("clio");
        std::fs::write(&exe, "").unwrap();
        if vault {
            std::fs::write(d.path().join("clio-vault"), "").unwrap();
        }
        (d, exe)
    }

    // The vault binary receives the master passphrase on its input: it is found next to `clio`,
    // or by an absolute path the person gave, and never by searching the PATH.
    #[test]
    fn the_vault_binary_is_next_to_clio_and_never_searched_in_the_path() {
        let (d, exe) = exe_dir_with(true);
        assert_eq!(
            vault_bin_from(None, Some(exe)).unwrap(),
            d.path().join("clio-vault")
        );
        let (_d, exe) = exe_dir_with(false);
        let err = vault_bin_from(None, Some(exe)).unwrap_err();
        assert!(err.contains("PATH") && err.contains("next to"), "{err}");
        assert!(vault_bin_from(None, None).is_err());
    }

    #[test]
    fn clio_vault_bin_must_be_an_absolute_path_to_a_file() {
        let (d, exe) = exe_dir_with(true);
        let real = d.path().join("clio-vault");
        let given = |p: &Path| Some(OsString::from(p));
        assert_eq!(
            vault_bin_from(given(&real), Some(exe.clone())).unwrap(),
            real
        );
        for bad in [
            Path::new("clio-vault"),
            Path::new("./x/clio-vault"),
            &d.path().join("nothing"),
        ] {
            let err = vault_bin_from(given(bad), Some(exe.clone())).unwrap_err();
            assert!(err.contains("CLIO_VAULT_BIN"), "{bad:?}: {err}");
        }
    }

    // A start's fixed errors reach the person in Spanish with `ui.language = es`; what it
    // does not know, and every error in English, comes as it is.
    #[test]
    fn a_start_error_is_said_in_the_persons_language() {
        let stale = format!("{}: {STALE_SEAL}", vault_seal::UNSEAL_FAILED);
        assert_eq!(start_said(WRONG_PASSPHRASE.into()), WRONG_PASSPHRASE);
        crate::cli::words::here(Some(crate::cli::setup::text::Lang::Es));
        let said =
            [WRONG_PASSPHRASE, NO_VAULT_SEALED, &stale, "boom"].map(|e| start_said(e.into()));
        crate::cli::words::here(None);
        assert_eq!(
            said,
            [
                "no se pudo desbloquear el baúl (¿contraseña equivocada?): clio vault start",
                "hay una contraseña sellada pero ningún baúl que abrir: clio vault seal --remove",
                "la contraseña sellada no abre en esta máquina: el baúl ya no abre con ella (¿cambió su contraseña?): clio vault seal",
                "boom",
            ]
        );
    }
}
