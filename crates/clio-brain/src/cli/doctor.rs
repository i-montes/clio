//! `clio doctor`: Clio's own checks, then the host script of `infra/local/check-host.sh` (run in
//! its embedded mode, which leaves out the checks Clio did itself: each appears once).
//! `collect` gathers the checks as data; the plain command and the TUI both show them.

use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};

use clio_brain::connector::{Connector, by_provider};
use clio_vault::proto::Request;
use clio_vault::{Scrubber, VaultClient};
use serde_json::json;

use super::home::{Config, Dirs, Mode, builtin_adapter_path, lacks_bridge, names_builtin_adapter};
use super::mode;
use super::tui::app::plural;
use super::tui::sanitize;
use super::ui::{Level, Style};
use super::vault::PERSON_SOCK;
use super::words::pick;
use crate::tr;

#[derive(Debug, Clone)]
pub struct Check {
    pub level: Level,
    pub msg: String,
    /// What to do about a WARN or a FAIL.
    pub hint: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Report {
    pub checks: Vec<Check>,
    /// The host script that ran, if it was found.
    pub host_script: Option<String>,
    /// The jail: whether `run_tests` can be offered, why not, and every self-test check.
    pub jail: Option<serde_json::Value>,
}

impl Report {
    pub fn count(&self, l: Level) -> usize {
        self.checks.iter().filter(|c| c.level == l).count()
    }

    pub fn ok(&self) -> bool {
        self.count(Level::Fail) == 0
    }

    fn say(&mut self, level: Level, msg: String, hint: Option<String>) {
        self.checks.push(Check { level, msg, hint });
    }
}

/// The folder a jailed program writes, under Clio's `data`: a service's state
/// (`services/state/<name>`) or an MCP server's data, its `HOME` (`mcp/data/<name>`), live or
/// kept with a removed one (`skills::remove_in`). What the program wrote, not Clio: its own mode
/// is checked, what is inside is the program's (Chromium makes its caches 755). Only at those
/// places from the data root: the same names deeper (a skill's files, a project copy) are Clio's.
const JAILED_DATA: &[&[&str]] = &[
    &["mcp", "data", "*"],
    &["mcp", "removed", "*", "data"],
    &["services", "state", "*"],
    &["services", "removed", "*", "state"],
];

/// Folders that hold the person's own files or what others wrote, not what Clio or the model
/// wrote: the copy of a project, the agent's scratch and the originals `apply` saved (in a run
/// and in a deleted conversation's run), the private Node the installer unpacked (nodejs.org's
/// files, checked against the SHA-256 the binary pins), and what npm installed for Pi, an MCP
/// server (live or removed) or Clio's bridge to remote ones (each package checked against its
/// lockfile's integrity when installed; a server's tree, and the bridge's, is hashed again before
/// each start). From the data folder's root
/// only: the same names in a skill or anywhere else are read. `*` is any name, `#` a version
/// folder or an install's staging one (Pi's own `agent`, `sessions` and `home` are not).
const NOT_CLIO_OUTPUT: &[&[&str]] = &[
    &["node"],
    &["runs", "*", "sandbox"],
    &["runs", "*", "scratch"],
    &["runs", "*", "backup"],
    &["trash", "sessions", "*", "run", "sandbox"],
    &["trash", "sessions", "*", "run", "scratch"],
    &["trash", "sessions", "*", "run", "backup"],
    &["pi", "#", "node_modules"],
    &["mcp", "servers", "*", "#", "node_modules"],
    &["mcp", "removed", "*", "servers", "#", "node_modules"],
    &["mcp", "bridge", "*", "node_modules"],
];

/// Trees that others wrote and that are checked another way: Chromium (`browsers`: the archive
/// whose SHA-256 the catalog pins, unpacked once, made private, shown read-only to the server
/// that reads it) and npm's store of the registry's files (`content-v2`: each file named by its
/// own SHA-512, which npm checks on every read). npm's index and logs beside it are still read.
const NOT_READ: &[&[&str]] = &[
    &["browsers"],
    &["mcp", "npm-cache", "_cacache", "content-v2"],
];

/// `p`'s names from the data root, if it is under it.
fn names<'a>(data: &Path, p: &'a Path) -> Option<Vec<&'a str>> {
    let rel = p.strip_prefix(data).ok()?;
    Some(rel.iter().map(|s| s.to_str().unwrap_or("")).collect())
}

/// Whether the names `c` are those of `pat`, all of it (`whole`) or only its start.
fn fits(pat: &[&str], c: &[&str], whole: bool) -> bool {
    let one = |p: &str, n: &str| match p {
        "*" => true,
        "#" => n.starts_with(|ch: char| ch.is_ascii_digit() || ch == '.'),
        _ => p == n,
    };
    (if whole {
        c.len() == pat.len()
    } else {
        c.len() < pat.len()
    }) && pat.iter().zip(c).all(|(p, n)| one(p, n))
}

fn jailed_data(data: &Path, p: &Path) -> bool {
    names(data, p).is_some_and(|c| JAILED_DATA.iter().any(|pat| fits(pat, &c, true)))
}

/// A folder of `data` whose files are not read for key shapes (S-18), by the doctor nor by the
/// vault; their modes are still checked (S-23).
fn unread(data: &Path, p: &Path) -> bool {
    names(data, p).is_some_and(|c| {
        [JAILED_DATA, NOT_CLIO_OUTPUT, NOT_READ]
            .iter()
            .any(|l| l.iter().any(|pat| fits(pat, &c, true)))
    })
}

/// Holds an [`unread`] folder somewhere below.
fn holds_unread(data: &Path, p: &Path) -> bool {
    names(data, p).is_some_and(|c| {
        [JAILED_DATA, NOT_CLIO_OUTPUT, NOT_READ]
            .iter()
            .any(|l| l.iter().any(|pat| fits(pat, &c, false)))
    })
}

/// Every file and folder under `dir`: folders must be 0700, files and sockets without access for
/// group and others. A jailed program's own folder under `data` is checked, not walked.
fn check_tree(o: &mut Report, data: &Path, dir: &Path, depth: usize) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.filter_map(Result::ok) {
        let p = e.path();
        let Ok(m) = std::fs::symlink_metadata(&p) else {
            continue;
        };
        let md = m.mode() & 0o777;
        if m.is_symlink() {
            continue; // a link's own mode is meaningless; the key file is checked on its own
        }
        if m.is_dir() {
            if md & 0o077 != 0 {
                o.say(
                    Level::Fail,
                    tr!(
                        "{} tiene modo {md:o}, debe ser 700 (S-23)",
                        "{} has mode {md:o}, it must be 700 (S-23)",
                        p.display()
                    ),
                    Some(format!("chmod 700 {}", p.display())),
                );
            }
            if depth < 8 && !jailed_data(data, &p) {
                check_tree(o, data, &p, depth + 1);
            }
        } else if md & 0o077 != 0 {
            o.say(
                Level::Fail,
                tr!(
                    "{} tiene modo {md:o}, debe ser 600 (S-23)",
                    "{} has mode {md:o}, it must be 600 (S-23)",
                    p.display()
                ),
                Some(format!("chmod 600 {}", p.display())),
            );
        }
    }
}

/// Clio processes listening on a TCP address that is not loopback or tailscale (100.x);
/// `None`: this system cannot tell.
fn public_listeners() -> Option<Vec<String>> {
    let found = clio_core::sys::tcp_listeners("clio")?;
    Some(
        found
            .into_iter()
            .filter(|l| !private_listen(l.addr.ip()))
            .map(|l| {
                tr!(
                    "{} (pid {}) en {}",
                    "{} (pid {}) on {}",
                    l.name,
                    l.pid,
                    l.addr
                )
            })
            .collect(),
    )
}

/// Loopback, or tailscale's 100.x: where a Clio process may listen (S-38).
fn private_listen(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => v4.is_loopback() || v4.octets()[0] == 100,
        std::net::IpAddr::V6(v6) => {
            v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
        }
    }
}

/// A file bigger than this is not read.
const AUDIT_MAX_BYTES: u64 = 32 << 20;

fn audit_walk(
    data: &Path,
    dir: &Path,
    depth: usize,
    f: &Scrubber,
    out: &mut (usize, Vec<PathBuf>, usize),
) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.filter_map(Result::ok) {
        let p = e.path();
        let Ok(t) = e.file_type() else { continue };
        if t.is_dir() {
            if depth < 8 && !unread(data, &p) {
                audit_walk(data, &p, depth + 1, f, out);
            }
        } else if t.is_file() {
            if e.metadata().map_or(0, |m| m.len()) > AUDIT_MAX_BYTES {
                out.2 += 1;
                continue;
            }
            let Ok(bytes) = std::fs::read(&p) else {
                out.2 += 1;
                continue;
            };
            out.0 += 1;
            if !f.find(&String::from_utf8_lossy(&bytes)).is_empty() {
                out.1.push(p);
            }
        }
    }
}

/// S-18: nothing shaped like a key may sit in what Clio wrote (run logs, transcripts, Pi's
/// sessions, the memory). Looks for the key shapes the output filter knows; the paths are shown,
/// never the values. The vault's own values are checked by `vault_audit`, which needs its server.
fn data_audit(o: &mut Report, data: &Path) {
    let mut found = (0, Vec::new(), 0);
    audit_walk(data, data, 0, &Scrubber::default(), &mut found);
    let (read, mut hits, unread) = found;
    hits.sort();
    if hits.is_empty() {
        o.say(
            Level::Pass,
            tr!(
                "nada con forma de clave en lo que Clio escribió ({read} archivos revisados, S-18)",
                "nothing shaped like a key in what Clio wrote ({read} files checked, S-18)"
            ),
            None,
        );
    } else {
        let list: Vec<String> = hits
            .iter()
            .take(8)
            .map(|p| sanitize::line(&p.strip_prefix(data).unwrap_or(p).display().to_string()))
            .collect();
        let more = hits.len().saturating_sub(list.len());
        o.say(
            Level::Fail,
            tr!(
                "{} archivo(s) de Clio tienen algo con forma de clave (S-18): {}{}",
                "{} file(s) of Clio hold something shaped like a key (S-18): {}{}",
                hits.len(),
                list.join(", "),
                and_more(more)
            ),
            Some(
                pick(
                    "Dentro de ~/.local/share/clio. Si es el registro de efectos de una ejecución de una versión anterior, borra ese archivo; si no, borra la ejecución (`clio runs`).",
                    "Inside ~/.local/share/clio. If it is the effects log of a run from an earlier version, delete that file; if not, delete the run (`clio runs`).",
                )
                .into(),
            ),
        );
    }
    if unread > 0 {
        o.say(
            Level::Warn,
            tr!(
                "{unread} archivo(s) de Clio no se pudieron revisar (muy grandes o sin permiso)",
                "{unread} file(s) of Clio could not be checked (too big or no permission)"
            ),
            None,
        );
    }
}

/// ` and N more` after a list cut at eight.
fn and_more(more: usize) -> String {
    if more > 0 {
        tr!(" y {more} más", " and {more} more")
    } else {
        String::new()
    }
}

/// What the jail needs, per system.
fn jail_needs() -> &'static str {
    if cfg!(target_os = "macos") {
        pick(
            "En macOS la jaula es el sandbox-exec del sistema: necesita las herramientas de línea de comandos de Apple (xcode-select --install), y no puede arrancar si Clio misma corre dentro de otro sandbox; mira docs/usage.md.",
            "On macOS the jail is the system's sandbox-exec: it needs Apple's command line tools (xcode-select --install), and it cannot start when Clio itself runs inside another sandbox; see docs/usage.md.",
        )
    } else {
        pick(
            "Necesita Linux, bubblewrap (bwrap), prlimit (util-linux), python3 y user namespaces sin privilegios; mira docs/usage.md.",
            "It needs Linux, bubblewrap (bwrap), prlimit (util-linux), python3 and unprivileged user namespaces; see docs/usage.md.",
        )
    }
}

/// The jail's self-test, one line per check. A FAIL here closes `run_tests`.
fn jail_lines(o: &mut Report) {
    use super::jail::{Status, describe};
    let st = super::jail::check_fresh();
    let (launcher, test) = match &st {
        // On macOS there is nothing to install but Apple's tools: a jail that does not start
        // there is something wrong, not a choice.
        Status::Unavailable(why) => {
            o.say(
                if cfg!(target_os = "macos") {
                    Level::Fail
                } else {
                    Level::Warn
                },
                tr!(
                    "jaula: run_tests está apagado, {why}",
                    "jail: run_tests is off, {why}"
                ),
                Some(jail_needs().into()),
            );
            o.jail = Some(json!({"available": false, "reason": why, "checks": []}));
            return;
        }
        Status::Ready { launcher, test } | Status::Failed { launcher, test } => (launcher, test),
    };
    let how = if cfg!(target_os = "linux") {
        pick(
            " con namespaces sin privilegios",
            " with unprivileged namespaces",
        )
    } else {
        ""
    };
    o.say(
        Level::Pass,
        tr!(
            "jaula: {launcher} arranca{how}",
            "jail: {launcher} starts{how}"
        ),
        None,
    );
    for c in &test.checks {
        if c.passed {
            o.say(Level::Pass, tr!("jaula: {}", "jail: {}", describe(c)), None);
        } else {
            o.say(
                Level::Fail,
                tr!(
                    "jaula: FALLÓ, {} ({})",
                    "jail: FAILED, {} ({})",
                    describe(c),
                    c.detail
                ),
                Some(
                    pick(
                        "run_tests sigue apagado hasta que esto pase; no uses la jaula.",
                        "run_tests stays off until this passes; do not use the jail.",
                    )
                    .into(),
                ),
            );
        }
    }
    o.say(
        if st.ready() { Level::Pass } else { Level::Fail },
        if st.ready() {
            pick(
                "jaula: autoprueba completa, run_tests está disponible para el agente",
                "jail: self-test complete, run_tests is available to the agent",
            )
            .into()
        } else {
            pick(
                "jaula: la autoprueba falló, run_tests NO se le ofrece al agente",
                "jail: the self-test failed, run_tests is NOT offered to the agent",
            )
            .into()
        },
        None,
    );
    let checks: Vec<_> = test
        .checks
        .iter()
        .map(|c| json!({"name": c.name, "passed": c.passed, "detail": c.detail}))
        .collect();
    o.jail = Some(json!({"available": st.ready(), "launcher": launcher, "checks": checks}));
}

