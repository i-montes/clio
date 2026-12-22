//! The command line of the tool host, shared by the `clio-toolhost` binary and by `clio toolhost`
//! (the same process, started by the TUI from its own executable).
//!
//! `--socket-dir D --work W --scratch S --run-dir R [--rules FILE] [--jail auto|off]
//! [--vault-socket P] [--memory-data D [--memory-model M]...]`. Prints `READY <socket path>` on stdout once it listens, then runs until
//! its stdin closes (the process that started it is gone or asked it to stop), so it can not
//! outlive its parent. `CLIO_TOOLHOST_SCRUB_JSON` (`{"name":"value"}`) teaches the output filter
//! extra values. With `--memory-data` the memory tools are offered, over what the binary's
//! [`MemoryFactory`] makes of the two folders (the loose `clio-toolhost` has none). The vector
//! models' folders come from the parent, best first: this process runs with another `HOME`.
//!
//! `request_secret`: `--secret-state S --secret-run ID --vault-person P` (where requests wait, the
//! run, the vault's person socket); without them nobody can be asked for a secret.
//!
//! `--review`: the service of a review, which cannot ask the person (see `Config::review`); in
//! host mode its commands run only under bwrap.
//!
//! `--mcp-calls N` (S-71, only with `--unattended`): a round's cap on calls to connectors that
//! run; without it a round runs none.
//!
//! `--skills D`: Clio's skills folder (`skill_write`, `skill_report`, reading a registered skill).
//!
//! `--child read|write` (S-73): a chat's subagent. `read` is a review's service (it implies
//! `--review`); `write` serves only the file tools and `exec`. Neither sets anything aside, asks
//! for a secret, or uses the memory's tools (`--memory-data` only gives it the judge); with
//! `--skills` it reads Clio's registered skills, never writes one. `--subagents`: a chat's
//! service, which holds the model's `subagent` calls for the brain.
//!
//! `--scope F` (S-78): an agent service's writing child (host mode, `--child write`), held to
//! the scope in `F` (`scope::Scope`); it may then have the MCP servers, for its web tools alone.
//!
//! `--away [--away-keeps send,spend]` (S-81): a turn nobody is at the chat for; what the classes
//! named (of `delete`, `spend`, `send`, `control`; send and spend by default) would do is set
//! aside for the person, bypass or not. `--away-keeps` alone sets what a turn Clio starts by
//! herself in an open chat keeps (`own_turn`). Never with `--review`, `--unattended`, `--child`
//! or `--scope`.
//!
//! `--wakes D --away-off F` (S-82, host mode): the person's conversation: `wake_set`, `wake_list` and
//! `wake_cancel` keep the wakes in `D`, and `F` (`<data>/away/off`) there means the person turned
//! going on by herself off. Never with `--review`, `--unattended`, `--child` or `--scope`.
//!
//! `--notify P [--notify-env NAME=VALUE]...` (S-83, host mode): the person's conversation: `notify`
//! shows a desktop notification through the notifier `P` (the brain found it: this process has an
//! empty environment), run with only the `--notify-env` variables (the desktop's bus:
//! `DBUS_SESSION_BUS_ADDRESS`, `XDG_RUNTIME_DIR`); with `--notify-web D` (`<data>/web`) it is left there for a person
//! who last wrote from the page. Never with `--review`, `--unattended`, `--child` or `--scope`.
//!
//! `--suggestions F` (S-85, host mode): the person's conversation: `suggest` keeps the ideas it
//! leaves them in `F` (`<data>/suggestions.json`). Never with `--review`, `--unattended`, `--child`
//! or `--scope`.
//!
//! `--show D` (host mode, repeatable): a folder inside Clio's masked ones that commands see
//! read-only (a skill draft's stage, for its reviewer).
//!
//! `--mcp-config C --mcp-data D --mcp-runtime R [--mcp-node N]` (host mode): the MCP servers
//! (S-70), through what the binary's [`McpFactory`] makes of Clio's folders (the loose
//! `clio-toolhost` has none).
//!
//! Host mode: `--host-home H --host-state S --host-run ID [--host-control P]... [--host-rules
//! FILE]` (the person's `host.json`). `--work` is then not needed: the tools work on `/`.
//! `--host-ssh D`: Clio's ssh agent's folder (`<runtime>/ssh`); a line that is nothing but ssh or
//! git reaches the person's hosts through it (its broker is this executable's `ssh serve D`).

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use clio_core::SystemClock;
use clio_vault::{Scrubber, VaultClient};

