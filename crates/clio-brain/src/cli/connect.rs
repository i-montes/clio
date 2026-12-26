//! `clio connect opencode|claude|anthropic-api [--model M] [--new-key]`: makes a connector the
//! active one; `clio connect claude --own`, with the person's own Claude Code (S-97). The key goes into the vault (`model:<domain>`) and `config.json` says which
//! connector and model are used. Nothing is changed until every check that can fail has passed,
//! and no message carries the key.

use std::io::{BufRead, Write};
use std::path::Path;
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use clio_brain::agent::{CommandModel, Model, Msg};
use clio_brain::connector::{Connector, by_name};
use clio_brain::pi::launch::Secret;
use clio_vault::SecretValue;
use serde_json::Value;

use super::home::{Config, Dirs, lacks_bridge, names_builtin_adapter};
use super::painted::Painted;
use super::words::pick;
use super::{Args, Res, io_err, usage, vault, write_private};
use crate::tr;

fn claude_warning() -> &'static str {
    pick(
        "Clio usa tu suscripción a través de Claude Code (oficial). Pega un token de `claude setup-token`, o pulsa Enter para iniciar sesión ahora.",
        "Clio uses your subscription through Claude Code (official). Paste a token from `claude setup-token`, or press Enter to sign in now.",
    )
}

fn claude_before() -> &'static str {
    pick(
        "Inicia sesión en el navegador: el token lo tomo yo, no hay que copiarlo.\nPara salir sin iniciar sesión: Ctrl-C y luego Enter.",
        "Sign in in the browser: I take the token myself, there is nothing to copy.\nTo leave without signing in: Ctrl-C, then Enter.",
    )
}

fn claude_ask() -> &'static str {
    pick(
        "Pega el token y pulsa Enter (una línea vacía sale sin conectar).",
        "Paste the token and press Enter (an empty line leaves without connecting).",
    )
}

pub fn run(dirs: &Dirs, args: Vec<String>) -> Res<i32> {
    let mut args = Args::new(args);
    let new_key = args.flag("--new-key");
    let own = args.flag("--own");
    let model_arg = args.value("--model")?;
    let rest = args.rest()?;
    let [name] = rest.as_slice() else {
        return Err(pick(
            "uso: clio connect opencode|claude|anthropic-api [--model M] [--new-key] · clio connect claude --own",
            "usage: clio connect opencode|claude|anthropic-api [--model M] [--new-key] · clio connect claude --own",
        )
        .into());
    };
    let c = by_name(name).ok_or_else(|| {
        tr!(
            "conector desconocido {name:?}: usa clio connect opencode|claude|anthropic-api",
            "unknown connector {name:?}: use clio connect opencode|claude|anthropic-api"
        )
    })?;
    if own && c.name == "claude" {
        vault::unlocked(dirs)?;
        println!(
            "{}",
            match use_own(dirs, true)? {
                None => tr!(
                    "conectado: Clio usa tu Claude Code",
                    "connected: Clio uses your Claude Code"
                ),
                Some(e) => not_answered(c, &e),
            }
        );
        return Ok(0);
    }
    let model = model_arg.unwrap_or_else(|| c.default_model.to_owned());

    vault::unlocked(dirs)?;
    // Read now, so a broken config stops us before the vault changes; its provider is what we
    // are about to replace, so it may be anything.
    let cfg = Config::load_with_provider(dirs, c.provider)?;
    // Without the bridge the subscription cannot be used at all: nothing is stored.
    if lacks_bridge(dirs, c) {
        return Err(pick(
            "falta el puente de Claude (pi-claude-agent-sdk): clio pi install",
            "the Claude bridge (pi-claude-agent-sdk) is missing: clio pi install",
        )
        .into());
    }

    // Whether the model answered with a new key (`None`: the one there is, tried at the end).
    let mut tried = None;
    if new_key || !vault::has_model_key(dirs, c) {
        let (value, old_file) = ask_key(dirs, c)?;
        let value = clio_vault::SecretValue::new(value);
        tried = Some(keep(dirs, cfg.clone(), c, &model, &value)?);
        println!(
            "{}",
            tr!(
                "clave de {} guardada en el baúl (model:{})",
                "key for {} stored in the vault (model:{})",
                c.name,
                c.domain
            )
        );
        if let Some(f) = old_file
            && ask(&tr!("¿Borrar {}?", "Delete {}?", f.display()))?
        {
            std::fs::remove_file(&f).map_err(|e| io_err(&f, &e))?;
            println!("{}", tr!("borrado {}", "deleted {}", f.display()));
        }
    } else if c.name == "opencode" {
        let f = dirs.config.join("opencode-api-key");
        if f.exists() {
            println!(
                "{}",
                tr!(
                    "la clave ya está en el baúl; {} ya no se usa: rm {}",
                    "the key is already in the vault; {} is no longer used: rm {}",
                    f.display(),
                    f.display()
                )
            );
        }
    }

    switch_config(dirs, c, &model)?;
    println!(
        "{}",
        tr!(
            "modelo activo: {} / {model}",
            "active model: {} / {model}",
            c.name
        )
    );
    if !names_builtin_adapter(&cfg.model.command) {
        println!(
            "{}",
            tr!(
                "model.command es un programa tuyo: recibirá el modelo de {} pero no su clave",
                "model.command is a program of yours: it will receive the model of {} but not its key",
                c.name
            )
        );
    }
    if !usage::window_for(dirs, c.provider, &model).1 {
        println!(
            "{}",
            tr!(
                "ventana de contexto desconocida para {model}",
                "unknown context window for {model}"
            )
        );
    }

    // The probe always goes through the connector's own adapter, whatever model.command says.
    let tried = match tried {
        Some(t) => t,
        None => vault::model_key(dirs, c)
            .and_then(|k| probe(dirs, cfg, c, &model, &k))
            .err(),
    };
    match tried {
        None => println!(
            "{}",
            tr!(
                "conectado: {} / {model} respondió",
                "connected: {} / {model} answered",
                c.name
            )
        ),
        Some(e) => println!("{}", not_answered(c, &e)),
    }
    Ok(0)
}