/// The Claude bridge, for a connector that runs through it: the chat and the single calls both
/// need it.
fn bridge_report(o: &mut Report, dirs: &Dirs, c: &Connector) {
    let name = c.name;
    if c.pi_extension.is_some() {
        if lacks_bridge(dirs, c) {
            o.say(
                Level::Warn,
                tr!(
                    "conector {name}: falta el puente de Claude o su Claude Code: clio pi install",
                    "connector {name}: the Claude bridge or its Claude Code is missing: clio pi install"
                ),
                Some(pick(
                    "El chat y las llamadas sueltas pasan por Claude Code, que trae el puente (pi-claude-agent-sdk).",
                    "The chat and the single calls go through Claude Code, which brings the bridge (pi-claude-agent-sdk).",
                ).into()),
            );
        } else {
            o.say(
                Level::Pass,
                tr!(
                    "conector {name}: el puente y Claude Code están en el Pi instalado",
                    "connector {name}: the bridge and Claude Code are in the installed Pi"
                ),
                None,
            );
        }
    }
}

/// The active connector's key: the variable if set (it wins over the vault), else whether the
/// vault holds it and lets `model` send it to the connector's domain. No value moves.
fn connector_report(o: &mut Report, dirs: &Dirs, c: &Connector) {
    let name = c.name;
    if std::env::var_os(c.key_env).is_some_and(|v| !v.is_empty()) {
        o.say(
            Level::Pass,
            tr!(
                "conector {name}: la clave viene de {}",
                "connector {name}: the key comes from {}",
                c.key_env
            ),
            None,
        );
        return;
    }
    if name == "claude" && super::own_claude::session_on(dirs) {
        let (level, text) = if super::own_claude::signed_in(&dirs.home) {
            (
                Level::Pass,
                pick(
                    "conector claude: usa la sesión de tu Claude Code",
                    "connector claude: it uses your Claude Code's session",
                ),
            )
        } else {
            (
                Level::Fail,
                pick(
                    "conector claude: tu Claude Code no tiene la sesión abierta, y Clio usa esa",
                    "connector claude: your Claude Code is signed out, and Clio uses its session",
                ),
            )
        };
        let fix = (level == Level::Fail).then(|| {
            pick(
                "Ábrela con `claude`, o dale a Clio la suya: `clio connect claude --new-key`.",
                "Sign in with `claude`, or give Clio her own: `clio connect claude --new-key`.",
            )
            .to_owned()
        });
        o.say(level, text.to_owned(), fix);
        return;
    }
    use clio_vault::VaultError as E;
    let stopped = || pick("el baúl no está en marcha", "the vault is not running").to_owned();
    let ready = super::vault::gateway_socket(dirs)
        .map_err(|_| stopped())
        .and_then(|s| {
            VaultClient::new(&s)
                .with_timeout(std::time::Duration::from_secs(2))
                .check(c.secret, "model", Some(c.domain), "")
                .map_err(|e| match e {
                    E::Locked => pick("el baúl está bloqueado", "the vault is locked").to_owned(),
                    E::NotFound => pick("no está en el baúl", "it is not in the vault").to_owned(),
                    E::Denied(_) => tr!(
                        "el baúl no la deja ir a {}",
                        "the vault does not let it go to {}",
                        c.domain
                    ),
                    E::Revoked => pick("está revocada", "it is revoked").to_owned(),
                    E::Expired => pick("venció", "it has expired").to_owned(),
                    _ => stopped(),
                })
        });
    match ready {
        Ok(()) => o.say(
            Level::Pass,
            tr!(
                "conector {name}: la clave está en el baúl y solo puede ir a {}",
                "connector {name}: the key is in the vault and can only go to {}",
                c.domain
            ),
            None,
        ),
        Err(why) => o.say(
            Level::Warn,
            tr!(
                "conector {name}: la clave no se puede usar ({why}): clio connect {name}",
                "connector {name}: the key cannot be used ({why}): clio connect {name}"
            ),
            Some(tr!(
                "Arranca el baúl (`clio vault start`) y ejecuta `clio connect {name}`.",
                "Start the vault (`clio vault start`) and run `clio connect {name}`."
            )),
        ),
    }
}

/// The old key file is never read any more; if one is still there, say how to move it, or, when
/// the vault already holds the key, that it can go.
fn old_key_file(o: &mut Report, dirs: &Dirs) {
    let file = dirs.config.join("opencode-api-key");
    let in_vault = clio_brain::connector::by_name("opencode")
        .is_some_and(|c| super::vault::has_model_key(dirs, c));
    if file.exists() && in_vault {
        o.say(
            Level::Warn,
            tr!(
                "quedó una clave en {} y ya está en el baúl: rm {}",
                "a key is left in {} and it is already in the vault: rm {}",
                file.display(),
                file.display()
            ),
            Some(
                pick(
                    "Clio ya no lee ese archivo y el baúl ya tiene la clave: bórralo.",
                    "Clio no longer reads that file and the vault already has the key: delete it.",
                )
                .into(),
            ),
        );
    } else if file.exists() {
        o.say(
            Level::Warn,
            tr!(
                "quedó una clave en {}: clio connect opencode la mueve al baúl",
                "a key is left in {}: clio connect opencode moves it into the vault",
                file.display()
            ),
            Some(pick(
                "Clio ya no lee ese archivo. Mueve la clave al baúl con `clio connect opencode`.",
                "Clio no longer reads that file. Move the key into the vault with `clio connect opencode`.",
            ).into()),
        );
    }
}

/// What the doctor says of the judge when it is off or local; `None` is a remote judge (the
/// python3 and vault checks apply to that one only). Local counts as on only with the runtime
/// library and Temis' files, as clio-memory's own doctor does.
fn local_line(
    jev: &super::home::JevCfg,
    platform: bool,
    library: bool,
    installed: bool,
) -> Option<(Level, String)> {
    let line = |l, m: &str| Some((l, m.to_string()));
    if !jev.enabled {
        return line(
            Level::Pass,
            pick(
                "Jev: apagado (es opcional: todo funciona sin él)",
                "Jev: off (it is optional: everything works without it)",
            ),
        );
    }
    if !jev.local {
        return None;
    }
    if !platform {
        return line(
            Level::Warn,
            pick(
                "no hay ONNX Runtime para esta plataforma: el juez está apagado",
                "no ONNX Runtime for this platform: the judge is off",
            ),
        );
    }
    if !library {
        return line(
            Level::Warn,
            pick(
                "ONNX Runtime no está instalado: clio update lo instala",
                "the ONNX Runtime is not installed: clio update installs it",
            ),
        );
    }
    if !installed {
        return line(
            Level::Warn,
            pick(
                "el modelo del juez no está instalado: clio update lo instala",
                "the judge's model is not installed: clio update installs it",
            ),
        );
    }
    Some((
        Level::Pass,
        tr!(
            "Jev: encendido, local ({})",
            "Jev: on, local ({})",
            clio_memory::setup::TEMIS_LABEL
        ),
    ))
}

/// `local_line` for what `home` holds.
fn judge_line(jev: &super::home::JevCfg, home: &Path) -> Option<(Level, String)> {
    let platform = !clio_memory::setup::runtime_here().is_empty();
    let installed =
        clio_memory::setup::model_choice::is_installed(home, &clio_memory::setup::TEMIS);
    let library = clio_memory::setup::runtime_library(home).is_file();
    local_line(jev, platform, library, installed)
}

/// That the judge's flag is an opinion (`jev.opinion`), and how many the local one left kept.
fn opinion_line(o: &mut Report, dirs: &Dirs, jev: &super::home::JevCfg) {
    if !jev.opinion {
        return;
    }
    let n = clio_brain::opinions::count(&dirs.data);
    let msg = if jev.local {
        tr!(
            "Jev: opina y no retiene nada (`jev.opinion`); {n} casos guardados para Temis",
            "Jev: it gives its opinion and withholds nothing (`jev.opinion`); {n} cases kept for Temis"
        )
    } else {
        pick(
            "Jev: opina y no retiene nada (`jev.opinion`)",
            "Jev: it gives its opinion and withholds nothing (`jev.opinion`)",
        )
        .into()
    };
    o.say(Level::Pass, msg, None);
}

/// Jev is optional: off, it is said and nothing else is checked; on, what it needs is: Python for
/// the adapter and the secret `jev` in the vault, allowed for the API's host and no other.
fn jev_report(o: &mut Report, dirs: &Dirs, jev: &super::home::JevCfg) {
    if let Some((level, msg)) = judge_line(jev, &dirs.home) {
        o.say(level, msg, None);
        if jev.enabled && level == Level::Pass {
            opinion_line(o, dirs, jev);
        }
        return;
    }
    // The owner's Temis server is retired: the adapter refuses it, so this judge never answers.
    if super::jev::is_retired_temis(jev.base_url.as_deref()) {
        o.say(
            Level::Warn,
            pick(
                "Jev: apunta al servidor de Temis, que Clio ya no usa, así que no juzga nada; `clio update` lo pasa al juez local. La llave `temis` del baúl, si la guardaste, ya no se usa: `clio vault revoke temis` la quita",
                "Jev: it points at the Temis server, which Clio no longer uses, so it judges nothing; `clio update` moves it to the local judge. The vault's `temis` key, if you stored one, is no longer used: `clio vault revoke temis` removes it",
            )
            .into(),
            Some("clio update".into()),
        );
        return;
    }
    if clio_core::child::command("python3")
        .arg("--version")
        .output()
        .is_err()
    {
        o.say(
            Level::Warn,
            pick(
                "Jev: está encendido pero falta python3 para el adaptador; se sigue sin él",
                "Jev: it is on but python3 is missing for the adapter; going on without it",
            )
            .into(),
            Some(pick(
                "Instala python3 o apaga Jev (`\"jev\": {\"enabled\": false}` en la configuración).",
                "Install python3 or turn Jev off (`\"jev\": {\"enabled\": false}` in the configuration).",
            ).into()),
        );
        return;
    }
    let (secret, domain) = (super::jev::SECRET, super::jev::DOMAIN);
    let ready = super::vault::gateway_socket(dirs).ok().map(|s| {
        VaultClient::new(&s)
            .check(secret, "jev", Some(domain), "")
            .map_err(|e| e.to_string())
    });
    match ready {
        Some(Ok(())) => {
            o.say(
                Level::Pass,
                tr!(
                    "Jev: encendido; la clave está en el baúl y solo se puede usar hacia {domain}",
                    "Jev: on; the key is in the vault and can only be used toward {domain}"
                ),
                None,
            );
            opinion_line(o, dirs, jev);
        }
        Some(Err(why)) => o.say(
            Level::Warn,
            tr!(
                "Jev: está encendido pero la clave no se puede usar ({})",
                "Jev: it is on but the key cannot be used ({})",
                sanitize::line(&why)
            ),
            Some(tr!(
                "Con el baúl en marcha y desbloqueado: `clio vault put {secret} --dest jev:{domain}`. Mientras tanto Clio sigue sin Jev.",
                "With the vault running and unlocked: `clio vault put {secret} --dest jev:{domain}`. Until then Clio goes on without Jev."
            )),
        ),
        None => o.say(
            Level::Warn,
            pick(
                "Jev: está encendido pero no hay carpeta de ejecución para hablar con el baúl",
                "Jev: it is on but there is no runtime folder to talk to the vault",
            )
            .into(),
            None,
        ),
    }
}

/// How many setup questions were never answered (Clio's and the pieces'): updates that run
/// unattended never ask, so this is where the person finds out.
fn questions_line(o: &mut Report, dirs: &Dirs) {
    use super::setup::questions::{count_pieces, pending};
    let n = pending(dirs).len() + count_pieces(dirs);
    if n > 0 {
        o.say(
            Level::Warn,
            tr!(
                "preguntas pendientes: {n} (ejecuta `clio update` en una terminal)",
                "pending questions: {n} (run `clio update` in a terminal)"
            ),
            Some("clio update".into()),
        );
    }
}

/// Away is on unless the person turned it off, and it runs only while the judge is on: what keeps
/// it from going on is said.
fn away_line(o: &mut Report, dirs: &Dirs) {
    if super::away::is_off(dirs) {
        o.say(
            Level::Warn,
            pick(
                "Clio no sigue trabajando cuando no estás en el chat: lo apagaste (clio away on lo vuelve a encender)",
                "Clio does not go on working when you are not at the chat: you turned it off (clio away on turns it back on)",
            ).into(),
            Some("clio away on".into()),
        );
    } else if Config::load(dirs).is_ok_and(|c| !c.jev.enabled) {
        o.say(
            Level::Warn,
            pick(
                "Clio no puede seguir trabajando cuando no estás en el chat: el juez está apagado (jev.enabled), y sin nadie presente ella sigue solo con el juez leyendo lo que ella lee",
                "Clio cannot go on working when you are not at the chat: the judge is off (jev.enabled), and with nobody there she goes on only with the judge reading what she reads",
            ).into(),
            Some("clio update".into()),
        );
    }
}