use crate::ask::HostRules;
use crate::mcp::McpPort;
use crate::{Config, HostCfg, JailMode, MemoryPort, Server, ToolHost};

/// Builds the memory from its data folder and the vector models' folders (best first; none: text).
pub type MemoryFactory<'a> = &'a dyn Fn(&Path, &[PathBuf]) -> Result<Arc<dyn MemoryPort>, String>;

/// Clio's folders for the MCP servers (`--mcp-*`, the home from `--host-home`), and the Node
/// Clio runs Pi with.
pub struct McpDirs {
    pub config: PathBuf,
    pub data: PathBuf,
    pub runtime: PathBuf,
    pub home: PathBuf,
    pub node: Option<PathBuf>,
}

/// Builds the MCP servers' port of the person's `clio`.
pub type McpFactory<'a> = &'a dyn Fn(McpDirs) -> Result<Arc<dyn McpPort>, String>;

/// Builds what the person's `clio` knows of the conversations (S-90), from its data folder and
/// the home: the channel tools' port.
pub type ChannelFactory<'a> = &'a dyn Fn(&Path, &Path) -> Option<Arc<dyn crate::ChannelPort>>;

pub fn run(args: Vec<String>) -> Result<(), String> {
    run_with(
        args,
        &|_, _| Err("this binary has no memory".into()),
        &|_| Err("this binary has no MCP servers".into()),
        &|_, _| None,
    )
}

/// The scope is an agent service's (S-78): a writing child in host mode, never a review or a round.
const SCOPE_ONLY: &str =
    "--scope is an agent service's: host mode, --child write, not a review or a round";

/// A turn nobody is at the chat for is a turn of the person's conversation (S-81).
const AWAY_ALONE: &str = "--away is a turn of the person's conversation: never with --review, --unattended, --child read or --scope";

/// What `--away-keeps` names: one of the classes of what acts.
fn away_class(name: &str) -> Result<crate::ask::Class, String> {
    use crate::ask::Class;
    Ok(match name {
        "delete" => Class::Delete,
        "spend" => Class::Spend,
        "send" => Class::Send,
        "control" => Class::Control,
        _ => {
            return Err(format!(
                "--away-keeps takes delete, spend, send or control, not {name:?}"
            ));
        }
    })
}

/// Wakes are the person's conversation's (S-82).
const WAKES_ALONE: &str =
    "--wakes is the person's conversation's: never with --review, --unattended, --child or --scope";

/// Notifications are the person's conversation's (S-83).
const NOTIFY_ALONE: &str = "--notify is the person's conversation's: never with --review, --unattended, --child or --scope";

/// Suggestions are the person's conversation's (S-85).
const SUGGESTIONS_ALONE: &str = "--suggestions is the person's conversation's: never with --review, --unattended, --child or --scope";

/// The cap on calls to connectors is a round's (S-71).
const MCP_CALLS_ROUND: &str = "--mcp-calls is a round's: it goes with --unattended";

/// Clio's ssh agent is a session's (S-75): a review, a round and a subagent never get it.
const SSH_NOT_HERE: &str = "--host-ssh is a session's, never a review's (--review), a round's (--unattended) or a subagent's (--child)";