fn not_answered(c: &Connector, e: &str) -> String {
    tr!(
        "guardado, pero {} no respondió: {e}",
        "stored, but {} did not answer: {e}",
        c.name
    )
}

/// Puts `value` in the vault as connector `c`'s key, allowed only to `model:<its domain>`: what
/// `clio connect` and `clio setup` store.
pub fn store_key(dirs: &Dirs, c: &Connector, value: &clio_vault::SecretValue) -> Res<()> {
    vault::put(dirs, c.secret, &format!("model:{}", c.domain), value)
}

/// Claude Code's own sign-in (`setup-token`, the bridge's bundled copy, with Pi's home so
/// `~/.claude` is not touched), and the token it shows, taken from its output; when none is found
/// there, pasted back. `before` says what to do (and how to leave), `ask` asks for the token.
/// `None`: the sign-in could not start, was left (an empty line), or the token is not a
/// subscription token.
pub fn claude_sign_in(dirs: &Dirs, before: &str, ask: &str) -> Option<clio_vault::SecretValue> {
    use std::io::IsTerminal;
    let claude = super::home::claude_code(dirs).ok()?;
    let prefix = by_name("claude")?.key_prefix;
    let mut cmd = setup_token(&claude, std::io::stdin().is_terminal());
    cmd.env("HOME", super::pi::paths(dirs).home_dir());
    let mut line = sign_in_with(cmd, before, prefix, || {
        println!("{ask}");
        vault::read_secret("token").ok()
    })?;
    let mut key = line.trim().to_owned();
    clio_vault::wipe(&mut line);
    if key.starts_with(prefix) {
        Some(clio_vault::SecretValue::new(key))
    } else {
        clio_vault::wipe(&mut key);
        None
    }
}

/// `claude setup-token`. At a terminal it runs under the pseudo-terminal of `script(1)` (its
/// record goes to `/dev/null`): it still talks to the person, and what it shows comes through a
/// pipe Clio reads, where the token is. Either way under `umask 077` (Pi's own launch does the
/// same): what Claude Code creates in Pi's home is born private (S-23).
fn setup_token(claude: &Path, terminal: bool) -> std::process::Command {
    // On the terminal on purpose: Claude Code's own sign-in talks to the person (never the chat).
    #[allow(clippy::disallowed_methods)]
    let cmd = |p: &Path| std::process::Command::new(p);
    let script = Path::new("/usr/bin/script");
    if !terminal || !script.is_file() {
        let mut c = cmd(Path::new("/bin/sh"));
        c.args(["-c", "umask 077; exec \"$0\" \"$@\""]);
        c.arg(claude).arg("setup-token");
        return c;
    }
    let mut c = cmd(script);
    c.args(clio_core::sys::pty_args(claude, "setup-token", false));
    c
}