/// Bypass (S-72): on by Clio's default or the person's yes, off by the person's choice, the judge
/// or the judge being off, in `/bypass`'s own line. A warning only when the judge keeps it off.
fn bypass_line(o: &mut Report, dirs: &Dirs) {
    let level = if super::pending::judge_on(dirs) {
        Level::Pass
    } else {
        Level::Warn
    };
    o.say(level, super::pending::bypass_line(dirs), None);
}

/// The desktop notifier Clio alerts the person with (`notify` and the notice of decisions that
/// wait): without one the chat's notices are all there is.
fn notify_line(o: &mut Report, found: Option<&Path>) {
    if found.is_none() {
        // The system's own notifier: `notify-send` on Linux, `osascript` on macOS.
        let tool = super::desktop::NOTIFIER.rsplit('/').next().unwrap_or("");
        o.say(
            Level::Warn,
            tr!(
                "{tool}: no se encontró: Clio no puede avisarte en este escritorio",
                "{tool}: not found: Clio cannot alert you on this desktop"
            ),
            Some(if cfg!(target_os = "macos") {
                tr!(
                    "{tool} viene con macOS ({}): sin él, sus avisos quedan solo en el chat",
                    "{tool} comes with macOS ({}): without it her notices stay in the chat",
                    super::desktop::NOTIFIER
                )
            } else {
                tr!(
                    "instala {tool} (libnotify) para recibir sus notificaciones",
                    "install {tool} (libnotify) to get her notifications"
                )
            }),
        );
    }
}

/// Whether the round reads the connected apps: information either way, for off is the person's choice
/// (`round.connectors`, `round.every_hours`), and so is what they installed.
fn round_connectors_line(o: &mut Report, dirs: &Dirs) {
    let Ok(cfg) = Config::load(dirs) else {
        return;
    };
    let root = super::mcp_servers::root(dirs);
    let msg = if !cfg.round.connectors {
        pick(
            "la ronda no lee tus apps conectadas: la apagaste (round.connectors: true la vuelve a encender)",
            "the round does not read your connected apps: you turned it off (round.connectors: true turns it back on)",
        )
    } else if cfg.round.every_hours == 0 {
        pick(
            "la ronda no lee tus apps conectadas: las rondas están apagadas (round.every_hours: 0)",
            "the round does not read your connected apps: rounds are off (round.every_hours: 0)",
        )
    } else if !clio_toolhost::mcp::names(&root)
        .iter()
        .any(|n| super::setup::steps::round_reads(&root, n).is_some())
    {
        pick(
            "la ronda no lee ninguna app conectada: no está instalada ninguna de las que lee (Gmail, Google Calendar, Notion, Tavily del catálogo de Clio)",
            "the round reads no connected app: none it reads (Gmail, Google Calendar, Notion, Tavily from Clio's catalog) is installed",
        )
    } else {
        pick(
            "la ronda lee tus apps conectadas (correo, calendario, Notion, búsqueda web) para decirte qué te necesita; nunca envía, escribe ni borra (round.connectors)",
            "the round reads your connected apps (mail, calendar, Notion, web search) to tell you what needs you; it never sends, writes or deletes (round.connectors)",
        )
    };
    o.say(Level::Pass, msg.into(), None);
}

/// What keeps Clio from running after a restart until someone logs in, and the command that ends
/// it: Linux without lingering; a Mac that waits at the login window (no FileVault, no automatic
/// login) without the LaunchDaemon; or with it, a seal still in the Keychain, locked at boot.
fn restart_gap(dirs: &Dirs, linger_off: bool, user: Option<&str>) -> Option<(String, String)> {
    if cfg!(target_os = "macos") {
        let _ = (linger_off, user);
        if super::timer::daemon_installed() {
            let keychain = std::fs::metadata(dirs.vault_sealed()).is_ok_and(|m| m.len() == 0);
            return keychain.then(|| {
                (
                    pick(
                        "el baúl está sellado en el Llavero, que sigue cerrado al arrancar: el LaunchDaemon no podrá abrirlo hasta que inicies sesión (sella de nuevo)",
                        "the vault is sealed in the Keychain, which stays locked at boot: the LaunchDaemon cannot open it until you log in (seal it again)",
                    )
                    .into(),
                    "clio vault seal".into(),
                )
            });
        }
        return (!super::timer::session_after_restart()).then(|| {
            (
                pick(
                    "este Mac espera en la pantalla de inicio de sesión al reiniciar (sin FileVault ni inicio automático): nada corre hasta que inicies sesión (mejor: enciende FileVault; si no, clio services daemon)",
                    "this Mac waits at the login window after a restart (no FileVault, no automatic login): nothing runs until you log in (better: turn FileVault on; else clio services daemon)",
                )
                .into(),
                "clio services daemon".into(),
            )
        });
    }
    linger_off.then(|| {
        let cmd = format!("loginctl enable-linger {}", user.unwrap_or("$USER"));
        (
            tr!(
                "el baúl está sellado pero lingering está apagado: nada corre hasta que inicies sesión ({cmd})",
                "the vault is sealed but lingering is off: nothing runs until you log in ({cmd})"
            ),
            cmd,
        )
    })
}

/// How the vault opens after a restart: by itself when its passphrase is sealed to this machine
/// (S-80), and then only once the person's services run (`gap`: what keeps them from it).
fn vault_opens_line(o: &mut Report, dirs: &Dirs, gap: Option<(String, String)>) {
    if !super::vault_seal::sealed(dirs) {
        return;
    }
    o.say(
        Level::Pass,
        pick(
            "baúl: se abre solo (sellado a esta máquina)",
            "vault: opens by itself (sealed to this machine)",
        )
        .into(),
        None,
    );
    if super::setup::questions::answers_unreadable(dirs) {
        o.say(
            Level::Warn,
            pick(
                "answers.json no se puede leer: Clio no sabe si la contraseña del baúl se generó y nunca se vio (arregla o restaura el archivo)",
                "answers.json cannot be read: Clio cannot tell whether the vault's passphrase was generated and never seen (fix or restore the file)",
            ).into(),
            Some("clio vault recovery".into()),
        );
    } else if super::setup::questions::phrase_unseen(dirs) {
        o.say(
            Level::Warn,
            pick(
                "la contraseña del baúl se generó y solo esta máquina puede abrirlo: ejecuta clio vault recovery y guarda la frase en un lugar seguro (una copia de seguridad restaurada en otra parte la necesita)",
                "the vault's passphrase was generated and only this machine can open it: run clio vault recovery and keep the phrase somewhere safe (a backup restored elsewhere needs it)",
            ).into(),
            Some("clio vault recovery".into()),
        );
    }
    if let Some((msg, cmd)) = gap {
        o.say(Level::Warn, msg, Some(cmd));
    }
}

/// A vault made before the cost of the passphrase was raised still opens, but its passphrase is
/// cheaper to guess for whoever gets the file.
/// The memory as the person sees it: whether it opens (an old file is upgraded on first open),
/// its places, what waits for review and what is past its review cycle.
/// The clio-memory program installed (`have`) against the library Clio is built with: an older
/// program and this Clio disagree on the memory's schema, and one of the two refuses to open it
/// (`SchemaTooNew`). What to tell the person, `None` when it is the same, newer or not there.
fn memory_binary_line(have: Option<&str>) -> Option<(String, String)> {
    use super::setup::fetch::version;
    let lib = clio_brain::memory_daemon::LIBRARY;
    let have = have?;
    (version(have)? < version(lib)?).then(|| {
        (
            tr!(
                "clio-memory: el programa instalado es {have} y Clio usa {lib}; con versiones distintas uno de los dos no abre la memoria",
                "clio-memory: the program installed is {have} and Clio uses {lib}; with different versions one of the two cannot open the memory"
            ),
            pick(
                "Corre `clio update` (o `clio-memory update`).",
                "Run `clio update` (or `clio-memory update`).",
            )
            .into(),
        )
    })
}

fn memory_report(o: &mut Report, dirs: &Dirs) {
    use clio_brain::memory_link::{EmbedModel, MemoryLink};
    // A look only: an old file is not upgraded from here (that takes the writer and changes it).
    let db = MemoryLink::db_path(&dirs.data);
    if db.is_file()
        && let Err(clio_memory::Error::SchemaTooOld(_)) = clio_memory::Engine::open(
            &db,
            clio_memory::OpenMode::ReadOnly,
            std::sync::Arc::new(clio_memory::SystemClock),
        )
    {
        o.say(
            Level::Pass,
            pick(
                "memoria: guardada con el esquema anterior; se actualiza sola la próxima vez que Clio la use",
                "memory: stored with the earlier schema; it updates itself the next time Clio uses it",
            )
            .into(),
            None,
        );
        return;
    }
    let link = match MemoryLink::open_read(&dirs.data, &EmbedModel::none()) {
        Ok(Some(l)) => l.for_person(),
        Ok(None) => {
            o.say(
                Level::Pass,
                pick(
                    "memoria: todavía no existe",
                    "memory: it does not exist yet",
                )
                .into(),
                None,
            );
            return;
        }
        Err(e) => {
            o.say(
                Level::Warn,
                tr!(
                    "memoria: no se puede abrir ({})",
                    "memory: it cannot be opened ({})",
                    sanitize::line(&e)
                ),
                Some(
                    pick(
                        "Si otro proceso la está actualizando, intenta de nuevo en un momento.",
                        "If another process is updating it, try again in a moment.",
                    )
                    .into(),
                ),
            );
            return;
        }
    };
    let places = link.places().unwrap_or_default();
    let active: u64 = places.iter().map(|p| p.1).sum();
    let pending = link.pending().map(|v| v.len()).unwrap_or(0);
    let due = link.review_due().map(|v| v.len()).unwrap_or(0);
    let projects = places.iter().filter(|p| p.0.starts_with("project")).count();
    o.say(
        Level::Pass,
        tr!(
            "memoria: {active} memorias activas; {projects} proyecto{}, las personales y las lecciones",
            "memory: {active} active memories; {projects} project{}, the personal ones and the lessons",
            if projects == 1 { "" } else { "s" }
        ),
        None,
    );
    if pending > 0 {
        o.say(
            Level::Warn,
            tr!(
                "memoria: {pending} esperan tu revisión",
                "memory: {pending} wait for your review"
            ),
            Some(
                pick(
                    "`clio memory list --pending`, luego `clio memory promote ID` o `archive ID`.",
                    "`clio memory list --pending`, then `clio memory promote ID` or `archive ID`.",
                )
                .into(),
            ),
        );
    }
    sleep_report(o, &dirs.data, &dirs.home, now_secs());
    if due > 0 {
        o.say(
            Level::Warn,
            tr!(
                "memoria: {due} pasaron su fecha de revisión (siguen activas)",
                "memory: {due} are past their review date (they stay active)"
            ),
            Some(
                pick(
                    "`clio memory review-due`; si siguen siendo ciertas, `clio memory reviewed ID`.",
                    "`clio memory review-due`; if they are still true, `clio memory reviewed ID`.",
                )
                .into(),
            ),
        );
    }
}

/// When the memory last slept, whether the night was complete, and what it warned about.
fn sleep_report(o: &mut Report, data: &Path, home: &Path, now: i64) {
    let setup = pick(
        "`clio memory setup sleep` instala el temporizador que la hace dormir de noche.",
        "`clio memory setup sleep` installs the timer that makes it sleep at night.",
    );
    let Some(r) = clio_memory::sleep::last_report(data) else {
        // A timer is there (this one or clio-memory's): it only has not run yet.
        if clio_memory::setup::sleep_present(home) {
            o.say(
                Level::Pass,
                pick(
                    "sueño: todavía no ha dormido (el temporizador ya está instalado)",
                    "sleep: it has not slept yet (the timer is already installed)",
                )
                .into(),
                None,
            );
            return;
        }
        o.say(
            Level::Warn,
            pick(
                "sueño: la memoria todavía no ha dormido",
                "sleep: the memory has not slept yet",
            )
            .into(),
            Some(setup.into()),
        );
        return;
    };
    let days = (now - r.ended) / 86_400;
    let msg = tr!(
        "sueño: última noche {} ({})",
        "sleep: last night {} ({})",
        clio_memory::sleep::night_of(r.started),
        if r.complete {
            pick("completa", "complete")
        } else {
            pick("incompleta", "incomplete")
        }
    );
    if !r.alarms.is_empty() {
        o.say(
            Level::Warn,
            tr!(
                "{msg}; alarmas: {}",
                "{msg}; alarms: {}",
                sanitize::line(&r.alarms.join("; "))
            ),
            Some(
                pick(
                    "`clio memory sleep --report` muestra el informe.",
                    "`clio memory sleep --report` shows the report.",
                )
                .into(),
            ),
        );
    } else if days > 3 {
        o.say(
            Level::Warn,
            tr!("{msg}, hace {days} días", "{msg}, {days} days ago"),
            Some(tr!(
                "¿Está el temporizador? {setup}",
                "Is the timer there? {setup}"
            )),
        );
    } else {
        o.say(Level::Pass, msg, None);
    }
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(0))
}

fn kdf_warning(status: &serde_json::Value) -> Option<String> {
    (status["kdf_current"] == false).then(|| {
        tr!(
            "baúl: la contraseña del baúl se estira con un costo viejo ({})",
            "vault: the vault passphrase is stretched with an old cost ({})",
            sanitize::line(status["kdf"].as_str().unwrap_or("?"))
        )
    })
}

