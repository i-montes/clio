//! `clio`: use Clio for real on this machine. The agent works on a COPY of your project; you
//! decide what goes back to the original. See `docs/usage.md`.
#![cfg_attr(test, allow(clippy::disallowed_methods))]

mod cli;

use std::io::IsTerminal;

use cli::chat;
use cli::home::{Dirs, Mode};
use cli::{Args, Res, apply, connect, debug, doctor, home, memory, pending, pi, runs, tui, vault};

const USAGE: &str = "clio: a personal agent that works on your machine (or on a copy of your project)

  clio [--debug] [--harness pi|builtin] [--host|--copy] [--new]
                                              opens the interface (in a terminal); --debug or CLIO_DEBUG=1: debug mode;
                                              with Pi installed it reopens the last conversation (--new: a new one) and has
                                              the sessions next to the chat (CLIO_HARNESS=builtin turns that off);
                                              --host: the tools act on the real machine (the default), --copy: on a copy
                                              (they override \"mode\" in config.json)
  clio setup                                  the guided installer: installs, updates, repairs or removes Clio
                                              (clio setup --help for its flags)
  clio update [--check]                       brings Clio, Pi, its Node, clio-memory and the shipped skills up to date;
                                              --check only says whether a newer release exists
  clio init                                   creates ~/.config/clio, ~/.local/share/clio and the runtime folder
  clio run [--workspace DIR] [--max-steps N] [--allow-broad] [--debug] [--harness pi|builtin] [--host|--copy] \"instruction\"
                                              --workspace DIR: on a copy of DIR (does not go with --host)
  clio diff <id>                              what the agent changed, against the original
  clio apply <id> [--force]                   puts the changes into the original (asks first)
  clio undo <id> [--force]                    returns the original to how it was before apply;
                                              in a host session, undoes the files it changed
  clio pending [--json]                       what waits for your approval (host mode)
  clio approve <id> [--yes] | clio reject <id>
                                              runs it exactly as it was set aside, or drops it (a skill
                                              is printed whole and asked about first; --yes skips that);
                                              a yes also lets Clio act without asking for approvals.grant_hours
  clio grant [off]                            the permission window: how long is left and what it approved;
                                              off closes it now
  clio bypass [off]                           bypass: whether it is on and what Clio approved by herself
                                              under it; off turns it off (only the chat's /bypass on turns it on)
  clio actions [--run <id>] [--json]          the log of what Clio ran and changed on the machine
  clio usage [--days N] [--json]              what Clio spent today, in 7 days and this month, by source and by model;
                                              --days N: those of the last N days, and each day
  clio skills [off|on|undo|remove <name>]     Clio's skills: list them, turn one off or on, undo a change, remove one
  clio skills add <source> [name…] [--show]   add skills from a folder or owner/repo[@branch-or-tag] on GitHub,
                                              each on your yes at a terminal; --show prints their files, adds nothing
  clio services [show|on|off|undo|remove|run|logs <name>] | enable | disable | daemon [--plist]
                                              Clio's services (programs run on a schedule): list them, look at one,
                                              turn one off or on, run one now; enable/disable the timer that runs them
  clio round [now]                            the round (Clio looks by herself at what she watches, from the
                                              services timer): the last rounds and what each told; now: one now
  clio away [stop|off|on]                     Clio going on by herself in a conversation while you are not at the chat:
                                              the last runs and what each did; stop: the one working now; off/on
  clio wakes [list | cancel <id> | show <id>] the wakes Clio set herself, in every conversation: list them,
                                              cancel one, read one's note
  clio tasks [list [--all] | show|done|cancel <id>] the person's board: what Clio works on, what waits for
                                              you; done/cancel close a task (and cancel its wake)
  clio --canal <name>                         the chat, in that channel (principal: your main conversation)
  clio channels [list [--all] | new <name> [--purpose <text>] | rename <name> <new> | archive <name> | unarchive <name> | delete <name> --yes]
                                              principal and Clio's channels; delete (only yours) sends a channel's
                                              sessions to the trash and keeps its memories and tasks
  clio mcp [list | get [--schema]|on|off|confirm|remove|logs <name> | allow|ask <name> <tool> | add [<name>]] [--yes]
  clio mcp add <name> <url> [-t http|sse] [-H \"<header>: <value>\" | --bearer] [--client-id <id> [--callback-port <port>]]
  clio mcp add <name> -- npx -y <package>@<version> [args…] | add-json <name> <json|->
  clio mcp login <name> [--client-id <id> [--callback-port <port>]] [--no-browser] | logout <name>
                                              MCP servers (the model proposed or you added, and you approved): list them,
                                              confirm their tools, turn one on or off, set a tool free or ask;
                                              add: Clio's catalog, and installs one of it (the box, then its token);
                                              add <name> <url>: proposes a remote server by its https address (the words
                                              of Claude Code and Codex; a key or a client's secret is never an argument:
                                              the box asks for it); -- npx: an npm package at an exact version
  clio runs [--all] [--json] | clio show <id> [--json]
  clio connect opencode|claude|anthropic-api [--model M] [--new-key]
  clio connect claude --own      with your own Claude Code: its session and its skills
                                              picks the model (opencode, your Claude subscription or the Anthropic API) and keeps its key in the vault
  clio vault start|stop|status|put NAME --dest TOOL:DOMAIN|list|revoke NAME
                                              (stop also stops Clio's ssh agent)
  clio ssh reload                             Clio's ssh agent: every key out and in again, asking each passphrase
  clio memory search|list|show|remember|promote|archive|feedback|export|stats
                                              what Clio remembers (clio memory --help)
  clio sessions restore [id]                  the conversations you deleted are kept 30 days in the trash: lists them,
                                              or brings one back to the sessions folder
  clio doctor [--json]                        checks permissions, key, sockets and the machine
  clio web [--no-browser] [--logout]          Clio's page in your browser, on 127.0.0.1 while it runs (at a terminal);
                                              --no-browser only prints its address; --logout closes every session of it
  clio --version                              the version
  clio pi doctor|install|sessions [--json]    Pi (the agent's harness): status, installation, sessions

No color: NO_COLOR=1 or TERM=dumb. Debug: --debug, CLIO_DEBUG=1 or Ctrl-D in the interface. More: docs/usage.md";

fn pending_arg(args: Args) -> Res<String> {
    let mut rest = args.rest()?;
    if rest.len() != 1 {
        return Err("missing the id of what was set aside (see `clio pending`)".into());
    }
    Ok(rest.remove(0))
}

fn id_arg(args: Args) -> Res<String> {
    let mut rest = args.rest()?;
    if rest.len() != 1 {
        return Err("missing the run id (see `clio runs`)".into());
    }
    Ok(rest.remove(0))
}

/// The harness, and host mode (asked for, or the configuration's) only with Pi: the builtin loop
/// has no host mode.
fn harness_for(flag: Option<&str>, mode: Option<Mode>, dirs: &Dirs) -> Res<chat::Harness> {
    let h = chat::resolve(flag, dirs)?;
    let host = match mode {
        Some(m) => m == Mode::Host,
        None => home::Config::load(dirs).is_ok_and(|c| c.mode == Mode::Host),
    };
    if host && h == chat::Harness::Builtin {
        return Err("host mode needs Pi (clio pi install), or use --copy".into());
    }
    Ok(h)
}

fn dispatch(argv: Vec<String>) -> Res<i32> {
    let mut it = argv.into_iter().peekable();
    // `clio` alone, or with only its own flags, opens the interface.
    if it.peek().is_none_or(|a| {
        matches!(
            a.as_str(),
            "--debug" | "--harness" | "--host" | "--copy" | "--new" | "--canal"
        )
    }) {
        let mut args = Args::new(it.collect());
        let dbg = args.flag("--debug") || debug::env_enabled();
        let harness = args.value("--harness")?;
        let mode = Mode::from_flags(args.flag("--host"), args.flag("--copy"))?;
        let new = args.flag("--new");
        // A channel (S-90): its current session, or its first.
        let channel = args.value("--canal")?;
        // Its key or its name, found when it opens (never a path).
        if channel
            .as_deref()
            .is_some_and(|c| !clio_toolhost::channels::valid_display(c.trim()))
        {
            return Err("--canal <channel>: its key or its name, in one line".into());
        }
        if !args.rest()?.is_empty() {
            return Err("--debug, --harness, --host, --copy, --new and --canal go alone (they open the interface) or after a command: clio run --debug \"...\"".into());
        }
        if std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
            let dirs = Dirs::from_env()?;
            cli::words::init(&dirs);
            let h = harness_for(harness.as_deref(), mode, &dirs)?;
            vault::start_before_chat(&dirs);
            return tui::run(dirs, dbg, h, mode, (new, channel));
        }
        println!("{USAGE}");
        return Ok(0);
    }
    let Some(cmd) = it.next() else {
        return Ok(0);
    };
    let mut args = Args::new(it.collect());
    if matches!(cmd.as_str(), "-h" | "--help" | "help") {
        println!("{USAGE}");
        return Ok(0);
    }
    if matches!(cmd.as_str(), "-V" | "--version" | "version") {
        println!("clio {}", env!("CARGO_PKG_VERSION"));
        return Ok(0);
    }
    if !matches!(
        cmd.as_str(),
        "init"
            | "setup"
            | "update"
            | "run"
            | "diff"
            | "apply"
            | "undo"
            | "runs"
            | "show"
            | "pending"
            | "approve"
            | "reject"
            | "grant"
            | "bypass"
            | "actions"
            | "usage"
            | "skills"
            | "services"
            | "round"
            | "away"
            | "wakes"
            | "tasks"
            | "channels"
            | "mcp"
            | "vault"
            | "connect"
            | "doctor"
            | "web"
            | "memory"
            | "sessions"
            | "pi"
            | "toolhost"
            | "pi-net"
            | "outside-guard"
            | "ssh"
            | "close-session"
    ) {
        eprintln!("clio: unknown command {cmd:?}\n\n{USAGE}");
        return Ok(2);
    }
    // Internal: the tool host of a Pi session, started by `clio` from its own executable.
    if cmd == "toolhost" {
        // The memory tools exist only here: the loose `clio-toolhost` binary has no memory.
        let memory = |data: &std::path::Path, model: &[std::path::PathBuf]| {
            // The project comes from `clio` (which decided it from the person's folder).
            let project = std::env::var("CLIO_MEMORY_PROJECT")
                .ok()
                .and_then(clio_brain::project::checked);
            // And the channel, also from `clio` (`CLIO_MEMORY_CHANNEL`).
            let channel = std::env::var(clio_brain::memory_link::CHANNEL_ENV).ok();
            let mut port = clio_brain::memory_port::LinkPort::new(data, model)
                .in_project(project)
                .in_channel(channel);
            // Only when `clio` started this service with Jev on: it then decides what becomes of
            // each proposal; without it every proposal waits for the person.
            if let Some(judge) = cli::jev::judge_from_env() {
                port = port.with_judge(judge);
            }
            Ok(std::sync::Arc::new(port) as std::sync::Arc<dyn clio_toolhost::MemoryPort>)
        };
        // The MCP servers (S-70): started by the person's `clio`, in a service's jail.
        let mcp = |m: clio_toolhost::cli::McpDirs| {
            let dirs = Dirs {
                runs: m.data.join("runs"),
                config: m.config,
                data: m.data,
                runtime: Some(m.runtime),
                home: m.home,
            };
            cli::mcp_servers::Port::new(dirs, m.node)
                .map(|p| std::sync::Arc::new(p) as std::sync::Arc<dyn clio_toolhost::mcp::McpPort>)
        };
        // What it cannot read itself of the conversations (S-90): this `clio`'s.
        let channels = |data: &std::path::Path, home: &std::path::Path| {
            Some(cli::channels::Port::of(data, home))
        };
        return clio_toolhost::cli::run_with(args.into_raw(), &memory, &mcp, &channels).map(|()| 0);
    }
    // Internal: inside Pi's jail, the forwarder to the egress proxy that starts Pi (ADR 0009).
    if cmd == "pi-net" {
        return clio_brain::pi::net::forward_main(args.into_raw());
    }
    // Internal: what stops a run from outside past its time where there is no systemd-run.
    if cmd == "outside-guard" {
        return cli::outside::guard::main(args.into_raw());
    }
    let dirs = Dirs::from_env()?;
    cli::words::init(&dirs);
    debug::log_panics(&dirs, &cmd);
    match cmd.as_str() {
        "init" => {
            args.rest()?;
            home::init(&dirs)?;
            // The skill that makes skills, when it is missing (S-68).
            cli::skills::ensure(&dirs)?;
        }
        "run" => {
            let asked = args.value("--workspace")?;
            let workspace = asked.clone().map_or_else(
                || std::env::current_dir().map_err(|e| e.to_string()),
                |w| Ok(w.into()),
            )?;
            let max_steps = args
                .value("--max-steps")?
                .map(|n| n.parse::<u32>().map_err(|e| format!("--max-steps: {e}")))
                .transpose()?;
            let allow_broad = args.flag("--allow-broad");
            let dbg = args.flag("--debug") || debug::env_enabled();
            // Pi when it is installed (the bench: 57/66 against 55/66 for the builtin loop, and no
            // JSON-in-text protocol failures), the builtin loop otherwise or with --harness builtin.
            let harness = args.value("--harness")?;
            let mut mode = Mode::from_flags(args.flag("--host"), args.flag("--copy"))?;
            // A folder named is a request for a copy of it: host mode has no folder.
            if asked.is_some() {
                if mode == Some(Mode::Host) {
                    return Err(
                        "--workspace is a copy of that folder: it does not go with --host".into(),
                    );
                }
                mode = Some(Mode::Copy);
            }
            let instruction = args.rest()?.join(" ");
            if instruction.trim().is_empty() {
                return Err(
                    "missing the instruction: clio run [--workspace DIR] \"what to do\"".into(),
                );
            }
            if harness_for(harness.as_deref(), mode, &dirs)? == chat::Harness::Pi {
                return chat::run::run(dirs, workspace, &instruction, mode, dbg);
            }
            return runs::run(
                &dirs,
                &runs::RunOpts {
                    workspace,
                    max_steps,
                    allow_broad,
                    instruction,
                    adapter_key: true,
                },
                dbg,
            );
        }
        "diff" => runs::diff(&dirs, &id_arg(args)?)?,
        "apply" => {
            let (force, yes) = (args.flag("--force"), args.flag("--yes"));
            apply::apply(&dirs, &id_arg(args)?, force, yes)?;
        }
        "undo" => {
            let force = args.flag("--force");
            apply::undo(&dirs, &id_arg(args)?, force)?;
        }
        "runs" => {
            let (all, json) = (args.flag("--all"), args.flag("--json"));
            args.rest()?;
            runs::list(&dirs, all, json)?;
        }
        "show" => {
            let json = args.flag("--json");
            runs::show(&dirs, &id_arg(args)?, json)?;
        }
        "pending" => {
            let json = args.flag("--json");
            args.rest()?;
            pending::show(&dirs, json)?;
        }
        "approve" => {
            let yes = args.flag("--yes");
            pending::approve_cmd(&dirs, &pending_arg(args)?, yes)?;
        }
        "reject" => pending::reject_cmd(&dirs, &pending_arg(args)?)?,
        "grant" => {
            let rest = args.rest()?;
            let off = match rest.as_slice() {
                [] => false,
                [o] if o == "off" => true,
                _ => return Err("usage: clio grant [off]".into()),
            };
            pending::grant_cmd(&dirs, off)?;
        }
        "bypass" => {
            let rest = args.rest()?;
            let arg = match rest.as_slice() {
                [] => None,
                [a] => Some(a.as_str()),
                _ => return Err("usage: clio bypass [off]".into()),
            };
            pending::bypass_cmd(&dirs, arg)?;
        }
        "actions" => {
            let (json, run) = (args.flag("--json"), args.value("--run")?);
            args.rest()?;
            pending::actions(&dirs, run.as_deref(), json)?;
        }
        "usage" => cli::usage::cmd(&dirs, args)?,
        "skills" => {
            let yes = args.flag("--yes");
            let show = args.flag("--show");
            let mut rest = args.rest()?;
            if yes {
                rest.push("--yes".into());
            }
            if show {
                rest.push("--show".into());
            }
            cli::skills::cmd(&dirs, &rest)?;
        }
        "services" => {
            let yes = args.flag("--yes");
            // `run-now <name> --by person|clio`, as `start_detached` starts it in a scope.
            let by = args.value("--by")?;
            let mut rest = args.rest()?;
            if yes {
                rest.push("--yes".into());
            }
            if let Some(by) = by {
                rest.extend(["--by".into(), by]);
            }
            cli::services::cmd(&dirs, &rest)?;
        }
        "round" => cli::round::cmd(&dirs, &args.rest()?)?,
        "away" => cli::away::cmd(&dirs, &args.rest()?)?,
        "wakes" => cli::wakes::cmd(&dirs, &args.rest()?)?,
        "tasks" => cli::tasks::cmd(&dirs, &args.rest()?)?,
        "channels" => cli::channels::cmd(&dirs, &args.into_raw())?,
        // Its own words (Claude Code's and Codex's options, `--` before a package's command).
        "mcp" => cli::mcp_servers::cmd(&dirs, &args.into_raw())?,
        "setup" => {
            if args.flag("--help") {
                println!("{}", cli::setup::USAGE);
                return Ok(0);
            }
            return cli::setup::run(&dirs, args.into_raw());
        }
        "update" => return cli::update::run(&dirs, args.into_raw()),
        "vault" => return vault::run(&dirs, args.into_raw()),
        "ssh" => cli::ssh::run(&dirs, args.into_raw())?,
        "connect" => return connect::run(&dirs, args.into_raw()),
        "memory" => return memory::run(&dirs, args.into_raw()),
        "pi" => return pi::run(&dirs, args.into_raw()),
        "sessions" => return cli::sessions::run(&dirs, &args.into_raw()),
        // Internal: started by the chat that closed a conversation, to save its summary while
        // the person has their terminal back.
        "close-session" => {
            let mut rest = args.rest()?;
            if rest.len() != 1 {
                return Err("close-session takes the session's file".into());
            }
            cli::chat::local::close_handed(std::sync::Arc::new(dirs), &rest.remove(0))?;
        }
        "doctor" => {
            let json = args.flag("--json");
            args.rest()?;
            return Ok(i32::from(!doctor::doctor(&dirs, json)));
        }
        "web" => return cli::web::run(&dirs, args.into_raw()),
        _ => unreachable!("checked above"),
    }
    Ok(0)
}

fn main() {
    // Every program Clio starts gets a session of its own: on macOS through this binary.
    if let Some(code) = clio_core::child::session_main() {
        std::process::exit(code);
    }
    // `ssh-add` runs this binary as its askpass (Clio's ssh agent): it answers and ends there.
    if let Some(code) = clio_toolhost::ssh::agent::askpass_main() {
        std::process::exit(code);
    }
    // macOS's jail may run this binary to kill what a jail left (and sweeps what a dead one did).
    let marks = cli::home::Dirs::from_env()
        .ok()
        .map(|d| d.data)
        .filter(|d| d.is_dir())
        .map(|d| d.join("jail-marks"));
    if let Some(code) = clio_node::jail::at_start(marks) {
        std::process::exit(code);
    }
    // Granite refuses ONNX Runtime with its telemetry on: run again with it off. Returns only if
    // that could not be done, and then the memory goes on without Granite.
    let _ = clio_memory::private_runtime();
    match dispatch(std::env::args().skip(1).collect()) {
        Ok(code) => std::process::exit(code),
        Err(e) => {
            eprintln!("{}", error_line(&e));
            std::process::exit(1);
        }
    }
}

/// What the person sees when a command fails. An error can carry a file name, and the names in a
/// working copy are whatever the model (or a hostile project) made them: an escape sequence in one
/// would otherwise reach the terminal (write the clipboard, clear the screen).
fn error_line(e: &str) -> String {
    format!("clio: {}", cli::tui::sanitize::multiline(e))
}

#[cfg(test)]
mod tests {
    use super::error_line;

    // S-72: every command of `clio` is classified for the model's `bash`: the person's own are
    // kept for them, under bypass too (`clio_toolhost::ask::persons_own`); the others are free.
    // Walks the dispatcher's own list, so a command added without a decision here fails.
    #[test]
    fn every_clio_command_is_decided_for_the_models_bash() {
        let src = include_str!("main.rs");
        let from = src
            .find("    if !matches!(\n        cmd.as_str(),")
            .unwrap();
        let list = &src[from..from + src[from..].find(") {").unwrap()];
        let commands: Vec<&str> = list.split('"').skip(1).step_by(2).collect();
        assert!(commands.len() > 20, "{commands:?}");
        let own = [
            "init",
            "setup",
            "update",
            "run",
            "apply",
            "undo",
            "approve",
            "reject",
            "bypass",
            "web",
            "services",
            "round",
            "away",
            "wakes",
            "tasks",
            "channels",
            "mcp",
            "vault",
            "connect",
            "memory",
            "toolhost",
            "pi-net",
            "outside-guard",
            "ssh",
            "close-session",
        ];
        // Decided at the second level, below.
        let split = ["skills", "pi", "sessions"];
        let free = [
            "diff", "runs", "show", "pending", "grant", "actions", "usage", "doctor",
        ];
        for c in &commands {
            let line = format!("clio {c} x");
            if own.contains(c) {
                assert!(clio_toolhost::ask::persons_own(&line), "{c}");
            } else if free.contains(c) {
                assert!(!clio_toolhost::ask::persons_own(&line), "{c}");
            } else if !split.contains(c) {
                panic!("clio {c}: decide whether it is the person's own (ask::persons_own)");
            }
        }
        assert_eq!(
            commands.len(),
            own.len() + split.len() + free.len(),
            "{commands:?}"
        );
        // The second level, from each command's own definition: a subcommand added later fails
        // here until it is decided.
        let levels: [(&str, &str, &str, &[&str]); 7] = [
            (
                "skills",
                include_str!("cli/skills.rs"),
                "pub fn cmd(",
                &["list"],
            ),
            (
                "pi",
                include_str!("cli/pi.rs"),
                "pub fn run(",
                &["doctor", "sessions"],
            ),
            (
                "sessions",
                include_str!("cli/sessions.rs"),
                "pub fn run(",
                &[],
            ),
            (
                "mcp",
                include_str!("cli/mcp_servers.rs"),
                "pub fn cmd(",
                &[],
            ),
            (
                "services",
                include_str!("cli/services.rs"),
                "pub fn cmd(",
                &[],
            ),
            ("vault", include_str!("cli/vault.rs"), "pub fn run(", &[]),
            (
                "memory",
                include_str!("cli/memory.rs"),
                "pub fn run(",
                &[
                    "help",
                    "search",
                    "list",
                    "show",
                    "identity",
                    "review",
                    "history",
                    "context",
                    "conflicts",
                    "review-due",
                    "timeline",
                    "stats",
                    "project",
                    "projects",
                ],
            ),
        ];
        for (cmd, src, from, free) in levels {
            let subs = arms(src, from);
            assert!(!subs.is_empty(), "clio {cmd}: no subcommands found");
            for sub in subs {
                let line = format!("clio {cmd} {sub} x");
                assert_eq!(
                    clio_toolhost::ask::persons_own(&line),
                    !free.contains(&sub.as_str()),
                    "{line}: decide whether it is the person's own (ask::persons_own)"
                );
            }
        }
        // Alone, `skills` lists, `pi` says how to use it, and `sessions restore` lists the trash.
        for line in [
            "clio skills",
            "clio pi",
            "clio sessions",
            "clio sessions restore",
        ] {
            assert!(!clio_toolhost::ask::persons_own(line), "{line}");
        }
    }

    /// The words a command's dispatcher matches (`"x" =>`, `Some("x") =>`, `"x" | …`, `c == "x"`)
    /// in the body of the function that starts with `from`.
    fn arms(src: &str, from: &str) -> Vec<String> {
        let at = src.find(from).unwrap();
        let body = &src[at..at + src[at..].find("\n}\n").unwrap()];
        let parts: Vec<&str> = body.split('"').collect();
        let mut out: Vec<String> = Vec::new();
        for i in (1..parts.len()).step_by(2) {
            let word = parts[i];
            let after = parts
                .get(i + 1)
                .map_or("", |a| a.trim_start_matches(')').trim_start());
            let arm = after.starts_with("=>")
                || after.starts_with('|')
                || parts[i - 1].trim_end().ends_with("==");
            if arm
                && !word.is_empty()
                && word.chars().all(|c| c.is_ascii_lowercase() || c == '-')
                && !out.iter().any(|o| o == word)
            {
                out.push(word.to_owned());
            }
        }
        out
    }

    // S-36 (second audit, finding 2): an error that names a file never carries terminal control.
    #[test]
    fn an_error_with_a_hostile_file_name_reaches_the_terminal_without_escapes() {
        let hostile = "could not read a\u{1b}]52;c;ZXZpbA==\u{7}\u{1b}[2J.txt: permission denied";
        let shown = error_line(hostile);
        assert!(
            !shown.chars().any(|c| c.is_control() && c != '\n'),
            "{shown:?}"
        );
        assert!(shown.starts_with("clio: could not read a"), "{shown:?}");
        assert!(shown.ends_with("permission denied"), "{shown:?}");
        // A plain error is untouched, and a second line stays a second line.
        assert_eq!(
            error_line("missing the id\nwith help"),
            "clio: missing the id\nwith help"
        );
    }

    /// Jev on the relations bench of clio-memory (needs the vault open and Jev on): for each
    /// memory's 5 nearest by Granite, what Jev says, against the pairs a person marked.
    /// `ORT_DISABLE_TELEMETRY=1 CLIO_BENCH_RELATIONS=<absolute path to clio-memory>/bench/relations cargo test -p clio-brain --bin clio
    /// jev_relations_on_the_bench -- --ignored --nocapture`
    #[test]
    #[ignore = "asks Jev over the network; needs the vault open"]
    fn jev_relations_on_the_bench() {
        use std::collections::{BTreeMap, BTreeSet};
        use std::path::{Path, PathBuf};
        use std::sync::Arc;

        use clio_brain::memory_judge::MemoryJudge;
        use clio_memory::agent::EmbedModel;
        use clio_vault::VaultClient;

        let bench = PathBuf::from(std::env::var("CLIO_BENCH_RELATIONS").unwrap());
        let lines = |p: &Path| -> Vec<serde_json::Value> {
            std::fs::read_to_string(p)
                .unwrap()
                .lines()
                .filter(|l| !l.trim().is_empty())
                .map(|l| serde_json::from_str(l).unwrap())
                .collect()
        };
        let mems: Vec<(i64, String)> = lines(&bench.join("../embeddings/memories.jsonl"))
            .into_iter()
            .chain(lines(&bench.join("extra.jsonl")))
            .map(|m| {
                (
                    m["id"].as_i64().unwrap(),
                    m["text"].as_str().unwrap().to_owned(),
                )
            })
            .collect();
        let gold: BTreeMap<(i64, i64), String> = lines(&bench.join("pairs.jsonl"))
            .into_iter()
            .map(|p| {
                let (a, b) = (p["a"].as_i64().unwrap(), p["b"].as_i64().unwrap());
                ((a.min(b), a.max(b)), p["rel"].as_str().unwrap().to_owned())
            })
            .collect();

        let dirs = super::Dirs::from_env().unwrap();
        let home = dirs.home.clone();
        let model = EmbedModel::with_dirs(clio_brain::memory_link::MemoryLink::model_dirs(&home))
            .get()
            .unwrap()
            .unwrap();
        assert!(
            model.model_id().starts_with("granite"),
            "{}",
            model.model_id()
        );
        let texts: Vec<&str> = mems.iter().map(|(_, t)| t.as_str()).collect();
        let v = model.embed(&texts).unwrap();
        let dot = |a: &[f32], b: &[f32]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f32>();
        let mut cands = BTreeSet::new();
        for i in 0..mems.len() {
            let mut order: Vec<usize> = (0..mems.len()).filter(|&j| j != i).collect();
            order.sort_by(|&x, &y| dot(&v[i], &v[y]).total_cmp(&dot(&v[i], &v[x])));
            for &j in &order[..5] {
                cands.insert((i.min(j), i.max(j)));
            }
        }

        let cfg = super::cli::home::Config::load(&dirs).unwrap();
        let jev = super::cli::jev::client(&dirs, &cfg.jev).expect("Jev is off");
        let socket = super::cli::vault::gateway_socket(&dirs).unwrap();
        let vault = VaultClient::new(&socket);
        let judge = MemoryJudge::new(
            jev,
            Arc::new(move |t| vault.scrub(t).map_err(|e| e.to_string())),
        );

        // Per type Jev says: (said, of them right); per gold type: (gold among the candidates, found).
        let mut said: BTreeMap<String, (u32, u32)> = BTreeMap::new();
        let mut found: BTreeMap<String, (u32, u32)> = BTreeMap::new();
        for &(i, j) in &cands {
            // The later memory is the one being saved, as in `propose`.
            let ((a, ta), (b, tb)) = (&mems[i], &mems[j]);
            let (new, old) = if a > b { (ta, tb) } else { (tb, ta) };
            let verdict = judge.relation(new, old);
            let (name, sure) = match verdict {
                Some((r, sure)) => (r.label().to_owned(), sure),
                None => ("none".to_owned(), 0.0),
            };
            let truth = gold.get(&(*a.min(b), *a.max(b)));
            let e = said.entry(name.clone()).or_default();
            e.0 += 1;
            e.1 += u32::from(truth.is_some_and(|t| *t == name));
            if let Some(t) = truth {
                let f = found.entry(t.clone()).or_default();
                f.0 += 1;
                f.1 += u32::from(*t == name);
                println!("m{a}–m{b}: marked {t}, Jev {name} {sure:.2}");
            } else if name != "none" {
                println!("m{a}–m{b}: unmarked, Jev {name} {sure:.2}");
            }
        }
        println!("\n{} candidates", cands.len());
        println!("Jev says | times | hits (precision)");
        for (k, (n, ok)) in &said {
            println!(
                "{k} | {n} | {ok} ({:.0} %)",
                100.0 * f64::from(*ok) / f64::from(*n)
            );
        }
        println!("\nmarked | among candidates | Jev says it (coverage)");
        for (k, (n, ok)) in &found {
            println!(
                "{k} | {n} | {ok} ({:.0} %)",
                100.0 * f64::from(*ok) / f64::from(*n)
            );
        }
    }
}