/// Runs the sign-in `cmd` with a way out Clio owns, whatever the child does with the terminal:
/// Ctrl-C (or Clio being told to stop) ends it. What it shows goes to the screen and is read for
/// a token starting with `prefix`; without one, `paste` asks for it (an empty line leaves). Then
/// the terminal is put back as it was and the screen and its scrollback are cleared (the token
/// was on them). Only a child that could not start asks nothing.
fn sign_in_with(
    mut cmd: std::process::Command,
    before: &str,
    prefix: &str,
    paste: impl FnOnce() -> Option<String>,
) -> Option<String> {
    use rustix::termios::{LocalModes, OptionalActions, tcgetattr, tcsetattr};
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    use std::io::Read;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    let stdin = std::io::stdin();
    let saved = tcgetattr(&stdin).ok();
    println!("{before}");
    let _ = std::io::stdout().flush();
    let got = Arc::new(AtomicUsize::new(0));
    let register = |sigs: &[i32]| -> Vec<_> {
        sigs.iter()
            .filter_map(|&s| signal_hook::flag::register_usize(s, got.clone(), s as usize).ok())
            .collect()
    };
    let unregister = |ids: Vec<signal_hook::SigId>| {
        for id in ids {
            signal_hook::low_level::unregister(id);
        }
    };
    let (int, stop) = (register(&[SIGINT]), register(&[SIGTERM, SIGHUP]));
    let Ok(mut child) = cmd.stdout(std::process::Stdio::piped()).spawn() else {
        unregister(int);
        unregister(stop);
        return None;
    };
    // What it shows: to the screen as it comes, and painted here (in memory only) to find the token.
    let seen = Arc::new(Mutex::new(Painted::default()));
    let reader = child.stdout.take().map(|mut pipe| {
        let seen = seen.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            let mut out = std::io::stdout();
            while let Ok(n) = pipe.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let _ = out.write_all(&buf[..n]);
                let _ = out.flush();
                if let Ok(mut s) = seen.lock() {
                    s.feed(&buf[..n]);
                }
            }
            buf.fill(0);
        })
    });
    let done = AtomicBool::new(false);
    std::thread::scope(|s| {
        // Claude Code's raw mode clears ISIG, and then Ctrl-C makes no signal: set it again.
        s.spawn(|| {
            while !done.load(Ordering::Relaxed) {
                if let Ok(mut t) = tcgetattr(&stdin)
                    && !t.local_modes.contains(LocalModes::ISIG)
                {
                    t.local_modes.insert(LocalModes::ISIG);
                    let _ = tcsetattr(&stdin, OptionalActions::Now, &t);
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
        });
        end_on_signal(&mut child, &got);
        done.store(true, Ordering::Relaxed);
    });
    // The rest of what it said; a program it started that still holds the pipe is not waited for.
    if let Some(r) = reader {
        let until = std::time::Instant::now() + std::time::Duration::from_secs(1);
        while !r.is_finished() && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
    if let Some(t) = &saved {
        let _ = tcsetattr(&stdin, OptionalActions::Now, t);
    }
    // What a killed full-screen program leaves on: cursor hidden, bracketed paste, kitty keyboard
    // flags, modifyOtherKeys, the mouse.
    print!("\x1b[?25h\x1b[?2004l\x1b[<u\x1b[>4;0m\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l");
    let _ = std::io::stdout().flush();
    unregister(stop);
    let found = seen.lock().ok().and_then(|mut s| {
        let t = token_in(&s, prefix);
        *s = Painted::default();
        t
    });
    let sig = got.swap(0, Ordering::Relaxed);
    if sig == SIGTERM as usize || sig == SIGHUP as usize {
        unregister(int);
        let _ = signal_hook::low_level::emulate_default_handler(sig as i32);
        return None;
    }
    // Ctrl-C is still caught while asking: Enter on an empty line is the way to leave. Without a
    // token the screen stays as it is until then: it may still be there, to copy.
    let line = found.or_else(paste);
    unregister(int);
    // The screen, then its scrollback: the token was on them.
    print!("\x1b[H\x1b[2J\x1b[3J");
    let _ = std::io::stdout().flush();
    line.filter(|l| !l.trim().is_empty())
}

/// How long the page's sign-in waits: for the code the person brings from their browser, and for
/// Claude Code's answer to it.
const PAGE_WAITS: (Duration, Duration) = (Duration::from_secs(600), Duration::from_secs(60));

/// `claude setup-token` for the page (S-88): the address to sign in at goes to `show`, the code the
/// person was given there comes through `code` (`None`: they gave it up) and goes to Claude Code's
/// own prompt, and the token is what it shows then. An error is its kind, for the page's words, and
/// Clio's own; never the code, the token or anything Claude Code said.
pub(crate) fn claude_from_page(
    dirs: &Dirs,
    show: &mut dyn FnMut(&str),
    code: &Receiver<Option<SecretValue>>,
) -> Result<SecretValue, (String, String)> {
    let claude = super::home::claude_code(dirs).map_err(|e| ("missing".to_owned(), e))?;
    let prefix = by_name("claude").map_or("", |c| c.key_prefix);
    // Claude Code's own sign-in, with no terminal: what it says comes through a pipe.
    #[allow(clippy::disallowed_methods)]
    let mut cmd = std::process::Command::new("/usr/bin/script");
    cmd.args(clio_core::sys::pty_args(&claude, "setup-token", true))
        .env("HOME", super::pi::paths(dirs).home_dir())
        // The person's browser is where the page is: none opens on this machine.
        .env("BROWSER", "/bin/false");
    page_sign_in(cmd, prefix, show, code, PAGE_WAITS)
}

fn page_sign_in(
    mut cmd: std::process::Command,
    prefix: &str,
    show: &mut dyn FnMut(&str),
    code: &Receiver<Option<SecretValue>>,
    (bring, answer): (Duration, Duration),
) -> Result<SecretValue, (String, String)> {
    use std::io::Read;
    use std::process::Stdio;
    use std::sync::{Arc, Mutex, PoisonError};
    let failed = |kind: &str, es: &'static str, en: &'static str| {
        Err((kind.to_owned(), pick(es, en).to_owned()))
    };
    let gone = || {
        failed(
            "refused",
            "Claude Code terminó sin dar acceso: empieza otra vez",
            "Claude Code ended without giving access: start again",
        )
    };
    let child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let Ok(mut child) = child else {
        return gone();
    };
    let seen = Arc::new(Mutex::new(Painted::default()));
    let reader = child.stdout.take().map(|mut pipe| {
        let seen = Arc::clone(&seen);
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n @ 1..) = pipe.read(&mut buf) {
                seen.lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .feed(&buf[..n]);
            }
            buf.fill(0);
        })
    });
    let mut keys = child.stdin.take();
    let mut until = Instant::now() + bring;
    let (mut shown, mut sent, mut brought) = (false, false, None);
    let got = loop {
        // Asked before what it said is read, so its last words are read whole.
        let over = !matches!(child.try_wait(), Ok(None));
        if over {
            let end = Instant::now() + Duration::from_secs(1);
            while reader.as_ref().is_some_and(|r| !r.is_finished()) && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        {
            let s = seen.lock().unwrap_or_else(PoisonError::into_inner);
            // Whole only once Claude Code ended (it does, having shown it) or had its time.
            if sent
                && (over || Instant::now() >= until)
                && let Some(t) = token_in(&s, prefix)
            {
                break Ok(SecretValue::new(t));
            }
            if !shown && let Some(url) = address_in(&s) {
                show(&url);
                shown = true;
            }
            if sent && s.rows().iter().any(|r| r.contains("OAuth error")) {
                break failed(
                    "refused",
                    "Claude no aceptó ese código: empieza otra vez y cópialo completo",
                    "Claude did not take that code: start again and copy it whole",
                );
            }
            // Left at any moment, before its address or after its code too.
            match code.try_recv() {
                Ok(None) => {
                    break failed(
                        "left",
                        "dejaste el inicio de sesión",
                        "you left the sign-in",
                    );
                }
                Ok(c) => brought = c,
                Err(_) => {}
            }
            if shown
                && !sent
                && let Some(c) = brought.take()
            {
                sent = true;
                until = Instant::now() + answer;
                if let Some(k) = keys.as_mut() {
                    // One line, whatever was pasted; its Enter apart, or it is taken as pasted text.
                    let typed: String = c.expose().split_whitespace().collect();
                    let typed = SecretValue::new(typed);
                    let _ = k
                        .write_all(typed.expose().as_bytes())
                        .and_then(|()| k.flush());
                    drop(s);
                    std::thread::sleep(Duration::from_millis(300));
                    let _ = k.write_all(b"\r").and_then(|()| k.flush());
                }
            }
        }
        if over {
            break gone();
        }
        if Instant::now() >= until {
            break failed(
                "timeout",
                "el inicio de sesión tardó demasiado: empieza otra vez",
                "the sign-in took too long: start it again",
            );
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    // `script` ends with its terminal, and Claude Code with it.
    let _ = child.kill();
    let _ = child.wait();
    *seen.lock().unwrap_or_else(PoisonError::into_inner) = Painted::default();
    got
}

/// The address `claude setup-token` says to sign in at, whole: the cursor left its row.
fn address_in(seen: &Painted) -> Option<String> {
    seen.rows().iter().take(seen.row()).find_map(|r| {
        let url = r[r.find("https://")?..].split_whitespace().next()?;
        url.contains("/oauth/authorize?").then(|| url.to_owned())
    })
}

/// The first token starting with `prefix` on the screen, one wrapped at the terminal's width
/// joined again (each following row made only of token characters continues it).
fn token_in(seen: &Painted, prefix: &str) -> Option<String> {
    let tok = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    let mut rows = seen.rows();
    let mut found = None;
    let mut lines = rows.iter();
    while let Some(l) = lines.next() {
        let Some(at) = l.find(prefix) else {
            continue;
        };
        let rest = &l[at..];
        let mut t: String = rest.chars().take_while(|c| tok(*c)).collect();
        if t.len() == rest.len() {
            for n in lines.by_ref().map(|n| n.trim()) {
                if n.is_empty() || !n.chars().all(tok) {
                    break;
                }
                t.push_str(n);
            }
        }
        found = (t.len() > prefix.len()).then_some(t);
        break;
    }
    rows.iter_mut().for_each(clio_vault::wipe);
    found
}

/// Waits for `child`; once a signal is noted in `got`, ends it: SIGTERM, then SIGKILL after 2 s.
fn end_on_signal(child: &mut std::process::Child, got: &std::sync::atomic::AtomicUsize) {
    use std::time::{Duration, Instant};
    let tick = Duration::from_millis(50);
    while got.load(std::sync::atomic::Ordering::Relaxed) == 0 {
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        std::thread::sleep(tick);
    }
    let _ = rustix::process::kill_process(
        rustix::process::Pid::from_child(child),
        rustix::process::Signal::TERM,
    );
    let until = Instant::now() + Duration::from_secs(2);
    while Instant::now() < until {
        if !matches!(child.try_wait(), Ok(None)) {
            return;
        }
        std::thread::sleep(tick);
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// The key to store, and the old key file to offer deleting when it was the source.
fn ask_key(dirs: &Dirs, c: &Connector) -> Res<(String, Option<std::path::PathBuf>)> {
    if c.name == "claude" {
        println!("{}", claude_warning());
        let mut v = vault::read_secret("token")?.trim().to_owned();
        // Nothing pasted: the same sign-in the installer offers.
        if v.is_empty()
            && let Some(k) = claude_sign_in(dirs, claude_before(), claude_ask())
        {
            v = k.expose().to_owned();
        }
        if !v.starts_with(c.key_prefix) {
            return Err(tr!(
                "eso no es un token de suscripción (debe empezar por {}): no se guardó nada. Sale de: claude setup-token",
                "that is not a subscription token (it must start with {}): nothing was stored. It comes from: claude setup-token",
                c.key_prefix
            ));
        }
        return Ok((v, None));
    }
    if c.name == "anthropic-api" {
        let v = vault::read_secret(pick("clave de la API de Anthropic", "Anthropic API key"))?
            .trim()
            .to_owned();
        if !v.starts_with(c.key_prefix) {
            return Err(tr!(
                "eso no es una clave de la API de Anthropic (debe empezar por {}): no se guardó nada",
                "that is not an Anthropic API key (it must start with {}): nothing was stored",
                c.key_prefix
            ));
        }
        return Ok((v, None));
    }
    // opencode: the variable or the old file may already hold the key.
    let file = dirs.config.join("opencode-api-key");
    let from_env = std::env::var(c.key_env).ok().map(|v| v.trim().to_owned());
    let from_file = std::fs::read_to_string(&file)
        .ok()
        .map(|v| v.trim().to_owned());
    if let Some(v) = from_env.filter(|v| !v.is_empty())
        && ask(&tr!(
            "¿Tomar la clave de {}?",
            "Take the key from {}?",
            c.key_env
        ))?
    {
        return Ok((v, None));
    }
    if let Some(v) = from_file.filter(|v| !v.is_empty())
        && ask(&tr!(
            "¿Tomar la clave de {}?",
            "Take the key from {}?",
            file.display()
        ))?
    {
        return Ok((v, Some(file)));
    }
    let v = vault::read_secret(pick("clave de opencode", "opencode key"))?
        .trim()
        .to_owned();
    if v.is_empty() {
        return Err(pick(
            "no llegó ninguna clave: no se guardó nada",
            "no key was received: nothing was stored",
        )
        .into());
    }
    Ok((v, None))
}

/// A yes/no question on stdin (tests pipe it): only `y` is yes (`s` is still accepted).
fn ask(question: &str) -> Res<bool> {
    print!("{question} {} ", pick("[s/N]", "[y/N]"));
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut line)
        .map_err(|e| e.to_string())?;
    Ok(matches!(
        line.trim().to_lowercase().as_str(),
        "y" | "yes" | "s" | "si" | "sí"
    ))
}

/// Sets `model.provider` and `model.model` (remembered as that connector's last model).
pub fn switch_config(dirs: &Dirs, c: &Connector, model: &str) -> Res<()> {
    edit_model(dirs, |m| set_model(m, c.provider, model))
}

/// The connector and its model in `model`; the model is also remembered as the one last chosen
/// for that connector (`model.last`), for when the person comes back to it.
pub(crate) fn set_model(m: &mut serde_json::Map<String, Value>, provider: &str, model: &str) {
    m.insert("provider".into(), provider.into());
    m.insert("model".into(), model.into());
    let last = m
        .entry("last")
        .or_insert_with(|| Value::Object(serde_json::Map::new()));
    if !last.is_object() {
        *last = Value::Object(serde_json::Map::new());
    }
    last[provider] = model.into();
}

/// Changes the `model` section of `config.json` with `f` and keeps every other field, atomically
/// and 0600. The values put in must already be checked: what `clio connect` and the chat's
/// commands use to save a choice.
pub(crate) fn edit_model(
    dirs: &Dirs,
    f: impl FnOnce(&mut serde_json::Map<String, Value>),
) -> Res<()> {
    edit_section(dirs, "model", false, f)
}

/// [`edit_model`] for any section of `config.json`; `create`: one that is missing starts empty.
pub(crate) fn edit_section(
    dirs: &Dirs,
    key: &str,
    create: bool,
    f: impl FnOnce(&mut serde_json::Map<String, Value>),
) -> Res<()> {
    let path = dirs.config_file();
    edit_config(dirs, |o| {
        if create {
            o.entry(key)
                .or_insert_with(|| Value::Object(serde_json::Map::new()));
        }
        let m = o
            .get_mut(key)
            .and_then(Value::as_object_mut)
            .ok_or_else(|| format!("{}: \"{key}\" is missing", path.display()))?;
        f(m);
        Ok(())
    })
}

/// [`edit_section`] for the whole of `config.json` at once (the page's settings change several
/// sections, and `mode`, in one write): `f` refusing writes nothing.
pub(crate) fn edit_config(
    dirs: &Dirs,
    f: impl FnOnce(&mut serde_json::Map<String, Value>) -> Res<()>,
) -> Res<()> {
    let path = dirs.config_file();
    let text = std::fs::read_to_string(&path).map_err(|e| io_err(&path, &e))?;
    let mut v: Value =
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    let o = v
        .as_object_mut()
        .ok_or_else(|| format!("{}: not a JSON object", path.display()))?;
    f(o)?;
    let out = serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    write_private(&tmp, out.as_bytes())?;
    std::fs::rename(&tmp, &path).map_err(|e| io_err(&path, &e))
}

/// Whether `e`, a connector's failure, is its service refusing the key: trying again gives the same.
pub(crate) fn refused(e: &str) -> bool {
    ["HTTP 401", "HTTP 403", "API Error: 401", "API Error: 403"]
        .iter()
        .any(|x| e.contains(x))
}

/// `key` tried, then kept in the vault as connector `c`'s, with `model` switched to: why the model
/// did not answer, if it did not (no network, say). One the service refuses is not kept (`Err`).
pub(crate) fn keep(
    dirs: &Dirs,
    cfg: Config,
    c: &Connector,
    model: &str,
    key: &SecretValue,
) -> Res<Option<String>> {
    let own = cfg.claude.session;
    let tried = probe(dirs, cfg, c, model, &Secret::new(key.expose())).err();
    if tried.as_deref().is_some_and(refused) {
        return Err(tr!(
            "el servicio no aceptó la llave: no se guardó nada",
            "the service did not accept the key: nothing was stored"
        ));
    }
    store_key(dirs, c, key)?;
    // This one from now on, not the session of the person's own Claude Code (S-97).
    if own && c.name == "claude" {
        edit_section(dirs, "claude", true, |m| {
            m.insert("session".into(), false.into());
        })?;
    }
    switch_config(dirs, c, model)?;
    Ok(tried)
}

/// The yes to the person's own Claude Code (S-97): its skills, instructions and servers, and with
/// `session` its session too, tried first as `keep` tries a key. Why the model did not answer.
pub(crate) fn use_own(dirs: &Dirs, session: bool) -> Res<Option<String>> {
    let mut tried = None;
    let c = by_name("claude").ok_or("no claude connector")?;
    if session {
        let cfg = Config::load_with_provider(dirs, c.provider)?;
        let model = cfg.model.last.get(c.provider).cloned();
        let model = model.unwrap_or_else(|| c.default_model.to_owned());
        let key = super::own_claude::key(dirs)?;
        tried = probe(dirs, cfg, c, &model, &key).err();
        if let Some(e) = tried.as_ref().filter(|e| refused(e)) {
            return Err(e.clone());
        }
        switch_config(dirs, c, &model)?;
    }
    edit_section(dirs, "claude", true, |m| {
        m.insert("own".into(), true.into());
        if session {
            m.insert("session".into(), true.into());
        }
    })?;
    super::own_claude::share_memory(dirs);
    Ok(tried)
}

/// One short call through the connector's own adapter. A failure is a message, not a refusal.
pub(crate) fn probe(
    dirs: &Dirs,
    mut cfg: Config,
    c: &Connector,
    model: &str,
    key: &Secret,
) -> Res<()> {
    cfg.model.provider = c.provider.into();
    cfg.model.command = Vec::new(); // the connector's adapter, not the person's program
    let cmd = cfg.model_command(dirs)?;
    let (program, args) = cmd.split_first().ok_or("no adapter")?;
    let mut m = CommandModel::new(program, args, model).with_key(Secret::new(key.expose()));
    m.max_tokens = 16;
    m.backoff_ms = Vec::new();
    // Claude Code starts a large binary and signs in before it asks: give it room. On the
    // deadline the adapter is stopped with SIGTERM and stops Claude Code itself.
    m.timeout = std::time::Duration::from_secs(if c.pi_extension.is_some() { 90 } else { 30 });
    let msg = Msg {
        role: "user".into(),
        content: "Reply only: ok".into(),
    };
    m.complete(&[msg])
        .map(|_| ())
        .map_err(|e| e.replace(key.expose(), "***"))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    const P: &str = "sk-ant-oat01-";

    // The token is found in what a terminal gets: colors, cursor moves, links, `\r\n`, and a long
    // token the program wrapped at the terminal's width, joined again; the text after it is not.
    #[test]
    fn the_token_is_read_through_a_terminals_noise() {
        let noisy = "\x1b[?25l\x1b[2J\x1b[H✓ Long-lived authentication token created\r\n\r\n\x1b[1mYour OAuth token:\x1b[22m \x1b]8;;https://x.y\x07link\x1b]8;;\x07\r\n\r\n\x1b[32msk-ant-oat01-AbC_d-1\x1b[39m\r\n\r\nStore this token securely.\r\n";
        let token_in = |out: &[u8], prefix: &str| {
            let mut p = Painted::default();
            p.feed(out);
            super::token_in(&p, prefix)
        };
        assert_eq!(
            token_in(noisy.as_bytes(), P).unwrap(),
            "sk-ant-oat01-AbC_d-1"
        );
        let wrapped = "token:\r\n  sk-ant-oat01-aaaa\x1b[K\x1b(B\r\n  bb-b_b\r\n  cc\r\n\r\nStore this token securely.";
        assert_eq!(
            token_in(wrapped.as_bytes(), P).unwrap(),
            "sk-ant-oat01-aaaabb-b_bcc"
        );
        let then_text = "sk-ant-oat01-aaaa\r\nStore this token securely.\r\n";
        assert_eq!(
            token_in(then_text.as_bytes(), P).unwrap(),
            "sk-ant-oat01-aaaa"
        );
        for none in [
            "nothing here\r\n",
            "sk-ant-oat01-\r\n",
            "sk-ant-api03-xyz\r\n",
            "",
        ] {
            assert_eq!(token_in(none.as_bytes(), P), None, "{none:?}");
        }
    }

    // As Claude Code 2.1 paints it, at three widths: it jumps over the letters its last screen had in
    // the same place (`Paste code` has the `o` of `oat`), and goes down by moving the cursor.
    #[test]
    fn the_token_is_whole_however_claude_code_paints_it() {
        let last =
            "\x1b[2GPaste\x1b[8Gcode\x1b[13Ghere\x1b[30G>\r\r\n\r\x1b[31C\x1b[1A****9zUQ\r\r\n";
        let store = "\r\x1b[1C\x1b[2BStore\x1b[8Gthis\x1b[13Gtoken\x1b[19Gsecurely.";
        for out in [
            format!(
                "{last}\r\x1b[1C\x1b[1Ask-ant-\x1b[10Gat01-aaaabb-b_bcc\x1b[K\r\r\n\r\r\n\x1b[2GStore\x1b[8Gthis"
            ),
            format!("{last}\r\x1b[1A\x1b[K sk-ant-oat01-aaaa\r\x1b[1B bb-b_bcc{store}"),
            format!("{last}\r\x1b[1A\x1b[K sk-ant-oat01-aaaabb-b_bcc{store}"),
        ] {
            let mut p = Painted::default();
            p.feed(out.as_bytes());
            assert_eq!(
                token_in(&p, P).as_deref(),
                Some("sk-ant-oat01-aaaabb-b_bcc"),
                "{out:?}"
            );
        }
    }

    /// A fake Claude Code in `dir` whose `setup-token` says `out` (printf's format), only on a
    /// terminal, as the real one.
    fn fake_claude(dir: &Path, out: &str) -> std::path::PathBuf {
        let p = dir.join("claude");
        std::fs::write(
            &p,
            format!("#!/bin/sh\n[ \"$1\" = setup-token ] && [ -t 1 ] || exit 1\nprintf '{out}'\n"),
        )
        .unwrap();
        crate::cli::set_mode(&p, 0o700).unwrap();
        p
    }

    // At a terminal `setup-token` runs under `script(1)`'s pseudo-terminal (this system's syntax),
    // its output read from a pipe: the token it shows is taken, nothing is asked.
    #[test]
    fn the_token_setup_token_shows_is_taken_with_nothing_to_paste() {
        let t = tempfile::tempdir().unwrap();
        let claude = fake_claude(
            t.path(),
            r"\033[1mYour OAuth token:\033[0m\n\n\033[32msk-ant-oat01-Tok_en\nen-2\033[0m\n\nStore it.\n",
        );
        let mut cmd = setup_token(&claude, true);
        cmd.stdin(std::process::Stdio::null());
        let mut asked = false;
        let got = sign_in_with(cmd, "before", P, || {
            asked = true;
            None
        });
        assert_eq!(got.as_deref(), Some("sk-ant-oat01-Tok_enen-2"));
        assert!(!asked);
    }

    // What Claude Code creates in Pi's home while it signs in is born private (S-23), at a
    // terminal and without one. Relies on the test process's umask being the usual 022 (it is not
    // changed here): under 077 the folder would be 0700 anyway.
    #[test]
    fn what_the_sign_in_creates_is_born_private() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let claude = t.path().join("claude");
        std::fs::write(
            &claude,
            "#!/bin/sh\n[ \"$1\" = setup-token ] && mkdir \"$HOME/.claude\"\n",
        )
        .unwrap();
        crate::cli::set_mode(&claude, 0o700).unwrap();
        for terminal in [true, false] {
            let home = t.path().join(format!("home-{terminal}"));
            std::fs::create_dir(&home).unwrap();
            let mut cmd = setup_token(&claude, terminal);
            cmd.env("HOME", &home).stdin(std::process::Stdio::null());
            sign_in_with(cmd, "before", P, || None);
            let mode = std::fs::metadata(home.join(".claude"))
                .unwrap_or_else(|e| panic!("terminal {terminal}: {e}"))
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o700, "terminal {terminal}");
        }
    }

    // No token in the output (the sign-in was left, or failed): it is asked for, as before.
    #[test]
    fn without_a_token_in_the_output_it_is_asked_for() {
        let t = tempfile::tempdir().unwrap();
        let claude = fake_claude(t.path(), r"Something went wrong\n");
        for terminal in [true, false] {
            let mut cmd = setup_token(&claude, terminal);
            cmd.stdin(std::process::Stdio::null());
            let mut asked = 0;
            let got = sign_in_with(cmd, "before", P, || {
                asked += 1;
                Some("sk-ant-oat01-pasted".into())
            });
            assert_eq!(got.as_deref(), Some("sk-ant-oat01-pasted"));
            assert_eq!(asked, 1);
        }
    }

    /// A fake Claude Code whose `setup-token` shows an address, reads the code at its prompt and
    /// answers `after` (shell), as the real one: only on a terminal, painting while it waits.
    fn fake_prompt(dir: &Path, after: &str) -> std::process::Command {
        let p = dir.join("claude");
        let body = format!(
            "#!/bin/sh\n[ \"$1\" = setup-token ] && [ -t 0 ] && [ -t 1 ] || exit 1\nprintf '\\033[1mBrowser?\\033[0m\\r\\nhttps://claude.com/cai/oauth/authorize?code=true&state={}\\r\\n\\r\\nPaste code here > '\nread -r code\n{after}\n",
            "s".repeat(300)
        );
        std::fs::write(&p, body).unwrap();
        crate::cli::set_mode(&p, 0o700).unwrap();
        let mut c = std::process::Command::new("/usr/bin/script");
        c.args(clio_core::sys::pty_args(&p, "setup-token", true));
        c
    }

    const SOON: (Duration, Duration) = (Duration::from_secs(20), Duration::from_secs(20));

    /// The page's sign-in with `cmd`: the person gives `code` once they saw the address.
    fn from_page(
        cmd: std::process::Command,
        code: Option<&str>,
        waits: (Duration, Duration),
    ) -> (Vec<String>, Result<String, String>) {
        let (tx, rx) = std::sync::mpsc::channel();
        let mut urls = Vec::new();
        let mut show = |u: &str| {
            urls.push(u.to_owned());
            tx.send(code.map(|c| SecretValue::new(c.to_owned())))
                .unwrap();
        };
        let got = page_sign_in(cmd, P, &mut show, &rx, waits);
        let got = got.map(|t| t.expose().to_owned()).map_err(|(kind, said)| {
            assert!(!said.contains("co-de#x"), "{said}");
            kind
        });
        (urls, got)
    }

    // S-88: the page's sign-in with a Claude account: the address whole, though it is longer than a
    // terminal's line, and once; the code to Claude Code's prompt, whatever spaces were pasted
    // around it; the token it shows, whole.
    #[test]
    fn the_page_signs_in_to_claude_with_an_address_and_a_code() {
        let t = tempfile::tempdir().unwrap();
        let cmd = fake_prompt(
            t.path(),
            "[ \"$code\" = 'co-de#x' ] || exit 1\nprintf 'token:\\r\\nsk-ant-oat01-Tok_'\nsleep 0.5\nprintf 'en-2\\r\\nStore it\\r\\n'",
        );
        let (urls, got) = from_page(cmd, Some(" co-de#x\n"), SOON);
        let want = format!(
            "https://claude.com/cai/oauth/authorize?code=true&state={}",
            "s".repeat(300)
        );
        assert_eq!(urls, [want]);
        assert_eq!(got.as_deref(), Ok("sk-ant-oat01-Tok_en-2"));
    }

    // S-88: every way it can go wrong ends it, with the reason's kind: a code Claude refuses (it
    // stays at its prompt), one it never answers, a sign-in left, and a Claude Code that ends.
    #[test]
    fn a_page_sign_in_that_fails_says_why() {
        let t = tempfile::tempdir().unwrap();
        let end = |after: &str, code: Option<&str>, waits| {
            from_page(fake_prompt(t.path(), after), code, waits)
                .1
                .unwrap_err()
        };
        let stays = "printf 'OAuth error: Invalid code\\r\\n'; sleep 30";
        assert_eq!(end(stays, Some("co-de#x"), SOON), "refused");
        assert_eq!(end("exit 0", Some("co-de#x"), SOON), "refused");
        assert_eq!(end("sleep 30", None, SOON), "left");
        // Left before its address came, and with its code already at Claude Code's prompt.
        let began = Instant::now();
        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(None).unwrap();
        let mut mute = std::process::Command::new("sleep");
        mute.arg("30");
        let got = page_sign_in(mute, P, &mut |_| panic!("no address"), &rx, SOON);
        assert_eq!(got.unwrap_err().0, "left");
        let mut show = |_: &str| {
            let tx = tx.clone();
            tx.send(Some(SecretValue::new("co-de#x".into()))).unwrap();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(1));
                tx.send(None).unwrap();
            });
        };
        let got = page_sign_in(fake_prompt(t.path(), "sleep 30"), P, &mut show, &rx, SOON);
        assert_eq!(got.unwrap_err().0, "left");
        assert!(began.elapsed() < Duration::from_secs(15));
        let quick = (Duration::from_secs(20), Duration::from_secs(1));
        assert_eq!(end("sleep 30", Some("co-de#x"), quick), "timeout");
    }
}