/// The vault's own values (S-18, S-58): the key patterns cannot know a value the vault holds that
/// looks like nothing in particular, so the running vault is asked whether any of its values is in
/// what Clio wrote. The vault answers file, secret name and form, never a value. A vault that is not
/// running, or is locked, does not know its values: that is said, not passed over.
fn vault_audit(o: &mut Report, dirs: &Dirs) {
    let Some(rt) = &dirs.runtime else {
        return; // the missing runtime folder already has its own line
    };
    let client = VaultClient::new(&rt.join(PERSON_SOCK));
    let status = client
        .call(&Request::Status)
        .ok()
        .filter(|r| r.ok)
        .and_then(|r| r.data);
    let Some(status) = status else {
        if dirs.data.join("vault.bin").exists() {
            o.say(
                Level::Warn,
                pick(
                    "baúl: hay un baúl pero no está en marcha, sus valores no se compararon con lo que Clio escribió (S-18)",
                    "vault: there is a vault but it is not running, its values were not checked against what Clio wrote (S-18)",
                ).into(),
                Some(pick(
                    "`clio vault start` y vuelve a ejecutar `clio doctor`.",
                    "`clio vault start` and run `clio doctor` again.",
                ).into()),
            );
        } else {
            o.say(
                Level::Pass,
                pick(
                    "baúl: no hay ninguno (es opcional)",
                    "vault: there is none (it is optional)",
                )
                .into(),
                None,
            );
        }
        return;
    };
    if let Some(line) = kdf_warning(&status) {
        o.say(
            Level::Warn,
            line,
            Some(pick(
                "`clio vault upgrade-kdf` (te pide la contraseña; deja una copia del archivo anterior que puedes borrar cuando hayas revisado el baúl).",
                "`clio vault upgrade-kdf` (it asks for your passphrase; it leaves a copy of the earlier file that you can delete once you have checked the vault).",
            ).into()),
        );
    }
    if status["locked"] == true {
        o.say(
            Level::Warn,
            pick(
                "baúl: está bloqueado, no conoce sus valores y no puede decir que no estén en lo que Clio escribió (S-18)",
                "vault: it is locked, it does not know its values and cannot say they are not in what Clio wrote (S-18)",
            ).into(),
            Some(pick(
                "Desbloquéalo y vuelve a ejecutar `clio doctor`.",
                "Unlock it and run `clio doctor` again.",
            ).into()),
        );
        return;
    }
    // One scan per place with nothing unread in it, each with its own time: a server of any
    // version walks all of what it is asked to (an older one knows no path to skip).
    let mut roots = Vec::new();
    vault_roots(&dirs.data, &dirs.data, &mut roots);
    let mut hits = Vec::new();
    for root in roots {
        let scan = Request::ScanDir {
            path: root.display().to_string(),
            skip: Vec::new(),
        };
        let why = match client.call(&scan) {
            Ok(r) if r.ok => {
                hits.extend(
                    r.data
                        .and_then(|d| d.as_array().cloned())
                        .unwrap_or_default(),
                );
                continue;
            }
            Ok(r) => r.error.unwrap_or_default(),
            Err(e) => e.to_string(),
        };
        o.say(
            Level::Warn,
            tr!(
                "baúl: no pudo revisar lo que Clio escribió ({why})",
                "vault: it could not check what Clio wrote ({why})"
            ),
            None,
        );
        return;
    }
    let mut found: Vec<String> = hits
        .iter()
        .filter_map(|h| {
            let file = Path::new(h["file"].as_str()?);
            let rel = file
                .strip_prefix(&dirs.data)
                .unwrap_or(file)
                .display()
                .to_string();
            Some(format!(
                "{} ({})",
                sanitize::line(&rel),
                sanitize::line(h["name"].as_str()?)
            ))
        })
        .collect();
    found.sort();
    found.dedup();
    if found.is_empty() {
        o.say(
            Level::Pass,
            pick(
                "baúl: ningún valor del baúl en lo que Clio escribió (S-18)",
                "vault: no value of the vault in what Clio wrote (S-18)",
            )
            .into(),
            None,
        );
    } else {
        let more = found.len().saturating_sub(8);
        o.say(
            Level::Fail,
            tr!(
                "baúl: {} archivo(s) de Clio tienen un valor del baúl (S-18): {}{}",
                "vault: {} file(s) of Clio hold a value of the vault (S-18): {}{}",
                found.len(),
                found.iter().take(8).cloned().collect::<Vec<_>>().join(", "),
                and_more(more)
            ),
            Some(pick(
                "Dentro de ~/.local/share/clio. Borra la ejecución o el archivo y cambia ese secreto (`clio vault`): alguien pudo haberlo visto.",
                "Inside ~/.local/share/clio. Delete the run or the file and rotate that secret (`clio vault`): someone may have seen it.",
            ).into()),
        );
    }
}

/// The places under `dir` the vault scans whole: each file and folder, but an [`unread`] folder is
/// left out and one that holds one is gone into.
fn vault_roots(data: &Path, dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.filter_map(Result::ok) {
        let (p, Ok(t)) = (e.path(), e.file_type()) else {
            continue;
        };
        if t.is_dir() && unread(data, &p) {
            continue;
        }
        if t.is_dir() && holds_unread(data, &p) {
            vault_roots(data, &p, out);
        } else if t.is_dir() || t.is_file() {
            out.push(p);
        }
    }
}

/// Pi's own jail (ADR 0009): on Linux Pi starts only inside it. With a connector that runs
/// Claude Code (the bridge) Pi does not start without it at all, switched off or not.
fn pi_jail_line(o: &mut Report, dirs: &Dirs) {
    use clio_brain::pi::jail::{Status, status};
    let bridge = Config::load(dirs)
        .ok()
        .and_then(|c| by_provider(&c.model.provider))
        .filter(|c| c.pi_extension.is_some())
        .map(|c| c.name);
    let no_claude = |name: &str| {
        tr!(
            "; el conector {name} NO arrancará sin ella",
            "; the connector {name} will NOT start without it"
        )
    };
    match status() {
        Status::Ready(v) => o.say(
            Level::Pass,
            tr!(
                "jaula de Pi: {v} arranca; Pi corre sin ver el baúl ni tus archivos y solo llega al proveedor del modelo, y la autoprueba corre en cada arranque (ADR 0009)",
                "Pi jail: {v} starts; Pi runs without seeing the vault or your files and reaches only the model provider, and the self-test runs on every start (ADR 0009)"
            ),
            None,
        ),
        Status::Off => o.say(
            Level::Fail,
            tr!(
                "jaula de Pi: CLIO_PI_JAIL=off, Pi corre con tus propios permisos y puede ver el baúl y tus archivos{}",
                "Pi jail: CLIO_PI_JAIL=off, Pi runs with your own permissions and can see the vault and your files{}",
                bridge.map(no_claude).unwrap_or_default()
            ),
            Some(pick(
                "Quita CLIO_PI_JAIL=off del entorno.",
                "Remove CLIO_PI_JAIL=off from the environment.",
            ).into()),
        ),
        Status::Unavailable(why) => o.say(
            Level::Fail,
            tr!(
                "jaula de Pi: no puede arrancar aquí, Pi NO arrancará ({why})",
                "Pi jail: it cannot start here, Pi will NOT start ({why})"
            ),
            Some(tr!(
                "{}; mira docs/decisions/0009-pi-runs-inside-a-jail.md.",
                "{}; see docs/decisions/0009-pi-runs-inside-a-jail.md.",
                clio_brain::pi::jail::needs()
            )),
        ),
    }
}

fn find_host_check() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("CLIO_HOST_CHECK") {
        return Some(PathBuf::from(p));
    }
    // Only next to the executable, never in the working directory: the script runs outside the jail.
    super::find_above_exe(Path::new("infra/local/check-host.sh"))
}

fn host_lines(o: &mut Report, script: &Path) {
    // The script skips what `collect` already checked itself, so nothing appears twice.
    let out = match clio_core::child::command("bash")
        .arg(script)
        .env("CLIO_DOCTOR_EMBEDDED", "1")
        .output()
    {
        Ok(out) => out,
        Err(e) => {
            o.say(
                Level::Warn,
                tr!(
                    "no se pudo ejecutar la revisión de la máquina: {e}",
                    "the machine check could not be run: {e}"
                ),
                None,
            );
            return;
        }
    };
    let before = o.checks.len();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let (lv, rest) = if let Some(r) = line.strip_prefix("PASS") {
            (Level::Pass, r)
        } else if let Some(r) = line.strip_prefix("WARN") {
            (Level::Warn, r)
        } else if let Some(r) = line.strip_prefix("FAIL") {
            (Level::Fail, r)
        } else {
            continue;
        };
        let hint = (lv != Level::Pass).then(|| {
            pick(
                "De la revisión de la máquina (infra/local/check-host.sh); mira docs/usage.md.",
                "From the machine check (infra/local/check-host.sh); see docs/usage.md.",
            )
            .to_owned()
        });
        o.say(lv, rest.trim().to_owned(), hint);
    }
    let host_failed = o.checks[before..].iter().any(|c| c.level == Level::Fail);
    if !out.status.success() && !host_failed {
        o.say(
            Level::Fail,
            pick(
                "la revisión de la máquina reportó un fallo",
                "the machine check reported a failure",
            )
            .into(),
            None,
        );
    }
}

/// Clio's ssh agent (S-75): whether it runs and each key's state, as its last list left them; keys
/// it does not use for lack of a public half; an OpenSSH or an `ssh-agent` it cannot work with.
/// Nothing of the person's ssh files is read here.
fn ssh_lines(o: &mut Report, dirs: &Dirs) {
    use clio_toolhost::ssh::{self, KeyState, agent};
    if clio_node::find_in_trusted("ssh-agent").is_none() {
        o.say(
            Level::Warn,
            pick(
                "ssh-agent no está instalado: los comandos no reciben clave ssh",
                "ssh-agent is not installed: commands get no ssh key",
            )
            .into(),
            None,
        );
        return;
    }
    let Some(cfg) = super::ssh::cfg(dirs) else {
        return;
    };
    let st = ssh::status(&cfg);
    if let Some((major, minor)) = st.openssh.filter(|v| *v < agent::MIN_OPENSSH) {
        o.say(
            Level::Warn,
            tr!(
                "OpenSSH {major}.{minor} es anterior a 8.9: el agente ssh de Clio no puede limitar las claves a hosts, así que los comandos no reciben clave",
                "OpenSSH {major}.{minor} is older than 8.9: Clio's ssh agent cannot limit keys to hosts, so commands get no key"
            ),
            None,
        );
    }
    if st.running {
        o.say(
            Level::Pass,
            tr!(
                "agente ssh: en marcha, {} clave(s) para {} host(s)",
                "ssh agent: running, {} key(s) for {} host(s)",
                st.keys.len(),
                st.hosts
            ),
            None,
        );
        for (key, state, _) in &st.keys {
            let name = key.file_name().unwrap_or_default().to_string_lossy();
            let said = match state {
                KeyState::Loaded => pick("cargada", "loaded"),
                KeyState::Locked => pick(
                    "bloqueada (se pide en su primer uso)",
                    "locked (asked at its first use)",
                ),
                KeyState::Waiting => pick(
                    "los hosts nuevos esperan al próximo arranque",
                    "new hosts wait for the next start",
                ),
            };
            o.say(
                Level::Pass,
                tr!("clave ssh {name}: {said}", "ssh key {name}: {said}"),
                None,
            );
        }
    } else {
        o.say(
            Level::Warn,
            pick("agente ssh: no está en marcha", "ssh agent: not running").into(),
            Some(pick(
                "Arranca con la primera línea de ssh o git de un chat en modo host; clio ssh reload lo arranca ahora.",
                "It starts at the first ssh or git line of a host-mode chat; clio ssh reload starts it now.",
            ).into()),
        );
    }
    if let Some(why) = &st.problem {
        o.say(
            Level::Warn,
            tr!("agente ssh: {why}", "ssh agent: {why}"),
            None,
        );
    }
    // What the last line without a key ran into, from the log that outlives the agent.
    if let Some((ms, event, why)) = ssh::last_logged(&cfg) {
        let ago = u64::try_from(super::now_ms().saturating_sub(ms) / 1000).unwrap_or(0);
        o.say(
            if ago < 86_400 {
                Level::Warn
            } else {
                Level::Pass
            },
            tr!(
                "ssh: hace {}, {event}: {why}",
                "ssh: {} ago, {event}: {why}",
                super::usage::duration(ago)
            ),
            Some(tr!(
                "Cada caso está en {}.",
                "Every case is in {}.",
                cfg.log.display()
            )),
        );
    }
    for k in &st.skipped {
        let k = k.display();
        o.say(
            Level::Warn,
            tr!(
                "la clave ssh {k} no tiene {k}.pub al lado: el agente de Clio no la usa",
                "ssh key {k} has no {k}.pub beside it: Clio's agent does not use it"
            ),
            Some(format!("ssh-keygen -y -f {k} > {k}.pub")),
        );
    }
}

/// Host mode's console: which launcher runs the commands, and whether it passes its self-test
/// (in a fresh folder). Only when host mode is configured: the self-test runs commands, with
/// `sudo` where there is passwordless `sudo`.
fn host_mode_lines(o: &mut Report, dirs: &Dirs) {
    if !Config::load(dirs).is_ok_and(|c| c.mode == Mode::Host) {
        return;
    }
    let parent = dirs.self_test_parent();
    let found = clio_node::HostJail::detect().map(|j| (j.launcher(), j.self_test(&parent)));
    host_report(o, found);
}