pub fn run_with(
    args: Vec<String>,
    memory: MemoryFactory<'_>,
    mcp: McpFactory<'_>,
    channels: ChannelFactory<'_>,
) -> Result<(), String> {
    let mut args = args.into_iter();
    let (mut dir, mut work, mut scratch, mut run_dir) = (None, None, None, None);
    let (mut rules, mut vault, mut jail) = (None, None, JailMode::Auto);
    let (mut memory_data, mut memory_model) = (None, Vec::new());
    let (mut host_home, mut host_state, mut host_run) = (None, None, None);
    let (mut host_control, mut host_rules, mut host_ssh) = (Vec::new(), None, None);
    let (mut secret_state, mut secret_run, mut vault_person) = (None, None, None);
    let mut review = false;
    let (mut unattended, mut mcp_calls) = (false, None);
    let (mut away, mut away_keeps) = (false, None);
    let (mut wakes_dir, mut away_off) = (None, None);
    let (mut notify, mut notify_env, mut notify_web) = (None, Vec::new(), None);
    let mut suggestions = None;
    let mut channel = None;
    let (mut child, mut subagents) = (None, false);
    let (mut skills, mut scope) = (None, None);
    let mut shows = Vec::new();
    let (mut mcp_config, mut mcp_data, mut mcp_runtime, mut mcp_node) = (None, None, None, None);
    while let Some(a) = args.next() {
        let mut value = || args.next().ok_or_else(|| format!("{a} needs a value"));
        match a.as_str() {
            "--review" => review = true,
            "--unattended" => unattended = true,
            "--mcp-calls" => {
                mcp_calls = Some(
                    value()?
                        .parse::<u32>()
                        .map_err(|_| "--mcp-calls takes a number of calls")?,
                );
            }
            "--away" => away = true,
            "--away-keeps" => {
                away_keeps = Some(
                    value()?
                        .split(',')
                        .map(away_class)
                        .collect::<Result<Vec<_>, _>>()?,
                );
            }
            "--wakes" => wakes_dir = Some(PathBuf::from(value()?)),
            "--away-off" => away_off = Some(PathBuf::from(value()?)),
            "--notify" => notify = Some(PathBuf::from(value()?)),
            "--notify-web" => notify_web = Some(PathBuf::from(value()?)),
            "--notify-env" => {
                let v = value()?;
                let (k, val) = v
                    .split_once('=')
                    .filter(|(k, _)| crate::notify::NOTIFY_ENV.contains(k))
                    .ok_or_else(|| {
                        format!(
                            "--notify-env takes NAME=VALUE with NAME one of {}",
                            crate::notify::NOTIFY_ENV.join(", ")
                        )
                    })?;
                notify_env.push((k.to_owned(), val.to_owned()));
            }
            "--suggestions" => suggestions = Some(PathBuf::from(value()?)),
            "--channel" => channel = Some(value()?),
            "--subagents" => subagents = true,
            "--child" => {
                let v = value()?;
                child = Some(
                    crate::subagent::Child::parse(&v)
                        .ok_or_else(|| format!("--child must be read or write, not {v}"))?,
                );
            }
            "--skills" => skills = Some(PathBuf::from(value()?)),
            "--scope" => scope = Some(PathBuf::from(value()?)),
            "--show" => shows.push(PathBuf::from(value()?)),
            "--mcp-config" => mcp_config = Some(PathBuf::from(value()?)),
            "--mcp-data" => mcp_data = Some(PathBuf::from(value()?)),
            "--mcp-runtime" => mcp_runtime = Some(PathBuf::from(value()?)),
            "--mcp-node" => mcp_node = Some(PathBuf::from(value()?)),
            "--socket-dir" => dir = Some(PathBuf::from(value()?)),
            "--work" => work = Some(PathBuf::from(value()?)),
            "--scratch" => scratch = Some(PathBuf::from(value()?)),
            "--run-dir" => run_dir = Some(PathBuf::from(value()?)),
            "--rules" => rules = Some(PathBuf::from(value()?)),
            "--vault-socket" => vault = Some(PathBuf::from(value()?)),
            "--memory-data" => memory_data = Some(PathBuf::from(value()?)),
            "--memory-model" => memory_model.push(PathBuf::from(value()?)),
            "--host-home" => host_home = Some(PathBuf::from(value()?)),
            "--host-state" => host_state = Some(PathBuf::from(value()?)),
            "--host-control" => host_control.push(PathBuf::from(value()?)),
            "--host-rules" => host_rules = Some(PathBuf::from(value()?)),
            "--host-ssh" => host_ssh = Some(PathBuf::from(value()?)),
            "--host-run" => host_run = Some(value()?),
            "--secret-state" => secret_state = Some(PathBuf::from(value()?)),
            "--secret-run" => secret_run = Some(value()?),
            "--vault-person" => vault_person = Some(PathBuf::from(value()?)),
            "--jail" => {
                jail = match value()?.as_str() {
                    "auto" => JailMode::Auto,
                    "off" => JailMode::Off,
                    other => return Err(format!("--jail must be auto or off, not {other}")),
                }
            }
            other => return Err(format!("unknown argument {other}")),
        }
    }
    // A writing subagent of an away turn is away too: it refuses what its parent keeps.
    if away
        && (review || unattended || child == Some(crate::subagent::Child::Read) || scope.is_some())
    {
        return Err(AWAY_ALONE.into());
    }
    if mcp_calls.is_some() && !unattended {
        return Err(MCP_CALLS_ROUND.into());
    }
    if wakes_dir.is_some() != away_off.is_some() {
        return Err("--wakes and --away-off go together".into());
    }
    if wakes_dir.is_some() && (review || unattended || child.is_some() || scope.is_some()) {
        return Err(WAKES_ALONE.into());
    }
    if notify.is_none() && (!notify_env.is_empty() || notify_web.is_some()) {
        return Err("--notify-env and --notify-web go with --notify".into());
    }
    if notify.is_some() && (review || unattended || child.is_some() || scope.is_some()) {
        return Err(NOTIFY_ALONE.into());
    }
    if suggestions.is_some() && (review || unattended || child.is_some() || scope.is_some()) {
        return Err(SUGGESTIONS_ALONE.into());
    }
    if host_ssh.is_some() && (review || unattended || child.is_some()) {
        return Err(SSH_NOT_HERE.into());
    }
    if scope.is_some()
        && (host_home.is_none()
            || child != Some(crate::subagent::Child::Write)
            || review
            || unattended)
    {
        return Err(SCOPE_ONLY.into());
    }
    let need = |v: Option<PathBuf>, n: &str| v.ok_or_else(|| format!("{n} is required"));
    let dir = need(dir, "--socket-dir")?;
    let host = match host_home {
        Some(home) => {
            let mut rules = HostRules::factory();
            if let Some(p) = host_rules {
                let text =
                    std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
                rules = rules.with_file(&text)?;
            }
            let state = need(host_state, "--host-state")?;
            // `None` where `ssh` cannot say the passwd home: no line gets Clio's agent.
            let ssh = match host_ssh {
                Some(dir) => {
                    let exe = std::env::current_exe().map_err(|e| format!("--host-ssh: {e}"))?;
                    let cfg = crate::ssh::SshCfg::new(dir, &state, exe);
                    if cfg.is_none() {
                        eprintln!(
                            "clio-toolhost: Clio's ssh agent is not available: ssh does not say the passwd home"
                        );
                        // Asked for: `~/.ssh` stays hidden from every line all the same.
                        host_control.push(home.join(".ssh"));
                    }
                    cfg
                }
                None => None,
            };
            Some(HostCfg {
                home,
                state,
                control: host_control,
                rules,
                run: host_run.ok_or("--host-run is required")?,
                launcher: crate::subagent::launcher_for(review, unattended, child),
                ssh,
            })
        }
        None if host_state.is_some()
            || host_run.is_some()
            || host_rules.is_some()
            || host_ssh.is_some()
            || !host_control.is_empty() =>
        {
            return Err("the --host-* options need --host-home".into());
        }
        None => None,
    };
    let work = match (&host, work) {
        (Some(h), None) => h.home.clone(),
        (_, w) => need(w, "--work")?,
    };
    let mut cfg = Config::new(
        &work,
        &need(scratch, "--scratch")?,
        &need(run_dir, "--run-dir")?,
    );
    cfg.secrets = match (secret_state, secret_run, vault_person) {
        (Some(state), Some(run), Some(person)) => {
            Some(crate::pending::SecretCfg { state, run, person })
        }
        (None, None, None) => None,
        _ => return Err("--secret-state, --secret-run and --vault-person go together".into()),
    };
    if review && cfg.secrets.is_some() {
        return Err("a review (--review) cannot ask the person for a secret".into());
    }
    if unattended && (review || host.is_none() || cfg.secrets.is_some()) {
        return Err("--unattended is a round's: host mode, not a review, nobody to ask".into());
    }
    // A reader child is a review's service (S-73).
    let review = review || child == Some(crate::subagent::Child::Read);
    if review && skills.is_some() && child.is_none() {
        return Err("a review (--review) cannot write skills".into());
    }
    // An agent service's child calls its web tools, which its scope narrows (S-78).
    if child.is_some()
        && (unattended
            || subagents
            || cfg.secrets.is_some()
            || (mcp_config.is_some() && scope.is_none()))
    {
        return Err("a subagent (--child) has no secrets, MCP servers or subagents of its own, and is not a round".into());
    }
    if child == Some(crate::subagent::Child::Write) && review {
        return Err("--child write is not a review".into());
    }
    if subagents && (review || unattended) {
        return Err("--subagents is a chat's".into());
    }
    cfg.mcp = match (mcp_config, mcp_data, mcp_runtime, &host) {
        (None, None, None, _) => None,
        (Some(config), Some(data), Some(runtime), Some(h)) if !review => {
            // No bwrap, no npm beside Node: the chat starts anyway, without MCP servers.
            match mcp(McpDirs {
                config,
                data,
                runtime,
                home: h.home.clone(),
                node: mcp_node,
            }) {
                Ok(p) => Some(p),
                Err(e) => {
                    eprintln!("clio-toolhost: MCP servers are not available: {e}");
                    cfg.mcp_unavailable = Some(e);
                    None
                }
            }
        }
        _ => {
            return Err(
                "--mcp-config, --mcp-data and --mcp-runtime go together, in host mode, not in a review"
                    .into(),
            );
        }
    };
    cfg.review = review;
    cfg.unattended = unattended;
    cfg.mcp_calls = mcp_calls.unwrap_or(0);
    cfg.away = away;
    if let Some(keeps) = away_keeps {
        cfg.away_keeps = keeps;
    }
    cfg.wakes = match (wakes_dir, away_off) {
        (Some(root), Some(away_off)) if host.is_some() => {
            Some(crate::wake_tools::WakesCfg { root, away_off })
        }
        (None, _) => None,
        _ => return Err("--wakes needs host mode (--host-home)".into()),
    };
    cfg.notify = match notify {
        Some(program) if host.is_some() => Some(crate::notify::NotifyCfg {
            program,
            env: notify_env,
            web: notify_web,
        }),
        None => None,
        Some(_) => return Err("--notify needs host mode (--host-home)".into()),
    };
    if suggestions.is_some() && host.is_none() {
        return Err("--suggestions needs host mode (--host-home)".into());
    }
    cfg.suggestions = suggestions;
    cfg.child = child;
    cfg.subagents = subagents;
    cfg.skills = skills;
    cfg.scope = scope
        .as_deref()
        .map(crate::scope::Scope::load)
        .transpose()?;
    cfg.shows = shows;
    cfg.host = host;
    // The channel goes with the wakes: the person's conversation's (S-90).
    if let Some(key) = channel {
        if !crate::channels::valid_name(&key) {
            return Err(format!("--channel: {key:?} is not a channel's name"));
        }
        let (Some(w), Some(h)) = (&cfg.wakes, &cfg.host) else {
            return Err("--channel goes with --wakes".into());
        };
        cfg.channel.key = key;
        cfg.channel.port = w.root.parent().and_then(|data| channels(data, &h.home));
    }
    cfg.jail = jail;
    cfg.vault = vault.map(|p| VaultClient::new(&p));
    cfg.said_token = std::env::var("CLIO_SAID_TOKEN")
        .ok()
        .filter(|t| t.len() >= 16);
    match memory_data {
        Some(data) => cfg.memory = Some(memory(&data, &memory_model)?),
        None if !memory_model.is_empty() => {
            return Err("--memory-model needs --memory-data".into());
        }
        None => {}
    }
    if let Some(p) = rules {
        let text = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
        cfg.rules = Some(serde_json::from_str(&text).map_err(|e| format!("rules: {e}"))?);
    }
    if let Ok(json) = std::env::var("CLIO_TOOLHOST_SCRUB_JSON") {
        let values: BTreeMap<String, String> =
            serde_json::from_str(&json).map_err(|e| format!("CLIO_TOOLHOST_SCRUB_JSON: {e}"))?;
        let s = Scrubber::new(Arc::new(SystemClock));
        for (name, value) in values {
            s.add(&name, &value);
        }
        cfg.scrubber = Some(s);
    }
    let where_ = if cfg.host.is_some() {
        "bash on the real machine, Clio's folders masked; the launcher"
    } else {
        "bash in the jail; the jail"
    };
    // A session that ended badly left its background commands' files, and this service numbers
    // its own from 1 again. Here and not in `ToolHost::new`: an approval builds a second
    // `ToolHost` over this folder while this service's commands run.
    crate::jobs::remove_outputs(&cfg.run_dir);
    let host = Arc::new(ToolHost::new(cfg)?);
    // What the judge missed at the door is read here, later (`late`).
    host.start_reader();
    match host.exec_available() {
        Ok(()) => eprintln!("clio-toolhost: exec ({where_} passed its self-test) is available"),
        Err(why) => eprintln!("clio-toolhost: exec (bash) is NOT offered: {why}"),
    }
    let server = Server::start(host.clone(), &dir)?;
    println!("READY {}", server.path().display());
    // Runs until the parent closes our stdin or dies.
    let mut sink = Vec::new();
    let _ = std::io::stdin().read_to_end(&mut sink);
    // A command still running is stopped, and its log line written, before the process goes.
    host.stop(std::time::Duration::from_secs(2));
    drop(server);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Clio's ssh agent is a host-mode setting: asked for without the host, nothing starts.
    #[test]
    fn host_ssh_needs_the_host() {
        let args = ["--socket-dir", "/nowhere", "--host-ssh", "/nowhere/ssh"];
        let e = run(args.iter().map(|s| (*s).to_owned()).collect()).unwrap_err();
        assert_eq!(e, "the --host-* options need --host-home");
    }

    // S-75: a review, a round and a subagent never get Clio's ssh agent: a tool host asked for
    // both does not start.
    #[test]
    fn host_ssh_is_never_a_reviews_a_rounds_or_a_subagents() {
        for extra in [
            &["--review"][..],
            &["--unattended"],
            &["--child", "read"],
            &["--child", "write"],
        ] {
            let mut args: Vec<String> = ["--socket-dir", "/nowhere", "--host-home", "/nowhere"]
                .iter()
                .chain(["--host-ssh", "/nowhere/ssh"].iter())
                .chain(extra)
                .map(|s| (*s).to_owned())
                .collect();
            assert_eq!(run(args.clone()).unwrap_err(), SSH_NOT_HERE, "{extra:?}");
            args.retain(|a| a != "--host-ssh" && a != "/nowhere/ssh");
            assert_ne!(run(args).unwrap_err(), SSH_NOT_HERE, "{extra:?}");
        }
    }

    // S-82: wakes are the person's conversation's, in host mode, with the away switch; a tool
    // host asked for them any other way does not start.
    #[test]
    fn wakes_are_the_persons_conversations_alone() {
        let run = |extra: &[&str]| {
            let args = [
                "--socket-dir",
                "/nowhere",
                "--work",
                "/nowhere",
                "--scratch",
                "/nowhere",
            ]
            .iter()
            .chain(["--run-dir", "/nowhere"].iter())
            .chain(extra)
            .map(|s| (*s).to_owned())
            .collect();
            run(args).unwrap_err()
        };
        assert_eq!(
            run(&["--wakes", "/w"]),
            "--wakes and --away-off go together"
        );
        assert_eq!(
            run(&["--away-off", "/o"]),
            "--wakes and --away-off go together"
        );
        for extra in [&["--review"][..], &["--unattended"], &["--child", "write"]] {
            let mut a = vec!["--wakes", "/w", "--away-off", "/o"];
            a.extend(extra);
            assert_eq!(run(&a), WAKES_ALONE, "{extra:?}");
        }
        assert_eq!(
            run(&["--wakes", "/w", "--away-off", "/o"]),
            "--wakes needs host mode (--host-home)"
        );
    }

    // S-85: suggestions are the person's conversation's, in host mode; a tool host asked for them
    // any other way does not start.
    #[test]
    fn suggestions_are_the_persons_conversations_alone() {
        let run = |extra: &[&str]| {
            let args = [
                "--socket-dir",
                "/nowhere",
                "--work",
                "/nowhere",
                "--scratch",
                "/nowhere",
                "--run-dir",
                "/nowhere",
            ]
            .iter()
            .chain(extra)
            .map(|s| (*s).to_owned())
            .collect();
            run(args).unwrap_err()
        };
        for extra in [&["--review"][..], &["--unattended"], &["--child", "write"]] {
            let mut a = vec!["--suggestions", "/s.json"];
            a.extend(extra);
            assert_eq!(run(&a), SUGGESTIONS_ALONE, "{extra:?}");
        }
        assert_eq!(
            run(&["--suggestions", "/s.json"]),
            "--suggestions needs host mode (--host-home)"
        );
    }

    // S-71: a cap on calls to connectors is a round's alone, and a number.
    #[test]
    fn mcp_calls_is_a_rounds_alone() {
        let run = |extra: &[&str]| {
            let args = ["--socket-dir", "/nowhere", "--work", "/nowhere"]
                .iter()
                .chain(extra)
                .map(|s| (*s).to_owned())
                .collect();
            run(args).unwrap_err()
        };
        assert_eq!(run(&["--mcp-calls", "40"]), MCP_CALLS_ROUND);
        assert_eq!(
            run(&["--mcp-calls", "many", "--unattended"]),
            "--mcp-calls takes a number of calls"
        );
        // With `--unattended` it is taken: what fails next is another requirement.
        let e = run(&["--mcp-calls", "40", "--unattended"]);
        assert!(e != MCP_CALLS_ROUND && !e.starts_with("--mcp-calls"), "{e}");
    }
    // S-83: notifications are the person's conversation's, in host mode, through the notifier the
    // brain names, with only the desktop's variables; a tool host asked any other way does not start.
    #[test]
    fn notifications_are_the_persons_conversations_alone() {
        let run = |extra: &[&str]| {
            let args = [
                "--socket-dir",
                "/nowhere",
                "--work",
                "/nowhere",
                "--scratch",
                "/nowhere",
            ]
            .iter()
            .chain(["--run-dir", "/nowhere"].iter())
            .chain(extra)
            .map(|s| (*s).to_owned())
            .collect();
            run(args).unwrap_err()
        };
        for extra in [&["--review"][..], &["--unattended"], &["--child", "write"]] {
            let mut a = vec!["--notify", "/usr/bin/notify-send"];
            a.extend(extra);
            assert_eq!(run(&a), NOTIFY_ALONE, "{extra:?}");
        }
        assert_eq!(
            run(&["--notify", "/usr/bin/notify-send"]),
            "--notify needs host mode (--host-home)"
        );
        assert_eq!(
            run(&["--notify-env", "XDG_RUNTIME_DIR=/run/user/1"]),
            "--notify-env and --notify-web go with --notify"
        );
        // Only the desktop's variables: the notifier is never handed anything else.
        for bad in [
            "LD_PRELOAD=/x.so",
            "PATH=/tmp",
            "DBUS_SESSION_BUS_ADDRESS",
            "=x",
        ] {
            assert!(
                run(&["--notify", "/n", "--notify-env", bad])
                    .starts_with("--notify-env takes NAME=VALUE"),
                "{bad}"
            );
        }
    }
}