fn host_report(o: &mut Report, found: Result<(clio_node::Launcher, Result<(), String>), String>) {
    use clio_node::Launcher;
    let fix = Some(if cfg!(target_os = "macos") {
        pick(
            "En macOS la consola corre en el sandbox-exec del sistema: necesita las herramientas de línea de comandos de Apple (xcode-select --install), y no puede arrancar si Clio misma corre dentro de otro sandbox; sin ella Clio trabaja sin consola en modo host.",
            "On macOS the console runs in the system's sandbox-exec: it needs Apple's command line tools (xcode-select --install), and it cannot start when Clio itself runs inside another sandbox; without it Clio works without a console in host mode.",
        ).to_owned()
    } else {
        pick(
            "Necesita bubblewrap (bwrap) o sudo sin contraseña con systemd-run; sin eso Clio trabaja sin consola en modo host.",
            "It needs bubblewrap (bwrap) or passwordless sudo with systemd-run; without that Clio works without a console in host mode.",
        ).to_owned()
    });
    match &found {
        // Where there is no launcher at all (neither Linux nor macOS): a warning, as for the jail.
        Err(why) => o.say(
            if cfg!(any(target_os = "linux", target_os = "macos")) { Level::Fail } else { Level::Warn },
            tr!(
                "modo host: no hay con qué correr la consola ({why}): no habrá consola",
                "host mode: there is nothing to run the console with ({why}): there will be no console"
            ),
            fix,
        ),
        Ok((l, Err(why))) => o.say(
            Level::Fail,
            tr!(
                "modo host: la consola ({l:?}) no pasa su autoprueba ({why}): no habrá consola",
                "host mode: the console ({l:?}) does not pass its self-test ({why}): there will be no console"
            ),
            fix,
        ),
        Ok((l, Ok(()))) => o.say(
            Level::Pass,
            tr!(
                "modo host: la consola corre con {l:?} y pasa su autoprueba (lo propio de Clio oculto, red solo cuando se pide)",
                "host mode: the console runs with {l:?} and passes its self-test (Clio's own hidden, network only when asked for)"
            ),
            None,
        ),
    }
    // The page's server has no `sudo` itself (`NoNewPrivileges`); the turns it starts do.
    if matches!(found, Ok((Launcher::Bwrap, _))) && !super::outside::no_new_privileges() {
        o.say(
            Level::Warn,
            pick(
                "la consola de Clio no tendrá sudo",
                "Clio's console will have no sudo",
            )
            .into(),
            Some(
                pick(
                    "Con sudo sin contraseña (y systemd-run) la consola lo tendría.",
                    "With passwordless sudo (and systemd-run) the console would have it.",
                )
                .into(),
            ),
        );
    }
}

/// Runs every check. The host script's own lines are included as checks.
pub fn collect(dirs: &Dirs) -> Report {
    collect_with(dirs, true)
}

/// [`collect`]; without `host_self_test` host mode's console is not tried (that self-test runs
/// commands, with `sudo` where there is passwordless `sudo`): what the installer shows.
pub fn collect_with(dirs: &Dirs, host_self_test: bool) -> Report {
    collect_live(dirs, host_self_test, &mut |_| {})
}

/// What [`collect_live`] tells as it goes: the part it starts, and each check once it is made.
pub enum Live<'a> {
    Doing(&'static str),
    Done(&'a Check),
}

/// Hands the checks made since the last call to `f`, then what comes next.
struct Tell<'a> {
    shown: usize,
    f: &'a mut dyn FnMut(Live<'_>),
}

impl Tell<'_> {
    fn next(&mut self, o: &Report, doing: Option<&'static str>) {
        for c in &o.checks[self.shown..] {
            (self.f)(Live::Done(c));
        }
        self.shown = o.checks.len();
        if let Some(d) = doing {
            (self.f)(Live::Doing(d));
        }
    }
}

/// S-23: Clio's folders (config, data, runtime) are private, and so is everything inside them.
/// `run_init` is what to do about one that is missing.
fn private_folders(o: &mut Report, dirs: &Dirs, run_init: &str) {
    let mut folders = vec![dirs.config.clone(), dirs.data.clone()];
    folders.extend(dirs.runtime.clone());
    for d in &folders {
        // macOS's runtime folder is `<data>/run`: the data folder's walk already says it and
        // what is in it.
        let walked = d != &dirs.data && d.starts_with(&dirs.data);
        match mode(d) {
            None => o.say(
                Level::Warn,
                tr!("{} no existe", "{} does not exist", d.display()),
                Some(run_init.to_owned()),
            ),
            Some(m) if m & 0o077 != 0 && walked => {}
            Some(m) if m & 0o077 != 0 => o.say(
                Level::Fail,
                tr!(
                    "{} tiene modo {m:o}, debe ser 700 (S-23)",
                    "{} has mode {m:o}, it must be 700 (S-23)",
                    d.display()
                ),
                Some(format!("chmod 700 {}", d.display())),
            ),
            Some(_) => o.say(
                Level::Pass,
                tr!("{} es privada (700)", "{} is private (700)", d.display()),
                None,
            ),
        }
        if !walked {
            check_tree(o, &dirs.data, d, 0);
        }
    }
}

/// [`collect_with`], telling `f` each part as it starts and each check as soon as it is made.
pub fn collect_live(dirs: &Dirs, host_self_test: bool, f: &mut dyn FnMut(Live<'_>)) -> Report {
    let mut o = Report::default();
    let mut t = Tell { shown: 0, f };
    t.next(
        &o,
        Some(pick(
            "las carpetas privadas y los modos dentro de ellas",
            "the private folders and the modes inside them",
        )),
    );
    let run_init = || pick("Ejecuta `clio init`.", "Run `clio init`.").to_owned();
    private_folders(&mut o, dirs, &run_init());
    if dirs.runtime.is_none() {
        o.say(
            Level::Warn,
            pick(
                "no hay carpeta privada de ejecución, no se pueden revisar los sockets del baúl",
                "there is no private runtime folder, the vault sockets cannot be checked",
            ).into(),
            Some(pick(
                "Inicia una sesión normal (XDG_RUNTIME_DIR), o quita la carpeta temporal clio-<uid> que no es tuya.",
                "Log in through a normal session (XDG_RUNTIME_DIR), or remove the temporary clio-<uid> folder that is not yours.",
            ).into()),
        );
    }
    t.next(
        &o,
        Some(pick(
            "lo que Clio escribió, por si hay algo con forma de clave",
            "what Clio wrote, for anything shaped like a key",
        )),
    );
    data_audit(&mut o, &dirs.data);
    t.next(&o, Some(pick("los temporizadores", "the timers")));
    if let Some(w) = super::services::timer_warning(dirs) {
        o.say(Level::Warn, w, Some("clio services enable".into()));
    }
    if let Some(w) = super::round::timer_warning(dirs) {
        o.say(Level::Warn, w, Some("clio services enable".into()));
    }
    let (warn, page) = super::web::doctor_line(dirs);
    o.say(if warn { Level::Warn } else { Level::Pass }, page, None);
    t.next(&o, Some(pick("la memoria", "the memory")));
    memory_report(&mut o, dirs);
    let have = super::setup::fetch::memory_installed(&dirs.home.join(".local/bin"));
    if let Some((msg, hint)) = memory_binary_line(have.as_deref()) {
        o.say(Level::Warn, msg, Some(hint));
    }
    questions_line(&mut o, dirs);
    away_line(&mut o, dirs);
    bypass_line(&mut o, dirs);
    round_connectors_line(&mut o, dirs);
    notify_line(&mut o, super::away::notifier().as_deref());
    let sys = super::setup::Sys::from_env();
    let gap = restart_gap(dirs, sys.linger_off(), sys.user.as_deref());
    vault_opens_line(&mut o, dirs, gap);
    if super::vault::outdated(dirs) {
        o.say(
            Level::Warn,
            pick(
                "baúl: corre con un programa anterior al instalado",
                "vault: it runs an earlier program than the one installed",
            )
            .into(),
            Some(pick(
                "Reinícialo en la página («Llaves y baúl»), o con `clio vault stop && clio vault start`.",
                "Restart it on the page (Keys and vault), or with `clio vault stop && clio vault start`.",
            ).into()),
        );
    }
    t.next(
        &o,
        Some(pick(
            "los valores del baúl en lo que Clio escribió",
            "the vault's values in what Clio wrote",
        )),
    );
    vault_audit(&mut o, dirs);
    t.next(
        &o,
        Some(pick(
            "la configuración y la clave del modelo",
            "the configuration and the model's key",
        )),
    );
    match Config::load(dirs) {
        Ok(c) => {
            o.say(
                Level::Pass,
                tr!(
                    "la configuración carga ({}/{})",
                    "the configuration loads ({}/{})",
                    c.model.provider,
                    c.model.model
                ),
                None,
            );
            jev_report(&mut o, dirs, &c.jev);
            // `Config::load` guarantees `model.provider` is a connector.
            let conn = by_provider(&c.model.provider).expect("a connector");
            connector_report(&mut o, dirs, conn);
            bridge_report(&mut o, dirs, conn);
            if names_builtin_adapter(&c.model.command) {
                // A path older versions of `init` wrote is not run: said, so it can be removed.
                let old = c.model.command.get(1).map_or_else(String::new, |p| {
                    tr!(
                        "; model.command nombra {p}, que ya no se usa y puede quedar como []",
                        "; model.command names {p}, which is no longer used and can be left as []"
                    )
                });
                o.say(
                    Level::Pass,
                    tr!(
                        "el adaptador del modelo es el que trae este binario ({}){old}",
                        "the model adapter is the one this binary brings ({}){old}",
                        builtin_adapter_path(dirs, conn).display()
                    ),
                    None,
                );
            } else if let Some(script) = c.model.command.get(1)
                && !Path::new(script).is_file()
            {
                o.say(
                    Level::Fail,
                    tr!(
                        "el adaptador del modelo {script} no existe",
                        "the model adapter {script} does not exist"
                    ),
                    Some(pick(
                        "Corrige model.command en ~/.config/clio/config.json, o déjalo como [] para usar el que trae Clio.",
                        "Fix model.command in ~/.config/clio/config.json, or leave it as [] to use the one Clio brings.",
                    ).into()),
                );
            }
        }
        Err(e) => o.say(Level::Warn, e, Some(run_init())),
    }
    old_key_file(&mut o, dirs);
    t.next(
        &o,
        Some(pick(
            "los sockets y lo que escucha",
            "the sockets and what listens",
        )),
    );
    if let Some(rt) = &dirs.runtime
        && let Ok(rd) = std::fs::read_dir(rt)
    {
        for e in rd.filter_map(Result::ok) {
            if e.file_type().is_ok_and(|t| t.is_socket()) {
                let m = mode(&e.path()).unwrap_or(0o777);
                if m & 0o077 != 0 {
                    o.say(
                        Level::Fail,
                        tr!(
                            "el socket {} tiene modo {m:o}, debe ser 600",
                            "the socket {} has mode {m:o}, it must be 600",
                            e.path().display()
                        ),
                        Some(format!("chmod 600 {}", e.path().display())),
                    );
                } else {
                    o.say(
                        Level::Pass,
                        tr!(
                            "el socket {} es 600",
                            "the socket {} is 600",
                            e.path().display()
                        ),
                        None,
                    );
                }
            }
        }
    }
    match public_listeners() {
        None => o.say(
            Level::Warn,
            pick(
                "no se pudo saber si un proceso de clio escucha fuera de loopback en este sistema (S-38)",
                "could not tell whether a clio process listens outside loopback on this system (S-38)",
            )
            .into(),
            None,
        ),
        Some(l) if l.is_empty() => o.say(
            Level::Pass,
            pick(
                "ningún proceso de clio escucha fuera de loopback (S-38)",
                "no clio process listens outside loopback (S-38)",
            )
            .into(),
            None,
        ),
        Some(l) => o.say(
            Level::Fail,
            tr!(
                "clio escucha fuera de loopback: {}",
                "clio listens outside loopback: {}",
                l.join(", ")
            ),
            Some(
                pick(
                    "Detén ese proceso: Clio no debe escuchar en una dirección pública.",
                    "Stop that process: Clio must not listen on a public address.",
                )
                .into(),
            ),
        ),
    }
    t.next(&o, Some(pick("el agente ssh de Clio", "Clio's ssh agent")));
    ssh_lines(&mut o, dirs);
    t.next(&o, Some(pick("Node y Pi", "Node and Pi")));
    for (level, msg, hint) in super::pi::checks(dirs) {
        o.say(level, msg, hint);
    }
    o.say(Level::Pass, super::mcp_bridge::status(dirs), None);
    t.next(
        &o,
        Some(pick("la autoprueba de la jaula", "the jail's self-test")),
    );
    jail_lines(&mut o);
    t.next(&o, Some(pick("la jaula de Pi", "Pi's jail")));
    pi_jail_line(&mut o, dirs);
    if host_self_test {
        t.next(
            &o,
            Some(pick("la consola del modo host", "host mode's console")),
        );
        host_mode_lines(&mut o, dirs);
    }
    // Outside the repository the script is not there, and that is no problem: nothing is said.
    if let Some(script) = find_host_check() {
        t.next(&o, Some(pick("la máquina", "the machine")));
        o.host_script = Some(script.display().to_string());
        host_lines(&mut o, &script);
    }
    t.next(&o, None);
    o
}

fn level_code(l: Level) -> &'static str {
    match l {
        Level::Pass => "pass",
        Level::Warn => "warn",
        Level::Fail => "fail",
    }
}

/// A check as the plain command prints it: its line, and the hint under a WARN or a FAIL.
fn check_lines(st: Style, c: &Check) -> String {
    let mut s = format!("{}  {}\n", st.mark(c.level), sanitize::line(&c.msg));
    if let (Some(h), true) = (&c.hint, c.level != Level::Pass) {
        s += &format!(
            "{}{} {}\n",
            " ".repeat(st.mark_width() + 2),
            st.dim(st.arrow()),
            st.dim(&sanitize::line(h))
        );
    }
    s
}

/// The report as `clio doctor --json` prints it, and the page shows it.
pub(crate) fn report_json(r: &Report) -> serde_json::Value {
    let checks: Vec<_> = r
        .checks
        .iter()
        .map(|c| json!({"level": level_code(c.level), "message": c.msg, "hint": c.hint}))
        .collect();
    json!({
        "ok": r.ok(),
        "pass": r.count(Level::Pass),
        "warn": r.count(Level::Warn),
        "fail": r.count(Level::Fail),
        "host_script": r.host_script,
        "jail": r.jail,
        "checks": checks,
    })
}

/// The plain command. Returns true when nothing failed (WARN is the person's call).
pub fn doctor(dirs: &Dirs, json: bool) -> bool {
    let st = Style::stdout();
    if json {
        let r = collect(dirs);
        println!(
            "{}",
            serde_json::to_string_pretty(&report_json(&r)).unwrap_or_default()
        );
        return r.ok();
    }
    // Each line as its check is made; on a terminal, what is being checked meanwhile, on a line
    // the result replaces.
    let mut shown = 0;
    let r = collect_live(dirs, true, &mut |l| {
        use std::io::Write;
        if shown > 0 {
            print!("\r{}\r", " ".repeat(std::mem::take(&mut shown)));
        }
        match l {
            Live::Doing(what) if st.tty => {
                // One row: a wrapped line would not be replaced.
                let line = super::ui::clip(
                    st,
                    &tr!("{} revisando {what}", "{} checking {what}", st.ellipsis()),
                    super::ui::columns().saturating_sub(1),
                );
                shown = line.chars().count();
                print!("{}", st.dim(&line));
            }
            Live::Doing(_) => {}
            Live::Done(c) => print!("{}", check_lines(st, c)),
        }
        let _ = std::io::stdout().flush();
    });
    println!();
    let warnings = plural(
        r.count(Level::Warn),
        pick("aviso", "warning"),
        pick("avisos", "warnings"),
    );
    println!(
        "{}",
        if r.ok() {
            st.green(&tr!(
                "doctor: bien ({} ok, {warnings}; los avisos los decides tú)",
                "doctor: good ({} ok, {warnings}; the warnings are your call)",
                r.count(Level::Pass)
            ))
        } else {
            st.red(&tr!(
                "doctor: {} ({} ok, {warnings})",
                "doctor: {} ({} ok, {warnings})",
                plural(
                    r.count(Level::Fail),
                    pick("fallo", "failure"),
                    pick("fallos", "failures")
                ),
                r.count(Level::Pass)
            ))
        }
    );
    r.ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    // An older clio-memory program than the library warns, with what to run; the same, a newer
    // one or none says nothing.
    #[test]
    fn an_older_clio_memory_program_is_said() {
        let lib = clio_brain::memory_daemon::LIBRARY;
        let (msg, hint) = memory_binary_line(Some("0.22.0")).unwrap();
        assert!(msg.contains("0.22.0") && msg.contains(lib), "{msg}");
        assert!(
            hint.contains("clio update") && hint.contains("clio-memory update"),
            "{hint}"
        );
        assert_eq!(memory_binary_line(Some(lib)), None);
        assert_eq!(memory_binary_line(Some("99.0.0")), None);
        assert_eq!(memory_binary_line(None), None);
    }

    // S-38: loopback and tailscale's 100.x are where Clio may listen; anything else is public,
    // a v4 address written as IPv6 included.
    #[test]
    fn only_loopback_and_tailscale_are_private_listening_addresses() {
        let p = |a: &str| private_listen(a.parse().unwrap());
        for a in [
            "127.0.0.1",
            "127.9.9.9",
            "100.101.102.103",
            "::1",
            "::ffff:127.0.0.1",
        ] {
            assert!(p(a), "{a}");
        }
        for a in [
            "0.0.0.0",
            "10.0.0.1",
            "192.168.1.5",
            "::",
            "::ffff:10.0.0.1",
            "fe80::1",
        ] {
            assert!(!p(a), "{a}");
        }
    }

    #[test]
    #[allow(clippy::unwrap_used)]
    fn doctor_counts_the_questions_never_answered() {
        use crate::cli::setup::questions::{Record, note};
        let t = tempfile::tempdir().unwrap();
        let data = t.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let dirs = Dirs {
            config: t.path().join("config"),
            runs: data.join("runs"),
            data,
            runtime: Some(t.path().join("no-runtime")),
            home: t.path().to_path_buf(),
        };
        let mut o = Report::default();
        questions_line(&mut o, &dirs); // fresh: "vault" is pending (no vault file)
        assert!(
            o.checks.iter().any(|c| c.level == Level::Warn
                && c.msg.starts_with("pending questions: ")
                && c.msg.ends_with("(run `clio update` in a terminal)")),
            "{:?}",
            o.checks
        );
        let seen = clio_toolhost::catalog::catalog()
            .servers
            .into_iter()
            .map(|e| e.name)
            .collect();
        note(
            &dirs,
            vec![
                ("vault", Record::new("later")),
                (
                    "mcp",
                    Record {
                        seen,
                        ..Record::new("none")
                    },
                ),
            ],
        );
        let mut o = Report::default();
        questions_line(&mut o, &dirs);
        assert!(o.checks.is_empty(), "{:?}", o.checks);
    }

    #[test]
    #[allow(clippy::unwrap_used)]
    fn doctor_says_when_away_is_off() {
        let t = tempfile::tempdir().unwrap();
        let data = t.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let dirs = Dirs {
            config: t.path().join("config"),
            runs: data.join("runs"),
            data,
            runtime: Some(t.path().join("no-runtime")),
            home: t.path().to_path_buf(),
        };
        let mut o = Report::default();
        away_line(&mut o, &dirs);
        assert!(o.checks.is_empty(), "on is the default: {:?}", o.checks);
        crate::cli::away::cmd(&dirs, &["off".into()]).unwrap();
        away_line(&mut o, &dirs);
        assert_eq!(o.checks.len(), 1, "{:?}", o.checks);
        assert_eq!(o.checks[0].level, Level::Warn);
        assert_eq!(
            o.checks[0].msg,
            "Clio does not go on working when you are not at the chat: you turned it off (clio away on turns it back on)"
        );
        assert_eq!(o.checks[0].hint.as_deref(), Some("clio away on"));
    }

    // S-81: away needs the judge: with it off (the code's default; `clio update` turns it on) the
    // doctor says she cannot go on, unless the person turned away off (that is said instead).
    #[test]
    #[allow(clippy::unwrap_used)]
    fn doctor_says_when_away_cannot_run_because_the_judge_is_off() {
        let t = tempfile::tempdir().unwrap();
        let data = t.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let dirs = Dirs {
            config: t.path().join("config"),
            runs: data.join("runs"),
            data,
            runtime: Some(t.path().join("no-runtime")),
            home: t.path().to_path_buf(),
        };
        std::fs::create_dir_all(&dirs.config).unwrap();
        let write = |on: bool| {
            let mut c = Config::default_with(vec!["pi".into()]);
            c.jev.enabled = on;
            std::fs::write(dirs.config_file(), serde_json::to_string(&c).unwrap()).unwrap();
        };
        write(true);
        let mut o = Report::default();
        away_line(&mut o, &dirs);
        assert!(o.checks.is_empty(), "judge on: {:?}", o.checks);
        write(false);
        away_line(&mut o, &dirs);
        assert_eq!(o.checks.len(), 1, "{:?}", o.checks);
        assert_eq!(o.checks[0].level, Level::Warn);
        assert!(o.checks[0].msg.contains("the judge is off (jev.enabled)"));
        assert_eq!(o.checks[0].hint.as_deref(), Some("clio update"));
        // Turned off by the person: that is what is said, once.
        crate::cli::away::cmd(&dirs, &["off".into()]).unwrap();
        let mut o = Report::default();
        away_line(&mut o, &dirs);
        assert_eq!(o.checks.len(), 1, "{:?}", o.checks);
        assert!(o.checks[0].msg.contains("you turned it off"));
    }

    // S-83: Clio tells the person through the desktop; without a notifier she cannot, and the
    // doctor says so (a warning: the notice in the chat stays).
    #[test]
    fn doctor_says_when_there_is_no_desktop_notifier() {
        let mut o = Report::default();
        notify_line(&mut o, Some(Path::new(crate::cli::desktop::NOTIFIER)));
        assert!(o.checks.is_empty(), "{:?}", o.checks);
        notify_line(&mut o, None);
        assert_eq!(o.checks.len(), 1, "{:?}", o.checks);
        assert_eq!(o.checks[0].level, Level::Warn);
        // The system's own tool, by name: never Linux's on a Mac.
        let tool = if cfg!(target_os = "macos") {
            "osascript"
        } else {
            "notify-send"
        };
        assert_eq!(
            o.checks[0].msg,
            format!("{tool}: not found: Clio cannot alert you on this desktop")
        );
        assert!(
            o.checks[0]
                .hint
                .as_deref()
                .is_some_and(|h| h.contains(tool))
        );
    }

    // The round's reading of the connectors is said either way, as information: a warning would
    // make a choice of the person's look like a fault.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn doctor_says_whether_the_round_reads_connectors() {
        let t = tempfile::tempdir().unwrap();
        let dirs = Dirs {
            config: t.path().join("config"),
            runs: t.path().join("data/runs"),
            data: t.path().join("data"),
            runtime: None,
            home: t.path().into(),
        };
        std::fs::create_dir_all(&dirs.config).unwrap();
        let put = |round: serde_json::Value| {
            let mut v = serde_json::to_value(Config::default_with(vec!["pi".into()])).unwrap();
            v["round"] = round;
            std::fs::write(dirs.config_file(), v.to_string()).unwrap();
        };
        let reads = "the round reads your connected apps (mail, calendar, Notion, web search) to tell you what needs you; it never sends, writes or deletes (round.connectors)";
        let none = "the round reads no connected app: none it reads (Gmail, Google Calendar, Notion, Tavily from Clio's catalog) is installed";
        // Tavily alone: the round reads it too.
        put(serde_json::json!({}));
        super::super::setup::tests::installed_server(&dirs, "tavily", "tavily", &[]);
        let mut o = Report::default();
        round_connectors_line(&mut o, &dirs);
        assert_eq!(o.checks[0].msg, reads);
        let _ = std::fs::remove_dir_all(super::super::mcp_servers::root(&dirs));
        for (round, gmail, text) in [
            (serde_json::json!({}), false, none),
            (
                serde_json::json!({"every_hours": 0}),
                true,
                "the round does not read your connected apps: rounds are off (round.every_hours: 0)",
            ),
            (serde_json::json!({}), true, reads),
            (
                serde_json::json!({"connectors": false}),
                true,
                "the round does not read your connected apps: you turned it off (round.connectors: true turns it back on)",
            ),
        ] {
            put(round);
            if gmail {
                super::super::setup::tests::installed_server(&dirs, "gmail", "gmail", &[]);
            }
            let mut o = Report::default();
            round_connectors_line(&mut o, &dirs);
            assert_eq!(o.checks.len(), 1, "{:?}", o.checks);
            assert_eq!(
                (o.checks[0].level, o.checks[0].msg.as_str()),
                (Level::Pass, text)
            );
        }
    }

    #[test] // S-80
    #[allow(clippy::unwrap_used)]
    fn doctor_says_how_the_vault_opens() {
        let t = tempfile::tempdir().unwrap();
        let data = t.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let dirs = Dirs {
            config: t.path().join("config"),
            runs: data.join("runs"),
            data,
            runtime: Some(t.path().join("no-runtime")),
            home: t.path().to_path_buf(),
        };
        let line = |linger_off| {
            let mut o = Report::default();
            vault_opens_line(&mut o, &dirs, restart_gap(&dirs, linger_off, Some("ana")));
            o.checks
        };
        // Nothing sealed: nothing to say, whatever lingering is.
        assert!(line(true).is_empty());
        std::fs::write(dirs.vault_sealed(), b"sealed").unwrap();
        let ok = line(false);
        assert_eq!(ok[0].level, Level::Pass);
        assert_eq!(ok[0].msg, "vault: opens by itself (sealed to this machine)");
        if cfg!(target_os = "macos") {
            // A Mac asks no lingering: with the LaunchDaemon, a seal in the file opens at boot and
            // one still in the Keychain does not (whether the Mac waits at the login window is
            // the runner's own FileVault and login).
            let daemon = t.path().join("com.clio.services.plist");
            std::fs::write(&daemon, "root's").unwrap();
            crate::cli::timer::daemon_at(&daemon);
            assert_eq!(line(true).len(), 1);
            std::fs::write(dirs.vault_sealed(), b"").unwrap();
            let kept = line(false);
            assert_eq!(kept.len(), 2, "{kept:?}");
            assert_eq!(kept[1].level, Level::Warn);
            assert!(
                kept[1].msg.contains("Keychain")
                    && kept[1].hint.as_deref() == Some("clio vault seal"),
                "{kept:?}"
            );
            return;
        }
        assert_eq!(ok.len(), 1, "{ok:?}");
        let off = line(true);
        assert_eq!(off.len(), 2, "{off:?}");
        assert_eq!(off[1].level, Level::Warn);
        assert_eq!(
            off[1].msg,
            "the vault is sealed but lingering is off: nothing runs until you log in (loginctl enable-linger ana)"
        );
    }

    fn sealed_dirs(t: &tempfile::TempDir) -> Dirs {
        let data = t.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let dirs = Dirs {
            config: t.path().join("config"),
            runs: data.join("runs"),
            data,
            runtime: Some(t.path().join("no-runtime")),
            home: t.path().to_path_buf(),
        };
        std::fs::write(dirs.vault_sealed(), b"sealed").unwrap();
        dirs
    }

    fn vault_checks(dirs: &Dirs) -> Vec<Check> {
        let mut o = Report::default();
        vault_opens_line(&mut o, dirs, None);
        o.checks
    }

    #[test]
    #[allow(clippy::unwrap_used)]
    fn doctor_warns_while_the_generated_phrase_was_never_seen() {
        use crate::cli::setup::questions::{Record, note};
        let t = tempfile::tempdir().unwrap();
        let dirs = sealed_dirs(&t);
        note(&dirs, vec![("vault.phrase", Record::new("generated"))]);
        let c = vault_checks(&dirs);
        assert_eq!(c.len(), 2, "{c:?}");
        assert_eq!(c[1].level, Level::Warn);
        assert_eq!(
            c[1].msg,
            "the vault's passphrase was generated and only this machine can open it: run clio vault recovery and keep the phrase somewhere safe (a backup restored elsewhere needs it)"
        );
    }

    #[test]
    #[allow(clippy::unwrap_used)]
    fn doctor_is_quiet_once_recovery_was_run_or_the_phrase_is_the_persons() {
        use crate::cli::setup::questions::{Record, note};
        let t = tempfile::tempdir().unwrap();
        let dirs = sealed_dirs(&t);
        // The person's own phrase: no `vault.phrase` key at all.
        assert_eq!(vault_checks(&dirs).len(), 1);
        note(&dirs, vec![("vault.phrase", Record::new("generated"))]);
        note(&dirs, vec![("vault.recovery", Record::new("seen"))]);
        assert_eq!(vault_checks(&dirs).len(), 1);
    }

    // The guard that keeps the only copy reads `answers.json`: a file it cannot read is said, not
    // taken for "nothing generated".
    #[test]
    #[allow(clippy::unwrap_used)]
    fn doctor_says_so_when_the_answers_cannot_be_read() {
        let t = tempfile::tempdir().unwrap();
        let dirs = sealed_dirs(&t);
        std::fs::write(dirs.data.join("answers.json"), b"{ not json").unwrap();
        let c = vault_checks(&dirs);
        assert_eq!(c.len(), 2, "{c:?}");
        assert_eq!(c[1].level, Level::Warn);
        assert!(c[1].msg.contains("answers.json"), "{}", c[1].msg);
    }

    // Host mode's self-test runs in a fresh folder of its own inside Clio's folder: what is
    // elsewhere stays as it was, and nothing of the self-test is left behind.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn the_host_self_test_runs_in_a_fresh_folder_of_clios_own() {
        let t = tempfile::tempdir().unwrap();
        let data = t.path().join("data");
        let dirs = Dirs {
            config: t.path().join("config"),
            runs: data.join("runs"),
            data,
            runtime: None,
            home: t.path().to_path_buf(),
        };
        // Clio's data folder is not there yet: the self-test makes it, and its own folder inside.
        std::fs::create_dir_all(&dirs.config).unwrap();
        let cfg = serde_json::to_string(&Config::default_with(vec![])).unwrap();
        std::fs::write(dirs.config_file(), cfg).unwrap();
        let person = t.path().join("person-key");
        std::fs::write(&person, "the person's").unwrap();
        let elsewhere =
            std::env::temp_dir().join(format!("clio-doctor-host-{}", std::process::id()));
        std::fs::create_dir(&elsewhere).unwrap();
        std::os::unix::fs::symlink(&person, elsewhere.join("clio-store")).unwrap();
        let mut o = Report::default();
        host_mode_lines(&mut o, &dirs);
        let after = std::fs::read_to_string(&person).unwrap();
        let _ = std::fs::remove_dir_all(&elsewhere);
        assert_eq!(after, "the person's", "{:?}", o.checks);
        let left: Vec<_> = std::fs::read_dir(&dirs.data).unwrap().collect();
        assert!(left.is_empty(), "{left:?}");
        if !o
            .checks
            .iter()
            .any(|c| c.msg.contains("passes its self-test"))
        {
            eprintln!(
                "SKIPPED (no host launcher runs here, the self-test did not run): {:?}",
                o.checks
            );
            assert!(
                std::env::var_os("CLIO_REQUIRE_JAIL").is_none(),
                "CLIO_REQUIRE_JAIL is set and the host self-test did not run: {:?}",
                o.checks
            );
        }
    }

    #[test]
    fn the_host_section_says_the_launcher_and_warns_when_there_is_no_sudo() {
        use clio_node::Launcher;
        let said = |found| {
            let mut o = Report::default();
            host_report(&mut o, found);
            o.checks
                .iter()
                .map(|c| (c.level, c.msg.clone()))
                .collect::<Vec<_>>()
        };
        let sudo = said(Ok((Launcher::Systemd, Ok(()))));
        assert_eq!(sudo.len(), 1);
        assert!(
            sudo[0].0 == Level::Pass && sudo[0].1.contains("Systemd"),
            "{sudo:?}"
        );
        let bwrap = said(Ok((Launcher::Bwrap, Ok(()))));
        assert_eq!(bwrap[0].0, Level::Pass);
        assert_eq!(
            bwrap[1],
            (Level::Warn, "Clio's console will have no sudo".into())
        );
        let broken = said(Ok((Launcher::Bwrap, Err("x".into()))));
        assert_eq!(broken[0].0, Level::Fail);
        let none = if cfg!(any(target_os = "linux", target_os = "macos")) {
            Level::Fail
        } else {
            Level::Warn
        };
        assert_eq!(said(Err("nothing".into()))[0].0, none);
    }

    // A person who makes `~/.config/clio/commands/` by hand gets 755 and 644: the check is not
    // weakened for it, and each failure says the command that fixes it.
    #[test]
    fn a_commands_folder_made_with_default_permissions_fails_and_says_how_to_fix_it() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let dir = t.path().join("commands");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("review.md"), "# Review\nReview $ARGUMENTS").unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(
            dir.join("review.md"),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
        let mut o = Report::default();
        check_tree(&mut o, t.path(), t.path(), 0);
        let said: Vec<_> = o
            .checks
            .iter()
            .map(|c| (c.level, c.msg.clone(), c.hint.clone().unwrap_or_default()))
            .collect();
        assert_eq!(said.len(), 2, "{said:?}");
        assert!(said.iter().all(|(l, ..)| *l == Level::Fail), "{said:?}");
        assert!(said[0].1.contains("it must be 700 (S-23)"), "{said:?}");
        assert_eq!(said[0].2, format!("chmod 700 {}", dir.display()));
        assert_eq!(
            said[1].2,
            format!("chmod 600 {}", dir.join("review.md").display())
        );
    }

    // S-69: a service's state folder is the service's: its own mode is checked (0700), what it
    // wrote inside is neither walked for S-23 nor scanned for key shapes.
    #[test]
    fn a_services_state_folder_is_checked_but_not_walked() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let data = t.path().join("data");
        let state = data.join("services/state");
        let kept = data.join("services/removed/old-1/state");
        for d in [state.join("a"), state.join("b"), kept.clone()] {
            std::fs::create_dir_all(&d).unwrap();
            std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700)).unwrap();
            std::fs::write(d.join("token"), "ghp_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA").unwrap();
            std::fs::set_permissions(d.join("token"), std::fs::Permissions::from_mode(0o644))
                .unwrap();
        }
        for d in [
            &data,
            &data.join("services"),
            &state,
            &data.join("services/removed"),
            &data.join("services/removed/old-1"),
        ] {
            std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        std::fs::set_permissions(state.join("b"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let mut o = Report::default();
        check_tree(&mut o, &data, &data, 0);
        let said: Vec<_> = o.checks.iter().map(|c| c.msg.clone()).collect();
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].contains("state/b has mode 755"), "{said:?}");
        let mut found = (0, Vec::new(), 0);
        audit_walk(&data, &data, 0, &Scrubber::default(), &mut found);
        assert!(found.1.is_empty(), "{:?}", found.1);
    }

    // S-70: an MCP server's data folder is its `HOME` in the jail, where Chromium makes its caches
    // 755: the folder's own mode is checked, what the server wrote inside is not (live or removed),
    // for S-23 nor for key shapes. Only at those places from the data root: a 755 folder anywhere
    // else (the rest of a removed copy, the same names inside a skill or a project) still fails.
    #[test]
    fn an_mcp_servers_data_folder_is_checked_but_not_walked() {
        use std::os::unix::fs::PermissionsExt;
        fn private(d: &Path) {
            std::fs::set_permissions(d, PermissionsExt::from_mode(0o700)).unwrap();
            for e in std::fs::read_dir(d).unwrap() {
                let p = e.unwrap().path();
                if p.is_dir() {
                    private(&p);
                }
            }
        }
        let t = tempfile::tempdir().unwrap();
        let data = t.path().join("data");
        let skipped = ["mcp/data/playwright", "mcp/removed/playwright-1/data"];
        let walked = [
            "mcp/servers/stray",
            "mcp/removed/playwright-1/servers",
            "skills/versions/s/1/mcp/data/x",
            "skills/live/s/mcp/removed/a/data",
            "services/versions/v/2/mcp/data/x",
            "sandbox/proj/mcp/data/x",
        ];
        for d in skipped.iter().chain(&walked) {
            std::fs::create_dir_all(data.join(d).join(".cache/fontconfig")).unwrap();
        }
        std::fs::create_dir_all(data.join("mcp/data/notion")).unwrap();
        private(&data);
        let open =
            |d: &Path| std::fs::set_permissions(d, PermissionsExt::from_mode(0o755)).unwrap();
        for d in skipped {
            open(&data.join(d).join(".cache"));
            open(&data.join(d).join(".cache/fontconfig"));
        }
        let mut want: Vec<PathBuf> = walked.iter().map(|d| data.join(d).join(".cache")).collect();
        want.extend(["mcp/data/notion", "mcp/removed/playwright-1"].map(|d| data.join(d)));
        for d in &want {
            open(d);
        }
        let mut o = Report::default();
        check_tree(&mut o, &data, &data, 0);
        let mut said: Vec<_> = o.checks.iter().map(|c| c.msg.clone()).collect();
        let mut want: Vec<_> = want
            .iter()
            .map(|d| format!("{} has mode 755, it must be 700 (S-23)", d.display()))
            .collect();
        said.sort();
        want.sort();
        assert_eq!(said, want);
        // Key shapes: what the server wrote is its own; Clio's files beside it are scanned.
        let key = "ghp_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        std::fs::write(data.join("mcp/data/playwright/token"), key).unwrap();
        std::fs::write(data.join("mcp/servers/stray/token"), key).unwrap();
        let mut found = (0, Vec::new(), 0);
        audit_walk(&data, &data, 0, &Scrubber::default(), &mut found);
        assert_eq!(found.1, vec![data.join("mcp/servers/stray/token")]);
    }

    // macOS's runtime folder is `<data>/run` (`Dirs::from_env`): it and what is in it are said
    // once, not once as data and again as the runtime folder.
    #[test]
    fn a_runtime_folder_inside_the_data_folder_is_said_once() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let data = t.path().join("data");
        let run = data.join("run");
        let tmp = run.join("egress-1-0/tmp");
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::create_dir_all(t.path().join("config")).unwrap();
        for d in [&t.path().join("config"), &data, &run.join("egress-1-0")] {
            std::fs::set_permissions(d, PermissionsExt::from_mode(0o700)).unwrap();
        }
        for d in [&run, &tmp] {
            std::fs::set_permissions(d, PermissionsExt::from_mode(0o755)).unwrap();
        }
        let dirs = Dirs {
            config: t.path().join("config"),
            runs: data.join("runs"),
            data: data.clone(),
            runtime: Some(run.clone()),
            home: t.path().to_path_buf(),
        };
        let mut o = Report::default();
        private_folders(&mut o, &dirs, "");
        let mut said: Vec<_> = o
            .checks
            .iter()
            .filter(|c| c.level != Level::Pass)
            .map(|c| c.msg.clone())
            .collect();
        said.sort();
        let want: Vec<_> = [&run, &tmp]
            .map(|d| format!("{} has mode 755, it must be 700 (S-23)", d.display()))
            .into();
        assert_eq!(said, want);
    }

    // The private Node is nodejs.org's files, not what Clio wrote: a key-looking string inside
    // its binary is not a leak (S-18); the same string in Clio's own files is.
    #[test]
    fn the_private_node_is_not_scanned_for_leaks() {
        let t = tempfile::tempdir().unwrap();
        let data = t.path().join("data");
        std::fs::create_dir_all(data.join("node/bin")).unwrap();
        std::fs::write(
            data.join("node/bin/node"),
            "ghp_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        )
        .unwrap();
        let mut found = (0, Vec::new(), 0);
        audit_walk(&data, &data, 0, &Scrubber::default(), &mut found);
        assert!(found.1.is_empty(), "{:?}", found.1);
        std::fs::write(
            data.join("notes.txt"),
            "ghp_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        )
        .unwrap();
        audit_walk(&data, &data, 0, &Scrubber::default(), &mut found);
        assert_eq!(found.1.len(), 1, "{:?}", found.1);
    }

    // Chromium and npm's store of the registry's files are not read for key shapes, only there
    // from the data root; npm's index beside the store and the same names elsewhere still are,
    // and the modes inside the skipped trees are still checked (S-23).
    #[test]
    fn chromium_and_npms_content_store_are_not_read_but_their_modes_are_checked() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let data = t.path().join("data");
        let key = "ghp_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        let skipped = [
            "browsers/chromium-1255/resources.pak",
            "mcp/npm-cache/_cacache/content-v2/sha512/aa/bb",
        ];
        let read = [
            "mcp/npm-cache/_cacache/index-v5/aa/bb",
            "skills/live/s/browsers/notes.md",
            "runs/r/mcp/npm-cache/_cacache/content-v2/x",
        ];
        for f in skipped.iter().chain(&read) {
            let p = data.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, key).unwrap();
        }
        let mut found = (0, Vec::new(), 0);
        audit_walk(&data, &data, 0, &Scrubber::default(), &mut found);
        found.1.sort();
        let mut want: Vec<PathBuf> = read.iter().map(|f| data.join(f)).collect();
        want.sort();
        assert_eq!(found.1, want);
        let open = data.join("browsers/chromium-1255/resources.pak");
        std::fs::set_permissions(&open, std::fs::Permissions::from_mode(0o644)).unwrap();
        let mut o = Report::default();
        check_tree(&mut o, &data, &data, 0);
        assert!(
            o.checks
                .iter()
                .any(|c| c.msg == format!("{} has mode 644, it must be 600 (S-23)", open.display())),
            "{:?}",
            o.checks.iter().map(|c| &c.msg).collect::<Vec<_>>()
        );
    }

    // The copies, the private Node and what npm installed are left out only at their places from
    // the data root: a skill (or Pi's own folders) with the same names is read, for key shapes
    // and by the vault alike.
    #[test]
    fn the_names_of_what_is_not_clio_output_are_left_out_only_at_their_places() {
        let t = tempfile::tempdir().unwrap();
        let data = t.path().join("data");
        let left = [
            "node/bin/x",
            "runs/r1/sandbox/x",
            "runs/r1/scratch/x",
            "runs/r1/backup/x",
            "trash/sessions/1-r1/run/sandbox/x",
            "pi/1.4.0/node_modules/x",
            "pi/.install-7/node_modules/x",
            "mcp/servers/n/1.0.0/node_modules/x",
            "mcp/removed/n-1/servers/1.0.0/node_modules/x",
        ];
        let read = [
            "skills/live/s/node/x",
            "skills/live/s/scratch/x",
            "skills/live/s/backup/x",
            "skills/live/s/node_modules/x",
            "runs/r1/session.jsonl",
            "pi/agent/node_modules/x",
            "mcp/servers/n/1.0.0/package.json",
        ];
        for f in left.iter().chain(&read) {
            let p = data.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, "ghp_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA").unwrap();
        }
        let mut want: Vec<PathBuf> = read.iter().map(|f| data.join(f)).collect();
        want.sort();
        let mut found = (0, Vec::new(), 0);
        audit_walk(&data, &data, 0, &Scrubber::default(), &mut found);
        found.1.sort();
        assert_eq!(found.1, want);
        // The vault is asked about whole places with nothing left out inside.
        let mut roots = Vec::new();
        vault_roots(&data, &data, &mut roots);
        for f in left {
            assert!(
                !roots.iter().any(|r| data.join(f).starts_with(r)),
                "{f}: {roots:?}"
            );
        }
        for f in read {
            assert!(
                roots.iter().any(|r| data.join(f).starts_with(r)),
                "{f}: {roots:?}"
            );
        }
    }

    // The packages npm installed for Clio's bridge (or its staging folder) are left out; the
    // bridge's own files beside them, and its record of the tree, are read.
    #[test]
    fn the_bridges_packages_are_not_read_for_key_shapes() {
        let t = tempfile::tempdir().unwrap();
        let data = t.path().join("data");
        let left = [
            "mcp/bridge/0123456789abcdef/node_modules/x",
            "mcp/bridge/.stage-7/node_modules/x",
        ];
        let read = [
            "mcp/bridge/0123456789abcdef/bridge.mjs",
            "mcp/bridge/0123456789abcdef/node_modules.sha256",
        ];
        for f in left.iter().chain(&read) {
            let p = data.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, "ghp_AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA").unwrap();
        }
        let mut found = (0, Vec::new(), 0);
        audit_walk(&data, &data, 0, &Scrubber::default(), &mut found);
        found.1.sort();
        assert_eq!(found.1, read.map(|f| data.join(f)));
    }

    // A trash with deleted conversations in it is private all through (S-23), even when the
    // session file was 0644 when it was deleted.
    #[test]
    fn a_populated_trash_passes_the_private_mode_check() {
        use std::os::unix::fs::PermissionsExt;
        let t = tempfile::tempdir().unwrap();
        let data = t.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o700)).unwrap();
        let file = t.path().join("2026_r1.jsonl");
        std::fs::write(&file, "{}").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
        let p = super::super::sessions::Plan {
            file,
            trash: data.join("trash/sessions"),
            id: "r1".into(),
            lock: None,
            title: "t".into(),
            run: None,
            unapplied: Some(0),
            claude: vec![],
        };
        super::super::sessions::delete(&p).unwrap();
        let mut o = Report::default();
        check_tree(&mut o, &data, &data, 0);
        assert!(
            o.checks.is_empty(),
            "{:?}",
            o.checks.iter().map(|c| &c.msg).collect::<Vec<_>>()
        );
    }

    #[test]
    fn the_judge_says_local_or_why_not() {
        let cfg = |enabled, local| super::super::home::JevCfg {
            enabled,
            local,
            ..Default::default()
        };
        let say = |c, platform, installed| local_line(&c, platform, platform, installed);
        assert_eq!(say(cfg(true, false), true, true), None);
        let off = "Jev: off (it is optional: everything works without it)";
        assert_eq!(
            say(cfg(false, true), false, false),
            Some((Level::Pass, off.into()))
        );
        assert_eq!(
            say(cfg(true, true), false, true),
            Some((
                Level::Warn,
                "no ONNX Runtime for this platform: the judge is off".into()
            ))
        );
        assert_eq!(
            say(cfg(true, true), true, false),
            Some((
                Level::Warn,
                "the judge's model is not installed: clio update installs it".into()
            ))
        );
        assert_eq!(
            say(cfg(true, true), true, true),
            Some((Level::Pass, "Jev: on, local (Temis 0.3.0)".into()))
        );
        // Local with the address the setup leaves behind: still local, no vault check.
        let kept = super::super::home::JevCfg {
            base_url: Some("https://api.imontes.dev/temis".into()),
            ..cfg(true, true)
        };
        assert_eq!(
            say(kept, true, true),
            Some((Level::Pass, "Jev: on, local (Temis 0.3.0)".into()))
        );
        assert_eq!(
            say(cfg(false, false), true, true),
            Some((Level::Pass, off.into()))
        );
    }

    // A remote judge still at the retired Temis server is said, with the way out; local or off
    // with that address left behind, it is not.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn the_doctor_says_when_the_judge_points_at_the_retired_temis() {
        let t = tempfile::tempdir().unwrap();
        let dirs = crate::cli::services::tests::dirs_in(t.path());
        let old = |enabled, local| super::super::home::JevCfg {
            enabled,
            local,
            base_url: Some("https://api.imontes.dev/temis/".into()),
            ..Default::default()
        };
        let mut o = Report::default();
        jev_report(&mut o, &dirs, &old(true, false));
        assert_eq!(o.checks.len(), 1, "{:?}", o.checks);
        assert_eq!(o.checks[0].level, Level::Warn);
        assert!(o.checks[0].msg.contains("Clio no longer uses"));
        assert!(o.checks[0].msg.contains("clio vault revoke temis"));
        assert_eq!(o.checks[0].hint.as_deref(), Some("clio update"));
        for (enabled, local) in [(false, false), (true, true), (false, true)] {
            let mut o = Report::default();
            jev_report(&mut o, &dirs, &old(enabled, local));
            assert!(
                o.checks.iter().all(|c| !c.msg.contains("Temis server")),
                "{enabled} {local}: {:?}",
                o.checks
            );
        }
    }

    // The files, not the platform's table: a runtime that was never downloaded is not a judge.
    #[test]
    fn a_local_judge_needs_the_runtime_library_on_disk() {
        use clio_memory::setup::{TEMIS, runtime_here, runtime_library};
        let cfg = super::super::home::JevCfg {
            enabled: true,
            local: true,
            ..Default::default()
        };
        let t = tempfile::tempdir().unwrap();
        let home = t.path();
        let dir = home.join(TEMIS.dir);
        std::fs::create_dir_all(&dir).unwrap();
        for f in TEMIS.files {
            std::fs::write(dir.join(f.local), "x").unwrap();
        }
        let msg = |h: &Path| judge_line(&cfg, h).unwrap();
        if runtime_here().is_empty() {
            assert_eq!(
                msg(home).1,
                "no ONNX Runtime for this platform: the judge is off"
            );
            return;
        }
        let (level, text) = msg(home);
        assert_eq!(level, Level::Warn);
        assert_eq!(
            text,
            "the ONNX Runtime is not installed: clio update installs it"
        );
        let lib = runtime_library(home);
        std::fs::create_dir_all(lib.parent().unwrap()).unwrap();
        std::fs::write(&lib, "x").unwrap();
        assert_eq!(
            msg(home),
            (Level::Pass, "Jev: on, local (Temis 0.3.0)".into())
        );
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            msg(home).1,
            "the judge's model is not installed: clio update installs it"
        );
    }

    #[test]
    fn jev_is_off_by_default_and_an_old_config_without_it_still_loads() {
        assert!(!super::super::home::JevCfg::default().enabled);
        let mut v = serde_json::to_value(Config::default_with(vec![])).unwrap();
        v.as_object_mut().unwrap().remove("jev");
        let c: Config = serde_json::from_value(v).unwrap();
        assert!(!c.jev.enabled && c.jev.memory && c.jev.tool_hints);
        // While Temis is in training its flag is an opinion, for a config from before it too.
        assert!(c.jev.opinion && super::super::home::JevCfg::default().opinion);
        let old: super::super::home::JevCfg = serde_json::from_str("{\"enabled\": true}").unwrap();
        assert!(old.opinion);
    }

    // `jev.opinion`, said in one line, with the cases the local judge left; off, not said.
    #[test]
    fn the_doctor_says_the_judge_gives_its_opinion_and_how_many_cases_there_are() {
        let t = tempfile::tempdir().unwrap();
        let dirs = crate::cli::services::tests::dirs_in(t.path());
        std::fs::create_dir_all(dirs.data.join("temis")).unwrap();
        std::fs::write(dirs.data.join("temis/opinions.jsonl"), "{}\n{}\n").unwrap();
        let said = |local, opinion| {
            let mut o = Report::default();
            let cfg = super::super::home::JevCfg {
                enabled: true,
                local,
                opinion,
                ..Default::default()
            };
            opinion_line(&mut o, &dirs, &cfg);
            o.checks.into_iter().map(|c| c.msg).collect::<Vec<_>>()
        };
        assert_eq!(
            said(true, true),
            [
                "Jev: it gives its opinion and withholds nothing (`jev.opinion`); 2 cases kept for Temis"
            ]
        );
        assert_eq!(
            said(false, true),
            ["Jev: it gives its opinion and withholds nothing (`jev.opinion`)"]
        );
        assert!(said(true, false).is_empty());
    }

    #[test]
    fn doctor_says_when_the_memory_last_slept() {
        let t = tempfile::tempdir().unwrap();
        let said = |now| {
            let mut o = Report::default();
            sleep_report(&mut o, t.path(), t.path(), now);
            let c = o.checks.pop().unwrap();
            (c.level, c.msg)
        };
        let (level, msg) = said(1_800_000_000);
        assert!(
            matches!(level, Level::Warn) && msg.contains("has not slept yet"),
            "{msg}"
        );
        // With the timer installed it only has not run yet: no warning, nothing to install.
        let unit = if cfg!(target_os = "macos") {
            t.path()
                .join("Library/LaunchAgents/com.clio-memory.sleep.plist")
        } else {
            t.path()
                .join(".config/systemd/user/clio-memory-sleep.service")
        };
        std::fs::create_dir_all(unit.parent().unwrap()).unwrap();
        std::fs::write(&unit, "").unwrap();
        let (level, msg) = said(1_800_000_000);
        assert!(
            matches!(level, Level::Pass) && msg.contains("the timer is already installed"),
            "{msg}"
        );
        let mut r = clio_memory::sleep::Report {
            started: 1_800_000_000,
            ended: 1_800_000_600,
            complete: true,
            ..Default::default()
        };
        let write = |r: &clio_memory::sleep::Report| {
            let dir = t.path().join("sleep");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join(format!("{}.json", clio_memory::sleep::night_of(r.started))),
                serde_json::to_string(r).unwrap(),
            )
            .unwrap();
        };
        write(&r);
        let (level, msg) = said(1_800_003_600);
        assert!(
            matches!(level, Level::Pass) && msg.contains("complete"),
            "{msg}"
        );
        let (level, msg) = said(1_800_000_000 + 5 * 86_400);
        assert!(
            matches!(level, Level::Warn) && msg.contains("4 days ago"),
            "{msg}"
        );
        r.alarms.push("the backup failed".into());
        write(&r);
        let (level, msg) = said(1_800_003_600);
        assert!(
            matches!(level, Level::Warn) && msg.contains("the backup failed"),
            "{msg}"
        );
    }

    #[test]
    fn an_old_vault_cost_is_warned_about_and_a_current_one_is_not() {
        let old = serde_json::json!({"kdf_current": false, "kdf": "argon2id m=19 MiB t=2 p=1"});
        assert!(kdf_warning(&old).unwrap().contains("m=19 MiB"));
        assert!(kdf_warning(&serde_json::json!({"kdf_current": true})).is_none());
        assert!(kdf_warning(&serde_json::json!({"locked": false})).is_none());
    }
}
