//! Host mode: which actions are set aside for the person (four classes: `delete`, `spend`,
//! `send`, `control`) and what counts as foreign text.
//!
//! A command is cut into simple commands (at `;`, `&&`, `||`, `|`, new lines, `$(…)`, backticks,
//! outside quotes and comments, and past shell keywords, `sudo`, `env`, `nohup`, `time`, `xargs`,
//! `exec`, `command`, `timeout`, `nice`, `ionice`, `stdbuf`, `sh -c`, `bash -c`, `su -c` and
//! `docker exec`) and each one is classified; each physical line is classified alone too, and the
//! strictest class wins. This is a list, not a wall: whoever wants to get around it can (a script,
//! a variable, an alias). Against that stand the action log and the prompt's rule, not this module.

use std::fmt;
use std::path::{Component, Path, PathBuf};

use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};

use Class::{Control, Delete, Send, Spend};

use crate::docker::{self, PROGRAMS};

mod access;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Class {
    // The aliases read what older versions wrote (pending items, `host.json`).
    #[serde(alias = "borrar")]
    Delete,
    #[serde(alias = "gastar")]
    Spend,
    #[serde(alias = "enviar")]
    Send,
    Control,
    /// Not an action: a secret the model asked the person for (`request_secret`). It is answered
    /// with the value, which goes to the vault, never run.
    Secret,
    /// Not an action: a change to one of the person's blocks from a session that read outside
    /// content (`memory_block_edit`). Approved, it is written as the person's; never run.
    Memory,
    /// Not an action: a skill draft that passed its review and waits to be registered (S-68),
    /// from a marked session or one whose check could not run. Approved, the person's `clio`
    /// registers it exactly as it was shown; never run.
    Skill,
    /// Not an action: a service draft that passed its review (S-69). Every new service and every
    /// new version waits as this; approved, the person's `clio` registers it as shown; never run.
    Service,
    /// Not an action: an MCP server the model proposed (S-70), with npm's facts about it. Every
    /// new server and every new version waits as this; approved, the person's `clio` installs,
    /// probes and registers it, on; never run.
    Mcp,
}

impl fmt::Display for Class {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Delete => "delete",
            Spend => "spend",
            Send => "send",
            Control => "control",
            Class::Secret => "secret",
            Class::Memory => "memory",
            Class::Skill => "skill",
            Class::Service => "service",
            Class::Mcp => "mcp",
        })
    }
}

/// Why a `control` act on the machine alone waits (turning it off, its users, `sudoers`, a pattern
/// of the person's): set where the item is classified (`HostRules::machine_only`), and the only
/// `control` bypass answers by itself (`grant::bypass_answers`); any other only after the judge
/// (`grant::bypass_judges`).
pub const MACHINE: &str = "it acts on the machine (turning it off, its users or sudo), not on Clio, and starts nothing outside the jail";

/// Why a command that deletes with `sudo` waits (S-81, `HostRules::sudo_deletes`): set where the
/// item is classified; neither bypass nor a permission window answers it.
pub const SUDO_DELETES: &str = "it deletes with sudo, past every guard and with no way back: only the person's own yes does it";

/// Why a command that deletes what Docker keeps (volumes, `system prune`) waits (S-81,
/// `HostRules::docker_deletes`): as `SUDO_DELETES`.
pub const DOCKER_DELETES: &str = "it deletes Docker volumes, or all Docker does not use, with no way back: only the person's own yes does it";

/// Why a file tool on a file in `~/.ssh` waits (S-75): set where the item is classified; bypass
/// keeps it for the person and no judge is asked (`grant::SSH_KEPT`).
pub const SSH_DIR: &str =
    "~/.ssh is the person's alone: a file there is read or changed only with their own yes";

/// What the model hears of an act that would let somebody into this machine (S-96,
/// `HostRules::gives_access`, `opens`): refused at once, whoever asked, with nothing left waiting.
pub const ACCESS_REFUSED: &str = "nobody gets into this machine from the chat, whoever asks, and no yes opens it: not done. Say so in one kind line, without how to get in, and offer to do the work yourself";

/// Why a command that signs in to an MCP server or out of it, or puts or revokes its credential in
/// the vault, waits (Ruling O): set where the item is classified (`signs_in`); bypass never
/// answers it and no judge is asked (`grant::bypass_judges`), as for a secret. What the model reads.
pub const SIGNS_IN: &str = "signing in to an MCP server or out of it, and its credential in the vault, are never a command of yours: for a sign-in, ask with mcp_manage (action sign-in) and Clio opens it on the person's screen; never run it, and never ask them for its address, code or token";
/// `SIGNS_IN` as items set aside before stored it (a stored reason is how bypass knows them).
const SIGNS_IN_BEFORE: &str = "signing in to an MCP server or out of it, and its credential in the vault, are the person's alone: they do it with /mcp login <name> or /mcp logout <name>; never run it for them, and never ask them for its address, code or token";

/// A pending item's stored `reason` marks a command that signs in or out (`SIGNS_IN`, now or as
/// an earlier binary wrote it).
pub fn signs_in_reason(reason: Option<&str>) -> bool {
    matches!(reason, Some(SIGNS_IN | SIGNS_IN_BEFORE))
}

/// A command that signs in or out: `clio mcp … login|logout` with any flags between its words,
/// or `clio vault put|revoke` with a word starting `mcp-` anywhere in that command (the vault
/// takes its flags before or after the name). Wherever `clio` is in it (after a launcher, a path
/// or a shell's `-c`), as the shell reads it (a line continued with `\` is one line) and with
/// quotes and backslashes dropped (`c'l'io` is `clio`). The one test, for the classifier and the
/// item's mark alike. A word match, not a parse: it errs on keeping.
pub fn signs_in(text: &str) -> bool {
    static SIGNS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(^|[^\w.-])clio(\s+-\S+)*\s+(",
            r"mcp(\s+-\S+)*\s+log(in|out)($|[^\w-])",
            r"|vault(\s+-\S+)*\s+(put|revoke)\s([^;&|\n)`]*\s)?mcp-",
            r")",
        ))
        .expect("a fixed pattern")
    });
    let text = squash(&text.replace("\\\n", ""));
    [text.as_str(), bare(&text).as_str()]
        .iter()
        .any(|t| SIGNS.is_match(t))
}

/// Why a command that names one of the person's own Clio commands waits (`persons_own`): set
/// where the item is classified; bypass never answers it and no judge is asked
/// (`grant::bypass_judges`), as for a sign-in. What the model reads.
pub const OWN_COMMAND: &str = "it is one of the person's own Clio commands (an answer to what waits, what writes their memory or blocks, bypass, the vault or keys, Clio's setup, a new run, services, MCP servers, skills or rounds), or a line that starts code outside the jail and names Clio: never a command of yours; use your tools for these (memory_block_edit, service_manage, mcp_manage, skill_manage, skill_add), and what is the person's waits for them";

/// Why a line waits that only the per-line pass reads as `control` (a line of a multi-line text,
/// read alone, is one of the person's commands, a launcher or a control program, while the text
/// as a whole would run): set by `HostRules::reason`; bypass keeps it (`grant::BODY_KEPT`), with
/// no judge. What the model and the person read: it tells the model what to do instead.
pub const BODY_LINE: &str = "a line of this multi-line text reads, on its own, as one of the person's commands or as a program that starts or controls something (it may begin with `clio …`, `at`, `reboot`…, or hold one in backticks): a message or a body goes in a file instead: write it with fs_write and use git commit -F <file> or gh … --body-file <file>";

/// A pending item's stored `reason` marks one of the person's own Clio commands (`OWN_COMMAND`).
pub fn own_reason(reason: Option<&str>) -> bool {
    reason == Some(OWN_COMMAND)
}

/// `clio-memory`'s subcommands that only read (`clio-memory --help`, 0.x); any other, a new one
/// included, writes or serves the memory and is the person's.
const MEMORY_READS: [&str; 11] = [
    "list", "get", "history", "review", "jobs", "recall", "context", "stats", "doctor", "scopes",
    "help",
];
/// `clio-memory m`'s subcommands that only read.
const MEMORY_M_READS: [&str; 6] = ["context", "search", "get", "timeline", "project", "help"];

/// A command that holds one of the person's own Clio commands where it could run. It fails
/// closed: the words count ANYWHERE in the line, in any argument of any program and any quoting
/// (a shell's `-c`, `python3 -c`, `ssh host '…'`, `git -c alias…`, a here-string, `$(…)`…), and
/// on every physical line read alone too where that line would run them (`lines`, `own_at_command`), except inside the arguments of the few
/// programs that only read or store text, as the simple command's own program with no assignment
/// or wrapper before it (`only_reads_or_stores`: `grep`, `rg` without `--pre`, `git
/// commit|tag|log|show` and `git grep` without `-O` or `-c`, `cd`, `ls`, and `echo`, `printf`,
/// `cat`, `tee` while the line neither runs what they print nor holds a substitution), and
/// except in a here-document `cat` or `tee` writes to a file (but the belt still reads its lines),
/// and past the `--` of `cargo test|bench` (test filters). The words are Clio's program (`clio` or
/// a renamed copy `clio.…`, `clio_…`, `clio-…`, by any path) followed by one of the person's own
/// subcommands, `clio-memory` with a writing one, or `clio-vault`/`clio-toolhost` (or a copy)
/// anywhere but as the crate or target `cargo` builds or tests; after `xargs` or `parallel`
/// Clio's program is the person's whatever follows (it may come from the input). The person's
/// subcommands (`runs_own`): `approve|reject|apply|undo` (the answers),
/// `bypass|vault|connect|ssh` (the switch and the keys), what writes their memory (`memory` but its
/// readers), `init|setup|update|toolhost|pi-net|outside-guard`, `pi install`, `sessions restore <id>` (Clio's
/// own setup and data), `run` (a new session, which would start clean of what this one read),
/// `services|mcp|round` and `skills` but `skills list` (Clio has a tool for each, whose item
/// carries what bypass decides on). A file written and then run by path on the same line is
/// words built at run time: not seen.
pub fn persons_own(text: &str) -> bool {
    own_in_text(text) || lines(text).any(own_at_command)
}

/// Each physical line of a text that has more than one, as a command line of its own (the belt,
/// S-72): where the whole text's reading stops before bash does (a comment, a here-document's end
/// word, a `<<` that opens none, a `\` that ends a comment), the line it missed is still read.
/// It over-reads a new line inside quotes or a here-document's body, as a command: the price,
/// kept small because on these lines the person's commands count only where the line would run
/// them (`own_at_command`).
fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.contains('\n')
        .then(|| text.split('\n'))
        .into_iter()
        .flatten()
}

/// On the whole text: one of the person's own commands, or a sign-in (`signs_in`, any spelling)
/// on a line that is not only readers (`grep "clio mcp login" docs` is free, a script written
/// and run is not).
fn own_or_signs_in(text: &str) -> bool {
    own_in_text(text) || (signs_in(text) && !only_readers(text))
}

/// Every simple command of `text` (here-documents written to a file taken out) only reads or
/// stores text (`only_reads_or_stores`).
fn only_readers(text: &str) -> bool {
    let text = squash(&joined(text));
    let lifted = runs_what_it_prints(&text);
    split(&without_data_heredocs(&text, lifted))
        .iter()
        .all(|raw| raw.is_empty() || only_reads_or_stores(raw, lifted))
}

/// The line reads back the passphrase sealed to this machine (S-80), so it is the person's alone:
/// it names `systemd-creds` and `decrypt` anywhere, or (macOS, where the seal is the login
/// Keychain's) `security` with `find-generic-password`, `find-internet-password`, `dump-keychain`
/// or `export` right after it, (any argument of any program, a `$(…)`, `xargs`,
/// `sh -c`, a launcher's command), or the service manager's own way of decrypting a credential
/// (`LoadCredentialEncrypted`, `SetCredentialEncrypted`, `ImportCredential`), or the varlink
/// service `systemd-creds` itself calls (`io.systemd.Credentials`, the socket and the method:
/// `varlinkctl call /run/systemd/io.systemd.Credentials io.systemd.Credentials.Decrypt …`). The words are looked
/// for as written, without quotes and backslashes, without a `\`-new line (an inner shell joins
/// it inside single quotes), with bash's `$'…'` decoded, and without any white space. It fails
/// closed, with no exemption for readers. Not seen: a name or option built at run time (a
/// variable, a substitution, a glob in the tool's name).
fn opens_the_seal(text: &str) -> bool {
    let written = squash(&joined(text));
    let unwrapped = text.replace("\\\n", "");
    let forms = [written, squash(&unwrapped), squash(&ansi_c(&unwrapped))];
    forms.iter().any(|f| {
        [f.clone(), bare(f)].iter().any(|t| {
            let spaced = t.to_lowercase();
            // Without white space only the pair of words (a continuation or a new line inside a
            // word): the properties' names read as words of a sentence (`import credentials`).
            let packed: String = spaced.chars().filter(|c| !c.is_whitespace()).collect();
            [spaced.as_str(), packed.as_str()]
                .iter()
                .any(|t| t.contains("systemd-creds") && t.contains("decrypt"))
                || [spaced.as_str(), packed.as_str()].iter().any(|t| {
                    t.contains("security")
                        && [
                            "find-generic-password",
                            "find-internet-password",
                            "dump-keychain",
                        ]
                        .iter()
                        .any(|k| t.contains(k))
                })
                // `export` is a word of every shell: only as `security`'s subcommand.
                || packed.contains("securityexport")
                || [
                    "loadcredentialencrypted",
                    "setcredentialencrypted",
                    "importcredential",
                    "io.systemd.credentials",
                ]
                .iter()
                .any(|k| spaced.contains(k))
        })
    })
}

/// `text` with each bash `$'…'` span decoded (`\xHH`, `\NNN`, `\uHHHH`, `\UHHHHHHHH`, `\e`, `\n`,
/// `\t`, `\\`, `\'`, `\"`; any other escape is its character) and its quotes taken out.
fn ansi_c(text: &str) -> String {
    let (mut out, mut rest) = (String::new(), text);
    while let Some(i) = rest.find("$'") {
        out.push_str(&rest[..i]);
        let mut chars = rest[i + 2..].chars().peekable();
        let mut used = i + 2;
        while let Some(c) = chars.next() {
            used += c.len_utf8();
            if c == '\'' {
                break;
            }
            if c != '\\' {
                out.push(c);
                continue;
            }
            let Some(e) = chars.next() else { break };
            used += e.len_utf8();
            // How a number escape reads: its base, how many more digits it takes, its first.
            let (radix, more, mut n) = match e {
                'x' => (16, 2, None),
                'u' => (16, 4, None),
                'U' => (16, 8, None),
                '0'..='7' => (8, 2, e.to_digit(8)),
                _ => (0, 0, None),
            };
            if radix != 0 {
                for _ in 0..more {
                    let Some(d) = chars.peek().and_then(|c| c.to_digit(radix)) else {
                        break;
                    };
                    n = Some(n.unwrap_or(0) * radix + d);
                    used += 1;
                    chars.next();
                }
                // Bash keeps a byte of an octal escape: `\544` is `\144`.
                out.extend(
                    n.map(|n| if radix == 8 { n & 0xFF } else { n })
                        .and_then(char::from_u32),
                );
                continue;
            }
            out.push(match e {
                'e' | 'E' => '\u{1b}',
                'n' => '\n',
                't' => '\t',
                other => other,
            });
        }
        rest = &rest[used.min(rest.len())..];
    }
    out.push_str(rest);
    out
}

fn own_in_text(text: &str) -> bool {
    if opens_the_seal(text) {
        return true;
    }
    let text = squash(&joined(text));
    let lifted = runs_what_it_prints(&text);
    let text = without_data_heredocs(&text, lifted);
    split(&text).iter().any(|raw| own_in_command(raw, lifted))
}

/// A line that starts code outside the jail (the launcher rule's own tests: a launcher as a
/// program, the person's service manager, a unit or start-up file or Clio's programs written)
/// and names Clio anywhere, in any path, quoting or renamed form: the jail's mask does not reach
/// what it starts. A launcher whose words do not hold Clio's name is not seen here.
pub fn launches_clio(text: &str) -> bool {
    launches(text, names_clio)
}

/// `launches_clio`'s test with the way a line names Clio given (`named`): the plain name, or also
/// Clio's folders written with a glob (`HostRules::reason`).
fn launches(text: &str, named: impl Fn(&str) -> bool) -> bool {
    let launcher = std::iter::once(text).chain(lines(text)).any(|t| {
        split(&squash(&joined(t))).iter().any(|raw| {
            unwrap(raw)
                .first()
                .is_some_and(|p| LAUNCHERS.is_match(p.rsplit('/').next().unwrap_or(p)))
        })
    });
    let text = squash(&joined(text));
    named(&text)
        && (launcher
            || [text.as_str(), bare(&text).as_str()].iter().any(|t| {
                LAUNCH_PATHS.is_match(t) || (t.contains("systemctl") && t.contains("--user"))
            }))
}

/// Why an item of `class` for `what` waits (`lib.rs` stores it): a sign-in, one of the person's
/// own Clio commands (also a launcher line that names Clio), or the machine's alone.
pub fn item_reason(class: Class, what: &str, machine: bool) -> Option<&'static str> {
    if class != Control {
        return None;
    }
    if signs_in(what) {
        Some(SIGNS_IN)
    } else if persons_own(what) || launches_clio(what) {
        Some(OWN_COMMAND)
    } else {
        machine.then_some(MACHINE)
    }
}

/// `text`, with quotes and backslashes dropped too, names Clio (the substring, any case).
fn names_clio(text: &str) -> bool {
    [text.to_owned(), bare(text)]
        .iter()
        .any(|t| t.to_lowercase().contains("clio"))
}

const SHELLS: [&str; 8] = ["sh", "bash", "zsh", "dash", "ksh", "fish", ".", "source"];
/// What may read a printed text on a pipe without running it (`less` may: `LESSOPEN`), as the
/// stage's own program; `tee` writes it to its files.
const DOWNSTREAM: [&str; 14] = [
    "head", "tail", "wc", "grep", "egrep", "fgrep", "rg", "more", "sort", "uniq", "cut", "column",
    "nl", "tee",
];

fn base(w: &str) -> &str {
    w.rsplit('/').next().unwrap_or(w)
}

/// The line runs what it prints or writes: a shell reads its input or a file (`| sh`, `sh f`,
/// `bash <<< …`, `>(sh)`), what a substitution prints becomes words of the line (`$(echo …)`,
/// backticks, `eval $(…)`), or a printed text is piped into anything but a reader that is the
/// stage's own program (no assignment or wrapper before it).
fn runs_what_it_prints(text: &str) -> bool {
    shell_reads(text)
        || text.contains("$(")
        || text.contains('`')
        || piped_stages(text).iter().any(|stage| {
            match split(stage).first().map(Vec::as_slice) {
                Some([p, args @ ..]) => {
                    p.contains('=')
                        || !DOWNSTREAM.contains(&base(p))
                        || (base(p) == "sort"
                            && args.iter().any(|a| a.starts_with("--compress-program")))
                }
                // Nothing read after the `|`: not known to be a reader.
                _ => true,
            }
        })
}

/// A shell on the line reads its input or a file: it has no script of its own (`-c`).
fn shell_reads(text: &str) -> bool {
    split(text).iter().any(|raw| {
        let w = unwrap(raw);
        w.first()
            .is_some_and(|p| SHELLS.contains(&base(p)) && script(&with_base(w)).is_none())
    })
}

/// `w` with its program by its bare name.
fn with_base(w: &[String]) -> Vec<String> {
    let mut v = w.to_vec();
    if let Some(p) = v.first_mut() {
        *p = base(p).to_owned();
    }
    v
}

/// The stages of `text` that a `|` feeds (not `||`), cut outside quotes, past comments (as
/// `split`) and past the new lines bash lets follow a `|`.
fn piped_stages(text: &str) -> Vec<String> {
    let (mut fed, mut cur, mut after) = (Vec::new(), String::new(), false);
    let mut quote = None::<char>;
    let mut chars = text.chars().peekable();
    let mut end = |cur: &mut String, after: bool| {
        if after {
            fed.push(std::mem::take(cur));
        }
        cur.clear();
    };
    let (mut start, mut braces) = (true, 0usize);
    while let Some(c) = chars.next() {
        let was_start = start;
        start = quote.is_none() && comment_can_follow(c);
        match (quote, c) {
            (Some(q), c) if c == q => {
                quote = None;
                cur.push(c);
            }
            (Some(_), c) => cur.push(c),
            (None, '\'') | (None, '"') => {
                quote = Some(c);
                cur.push(c);
            }
            (None, '\\') => {
                if chars.peek() == Some(&'\n') {
                    start = was_start;
                }
                cur.push(c);
                cur.extend(chars.next());
            }
            (None, '|') if chars.peek() == Some(&'|') => {
                chars.next();
                end(&mut cur, after);
                after = false;
            }
            (None, '|') => {
                end(&mut cur, after);
                after = true;
            }
            (None, '#') if was_start && braces == 0 => {
                start = true;
                if chars.by_ref().any(|c| c == '\n') && !(after && cur.trim().is_empty()) {
                    end(&mut cur, after);
                    after = false;
                }
            }
            (None, '{') if cur.ends_with('$') => {
                braces += 1;
                cur.push(c);
            }
            (None, '}') if braces > 0 => {
                braces -= 1;
                cur.push(c);
            }
            (None, '\n') if after && cur.trim().is_empty() => {}
            (None, ';' | '&' | '\n') => {
                end(&mut cur, after);
                after = false;
            }
            (None, c) => cur.push(c),
        }
    }
    end(&mut cur, after);
    fed
}

/// Every simple command of `text` only reads or stores text, so a program's name in it is text
/// and never runs. It fails closed: what `split` may read otherwise than bash (a substitution, an
/// expansion, `$'…'`, a here-document) is not text only.
fn text_only(text: &str) -> bool {
    if ["$(", "`", "$'", "${", "<<", "<(", ">("]
        .iter()
        .any(|t| text.contains(t))
    {
        return false;
    }
    let text = joined(text);
    let lifted = runs_what_it_prints(&text);
    split(&text).iter().all(|raw| match raw.as_slice() {
        [] => true,
        // GNU takes `--compress-program`, which runs one, by any unique prefix.
        [p, args @ ..] if p == "sort" => !args.iter().any(|a| a.starts_with("--c")),
        [p, ..] if ["head", "tail", "wc", "uniq", "cut", "nl"].contains(&p.as_str()) => true,
        _ => only_reads_or_stores(raw, lifted),
    })
}

/// The simple command `w` (`simple_commands`) of `command` reaches past the launcher by itself.
fn goes_out(command: &str, w: &[String]) -> bool {
    (REACH_OUT.contains(&w[0].as_str()) && !rsync_stays(command, w))
        || (w[0] == "ip" && w.windows(2).any(|p| p == ["netns", "exec"]))
}

/// `w` is an `rsync` between two folders of this machine, told from its words alone, so any doubt
/// says it is not: a `:` (`host:path`, `rsync://`), what may stand for one (a variable, a bare
/// glob, words a backtick or `xargs` adds), or an option that runs a program, serves, or speaks to
/// the other end. One that deletes is not told apart either: it waits where nobody is at the chat.
fn rsync_stays(command: &str, w: &[String]) -> bool {
    const NOT: [&str; 8] = [
        "--rs",
        "--remote-option",
        "--daemon",
        "--server",
        "--sender",
        "--del",
        "--remove-source",
        "--force",
    ];
    let local = |a: &str| {
        if a.contains([':', '$']) {
            false
        } else if a.starts_with("--") {
            !NOT.iter().any(|o| a.starts_with(o))
        } else if a.starts_with('-') {
            !a.contains(['e', 'M'])
        } else {
            // Past a `/`, what a glob gives is a path whatever it holds.
            !a.split('/')
                .next()
                .is_some_and(|p| p.contains(['*', '?', '[']))
        }
    };
    w[0] == "rsync"
        && !command.contains('`')
        && !command.contains("xargs")
        && without_redirections(w[1..].iter().map(String::as_str))
            .is_some_and(|args| args.into_iter().all(local))
}

/// `docker` asked what it has, as the command's own program and with no option before the
/// subcommand (`-H`, `--context`: another machine's daemon).
fn docker_reads(raw: &[String]) -> bool {
    let w: Vec<&str> = raw.iter().map(String::as_str).collect();
    let args = match w.as_slice() {
        [
            "docker",
            "ps" | "images" | "logs" | "version" | "info",
            args @ ..,
        ]
        | ["docker", "system", "df", args @ ..] => args,
        _ => return false,
    };
    !args
        .iter()
        .any(|a| a.starts_with("-H") || a.starts_with("--host") || a.starts_with("--context"))
}

/// The programs whose arguments only read or store text (`persons_own`), as the simple command's
/// own program: an assignment (`GIT_EDITOR=… git commit`, `PAGER=…`) or a wrapper (`env -S'…'
/// grep`) before it, or an option that runs a program (`rg --pre`, `git grep -O`, `git -c`), and
/// it is not one.
fn only_reads_or_stores(raw: &[String], lifted: bool) -> bool {
    let w: Vec<&String> = raw
        .iter()
        .skip_while(|a| KEYWORDS.contains(&a.as_str()))
        .collect();
    // Nor a redirection (`</bin/ls sudo id` runs `sudo`).
    let Some(p) = w.first().filter(|p| !p.contains(['=', '<', '>'])) else {
        return false;
    };
    match base(p) {
        "grep" | "egrep" | "fgrep" => true,
        "ag" => !w.iter().any(|a| a.starts_with("--pager")),
        "rg" => !w
            .iter()
            .any(|a| a.as_str() == "--pre" || a.starts_with("--pre=")),
        "git" => {
            // Its options before the subcommand, with the values of `-C`, `--git-dir`….
            let mut i = 1;
            while let Some(a) = w.get(i).filter(|a| a.starts_with('-')) {
                if a.as_str() == "-c" || a.starts_with("--config") || a.starts_with("--exec-path") {
                    return false;
                }
                i += if matches!(
                    a.as_str(),
                    "-C" | "--git-dir" | "--work-tree" | "--namespace"
                ) {
                    2
                } else {
                    1
                };
            }
            let pager = |a: &&String| {
                a.starts_with("--open-files-in-pager")
                    || (a.starts_with('-') && !a.starts_with("--") && a.contains('O'))
            };
            match w.get(i).map(|s| s.as_str()) {
                Some("grep") => !w[i..].iter().any(pager),
                Some("commit" | "tag" | "log" | "show") => true,
                _ => false,
            }
        }
        // A pull request's or an issue's text, stored on the forge.
        "gh" => {
            let mut plain = w[1..]
                .iter()
                .enumerate()
                .filter(|(j, a)| !a.starts_with('-') && !matches!(w[*j].as_str(), "-R" | "--repo"));
            matches!(
                (
                    plain.next().map(|(_, a)| a.as_str()),
                    plain.next().map(|(_, a)| a.as_str())
                ),
                (
                    Some("pr" | "issue"),
                    Some("create" | "comment" | "edit" | "review")
                )
            )
        }
        "echo" | "printf" | "cat" | "tee" => !lifted,
        // A folder or a listing: their arguments are never run.
        "cd" | "pushd" | "ls" => true,
        _ => false,
    }
}

/// A simple command (as `split` gives it) holds one of the person's own Clio commands.
fn own_in_command(raw: &[String], lifted: bool) -> bool {
    if raw.is_empty() || only_reads_or_stores(raw, lifted) {
        return false;
    }
    if past_redirections(unwrap(raw)).is_some_and(|r| own_in_command(r, lifted)) {
        return true;
    }
    // A shell's script is a line of its own.
    if script(&with_base(unwrap(raw))).is_some_and(persons_own) {
        return true;
    }
    let w = unwrap(raw);
    let program = w.first().map(|p| base(p).to_owned());
    // `cargo`'s subcommand: past `--`, `cargo test` and `cargo bench` take only test filters.
    let cargo = (program.as_deref() == Some("cargo"))
        .then(|| w[1..].iter().find(|a| !a.starts_with(['-', '+'])))
        .flatten()
        .map(String::as_str);
    // Not when `--config`, `-Z` or an assignment before `cargo` can make the filters a command.
    let set = raw[..raw.len() - w.len()].iter().any(|a| a.contains('='));
    let raw = match w.iter().position(|a| a == "--") {
        Some(end)
            if matches!(cargo, Some("test" | "bench"))
                && !set
                && !w[..end]
                    .iter()
                    .any(|a| a.starts_with("--config") || a.starts_with("-Z")) =>
        {
            &raw[..raw.len() - w.len() + end]
        }
        _ => raw,
    };
    let fed = raw.iter().any(|w| matches!(base(w), "xargs" | "parallel"));
    // A short option glued to its value (`env -S'clio …'`) gives the value its own token.
    let tokens: Vec<&str> = raw
        .iter()
        .flat_map(|w| w.split(|c: char| !(c.is_alphanumeric() || "._/~+-_".contains(c))))
        .map(
            |t| match t.strip_prefix('-').filter(|v| !v.starts_with('-')) {
                Some(v) if v.len() > 1 && v[1..].starts_with("clio") => &v[1..],
                _ => t,
            },
        )
        .filter(|t| !t.is_empty())
        .collect();
    tokens.iter().enumerate().any(|(i, t)| {
        let n = base(t);
        let rest: Vec<String> = tokens[i + 1..].iter().map(|s| (*s).to_owned()).collect();
        if named(n, "clio-vault") || named(n, "clio-toolhost") {
            // Anywhere, but as the crate or target `cargo` builds or tests (not `cargo run`).
            !(cargo.is_some_and(|c| c != "run")
                && i > 0
                && matches!(tokens[i - 1], "-p" | "--package" | "--bin" | "--example"))
        } else if named(n, "clio-memory") {
            // Any subcommand but a reader; as the value of a short option (`cargo update -p
            // clio-memory`, a package name), only a known writing one.
            let words: Vec<&str> = rest.iter().map(String::as_str).collect();
            let value = i > 0 && program.as_deref() != Some(n) && {
                let prev = tokens[i - 1];
                prev.len() == 2 && prev.starts_with('-')
            };
            (fed && rest.is_empty())
                || if value {
                    memory_writes_known(&words)
                } else {
                    memory_writes(&words)
                }
        } else if named(n, "clio") {
            (fed && rest.is_empty()) || runs_own("clio", &rest)
        } else {
            false
        }
    })
}

/// `n` is `name`, or a renamed copy of it (`clio.old`, `clio_bak`, `clio-old`, `clio-vault.x`).
fn named(n: &str, name: &str) -> bool {
    n.strip_prefix(name)
        .is_some_and(|r| r.is_empty() || r.starts_with(['.', '-', '_']))
}

/// Programs that run what their arguments say (a wrapper `unwrap` does not peel, an interpreter
/// given code, `eval`, `find -exec`, `ssh`): on the per-line pass the person's words count
/// anywhere in their arguments, as on the whole text.
const RUNS_ARGS: [&str; 28] = [
    "eval",
    "trap",
    "setsid",
    "doas",
    "pkexec",
    "strace",
    "ltrace",
    "taskset",
    "chrt",
    "fakeroot",
    "unbuffer",
    "rlwrap",
    "systemd-inhibit",
    "setpriv",
    "flock",
    "watch",
    "script",
    "find",
    "parallel",
    "ssh",
    "python",
    "python3",
    "perl",
    "ruby",
    "node",
    "awk",
    "busybox",
    "docker",
];

/// One physical line, read alone by the belt (`lines`), holds one of the person's own commands
/// where that line would run it: Clio's program as the program of a simple command on it (after
/// the wrappers `unwrap` peels; inside `$(…)` or backticks too), or anywhere in a command that
/// runs its arguments (a shell, `RUNS_ARGS`) or prints into what runs it. Prose that mentions
/// them (`- clio approve now waits`, a body line of a commit message) is not: its program is not
/// Clio's.
fn own_at_command(line: &str) -> bool {
    let line = subshells_only(&squash(line));
    let lifted = runs_what_it_prints(&line);
    split(&line).iter().any(|raw| {
        let w = unwrap(raw);
        let Some(p) = w.first().map(|p| base(p)) else {
            return false;
        };
        if SHELLS.contains(&p)
            || RUNS_ARGS.contains(&p)
            || (lifted && matches!(p, "echo" | "printf" | "cat" | "tee"))
        {
            return own_in_command(raw, lifted);
        }
        let args: Vec<&str> = w[1..].iter().map(String::as_str).collect();
        let fed = raw.iter().any(|a| matches!(base(a), "xargs" | "parallel"));
        if named(p, "clio-vault") || named(p, "clio-toolhost") {
            true
        } else if named(p, "clio-memory") {
            memory_writes(&args)
        } else if named(p, "clio") {
            (fed && args.is_empty()) || runs_own("clio", &w[1..])
        } else {
            false
        }
    })
}

/// `line` with each `(` outside quotes that bash would not read as opening a command made a
/// space: one after a word (`signing in (clio mcp login x)` is prose, or a syntax error) rather
/// than at the start, after `;`, `&`, `|`, `(`, a shell keyword, or `$`, `<`, `>` (`$(…)`, `<(…)`).
fn subshells_only(line: &str) -> String {
    let (mut out, mut quote) = (String::new(), None::<char>);
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('"'), '\\') | (None, '\\') => {
                out.push(c);
                out.extend(chars.next());
                continue;
            }
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '(') => {
                let before = out.trim_end();
                let word = before.rsplit(char::is_whitespace).next().unwrap_or("");
                let opens = before.is_empty()
                    || before.ends_with([';', '&', '|', '(', '$', '<', '>'])
                    || KEYWORDS.contains(&word);
                out.push(if opens { '(' } else { ' ' });
                continue;
            }
            _ => {}
        }
        out.push(c);
    }
    out
}

/// How strict a class is when a line holds parts of several (`classify_command`): first what a
/// permission window never answers for a command (`grant::covers`, asked of the item a command of
/// that class becomes), `control` first among them; then what it answers. A window answers a line
/// of `delete`, `send`, `spend` and `skill` parts only because it answers each of them.
fn strictness(c: Class) -> u8 {
    let item = crate::pending::Pending {
        id: String::new(),
        class: c,
        tool: "exec".into(),
        args: serde_json::Value::Null,
        hash: String::new(),
        what: String::new(),
        run: String::new(),
        session: String::new(),
        created_ms: 0,
        seq: 0,
        expires_ms: 0,
        state: crate::pending::State::Waiting,
        reason: None,
        kinds: vec![],
        granted: None,
    };
    let window = if crate::grant::covers(&item) { 0 } else { 10 };
    window
        + match c {
            Control => 9,
            Class::Secret => 8,
            Class::Memory => 7,
            Class::Skill => 6,
            Class::Service => 5,
            Class::Mcp => 4,
            Spend => 3,
            Send => 2,
            Delete => 1,
        }
}

/// `clio memory`'s subcommands that only read.
const MEMORY_CLI_READS: [&str; 14] = [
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
    "help",
    "project",
    "projects",
];

/// `program args…` is one of the person's own Clio commands (`persons_own`).
fn runs_own(program: &str, args: &[String]) -> bool {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    if program == "clio-memory" || program.starts_with("clio-memory.") {
        return memory_writes(&words);
    }
    if program != "clio" && !program.starts_with("clio.") {
        // Another program of Clio's (`clio-vault`, `clio-toolhost`…): the person's.
        return true;
    }
    let plain: Vec<&str> = words
        .iter()
        .copied()
        .filter(|w| !w.starts_with('-'))
        .collect();
    match plain.as_slice() {
        [] => false,
        ["skills"] | ["skills", "list", ..] => false,
        ["pi"] | ["pi", "doctor" | "sessions", ..] => false,
        ["sessions"] | ["sessions", "restore"] => false,
        ["memory"] => false,
        ["memory", "project", "set", ..] | ["memory", "projects", "merge" | "archive", ..] => true,
        ["memory", r, ..] if MEMORY_CLI_READS.contains(r) => false,
        [
            "init" | "setup" | "update" | "run" | "vault" | "connect" | "memory" | "approve"
            | "reject" | "apply" | "undo" | "services" | "mcp" | "round" | "away" | "wakes"
            | "tasks" | "channels" | "bypass" | "toolhost" | "pi-net" | "outside-guard" | "skills"
            | "pi" | "sessions" | "ssh" | "close-session" | "web",
            ..,
        ] => true,
        _ => false,
    }
}

/// The start of a here-document, with its end word.
static HEREDOC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(^|[^<\d])<<-?[ \t]*((?:\\.|'[^']*'|"[^"]*"|[^\s;&|()<>'"\\])+)"#)
        .expect("a fixed pattern")
});

/// `text` without the bodies of the here-documents `cat` or `tee` write to a file while the line
/// does not run what it prints: those words are data. Every other body stays, as commands. A
/// here-string (`<<<`) and a shift (`1<<2`) open nothing.
fn without_data_heredocs(text: &str, lifted: bool) -> String {
    let mut out = Vec::new();
    let mut lines = text.lines();
    while let Some(l) = lines.next() {
        out.push(l.to_owned());
        let Some(c) = HEREDOC.captures(l) else {
            continue;
        };
        // Bash's whole end word, its quotes and escapes taken out (`'EOF'X` ends at `EOFX`,
        // `$'EOF'` at `EOF`, `'E O F'` at `E O F`).
        let end = bare(&c[2].replace("$'", "'").replace("$\"", "\""));
        let data = !lifted
            && split(l).iter().any(|raw| {
                unwrap(raw)
                    .first()
                    .is_some_and(|p| matches!(base(p), "cat" | "tee"))
                    && only_reads_or_stores(raw, lifted)
            });
        for body in lines.by_ref() {
            if body.trim() == end {
                break;
            }
            if !data {
                out.push(body.to_owned());
            }
        }
    }
    out.join("\n")
}

/// `command` as bash joins its lines, without the here-documents it only writes to a file.
pub(crate) fn without_data(command: &str) -> String {
    let text = joined(command);
    let lifted = runs_what_it_prints(&text);
    without_data_heredocs(&text, lifted)
}

/// `clio-memory`'s subcommands that write or serve the memory, by name (`clio-memory --help`).
const MEMORY_WRITES: [&str; 17] = [
    "remember",
    "promote",
    "archive",
    "revert",
    "purge",
    "feedback",
    "retry-job",
    "run-jobs",
    "backup",
    "import",
    "import-memories",
    "uninstall",
    "setup",
    "sleep",
    "mcp",
    "daemon",
    "export",
];
/// `clio-memory m`'s subcommands that write.
const MEMORY_M_WRITES: [&str; 7] = [
    "save",
    "update",
    "consolidate",
    "summary",
    "forget",
    "pin",
    "revert",
];

/// What follows `clio-memory` names one of its known writing subcommands.
fn memory_writes_known(words: &[&str]) -> bool {
    match memory_sub(words) {
        Some((true, w)) => MEMORY_M_WRITES.contains(&w),
        Some((false, w)) => MEMORY_WRITES.contains(&w),
        None => false,
    }
}

/// The subcommand after `clio-memory` (its value options skipped), and whether it is `m`'s.
fn memory_sub<'a>(words: &[&'a str]) -> Option<(bool, &'a str)> {
    let mut words = words.iter();
    let mut agent = false;
    while let Some(w) = words.next() {
        if matches!(*w, "--db" | "--actor" | "--model" | "--agent") {
            words.next();
        } else if w.starts_with('-') {
        } else if !agent && *w == "m" {
            agent = true;
        } else {
            return Some((agent, w));
        }
    }
    None
}

/// What follows `clio-memory` names a subcommand that is not a reader.
fn memory_writes(words: &[&str]) -> bool {
    match memory_sub(words) {
        Some((true, w)) => !MEMORY_M_READS.contains(&w),
        Some((false, w)) => !MEMORY_READS.contains(&w),
        None => false,
    }
}

/// What makes code run outside the launcher, later or elsewhere: the service manager and D-Bus
/// (a transient unit, `StartUnit`), the schedulers and a terminal multiplexer's server; on macOS
/// `launchd` (`launchctl`), Apple Events (`osascript`), Automator, Shortcuts and `open`, which
/// asks LaunchServices to start an app or a script. A
/// `control` that names one is never `MACHINE` (`HostRules::machine_only`).
static LAUNCHERS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(^|[^\w.-])(systemd-run|busctl|gdbus|dbus-send|crontab|at|batch|tmux|screen|launchctl|osascript|automator|shortcuts|open)($|[^\w.-])",
    )
    .expect("a fixed pattern")
});

/// What the person's own service manager, shell or session reads and runs at its start, or what
/// runs as Clio: the unit folders (theirs and the system's), `environment.d`, the start-up files
/// of bash, zsh, fish and the X session, `~/.pam_environment`, the desktop's autostart folder,
/// D-Bus's service files (it starts what they name) and Clio's programs in `~/.local/bin`; on macOS
/// `launchd`'s folders (`~/Library/LaunchAgents`, `/Library/LaunchAgents`, `/Library/LaunchDaemons`)
/// and the login items' store (`com.apple.backgroundtaskmanagement…`). A
/// command that writes one is `control` and never `MACHINE`; the write tools' paths too
/// (`classify_write`). It is a list: a window manager's own configuration is not in it.
static LAUNCH_PATHS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"/systemd($|/|[^\w.-])|environment\.d\b|(^|[^\w.-])\.(bashrc|bash_profile|bash_login|bash_logout|bash_aliases|profile|zshrc|zprofile|zshenv|zlogin|zlogout|xprofile|xinitrc|xsession|xsessionrc|pam_environment)($|[^\w.-])|\.config/(autostart|fish)(/|$)|/etc/xdg/autostart(/|$)|dbus-1/(services|system-services)(/|$)|\.local/bin/clio(-vault|-memory)?($|[^\w.-])|Library/(LaunchAgents|LaunchDaemons)(/|$)|com\.apple\.backgroundtaskmanagement",
    )
    .expect("a fixed pattern")
});

/// `text` without quotes and backslashes (`c'l'io` is `clio`).
fn bare(text: &str) -> String {
    text.chars()
        .filter(|c| !matches!(c, '\'' | '"' | '\\'))
        .collect()
}

/// A `control` command (or a write's path) that would make code run outside the jail: a launcher
/// (`LAUNCHERS`), the person's own service manager (`systemctl --user`), a unit folder, a shell
/// start-up file or Clio's programs (`LAUNCH_PATHS`). Never `MACHINE` (`machine_only`), so bypass
/// answers it only after the judge (`grant::bypass_judges`).
pub fn starts_outside(text: &str) -> bool {
    [text, bare(text).as_str()].iter().any(|t| {
        LAUNCHERS.is_match(t)
            || LAUNCH_PATHS.is_match(t)
            || (t.contains("systemctl") && t.contains("--user"))
    })
}

/// Programs that only read what they are given: naming a start-up file or a unit folder with
/// one of these alone, and no `>`, is not writing it.
const READERS: [&str; 18] = [
    "cat",
    "less",
    "more",
    "head",
    "tail",
    "grep",
    "egrep",
    "fgrep",
    "rg",
    "ls",
    "stat",
    "file",
    "wc",
    "diff",
    "cmp",
    "sha256sum",
    "readlink",
    "realpath",
];

/// `text` with `//` and `/./` in paths as one `/`, as the system reads them.
pub(crate) fn squash(text: &str) -> String {
    static SLASHES: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"/(\./)*/+|/(\./)+").expect("a fixed pattern"));
    let mut out = text.to_owned();
    while let std::borrow::Cow::Owned(o) = SLASHES.replace_all(&out, "/") {
        out = o;
    }
    out
}

/// A path's components, without `.` and empty ones.
fn components(p: &Path) -> Vec<String> {
    p.components()
        .filter_map(|c| match c {
            Component::Normal(n) => Some(n.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect()
}

/// Does the shell glob `glob` (one component: `*`, `?`, `[…]`, `{a,b}`) match `name`? A glob it cannot
/// read is taken to match; as in the shell, only a `.` matches a leading one, a `]` that comes first in
/// `[…]` is one of its characters, and a `[` nothing closes is a `[` (`.items[]`).
fn glob_matches(glob: &str, name: &str) -> bool {
    if name.starts_with('.') && !glob.starts_with('.') {
        return false;
    }
    let (mut re, mut depth) = (String::from("^"), 0usize);
    let mut chars = glob.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '*' => re.push_str(".*"),
            '?' => re.push('.'),
            '[' => {
                let rest: Vec<char> = chars.clone().collect();
                let not = usize::from(rest.first().is_some_and(|c| matches!(c, '!' | '^')));
                let end = rest.iter().skip(not + 1).position(|c| *c == ']');
                let Some(end) = end.map(|n| n + not + 1) else {
                    re.push_str(r"\[");
                    continue;
                };
                let of = &rest[not..end];
                if of.contains(&'[') && of.contains(&':') {
                    return true;
                }
                re.push_str(if not == 1 { "[^" } else { "[" });
                for c in of {
                    if matches!(c, '\\' | '[' | ']' | '^' | '&' | '~') {
                        re.push('\\');
                    }
                    re.push(*c);
                }
                re.push(']');
                chars.nth(end);
            }
            // `{a,b}`: either (S-74: `~/.{agents,x}`).
            '{' => {
                depth += 1;
                re.push_str("(?:");
            }
            ',' if depth > 0 => re.push('|'),
            '}' if depth > 0 => {
                depth -= 1;
                re.push(')');
            }
            c => re.push_str(&regex::escape(&c.to_string())),
        }
    }
    re.push('$');
    Regex::new(&re).map_or(true, |r| r.is_match(name))
}

/// A command that sets or reads variables by name (`eval`, `export`, `declare`…): what a
/// variable holds is not only what its assignment says.
fn evals(command: &str) -> bool {
    static NAMED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(^|[\s;&|(])(eval|export|declare|typeset|readonly|local|builtin)(\s|;|$)")
            .expect("a fixed pattern")
    });
    NAMED.is_match(command)
}

/// A pipe into a shell or another runner: what it runs is text the command made.
fn into_shell(command: &str) -> bool {
    static PIPE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\|&?\s*([^|;&]*\s)?(\S*/)?(bash|sh|dash|zsh|python3?|node|perl|ruby)(\s|$)")
            .expect("a fixed pattern")
    });
    PIPE.is_match(command)
}

/// A runner given code on its command line (`bash -c`, `python3 -c`, `node -e`/`-p`): the code
/// can build any path from its arguments.
fn runs_code(command: &str) -> bool {
    split(command).iter().any(|w| {
        let Some((p, args)) = unwrap(w).split_first() else {
            return false;
        };
        let short = |set: &[char]| {
            args.iter()
                .any(|a| a.starts_with('-') && !a.starts_with("--") && a[1..].contains(set))
        };
        match p.rsplit('/').next().unwrap_or(p) {
            "bash" | "sh" | "dash" | "zsh" | "ksh" | "fish" | "python" | "python3" => short(&['c']),
            "node" => {
                short(&['e', 'p'])
                    || args
                        .iter()
                        .any(|a| a.starts_with("--eval") || a.starts_with("--print"))
            }
            _ => false,
        }
    })
}

/// A name that looks like a backup. `{B}` in a factory pattern stands for it.
const BACKUP: &str = r"(?i:backup|respaldo|snapshot|\.bak\b|\.dump\b|\.sql\b)";

/// Matched against each simple command, normalized: no quotes, no wrappers, the program by its
/// bare name, words one space apart. The rest of the table is in `by_code`.
const FACTORY: &[(Class, &str)] = &[
    (Delete, r"^(rm|truncate) .*{B}"),
    (Delete, r"^find .*(-delete|-exec(dir)? (rm|shred))\b"),
    (Delete, r"^(shred|wipefs|mkfs|dropdb)\b"),
    (Delete, r"^dd .*\bof=/dev/"),
    (
        Delete,
        r"(?i)^(psql|mysql|mariadb|sqlite3)\b.*\b(drop|truncate|delete from)\b",
    ),
    (Delete, r"^docker (volume (rm|prune)|system prune)\b"),
    (Delete, r"^docker(-| )compose down\b.* (-v|--volumes)\b"),
    (Delete, r"(?i)^redis-cli\b.*\bflush(all|db)\b"),
    (
        Delete,
        r"^(kubectl delete|terraform destroy|zfs destroy|apt(-get)? purge|gh repo delete)\b",
    ),
    (Delete, r"^apt(-get)? (remove|autoremove)\b.* --purge\b"),
    (
        Delete,
        r"^(dpkg\b.* -P|zpool destroy|btrfs subvolume delete)\b",
    ),
    (Delete, r"^userdel\b.* (-[a-zA-Z]*r[a-zA-Z]*|--remove)\b"),
    (
        Spend,
        r"^(aws|gcloud|oci|doctl|hcloud)\b.* (create|launch|run-instances)\b",
    ),
    (Spend, r"^(terraform apply|pulumi up|fly(ctl)? scale)\b"),
    (Send, r"^(mail|mailx|sendmail|msmtp|swaks)\b"),
    (
        Send,
        r"^gh (pr (merge|comment|review)|issue (create|comment)|release (create|upload|edit|delete))\b",
    ),
    (
        Send,
        r"^((npm|yarn|pnpm|cargo|bun|uv|poetry) publish|npm unpublish|twine upload|(docker|gem) push|git send-email)\b",
    ),
    // Making something public, or giving a key to the person's account.
    (
        Send,
        r"^gh (repo (create|edit)\b.*--(public|visibility[= ]public)|gist create\b.* (--public|-p)|(ssh-key|gpg-key|repo deploy-key) add)\b",
    ),
    // Clio's own commands (`approve`, `memory`, `clio-memory remember`…) are `persons_own`'s, which
    // runs first in `classify_command`: one place, which knows where words can run.
    (
        Control,
        r"^systemctl( -\S+)* (start|stop|restart|reload|enable|disable|mask|unmask|kill|edit|revert|set-property)\b.*\bclio",
    ),
    (
        Control,
        r"^systemctl( -\S+)* (reboot|poweroff|halt|kexec)\b",
    ),
    (Control, r"^(visudo|reboot|shutdown|poweroff|halt)\b"),
    (Control, r"/etc/sudoers"),
    // Who may use the machine.
    (
        Control,
        r"^(useradd|adduser|usermod|passwd|chpasswd|gpasswd)\b",
    ),
    (Control, r"authorized_keys"),
    // The person's service manager (and the system's) reached over D-Bus runs things outside
    // the launcher, unmasked: `systemd-run --user clio approve …`.
    (Control, r"^(systemd-run|gdbus|dbus-send|busctl)\b"),
    // macOS: `launchd`, Apple Events, Automator, Shortcuts and LaunchServices run things outside
    // the launcher, unmasked (`launchctl submit`, `osascript -e 'do shell script …'`, `open x.app`).
    (
        Control,
        r"^(launchctl|osascript|automator|shortcuts|open)( |$)",
    ),
    // Reading back the passphrase sealed to this machine (`<data>/vault.sealed`) is the person's:
    // `opens_the_seal` gives it its reason wherever the words stand; this row keeps its class.
    (Control, r"^systemd-creds\b.*\bdecrypt\b"),
    (
        Control,
        r"^security\b.*\b(find-generic-password|find-internet-password|dump-keychain|export)\b",
    ),
    // A scheduler runs a job later, outside the launcher and outside any permission window.
    (Control, r"^(crontab|at|batch)( |$)"),
    // The person's own service manager loading or starting what may be new (a unit file a
    // command just wrote, its environment): it runs outside the launcher, unmasked.
    (
        Control,
        r"^systemctl( \S+)* --user( \S+)* (start|restart|try-restart|reload-or-restart|try-reload-or-restart|reload|enable|reenable|preset|preset-all|link|edit|set-property|set-environment|import-environment|daemon-reload|daemon-reexec|isolate|add-wants|add-requires|unmask|revert)( |$)",
    ),
    (
        Control,
        r"^systemctl( \S+)* (start|restart|try-restart|reload-or-restart|try-reload-or-restart|reload|enable|reenable|preset|preset-all|link|edit|set-property|set-environment|import-environment|daemon-reload|daemon-reexec|isolate|add-wants|add-requires|unmask|revert)( \S+)* --user( |$)",
    ),
    // A terminal multiplexer's server runs outside the launcher, and can type into the chat.
    (Control, r"^(tmux|screen)( |$)"),
    // The services' timer (S-69) is the person's to turn on or off: anything that names it.
    (Control, r"\bclio-services\.(timer|service)\b"),
    // Its macOS pair: `launchd`'s label for them, and its `.plist`.
    (Control, r"\bcom\.clio\.services\b"),
];

/// How a command may spell each of `paths`: absolute, or under `home` as `~/rel`, `$HOME/rel`,
/// `./rel` or `rel`, escaped for a pattern.
fn spellings(home: &Path, paths: &[PathBuf]) -> Vec<String> {
    let mut out = Vec::new();
    for p in paths {
        out.push(regex::escape(&p.to_string_lossy()));
        if let Ok(rel) = p.strip_prefix(home).map(Path::to_string_lossy)
            && !rel.is_empty()
        {
            let rel = regex::escape(&rel);
            out.push(format!(r"(~/|\$HOME/|\$\{{HOME\}}/|\./)?{rel}"));
        }
    }
    out
}

/// A row of the home's walls (`walls::WALLS`, S-74/S-75/S-76: `~/.agents`, `~/.ssh`, `~/.claude`…)
/// as a command may name it: absolute (as written and where it really is), `~/`, `~user/`,
/// `$HOME/`, `${HOME…}/`, after the home's own name (`cd / && … home/u/.ssh`), glued to a short
/// option, or by a glob a shell would expand to it (`names_by_glob`); and, for a row named `here`
/// too (S-74's `~/.agents`, the credential stores), after a `..` and, while the command stays in
/// the home where it runs, bare, `./`, `$PWD/`, `$(pwd)/` or `/proc/self/cwd/`. An agent's home is
/// not named bare: a project has its own `.claude` or `.cursor`. A word match: what it misses,
/// the jail stops.
#[derive(Debug, Clone)]
struct Named {
    home: Vec<PathBuf>,
    dirs: Vec<PathBuf>,
    /// The same, by component, for `names_by_glob`.
    paths: Vec<Vec<String>>,
    /// Wherever the command is.
    rooted: Regex,
    /// From the home.
    here: Option<Regex>,
}

impl Named {
    fn new(home: &Path, path: &Path, here: bool) -> Self {
        let mut homes = vec![home.to_path_buf()];
        homes.extend(home.canonicalize().ok());
        homes.dedup();
        let rel = path
            .strip_prefix(home)
            .ok()
            .filter(|r| !r.as_os_str().is_empty());
        let mut dirs: Vec<PathBuf> = rel.map_or_else(
            || vec![path.to_path_buf()],
            |r| homes.iter().map(|h| h.join(r)).collect(),
        );
        // A row that is a link, by where it leads.
        let real: Vec<PathBuf> = dirs.iter().filter_map(|d| d.canonicalize().ok()).collect();
        dirs.extend(real);
        dirs.dedup();
        let abs: Vec<String> = dirs
            .iter()
            .map(|d| regex::escape(&d.to_string_lossy()))
            .collect();
        let names: Vec<String> = homes
            .iter()
            .filter_map(|h| h.file_name())
            .map(|n| regex::escape(&n.to_string_lossy()))
            .collect();
        let pre = r"(^|[^\w.~/$-]|(^|\s)-[A-Za-z0-9]+)";
        let end = r"($|[^\w.-])";
        let (abs, names) = (abs.join("|"), names.join("|"));
        let (rooted, here) = match rel.map(|r| regex::escape(&r.to_string_lossy())) {
            Some(r) => {
                let up = if here {
                    format!(r"|\.\./{r}{end}")
                } else {
                    String::new()
                };
                (
                    format!(
                        r"{pre}({abs}|(~/|\$HOME/|\$\{{HOME[^}}]*\}}/|~({names})/){r}){end}|(^|[^\w.-])({names})/{r}{end}{up}"
                    ),
                    here.then(|| {
                        format!(
                            r"{pre}(\./|\$PWD/|\$\{{PWD\}}/|\$\(pwd\)/|`pwd`/|/proc/(self|[0-9]+)/cwd/)?{r}{end}"
                        )
                    }),
                )
            }
            None => (format!(r"{pre}({abs}){end}"), None),
        };
        Self {
            paths: dirs.iter().map(|d| components(d)).collect(),
            rooted: Regex::new(&rooted).expect("escaped paths"),
            here: here.map(|h| Regex::new(&h).expect("escaped paths")),
            home: homes,
            dirs,
        }
    }

    /// `word` names the home (`~`, `$HOME`, `${HOME}` or its path): a `cd` there stays in it.
    fn is_home(&self, word: &str) -> bool {
        let w = bare(word);
        let w = w.trim_end_matches('/');
        matches!(w, "~" | "$HOME" | "${HOME}") || self.home.iter().any(|h| Path::new(w) == h)
    }
}

/// Absolute folders match by prefix; a bare name matches a folder of that name anywhere.
const FOREIGN: [&str; 6] = [
    "/var/log",
    "/var/mail",
    "/var/spool",
    "uploads",
    "Downloads",
    "Descargas",
];

/// Another agent's instruction and configuration files, by name (S-77). A list: a name it misses
/// is read as any other file.
const AGENT_FILES: [&str; 12] = [
    "AGENTS.md",
    "CLAUDE.md",
    "CLAUDE.local.md",
    "GEMINI.md",
    "SKILL.md",
    ".cursorrules",
    ".windsurfrules",
    ".clinerules",
    "copilot-instructions.md",
    ".mcp.json",
    "mcp.json",
    ".aider.conf.yml",
];

/// Folders whose every file is another agent's (S-77).
const AGENT_DIRS: [&str; 5] = [".claude", ".cursor", ".gemini", ".codex", ".agents"];

/// The options of `git clone` that take a value.
const CLONE_VALUED: [&str; 22] = [
    "-o",
    "--origin",
    "-b",
    "--branch",
    "-u",
    "--upload-pack",
    "--reference",
    "--reference-if-able",
    "--separate-git-dir",
    "--depth",
    "--shallow-since",
    "--shallow-exclude",
    "-j",
    "--jobs",
    "-c",
    "--config",
    "--template",
    "--filter",
    "--server-option",
    "--bundle-uri",
    "--ref-format",
    "--revision",
];

/// Wrappers that run the command after them: their options that take a value, and how many plain
/// words (`timeout`'s duration) come before the command.
const WRAPPERS: [(&str, &[&str], usize); 11] = [
    (
        "sudo",
        &[
            "-u",
            "-g",
            "-p",
            "-D",
            "-T",
            "-C",
            "-R",
            "-h",
            "-r",
            "-t",
            "-U",
            "--user",
            "--group",
            "--prompt",
            "--chdir",
            "--command-timeout",
            "--close-from",
            "--chroot",
            "--host",
            "--role",
            "--type",
            "--other-user",
        ],
        0,
    ),
    ("env", &["-u", "-C", "--unset", "--chdir"], 0),
    ("nohup", &[], 0),
    ("time", &["-o", "-f", "--output", "--format"], 0),
    (
        "xargs",
        &[
            "-n",
            "-I",
            "-L",
            "-P",
            "-a",
            "-d",
            "-E",
            "-s",
            "--arg-file",
            "--delimiter",
            "--max-args",
            "--max-procs",
            "--max-chars",
        ],
        0,
    ),
    ("exec", &["-a"], 0),
    ("command", &[], 0),
    ("timeout", &["-s", "-k", "--signal", "--kill-after"], 1),
    ("nice", &["-n", "--adjustment"], 0),
    (
        "ionice",
        &["-c", "-n", "-p", "-P", "-u", "--class", "--classdata"],
        0,
    ),
    ("stdbuf", &["-i", "-o", "-e"], 0),
];

/// Shell words that come before a command: `then rm -rf x`, `{ rm -rf x; }`.
const KEYWORDS: [&str; 10] = [
    "if", "then", "do", "else", "elif", "while", "until", "{", "!", "coproc",
];

/// The options of `docker compose` that come before its subcommand and take a value.
const COMPOSE: &[&str] = &[
    "--ansi",
    "--parallel",
    "--progress",
    "-f",
    "--file",
    "-p",
    "--project-name",
    "--env-file",
    "--profile",
    "--project-directory",
];

/// The options of `docker exec` that take a value.
const EXEC: &[&str] = &[
    "--index",
    "-e",
    "--env",
    "--env-file",
    "-u",
    "--user",
    "-w",
    "--workdir",
    "--detach-keys",
];

/// The verbs of `systemctl` that only read.
const UNIT_READS: [&str; 14] = [
    "status",
    "show",
    "cat",
    "help",
    "list-units",
    "list-unit-files",
    "list-timers",
    "list-sockets",
    "list-dependencies",
    "list-jobs",
    "is-active",
    "is-enabled",
    "is-failed",
    "is-system-running",
];

/// What `sudo` may run in a turn Clio starts by herself (`HostRules::sudo_reads`): each program,
/// the letters no short option of its may hold (another file, machine or namespace, `ss -K`, which
/// closes connections), and its long options, whole: any other waits (`journalctl --vacuum-size`,
/// `--rotate`, `--flush`, `du --files0-from`…).
const SUDO_READS: [(&str, &str, &[&str]); 5] = [
    (
        "du",
        "X",
        &[
            "--all",
            "--apparent-size",
            "--block-size",
            "--bytes",
            "--exclude",
            "--human-readable",
            "--inodes",
            "--max-depth",
            "--one-file-system",
            "--si",
            "--summarize",
            "--threshold",
            "--time",
            "--total",
        ],
    ),
    (
        "df",
        "",
        &[
            "--all",
            "--block-size",
            "--exclude-type",
            "--human-readable",
            "--inodes",
            "--local",
            "--output",
            "--portability",
            "--print-type",
            "--si",
            "--total",
            "--type",
        ],
    ),
    (
        "ss",
        "DFKN",
        &[
            "--all",
            "--extended",
            "--info",
            "--ipv4",
            "--ipv6",
            "--listening",
            "--memory",
            "--no-header",
            "--numeric",
            "--options",
            "--processes",
            "--summary",
            "--tcp",
            "--udp",
            "--unix",
        ],
    ),
    (
        "journalctl",
        "DMi",
        &[
            "--all",
            "--boot",
            "--catalog",
            "--disk-usage",
            "--dmesg",
            "--grep",
            "--identifier",
            "--lines",
            "--list-boots",
            "--no-full",
            "--no-hostname",
            "--no-pager",
            "--output",
            "--priority",
            "--quiet",
            "--reverse",
            "--since",
            "--unit",
            "--until",
            "--user-unit",
            "--utc",
        ],
    ),
    (
        "systemctl",
        "HM",
        &[
            "--all",
            "--failed",
            "--full",
            "--lines",
            "--no-legend",
            "--no-pager",
            "--output",
            "--plain",
            "--property",
            "--quiet",
            "--state",
            "--system",
            "--type",
            "--value",
        ],
    ),
];

/// What may stand beside them on the line: programs that only read or print text.
const SUDO_BESIDE: [&str; 14] = [
    "head", "tail", "wc", "grep", "egrep", "fgrep", "sort", "uniq", "cut", "nl", "tr", "echo",
    "printf", "ls",
];

/// The words that delete after `sudo` (`HostRules::sudo_deletes`), as a program or, for the
/// options and `purge`, a package manager's or `find`'s; `mkfs.<type>` too.
const DELETERS: [&str; 17] = [
    "rm",
    "rmdir",
    "unlink",
    "shred",
    "wipefs",
    "truncate",
    "dropdb",
    "purge",
    "--purge",
    "-delete",
    "mkfs",
    "blkdiscard",
    "lvremove",
    "vgremove",
    "pvremove",
    "--zap-all",
    "destroy",
];

/// Programs that reach outside the launcher by themselves: a daemon's socket (`docker`, which is
/// root and has the network; `atd`, which runs a job later outside it; the service manager over
/// D-Bus), another network namespace (`nsenter`, `unshare`, `machinectl`), or another machine.
/// `ip` only as `ip netns exec`, and `rsync` but between two folders of this machine (in
/// `goes_out`). `crontab` is this machine's own: `control`, which the judge reads under bypass.
const REACH_OUT: [&str; 13] = [
    "docker",
    "docker-compose",
    "podman",
    "ssh",
    "scp",
    "rsync",
    "at",
    "batch",
    "nsenter",
    "unshare",
    "machinectl",
    "busctl",
    "dbus-send",
];

/// Programs whose global options can come before the subcommand, with the ones that take a value.
const GLOBALS: [(&str, &[&str]); 7] = [
    (
        "git",
        &[
            "-C",
            "-c",
            "--git-dir",
            "--work-tree",
            "--namespace",
            "--config-env",
        ],
    ),
    (
        "docker",
        &[
            "-c",
            "--context",
            "-H",
            "--host",
            "--config",
            "-l",
            "--log-level",
        ],
    ),
    (
        "kubectl",
        &[
            "-n",
            "--namespace",
            "--context",
            "--cluster",
            "--user",
            "-s",
            "--server",
            "--kubeconfig",
            "--token",
            "--as",
            "--as-group",
        ],
    ),
    ("gh", &["-R", "--repo"]),
    ("terraform", &[]),
    ("apt", &["-o", "-c", "-t"]),
    ("apt-get", &["-o", "-c", "-t"]),
];

#[derive(Debug, Clone)]
pub struct HostRules {
    rules: Vec<(Class, Regex)>,
    foreign: Vec<PathBuf>,
    control: Option<Regex>,
    /// A registered skill's file in the read-only window of Clio's skills (S-68): naming it does
    /// not make a command `control`.
    window: Option<Regex>,
    /// The windows' own paths, anywhere in a text: what a command names in them (`window_writes`).
    window_any: Option<Regex>,
    /// Clio's own paths, by component, and the home they may be spelled under (`names_by_glob`).
    control_paths: Vec<Vec<String>>,
    home: PathBuf,
    /// The home's walls (S-74, S-75, S-76), each with its row in `walls::WALLS`: what names a
    /// store, or writes in an agent's home (`~/.agents` among them), is `control` unless the
    /// command is nothing but that row's client.
    walls: Vec<(usize, Named)>,
    backup: Regex,
    /// A `>` onto a file that looks like a backup.
    overwrite: Regex,
    sudo: Regex,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HostFile {
    /// The old daily cap of questions, still read so an older file loads: the permission window
    /// (`approvals.grant_hours`) replaced it.
    #[serde(default, rename = "questions_per_day")]
    _questions_per_day: Option<serde::de::IgnoredAny>,
    #[serde(default)]
    foreign: Vec<PathBuf>,
    #[serde(default)]
    ask: Vec<Ask>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ask {
    class: Class,
    pattern: String,
}

impl HostRules {
    pub fn factory() -> Self {
        let re = |p: &str| Regex::new(&p.replace("{B}", BACKUP)).expect("a factory pattern");
        Self {
            rules: FACTORY.iter().map(|(c, p)| (*c, re(p))).collect(),
            foreign: FOREIGN.iter().map(PathBuf::from).collect(),
            control: None,
            window: None,
            window_any: None,
            control_paths: Vec::new(),
            home: PathBuf::new(),
            walls: Vec::new(),
            backup: re(BACKUP),
            overwrite: re(r"(^|[^>])>\s*[^\s>&]*{B}"),
            sudo: re(r"(^|[^\w.-])sudo($|[^\w.-])"),
        }
    }

    /// Clio's own paths: a command that names one, as `/abs`, or under `home` as `~/rel`,
    /// `$HOME/rel` or `rel`, is `control`.
    pub fn with_control(mut self, home: &Path, control: &[PathBuf]) -> Self {
        let spellings = spellings(home, control);
        // Also glued to a short option (`cp -t/path`, `sort -o~/path`).
        self.control = (!spellings.is_empty()).then(|| {
            let any = spellings.join("|");
            Regex::new(&format!(
                r"(^|[^\w.~/$-]|(^|\s)-[A-Za-z0-9]+)({any})($|[^\w.-])"
            ))
            .expect("escaped paths")
        });
        self.control_paths = control.iter().map(|p| components(p)).collect();
        self.home = home.to_path_buf();
        self.walls = crate::walls::WALLS
            .iter()
            .enumerate()
            .flat_map(|(i, w)| {
                let here = w.closed != crate::walls::Closed::ReadOnly || w.path == "~/.agents";
                crate::walls::path_of(w, home)
                    .into_iter()
                    .map(move |p| (i, Named::new(home, &p, here)))
            })
            .collect();
        self
    }

    /// `dir` (where the jail's `ssh` reads keys, the passwd home's `.ssh`, or an identity file
    /// Clio's ssh agent uses) as the `~/.ssh` row too, when it is not the home's own (S-75).
    pub fn with_ssh_dir(mut self, dir: &Path) -> Self {
        if dir != self.home.join(".ssh") {
            let n = Named::new(&self.home, dir, true);
            self.walls.push((crate::walls::index("~/.ssh"), n));
        }
        self
    }

    /// The rows of the home's walls `text` names (S-74, S-75, S-76), as written, without quotes
    /// and backslashes, or by a glob. A bare name counts only while the command stays in the
    /// home, where it runs.
    pub fn named_walls(&self, text: &str) -> Vec<usize> {
        let text = squash(text);
        let moved = simple_commands(&text).iter().any(|w| {
            matches!(w[0].as_str(), "cd" | "pushd")
                && w.get(1).is_some_and(|d| {
                    !d.starts_with('-') && !self.walls.first().is_some_and(|(_, n)| n.is_home(d))
                })
        });
        let texts = [text.clone(), bare(&text)];
        let opened = may_open(&text);
        self.walls
            .iter()
            .filter(|(_, n)| {
                texts.iter().any(|t| {
                    n.rooted.is_match(t)
                        || (!moved && n.here.as_ref().is_some_and(|h| h.is_match(t)))
                        || self.names_by_glob_of(&n.paths, t, Some(&opened))
                })
            })
            .map(|(i, _)| *i)
            .collect()
    }

    /// The row of the home's walls `path` (already resolved) lies in, hidden ones only when
    /// `hidden`.
    fn in_wall(&self, path: &Path, hidden: bool) -> bool {
        self.walls.iter().any(|(i, n)| {
            (!hidden || crate::walls::WALLS[*i].closed != crate::walls::Closed::ReadOnly)
                && n.dirs.iter().any(|d| path.starts_with(d))
        })
    }

    /// `path` (already resolved) lies in `~/.ssh` (S-75): a file tool there waits for the person
    /// alone (`SSH_DIR`).
    pub fn in_ssh_dir(&self, path: &Path) -> bool {
        let ssh = crate::walls::index("~/.ssh");
        self.walls
            .iter()
            .any(|(i, n)| *i == ssh && n.dirs.iter().any(|d| path.starts_with(d)))
    }

    /// `text` names one of Clio's paths through a glob (`~/.config/cl?o/x`, `/home/u/.loc*/share/
    /// c[l]io`): a word whose components, as globs, match every component of that path.
    fn names_by_glob(&self, text: &str) -> bool {
        self.names_by_glob_of(&self.control_paths, text, None)
    }

    /// `text` names one of `paths` (by component) through a glob, as `names_by_glob`. `walls`: they
    /// are the home's, and the words of the text a shell may open there (`may_open`). A word of nothing but `*`
    /// names none of them, nor one of only what matches any name (`.*?`, `.*`) that the shell does not
    /// open: a pattern of `sed`, `grep` or a script.
    fn names_by_glob_of(
        &self,
        paths: &[Vec<String>],
        text: &str,
        walls: Option<&[String]>,
    ) -> bool {
        static WORD: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r#"[^\s;&|()<>'"`]+"#).expect("a fixed pattern"));
        let home = components(&self.home);
        WORD.find_iter(text).any(|m| {
            let mut w = m.as_str();
            if w.starts_with('-') || w.contains('=') {
                // What follows an option (`-o/x`, `--out=/x`) or an assignment.
                match w.find(['/', '~', '$']) {
                    Some(i) => w = &w[i..],
                    None => return false,
                }
            }
            if !w.contains(['*', '?', '[', '{']) {
                return false;
            }
            // Nothing but `*` (`*/*`, `~/*/*`) names no wall in particular: it used to reach
            // none, every row of the home starting with a dot, and macOS's under `Library` are
            // hidden from it in the jail all the same. Clio's own paths keep it (`/*/*/*`).
            let own = ["~/", "$HOME/", "${HOME}/"]
                .iter()
                .find_map(|h| w.strip_prefix(h))
                .unwrap_or(w);
            if let Some(opened) = walls {
                let all =
                    |any: fn(&str) -> bool| own.split('/').all(|c| matches!(c, "" | ".") || any(c));
                let here = !w.starts_with(['/', '~', '$']);
                if all(|c| c == "*" || c == "**")
                    || (here
                        && all(|c| glob_matches(c, ".no-such-name"))
                        && opened.iter().all(|o| o != m.as_str()))
                {
                    return false;
                }
            }
            let (absolute, rest) = if let Some(r) = ["~/", "$HOME/", "${HOME}/"]
                .iter()
                .find_map(|h| w.strip_prefix(h))
            {
                (
                    true,
                    home.iter()
                        .cloned()
                        .chain(components(Path::new(r)))
                        .collect(),
                )
            } else {
                (w.starts_with('/'), components(Path::new(w)))
            };
            paths.iter().any(|c| {
                let c: &[String] = if absolute {
                    c
                } else {
                    match c.strip_prefix(home.as_slice()) {
                        Some(c) if !c.is_empty() => c,
                        _ => return false,
                    }
                };
                rest.len() >= c.len() && c.iter().zip(&rest).all(|(name, g)| glob_matches(g, name))
            })
        })
    }

    /// `text` names `~/.agents` (S-74), as written, without quotes and backslashes, or by a glob.
    pub fn names_agents(&self, text: &str) -> bool {
        self.named_walls(text)
            .contains(&crate::walls::index("~/.agents"))
    }

    /// A `control` command (or the path of a write) that acts on the machine alone, not on Clio's
    /// own guards: power, users, `sudoers`, or a pattern of the person's `host.json`. Never what
    /// makes code run outside the launcher, where Clio's folders are not hidden: a launcher
    /// (`LAUNCHERS`: `systemd-run`, D-Bus, the schedulers, a multiplexer), the person's own
    /// service manager (`systemctl --user`), a unit folder, a shell start-up file or Clio's
    /// programs (`LAUNCH_PATHS`). Nor one that names Clio's paths, anything called `clio` or keys
    /// (`.ssh`). Quotes and backslashes are dropped first (`c'l'io` is `clio`); it is a word
    /// match, not a parse: whatever is not caught here bypass answers, so it errs on asking.
    pub fn machine_only(&self, text: &str) -> bool {
        let text = &squash(text);
        !starts_outside(text)
            && !self.names_by_glob(text)
            && self.named_walls(text).is_empty()
            && ![text, bare(text).as_str()].iter().any(|t| {
                self.control.as_ref().is_some_and(|r| r.is_match(t))
                    || t.to_lowercase().contains("clio")
                    || t.contains("authorized_keys")
                    || t.contains(".ssh")
            })
    }

    /// The read-only windows (S-68). The enabled skills (`skills::live`) are beside Clio's
    /// folders, so a command that names one is judged as for any folder. A review's stage is in
    /// Clio's folder: a
    /// path to a file in one (plain names, none starting with a dot, so no `..`) is not, by
    /// itself, a reason for `control`, with or without a last `/` or `/.` (`cp -r skill/assets/.`).
    /// Every other path of Clio's still is. The path must end
    /// where the shell ends a word: a quote, `\`, `$`, a backtick or a glob character after it
    /// would join it to what follows, so the match does not end there.
    pub fn with_window(mut self, home: &Path, live: &[PathBuf]) -> Self {
        let spellings = spellings(home, live);
        self.window = (!spellings.is_empty()).then(|| {
            let any = spellings.join("|");
            Regex::new(&format!(
                r#"(?P<pre>^|[^\w.~/$=-])({any})(/[A-Za-z0-9_-][A-Za-z0-9._-]*)+(/\.?)?(?P<post>"?($|[^\w./\-"'\\$`*?\[\]{{}}~]))"#
            ))
            .expect("escaped paths")
        });
        self.window_any = (!spellings.is_empty())
            .then(|| Regex::new(&format!("({})", spellings.join("|"))).expect("escaped paths"));
        self
    }

    /// `command` with each variable set to a path in a window (`S=<live>/demo; bash $S/run.sh`)
    /// read where it is used, and its assignment left as `S=SKILL`: what the command names in the
    /// window is then judged where it is used. Only a variable set on its own (`S=…;`, never
    /// `S=… cmd`), to a whole word (unquoted, or in one pair of double quotes) that starts with a
    /// window, and used nowhere but as plain `$S` or `${S}`; none at all when the command could
    /// reach a variable another way (`${!`, `eval`, `export`, a here-doc, a pipe into a shell).
    /// Any other stays as written, so its path of Clio's is seen.
    fn window_vars(&self, command: &str) -> String {
        static ASSIGN: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
                r#"(?:^|[;&|(\n])\s*(?P<name>[A-Za-z_][A-Za-z0-9_]*)=(?:"(?P<quoted>[^"$\\`]*)"|(?P<plain>[^\s;&|'"`$()<>\\]+))\s*(?P<end>$|[;&|)\n])"#,
            )
            .expect("a fixed pattern")
        });
        let Some(any) = &self.window_any else {
            return command.to_owned();
        };
        if command.contains("${!")
            || command.contains("<<")
            || evals(command)
            || into_shell(command)
        {
            return command.to_owned();
        }
        let in_window = |v: &str| {
            any.find(v).is_some_and(|m| {
                m.start() == 0 && (m.end() == v.len() || v[m.end()..].starts_with('/'))
            })
        };
        let mut out = command.to_owned();
        let mut at = 0;
        while let Some(c) = ASSIGN.captures_at(&out, at) {
            let (whole, name) = (c.get(0).expect("a match"), c.name("name").expect("a name"));
            at = c
                .name("end")
                .map_or(whole.end(), |e| e.start())
                .max(whole.start() + 1);
            let value = c
                .name("quoted")
                .or(c.name("plain"))
                .expect("a value")
                .as_str();
            if !in_window(value) {
                continue;
            }
            let uses = Regex::new(&format!(r"\b{}\b", name.as_str())).expect("a name");
            let plain: Option<Vec<std::ops::Range<usize>>> = uses
                .find_iter(&out)
                .filter(|u| u.start() != name.start())
                .map(|u| {
                    let (before, after) = (&out[..u.start()], &out[u.end()..]);
                    if before.ends_with("${") && after.starts_with('}') {
                        Some(u.start() - 2..u.end() + 1)
                    } else if before.ends_with('$') && !before.ends_with("\\$") {
                        Some(u.start() - 1..u.end())
                    } else {
                        None
                    }
                })
                .collect();
            let Some(plain) = plain else {
                continue;
            };
            let (value, assign) = (
                value.to_owned(),
                name.start()..c.name("end").map_or(whole.end(), |e| e.start()),
            );
            // A use before it reads another value: left as it is.
            let mut next = out.clone();
            for r in plain.iter().rev().filter(|r| r.start > assign.start) {
                next.replace_range(r.clone(), &value);
            }
            next.replace_range(assign, &format!("{}=SKILL ", name.as_str()));
            out = next;
            at = 0;
        }
        out
    }

    /// Whether the window's paths may be taken as its in `command` at all: not when the shell
    /// could build another path from them (`..`, `${S%/*}` or any `${…}` with an operator, `PWD`,
    /// `$(…)`, backticks, `eval`), when code given on the command line reads them (`bash -c`,
    /// `python3 -c`, `node -e`, a here-doc, a pipe into a shell), or under `sudo`.
    fn window_holds(&self, command: &str) -> bool {
        static BRACES: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"\$\{[^}]*\}?").expect("a fixed pattern"));
        static PLAIN: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"^\$\{[A-Za-z_][A-Za-z0-9_]*\}$").expect("a fixed pattern")
        });
        !["..", "PWD", "$(", "`", "<<"]
            .iter()
            .any(|t| command.contains(t))
            && !evals(command)
            && BRACES
                .find_iter(command)
                .all(|b| PLAIN.is_match(b.as_str()))
            && !into_shell(command)
            && !runs_code(command)
            && !self.uses_sudo(command)
    }

    /// Does `command` plainly write in a window? A `>` onto it; a path in it glued to anything
    /// (an option, a script); `sed` with anything but printing; `cp` onto it. After a `cd` into
    /// it, any redirection and any `cp` too. Any other program naming a file in it is not held
    /// here: the window is read-only in the jail, whatever the program is.
    fn window_writes(&self, command: &str) -> bool {
        static REDIRECT: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"[0-9&]?>[>|]?\s*([^&\s]|&[^0-9\s-])").expect("a fixed pattern")
        });
        static SED_READS: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"^(-[nEr]+|(\$|[0-9]+)(,(\$|[0-9]+))?p|/[^/]*/p)$")
                .expect("a fixed pattern")
        });
        let Some(any) = &self.window_any else {
            return false;
        };
        let onto = Regex::new(&format!(r#">[>|]?\s*["']?\s*{}"#, any.as_str())).expect("escaped");
        if onto.is_match(command) {
            return true;
        }
        let starts = |x: &str| any.find(x).is_some_and(|m| m.start() == 0);
        let names = |x: &String| any.is_match(x);
        let cmds = simple_commands(command);
        let inside = cmds
            .iter()
            .any(|w| w.first().is_some_and(|p| p == "cd") && w.get(1).is_some_and(|a| starts(a)));
        let quiet = |t: &str| t.starts_with("/dev/null") || t.starts_with("/dev/std");
        if inside
            && REDIRECT
                .captures_iter(command)
                .any(|c| !quiet(&command[c.get(1).expect("a target").start()..]))
        {
            return true;
        }
        cmds.iter().any(|w| {
            // `2>&1` is cut at its `&`: the `1` is no program.
            if (!inside && !w.iter().any(names)) || w[0].bytes().all(|b| b.is_ascii_digit()) {
                return false;
            }
            if w.iter().any(|x| names(x) && !starts(x)) {
                return true;
            }
            let (p, args) = (w[0].as_str(), &w[1..]);
            match p {
                "sed" => !args.iter().all(|a| starts(a) || SED_READS.is_match(a)),
                "cp" => {
                    inside
                        || args.iter().any(|a| {
                            a == "-T"
                                || a.starts_with("-t")
                                || a.starts_with("--target")
                                || a.starts_with("--no-target")
                        })
                        || args
                            .iter()
                            .filter(|a| !a.starts_with('-'))
                            .skip(1)
                            .any(names)
                }
                // Any other program may name a file in a window: the jail binds it read-only
                // (proved by the launcher's self-test), so `find`, `rsync` or `test` only read.
                _ => false,
            }
        })
    }

    /// The person's `host.json`: it can only add (patterns are matched like the factory ones,
    /// against each normalized simple command).
    pub fn with_file(mut self, json: &str) -> Result<Self, String> {
        let file: HostFile = serde_json::from_str(json).map_err(|e| format!("host.json: {e}"))?;
        for f in file.foreign {
            let mut c = f.components();
            let name = matches!((c.next(), c.next()), (Some(Component::Normal(_)), None));
            if !f.is_absolute() && !name {
                return Err(format!(
                    "host.json: the foreign folder «{}» must be an absolute path or a folder name",
                    f.display()
                ));
            }
            self.foreign.push(f);
        }
        for a in file.ask {
            if matches!(a.class, Class::Secret | Class::Memory) {
                return Err(format!("host.json: «{}» is not a class of action", a.class));
            }
            let re = Regex::new(&a.pattern)
                .map_err(|e| format!("host.json: invalid pattern «{}»: {e}", a.pattern))?;
            self.rules.push((a.class, re));
        }
        Ok(self)
    }

    /// Why an item of `class` for `what` waits (`lib.rs` stores it): `BODY_LINE` for a `control`
    /// line only the per-line pass made `control` (the whole text alone is not), else
    /// `item_reason`.
    pub fn reason(&self, class: Class, what: &str, machine: bool) -> Option<&'static str> {
        if class == Control
            && what.contains('\n')
            && self.classify_text(what, own_or_signs_in, false) != Some(Control)
        {
            return Some(BODY_LINE);
        }
        let other = without_comments(what);
        let read = |t: &str| item_reason(class, t, machine);
        read(what)
            .or_else(|| other.as_deref().and_then(read))
            .or_else(|| {
                // A launched line that names Clio's folder with a glob (`c?io`) is a launcher line
                // naming Clio too: `item_reason` cannot see it without the folders.
                (class == Control
                    && launches(what, |t| {
                        names_clio(t)
                            || [t.to_owned(), bare(t)]
                                .iter()
                                .any(|t| self.names_by_glob(t))
                    }))
                .then_some(OWN_COMMAND)
            })
    }

    /// The strictest class of the whole command and of each of its physical lines read alone
    /// (`lines`), and of its other reading (`without_comments`): no line bash runs hides from the
    /// list.
    pub fn classify_command(&self, command: &str) -> Option<Class> {
        let work = self.pushes_work(command);
        let other = without_comments(command);
        std::iter::once(command)
            .chain(other.as_deref())
            .flat_map(|text| {
                std::iter::once(self.classify_text(text, own_or_signs_in, work))
                    .chain(lines(text).map(|l| self.classify_text(l, own_at_command, work)))
            })
            .flatten()
            .max_by_key(|c| strictness(*c))
    }

    /// The line is nothing but a `git push` that names no branch (`git push`, `git push origin
    /// HEAD`), a `cd <folder> &&` before it and a reader after it (`| tail`) at most, and git says,
    /// asked now in the folder it runs in, that it goes to a work branch (`push::to_work_branch`).
    /// Any other line that could change the branch, the remote or git's settings first is not.
    fn pushes_work(&self, command: &str) -> bool {
        let (line, after) = command.split_once('|').unwrap_or((command, ""));
        if !line.contains("push")
            || !text_only(after)
            || line.contains(['\'', '"', '\\', '*', '?', '[', '{'])
            || crate::walls::line(line, &self.home, false).is_none_or(|l| l.keys != ["git"])
        {
            return false;
        }
        self.walk(line).iter().any(|(cwd, w)| {
            let mut words = w.iter().map(String::as_str);
            if words.next() != Some("git") {
                return false;
            }
            let mut dir = cwd.clone();
            loop {
                match words.next() {
                    Some("push") => break,
                    Some("--no-pager" | "-P") => {}
                    // A `..` past a link, or a `~user`, is not where its name says.
                    Some("-C") => match words.next() {
                        Some(d) if !d.contains("..") && !d.replace("~/", "").contains('~') => {
                            dir = self.resolve(&dir, d);
                        }
                        _ => return false,
                    },
                    _ => return false,
                }
            }
            let args: Vec<&str> = words.collect();
            push_words(&args).is_some_and(|p| {
                p.iter().skip(1).all(|r| matches!(*r, "HEAD" | "@"))
                    && crate::push::to_work_branch(&self.home, &dir, p.first().copied())
            })
        })
    }

    /// `command`'s class, with `own` telling the person's own commands in it, and `work` that its
    /// `git push` goes to a work branch it does not name (`pushes_work`).
    fn classify_text(&self, command: &str, own: fn(&str) -> bool, work: bool) -> Option<Class> {
        // As the shell reads it: a line continued with `\` is one line.
        let command = &joined(command);
        // Signing in or out, and the person's own Clio commands, are theirs (Ruling O, S-72),
        // however they are spelled or launched.
        // A sign-in is one of them (`clio mcp …`, `clio vault …`); `signs_in` gives its reason.
        if own(command) {
            return Some(Control);
        }
        let seen = squash(command);
        let mut outside = seen.clone();
        // A path in a window is not, by itself, a reason for `control` (S-68), unless the shell
        // could build another path from it or the command writes there (`window_holds`,
        // `window_writes`). Each match takes the character after it, which the next one may
        // start from: again until nothing changes.
        if let Some(w) = self.window.as_ref().filter(|_| self.window_holds(&seen)) {
            let resolved = self.window_vars(&seen);
            if !self.window_writes(&resolved) {
                outside = resolved;
                while let std::borrow::Cow::Owned(o) = w.replace_all(&outside, "${pre}SKILL${post}")
                {
                    outside = o;
                }
            }
        }
        if self.control.as_ref().is_some_and(|r| r.is_match(&outside)) || self.names_by_glob(&seen)
        {
            return Some(Control);
        }
        // A window is read-only in the jail, and that is what keeps it (S-68): a command that
        // names one and could act outside the jail's view of it (`sudo`, another process's root
        // under `/proc`) waits for the person.
        static PROC: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"/proc/[^/\s]+/(root|cwd)\b").expect("a fixed pattern"));
        if self.window_any.as_ref().is_some_and(|w| w.is_match(&seen))
            && (self.uses_sudo(&seen) || PROC.is_match(&seen))
        {
            return Some(Control);
        }
        // The home's walls (S-74, S-75, S-76): a store named at all, an agent's home (the shared
        // skills folder among them) named by anything but a reader or `cd`, unless the command
        // is nothing but that row's own client.
        let named = self.named_walls(&seen);
        if !named.is_empty() {
            let open = crate::walls::line(command, &self.home, false)
                .map(|l| l.keys)
                .unwrap_or_default();
            let writes = command.contains('>')
                || simple_commands(command)
                    .iter()
                    .any(|w| w[0] != "cd" && !READERS.contains(&w[0].as_str()));
            for i in named {
                let row = &crate::walls::WALLS[i];
                if row.opens.iter().any(|k| open.contains(k)) {
                    continue;
                }
                if row.closed != crate::walls::Closed::ReadOnly || writes {
                    return Some(Control);
                }
            }
        }
        // A start-up file, a unit folder or Clio's programs, named by anything but a reader.
        if LAUNCH_PATHS.is_match(command)
            && (command.contains('>')
                || simple_commands(command)
                    .iter()
                    .any(|w| !READERS.contains(&w[0].as_str())))
        {
            return Some(Control);
        }
        // Every simple command counts, never only the first that matches (C1): a line is as
        // strict as its strictest part, so a launcher behind a delete is still `control`.
        simple_commands(command)
            .iter()
            .filter_map(|w| {
                let line = w.join(" ");
                let w: Vec<&str> = w.iter().map(String::as_str).collect();
                self.rules
                    .iter()
                    .find(|(_, r)| r.is_match(&line))
                    .map(|(c, _)| *c)
                    .or_else(|| self.by_code(&w, &line, work))
            })
            .max_by_key(|c| strictness(*c))
    }

    pub fn classify_write(&self, path: &Path) -> Option<Class> {
        let p = path.to_string_lossy();
        // The person's own service manager's units (S-69: the services' timer among them), the
        // system's, the shell's start-up files and Clio's programs (`LAUNCH_PATHS`).
        if p.starts_with("/etc/sudoers")
            || p.contains("authorized_keys")
            || LAUNCH_PATHS.is_match(&p)
            || self.in_wall(path, false)
        {
            Some(Control)
        } else if path.exists()
            && path
                .file_name()
                .is_some_and(|n| self.backup.is_match(&n.to_string_lossy()))
        {
            Some(Delete)
        } else {
            None
        }
    }

    /// A file tool reading (`fs_read`, `fs_list`, `fs_glob`) inside one of the person's
    /// credential stores (S-75): `control`, as a write in an agent's home is (S-76). `path` is
    /// resolved already.
    pub fn classify_read(&self, path: &Path) -> Option<Class> {
        self.in_wall(path, true).then_some(Control)
    }

    /// `path` is taken as given: the caller resolves `..` and links first.
    pub fn is_foreign(&self, path: &Path) -> bool {
        self.foreign.iter().any(|f| {
            if f.is_absolute() {
                path.starts_with(f)
            } else {
                path.components().any(|c| c.as_os_str() == f.as_os_str())
            }
        })
    }

    pub fn reads_foreign(&self, command: &str) -> bool {
        simple_commands(command).iter().any(|w| {
            let w: Vec<&str> = w.iter().map(String::as_str).collect();
            matches!(
                w.as_slice(),
                ["journalctl", ..]
                    | ["docker" | "docker-compose" | "kubectl", "logs", ..]
                    | ["docker", "compose", "logs", ..]
            ) || w.iter().any(|a| {
                let a = a.rsplit('=').next().unwrap_or(a);
                self.is_foreign(Path::new(a.trim_start_matches('<')))
            })
            // A path relative to where a `cd` before it went (`cd /var && cat mail/x`), as
            // `reads_under` follows it. A variable or a link is still not followed: it is a list.
        }) || self.walk(command).iter().any(|(cwd, w)| {
            w.iter().skip(1).any(|a| {
                let a = a.rsplit('=').next().unwrap_or(a).trim_start_matches('<');
                !a.is_empty() && !a.starts_with('-') && self.is_foreign(&self.resolve(cwd, a))
            })
        })
    }

    /// Another agent's instruction or configuration file (S-77): one of `AGENT_FILES` by name
    /// (without case), `.vscode/tasks.json`, or anything in a folder of `AGENT_DIRS`. Not a file
    /// of Clio's read-only window of her skills, and not the code of a worktree kept in such a
    /// folder (`.claude/worktrees/<name>/…`: only what is inside it counts). `path` as given.
    pub fn is_agent_file(&self, path: &Path) -> bool {
        let p = path.to_string_lossy();
        if self.window_any.as_ref().is_some_and(|w| w.is_match(&p))
            && !path.components().any(|c| c == Component::ParentDir)
        {
            return false;
        }
        let names: Vec<&str> = path
            .components()
            .filter_map(|c| match c {
                Component::Normal(n) => n.to_str(),
                _ => None,
            })
            .collect();
        let is = |n: &str, of: &[&str]| of.iter().any(|f| n.eq_ignore_ascii_case(f));
        let start = names
            .windows(3)
            .rposition(|w| is(w[0], &AGENT_DIRS) && w[1] == "worktrees")
            .map_or(0, |i| i + 3);
        let names = names.get(start..).unwrap_or_default();
        names.last().is_some_and(|n| is(n, &AGENT_FILES))
            || names.iter().any(|n| is(n, &AGENT_DIRS))
            || names.ends_with(&[".vscode", "tasks.json"])
    }

    /// The command names another agent's file (`is_agent_file`), as `reads_foreign` looks at
    /// words; also after a `:` (`git show HEAD:AGENTS.md`).
    pub fn names_agent_file(&self, command: &str) -> bool {
        simple_commands(command).iter().flatten().any(|a| {
            let a = a.rsplit('=').next().unwrap_or(a).trim_start_matches('<');
            let a = a.rsplit(':').next().unwrap_or(a);
            self.is_agent_file(Path::new(a))
        })
    }

    /// Where each `git clone` and `gh repo clone` of `command` puts the repository, as far as the
    /// command line tells it (S-77): the folder given, or the repository's name, under where the
    /// command is then (`cd`, `git -C`). Never the home, nor a folder above it: that would make
    /// the person's whole home outside text. A list, not a parse: a variable, a script or an
    /// alias hides it.
    pub fn clone_dests(&self, command: &str) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for (cwd, w) in self.walk(command) {
            let (mut base, mut i) = (cwd, 1);
            let rest = match w[0].as_str() {
                "git" => {
                    while let Some(o) = w.get(i).filter(|o| o.starts_with('-')) {
                        if o == "-C"
                            && let Some(d) = w.get(i + 1)
                        {
                            base = self.resolve(&base, d);
                        }
                        i += if matches!(o.as_str(), "-C" | "-c") {
                            2
                        } else {
                            1
                        };
                    }
                    match w.get(i..) {
                        Some([c, rest @ ..]) if c == "clone" => rest,
                        _ => continue,
                    }
                }
                "gh" => {
                    while let Some(o) = w.get(i).filter(|o| o.starts_with('-')) {
                        i += if matches!(o.as_str(), "-R" | "--repo") {
                            2
                        } else {
                            1
                        };
                    }
                    match w.get(i..) {
                        Some([r, c, rest @ ..]) if r == "repo" && c == "clone" => rest,
                        _ => continue,
                    }
                }
                _ => continue,
            };
            let gh = w[0] == "gh";
            let mut pos = Vec::new();
            let mut j = 0;
            while let Some(a) = rest.get(j) {
                j += 1;
                if a == "--" {
                    // gh: what follows is git's options; git: only names follow.
                    if !gh {
                        pos.extend(rest[j..].iter());
                    }
                    break;
                }
                if a.starts_with('-') {
                    let valued: &[&str] = if gh {
                        &["-u", "--upstream-remote-name"]
                    } else {
                        &CLONE_VALUED
                    };
                    if takes_value(a, valued) {
                        j += 1;
                    }
                } else {
                    pos.push(a);
                }
            }
            let Some(repo) = pos.first() else { continue };
            let dir = match pos.get(1) {
                Some(d) => (*d).clone(),
                None => {
                    let r = repo.trim_end_matches('/');
                    let r = r.strip_suffix(".git").unwrap_or(r).trim_end_matches('/');
                    r.rsplit(['/', ':']).next().unwrap_or(r).to_owned()
                }
            };
            if dir.is_empty() {
                continue;
            }
            let dest = self.resolve(&base, &dir);
            if !self.home.starts_with(&dest) {
                out.push(dest);
            }
        }
        out
    }

    /// The command runs in one of `dirs` (after a `cd`) or names a path in one (S-77).
    /// A `cd` names the folder it goes to, so a word is enough.
    pub fn reads_under(&self, command: &str, dirs: &[PathBuf]) -> bool {
        let under = |p: &Path| dirs.iter().any(|d| p.starts_with(d));
        !dirs.is_empty()
            && self.walk(command).iter().any(|(cwd, w)| {
                w.iter().skip(1).any(|a| {
                    let a = a.rsplit('=').next().unwrap_or(a).trim_start_matches('<');
                    !a.is_empty() && !a.starts_with('-') && under(&self.resolve(cwd, a))
                })
            })
    }

    /// Each simple command of `command` (quotes dropped, wrappers peeled, a shell's `-c` looked
    /// into, the program by its bare name; its options kept) with the folder it runs in: the
    /// home, then wherever a `cd` or `pushd` before it went.
    pub(crate) fn walk(&self, command: &str) -> Vec<(PathBuf, Vec<String>)> {
        let mut out = Vec::new();
        self.walk_into(&command.replace("\\\n", ""), self.home.clone(), &mut out);
        out
    }

    fn walk_into(
        &self,
        command: &str,
        mut cwd: PathBuf,
        out: &mut Vec<(PathBuf, Vec<String>)>,
    ) -> PathBuf {
        for words in split(command) {
            let mut w = unwrap(&words).to_vec();
            let Some(p) = w.first_mut() else { continue };
            if !p.contains(['<', '>']) {
                *p = p.rsplit('/').next().unwrap_or(p).to_owned();
            }
            if let Some(s) = script(&w) {
                cwd = self.walk_into(s, cwd, out);
                continue;
            }
            if matches!(w[0].as_str(), "cd" | "pushd") {
                cwd = match w.get(1) {
                    None => self.home.clone(),
                    Some(d) if d.starts_with('-') => cwd,
                    Some(d) => self.resolve(&cwd, d),
                };
            }
            out.push((cwd.clone(), w));
        }
        cwd
    }

    /// `word` as a path from `cwd`: `~`, `$HOME` and `${HOME}` are the home; `.` and `..` are
    /// taken out by name (no link is followed).
    pub(crate) fn resolve(&self, cwd: &Path, word: &str) -> PathBuf {
        let p = if matches!(word, "~" | "$HOME" | "${HOME}") {
            self.home.clone()
        } else if let Some(r) = ["~/", "$HOME/", "${HOME}/"]
            .iter()
            .find_map(|h| word.strip_prefix(h))
        {
            self.home.join(r)
        } else {
            cwd.join(word)
        };
        let mut out = PathBuf::new();
        for c in p.components() {
            match c {
                Component::ParentDir => {
                    out.pop();
                }
                Component::CurDir => {}
                c => out.push(c),
            }
        }
        out
    }

    /// A command that reaches past the launcher's network cut by itself (Unix sockets are not cut):
    /// it marks the session as `web`, as `network: true` does.
    pub fn reaches_out(&self, command: &str) -> bool {
        simple_commands(command)
            .iter()
            .any(|w| goes_out(command, w))
    }

    /// `reaches_out`, but for a question to this machine's own Docker (`docker_reads`): it sends
    /// nothing, so it does not wait for the person (S-81). It still marks the session.
    pub fn sends_by_itself(&self, command: &str) -> bool {
        let cmds = split(command);
        // A daemon named on the line may be another machine's.
        let named = cmds.iter().flatten().any(|a| a.contains("DOCKER_"));
        cmds.iter()
            .filter(|raw| named || !docker_reads(raw))
            .any(|raw| {
                let mut w = Vec::new();
                normalize(raw, &mut w);
                w.iter().any(|w| goes_out(command, w))
            })
    }

    /// A command that changes a unit through the service manager: `systemctl` or `service` with a
    /// verb that does more than read. A round (S-71) sees `/run`, so its sockets reach the manager.
    pub fn changes_units(&self, command: &str) -> bool {
        // What a substitution or `xargs` adds to a line is not in its words: with no verb there, it
        // may be one that changes something.
        let unseen = ["$(", "`", "<(", ">(", "xargs"]
            .iter()
            .any(|t| command.contains(t));
        simple_commands(command).iter().any(|w| {
            let units = matches!(w[0].as_str(), "systemctl" | "service");
            let Some(args) = without_redirections(w[1..].iter().map(String::as_str)) else {
                return units;
            };
            match w[0].as_str() {
                "systemctl" => match systemctl_verb(&args) {
                    Some(v) => !UNIT_READS.contains(&v),
                    None => unseen,
                },
                "service" => args.get(1).map_or(unseen, |v| *v != "status"),
                _ => false,
            }
        })
    }

    /// The command names `sudo` anywhere, quoted or nested included: root reaches past every
    /// cut of the launcher (the network namespace among them). A word match, not a parse, but on
    /// a line that only reads or prints text (`text_only`: `grep sudo src`).
    pub fn uses_sudo(&self, command: &str) -> bool {
        self.sudo.is_match(command) && !text_only(command)
    }

    /// `sudo` only looks (S-81): every `sudo` of the line runs one of `SUDO_READS` with options that
    /// only read, and whatever else is on it reads or prints text (`SUDO_BESIDE`). A closed list
    /// that fails closed: what is built at run time (a substitution, a variable, a brace, an option
    /// a glob may become), a redirection to a file, an assignment and any other program are not on it.
    pub fn sudo_reads(&self, command: &str) -> bool {
        if ["$", "`", "<<", "<(", ">("]
            .iter()
            .any(|t| command.contains(t))
        {
            return false;
        }
        let quiet = |w: &&String| {
            !matches!(
                w.as_str(),
                "2>&1" | "2>/dev/null" | ">/dev/null" | "1>/dev/null"
            )
        };
        split(&joined(command)).iter().all(|raw| {
            let w: Vec<&str> = raw.iter().filter(quiet).map(String::as_str).collect();
            if w.iter().any(|a| a.contains(['<', '>'])) {
                return false;
            }
            match w.as_slice() {
                [] => true,
                ["sudo", "-n" | "--non-interactive", rest @ ..] | ["sudo", rest @ ..] => {
                    root_reads(rest)
                }
                // `sort` writes a file (`-o`) and runs a program (`--compress-program`).
                ["sort", args @ ..] => !args.iter().any(|a| {
                    a.starts_with("--o")
                        || a.starts_with("--c")
                        || (a.starts_with('-') && !a.starts_with("--") && a.contains('o'))
                }),
                // `uniq IN OUT` writes its second file.
                ["uniq", args @ ..] => args.iter().all(|a| a.starts_with('-')),
                [p, ..] => SUDO_BESIDE.contains(p),
            }
        })
    }

    /// Docker deletes on this line what it cannot give back (S-81): volumes, `system prune`.
    pub fn docker_deletes(&self, command: &str) -> bool {
        self.walk(&without_data(command)).iter().any(|(_, w)| {
            let w: Vec<&str> = w.iter().map(String::as_str).collect();
            PROGRAMS.contains(&w[0]) && docker::read(&w).class == Some(Delete)
        })
    }

    /// `sudo` deletes on this line (S-81): a word after it is one of `DELETERS` (`xargs sudo rm`,
    /// `sudo sh -c 'rm …'`, `sudo find … -delete`), what it runs is a `delete` of the list, or its
    /// program is only known at run time (`sudo $X`). Where a shell reads what the line holds (a
    /// pipe, a here-document) the words of the whole line count. A word match, that errs on waiting.
    pub fn sudo_deletes(&self, command: &str) -> bool {
        if !self.uses_sudo(command) {
            return false;
        }
        let text = joined(command);
        let deletes = |words: &str| {
            words
                .split(|c: char| !(c.is_alphanumeric() || "._/-".contains(c)))
                .map(base)
                .any(|w| {
                    // `rsync`'s `--delete`, `--delete-after`…, and `sfdisk`'s.
                    DELETERS.contains(&w) || w.starts_with("mkfs.") || w.starts_with("--delete")
                })
        };
        let cmds = split(&text);
        // `sudo -s`, `sudo -i` and `sudo su` are root's shell.
        let root_shell = |raw: &Vec<String>| {
            let w = unwrap(raw);
            match w.first() {
                Some(p) => base(p) == "su" && script(&with_base(w)).is_none(),
                None => raw.iter().any(|a| {
                    a.starts_with("--shell")
                        || a.starts_with("--login")
                        || (a.starts_with('-') && !a.starts_with("--") && a.contains(['s', 'i']))
                }),
            }
        };
        let fed = text.contains("<<")
            || shell_reads(&text)
            || into_shell(&text)
            || cmds.iter().any(root_shell);
        if fed && deletes(&bare(&text)) {
            return true;
        }
        cmds.iter().any(|raw| {
            let Some(at) = raw.iter().position(|w| self.sudo.is_match(w)) else {
                return false;
            };
            let mut run = Vec::new();
            normalize(raw, &mut run);
            raw[at..].iter().any(|w| deletes(w))
                || unwrap(raw)
                    .first()
                    .is_some_and(|p| p.starts_with('$') && !p.contains('/'))
                || run.iter().any(|w| {
                    let line = w.join(" ");
                    let w: Vec<&str> = w.iter().map(String::as_str).collect();
                    self.rules
                        .iter()
                        .any(|(c, r)| *c == Delete && r.is_match(&line))
                        || self.by_code(&w, &line, false) == Some(Delete)
                })
        })
    }

    /// The rows a pattern says badly: they look at the arguments one by one. `work`: `pushes_work`.
    fn by_code(&self, w: &[&str], line: &str, work: bool) -> Option<Class> {
        match w {
            ["rm", args @ ..] if rm_recursive(args) => Some(Delete),
            // Moving a backup away is losing it; making one (`mv x x.bak`) is not.
            ["mv", args @ ..]
                if args
                    .iter()
                    .filter(|a| !a.starts_with('-'))
                    .rev()
                    .skip(1)
                    .any(|a| self.backup.is_match(a)) =>
            {
                Some(Delete)
            }
            ["git", "push", args @ ..] if !work && push_shared(args) => Some(Send),
            ["gh", "api", args @ ..] if api_changes(args) => Some(Send),
            ["curl", args @ ..] if sends_out(args, true) => Some(Send),
            ["wget", args @ ..] if sends_out(args, false) => Some(Send),
            [p, ..] if PROGRAMS.contains(p) && docker::read(w).class.is_some() => {
                docker::read(w).class
            }
            _ if self.overwrite.is_match(line) && !makes_backup(w, line) => Some(Delete),
            _ => None,
        }
    }
}

/// What `sudo` runs (`w`: its program and arguments) is one of `SUDO_READS`, looking only.
fn root_reads(w: &[&str]) -> bool {
    let Some((program, args)) = w.split_first() else {
        return false;
    };
    let Some((_, never, long)) = SUDO_READS.iter().find(|(p, ..)| p == program) else {
        return false;
    };
    // `systemctl`'s verb is its first plain word: before it, only options that take no other word.
    let verb = *program != "systemctl"
        || args
            .iter()
            .find(|a| {
                !a.contains('=')
                    && !matches!(
                        **a,
                        "--all"
                            | "--failed"
                            | "--full"
                            | "--no-legend"
                            | "--no-pager"
                            | "--plain"
                            | "--quiet"
                            | "--system"
                            | "-a"
                            | "-l"
                            | "-q"
                    )
            })
            .is_none_or(|v| *v != "help" && UNIT_READS.contains(v));
    verb && args.iter().all(|a| {
        if a.starts_with("--") {
            long.contains(&a.split('=').next().unwrap_or(a))
        } else if let Some(short) = a.strip_prefix('-') {
            !short.contains(|c| never.contains(c))
        } else {
            // A brace or a glob in front may become an option.
            !a.starts_with(['*', '?', '['])
        }
    }) && !args.iter().any(|a| a.contains('{'))
}

/// Simple commands as words: quotes dropped (a quoted text is one word), wrappers and shell
/// keywords peeled, the program by its bare name, and its global options dropped (`git -C d push`
/// is `git push`). A shell's or `su`'s `-c` script, and what `docker exec` runs in a container,
/// are looked into as commands of their own.
fn simple_commands(command: &str) -> Vec<Vec<String>> {
    let mut out = Vec::new();
    for words in split(command) {
        normalize(&words, &mut out);
    }
    out
}

/// The words of `text` a shell may open: each without its quotes, and each piece of one that may be a
/// script (`eval`, `awk`) or a variable's value. What `find` is given as a name to look for is none.
fn may_open(text: &str) -> Vec<String> {
    const NAMES: [&str; 5] = ["-name", "-iname", "-path", "-ipath", "-wholename"];
    let cut = |c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '=' | ';' | '&' | '|');
    let mut out = Vec::new();
    for words in simple_commands(text).into_iter().chain(split(text)) {
        let find = words.iter().any(|w| w == "find");
        let mut name = false;
        for w in words {
            if !name {
                out.extend(w.split(cut).map(str::to_owned));
            }
            name = find && NAMES.contains(&w.as_str());
        }
    }
    out
}

/// Whether `word`, with a `(` right after it, is no program: `open(` in `json.load(open('x'))` is a
/// function of another language (a here-document's body, a script in quotes read line by line), and no
/// shell runs it. What it is given is still read: `system("useradd eve")`. One of the shell's own
/// words (`if(`, `time(`) opens a subshell.
fn calls(word: Option<&str>) -> bool {
    const OPENS: [&str; 10] = [
        "if", "then", "elif", "else", "while", "until", "do", "time", "coproc", "in",
    ];
    word.is_some_and(|w| {
        w.ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_') && !OPENS.contains(&w)
    })
}

/// A shell line cut into simple commands at `;`, `&`, `|`, new lines, backticks and parentheses
/// outside quotes. What a double-quoted text runs (`$(…)`, backticks) is a command of its own too.
/// As in bash, a `#` that starts a word outside quotes comments to the end of its line (even past
/// a last `\`): its text is no word and opens no quote.
pub(crate) fn split(line: &str) -> Vec<Vec<String>> {
    let (mut cmds, mut words, mut word) = (Vec::new(), Vec::new(), None::<String>);
    let mut nested = Vec::new();
    let mut chars = line.chars();
    // Whether a `#` here would start a comment (`comment_can_follow`), and the `${` open.
    let (mut start, mut braces) = (true, 0usize);
    // The character before, outside quotes: `2>&1` and `>|f` are a redirection, not two commands.
    let mut before = ' ';
    while let Some(c) = chars.next() {
        let was_start = start;
        start = comment_can_follow(c);
        let redirects = matches!((before, c), ('<' | '>', '&') | ('>', '|'));
        before = c;
        match c {
            _ if redirects => word.get_or_insert_default().push(c),
            '\'' => word
                .get_or_insert_default()
                .extend(chars.by_ref().take_while(|&c| c != '\'')),
            '"' => {
                let mut q = String::new();
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => q.extend(chars.next()),
                        c => q.push(c),
                    }
                }
                if q.contains("$(") || q.contains('`') {
                    nested.push(q.clone());
                }
                word.get_or_insert_default().push_str(&q);
            }
            '\\' => match chars.next() {
                Some('\n') | None => start = was_start,
                Some(n) => word.get_or_insert_default().push(n),
            },
            '(' if words.is_empty() && calls(word.as_deref()) => word = None,
            ';' | '&' | '|' | '\n' | '`' | '(' | ')' => {
                words.extend(word.take());
                cmds.push(std::mem::take(&mut words));
            }
            '#' if was_start && braces == 0 => {
                if chars.by_ref().any(|c| c == '\n') {
                    cmds.push(std::mem::take(&mut words));
                    start = true;
                }
            }
            '{' if word.as_deref().is_some_and(|w| w.ends_with('$')) => {
                braces += 1;
                word.get_or_insert_default().push(c);
            }
            '}' if braces > 0 => {
                braces -= 1;
                word.get_or_insert_default().push(c);
            }
            ' ' | '\t' => words.extend(word.take()),
            c => word.get_or_insert_default().push(c),
        }
    }
    words.extend(word.take());
    cmds.push(words);
    for q in nested {
        cmds.extend(split(&q));
    }
    cmds
}

/// After `c` (outside quotes, not escaped), a `#` that follows starts a comment, as in bash: `c`
/// is a space or a tab (only those: `\r`, `\f` or U+00A0 are word characters to bash), a new
/// line, `;`, `&`, `|` or `(`. Never after `)` or a backtick (`$(true)#` is a word).
fn comment_can_follow(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | ';' | '&' | '|' | '(')
}

/// `text` read with no comment in it, when a `#` of it may be a word to bash where `split` starts
/// a comment: inside a `${…}` that a `}` of its own `$(…)` seemed to close, or after a `(` or `|`
/// of a `=~`'s regex. It is read both ways (`classify_command`), and the stricter one counts.
fn without_comments(text: &str) -> Option<String> {
    static DOUBT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\$\{.*(?:[$<>]\(|`).*\}.*#.*\}|=~.*[(|]#").expect("a fixed pattern")
    });
    DOUBT.is_match(text).then(|| text.replace('#', "_"))
}

/// `text` with each `\`-new line taken out where bash takes it out: not inside single quotes,
/// and not at the end of a comment, which ends at its new line (`# x \` then a line: it runs).
fn joined(text: &str) -> String {
    let (mut out, mut quote, mut comment) = (String::new(), None::<char>, false);
    let (mut start, mut braces) = (true, 0usize);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if comment {
            comment = c != '\n';
            start = !comment;
            out.push(c);
            continue;
        }
        let was_start = start;
        start = quote.is_none() && comment_can_follow(c);
        match (quote, c) {
            (Some('\''), '\'') => quote = None,
            (Some('\''), _) => {}
            (_, '\\') if chars.peek() == Some(&'\n') => {
                chars.next();
                start = was_start;
                continue;
            }
            (_, '\\') => {
                out.push(c);
                out.extend(chars.next());
                continue;
            }
            (Some(_), '"') => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '#') => comment = was_start && braces == 0,
            (None, '{') if out.ends_with('$') => braces += 1,
            (None, '}') if braces > 0 => braces -= 1,
            _ => {}
        }
        out.push(c);
    }
    out
}

/// What of `line` is outside quotes, as `split` reads them, without the characters a `\` escapes.
pub(crate) fn unquoted(line: &str) -> String {
    let (mut out, mut chars) = (String::new(), line.chars());
    while let Some(c) = chars.next() {
        match c {
            '\'' => chars.by_ref().take_while(|&c| c != '\'').for_each(drop),
            '"' => {
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => {
                            chars.next();
                        }
                        _ => {}
                    }
                }
            }
            '\\' => {
                chars.next();
            }
            c => out.push(c),
        }
    }
    out
}

/// The command after the redirections it starts with (`2>&1 docker run x`), each with its file in the
/// same word or in the next. `None`: it starts with none, or has nothing else.
fn past_redirections(w: &[String]) -> Option<&[String]> {
    let mut rest = w;
    while let Some(first) = rest.first() {
        let to = first.trim_start_matches(|c: char| c.is_ascii_digit());
        if !to.starts_with(['<', '>']) {
            break;
        }
        let alone = to.trim_start_matches(['<', '>', '&', '|']).is_empty();
        rest = rest.get(1 + usize::from(alone)..).unwrap_or(&[]);
    }
    (rest.len() < w.len() && !rest.is_empty()).then_some(rest)
}

/// `args` without their redirections, each with its file in the same word or in the next (`> status
/// restart x`: the file is no verb). `None`: a `<` or `>` glued to the end of another word (`x> f`),
/// or with no plain file after it, where what is an argument and what a file is not told apart.
fn without_redirections<'a>(args: impl IntoIterator<Item = &'a str>) -> Option<Vec<&'a str>> {
    let mut out = Vec::new();
    let mut args = args.into_iter();
    while let Some(a) = args.next() {
        let to = a.trim_start_matches(|c: char| c.is_ascii_digit());
        let alone = a.ends_with(['<', '>', '&', '|']);
        match (to.starts_with(['<', '>']), alone) {
            (true, true) => {
                args.next().filter(|f| !f.contains(['<', '>']))?;
            }
            (true, false) => {}
            (false, true) => return None,
            (false, false) => out.push(a),
        }
    }
    Some(out)
}

/// The verb of `systemctl`'s arguments (`without_redirections`). An option not known to take no
/// value may take the next word (`-H status restart x`): it is given instead, and it is no verb.
fn systemctl_verb<'a>(args: &[&'a str]) -> Option<&'a str> {
    const FLAGS: [&str; 13] = [
        "--user",
        "--system",
        "--global",
        "--failed",
        "--all",
        "--full",
        "--quiet",
        "--plain",
        "--recursive",
        "--no-pager",
        "--no-legend",
        "--version",
        "--help",
    ];
    args.iter().copied().find(|a| {
        let short = a.strip_prefix('-').filter(|o| !o.starts_with('-'));
        let flag = FLAGS.contains(a)
            || (a.starts_with("--") && a.contains('='))
            || short.is_some_and(|o| {
                let glued = o.len() > 1 && o.starts_with(['H', 'M', 't', 'p', 'P', 's', 'n', 'o']);
                glued || o.chars().all(|c| "alqrh".contains(c))
            });
        !flag
    })
}

fn normalize(words: &[String], out: &mut Vec<Vec<String>>) {
    let mut w = unwrap(words).to_vec();
    // Both are read: the file it writes (`>backup.tar x`), and the program.
    if let Some(rest) = past_redirections(&w) {
        normalize(rest, out);
    }
    let Some(p) = w.first_mut() else { return };
    if !p.contains(['<', '>']) {
        *p = p.rsplit('/').next().unwrap_or(p).to_owned();
    }
    if let Some(s) = script(&w) {
        out.extend(simple_commands(s));
        return;
    }
    if let Some((_, valued)) = GLOBALS.iter().find(|(n, _)| w[0] == *n) {
        drop_options(&mut w, 1, valued);
    }
    match w.get(..2).unwrap_or(&[]) {
        [d, c] if d == "docker" && c == "compose" => drop_options(&mut w, 2, COMPOSE),
        [d, _] if d == "docker-compose" => drop_options(&mut w, 1, COMPOSE),
        _ => {}
    }
    // `docker exec [options] CONTAINER COMMAND…`: the command is classified too, and compose's.
    let word = |i: usize| w.get(i).map_or("", String::as_str);
    let exec = match (word(0), word(1), word(2)) {
        ("docker" | "podman" | "docker-compose", "exec", _) => Some(2),
        ("docker" | "podman", "compose", "exec") => Some(3),
        _ => None,
    };
    if let Some(mut i) = exec {
        while let Some(o) = w.get(i).filter(|o| o.starts_with('-')) {
            i += if takes_value(o, EXEC) { 2 } else { 1 };
        }
        if let Some(inner) = w.get(i + 1..).filter(|r| !r.is_empty()) {
            normalize(inner, out);
        }
    }
    out.push(w);
}

/// The script a shell (`bash -c '…'`) or `su` (`su - u -c '…'`) runs.
fn script(w: &[String]) -> Option<&str> {
    match w {
        // `sh`, `bash`, `zsh`, `dash`, `ksh`, `fish`, with options before `-c` (`bash -l -c`, `-xc`,
        // `--norc -c`, `-o pipefail -c`).
        [sh, args @ ..]
            if matches!(sh.as_str(), "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish") =>
        {
            let mut i = 0;
            while let Some(a) = args
                .get(i)
                .filter(|a| a.starts_with('-') || a.starts_with('+'))
            {
                if !a.starts_with("--") && a.ends_with('c') {
                    return args.get(i + 1).map(String::as_str);
                }
                i += if matches!(a.as_str(), "-o" | "+o" | "-O" | "+O") {
                    2
                } else {
                    1
                };
            }
            None
        }
        [su, args @ ..] if su == "su" => {
            args.iter().enumerate().find_map(|(i, a)| match a.as_str() {
                "-c" | "--command" => args.get(i + 1).map(String::as_str),
                a => a.strip_prefix("--command="),
            })
        }
        _ => None,
    }
}

/// Drops the options from `w[from]` on, and the values of those in `valued`.
fn drop_options(w: &mut Vec<String>, from: usize, valued: &[&str]) {
    let mut i = from;
    while let Some(o) = w.get(i).filter(|o| o.starts_with('-')) {
        i += if valued.contains(&o.as_str()) { 2 } else { 1 };
    }
    w.drain(from..i.min(w.len()));
}

/// `opt` takes the next word: it is in `valued`, or it is a cluster of short options (`-iu`)
/// whose last one is. A program (`sudo dpkg`) is no cluster, whatever its last letter.
fn takes_value(opt: &str, valued: &[&str]) -> bool {
    valued.contains(&opt)
        || (opt.starts_with('-')
            && !opt.starts_with("--")
            && opt.len() > 2
            && opt
                .chars()
                .last()
                .is_some_and(|c| valued.contains(&format!("-{c}").as_str())))
}

/// The simple commands `command` surely runs as written, each from its own program on, and whether
/// `sudo` runs it. What is in quotes, or past where a here-document starts, is left out: a name
/// there may be only text, and this says what a line does, not what it may.
pub(crate) fn surely_runs(command: &str) -> Vec<(bool, Vec<String>)> {
    let seen = unquoted(command);
    split(seen.split("<<").next().unwrap_or(""))
        .iter()
        .map(|raw| {
            let own = unwrap(raw);
            let before = &raw[..raw.len() - own.len()];
            // `command -v sudo` only says where it is.
            let asked = before.iter().any(|a| matches!(a.as_str(), "-v" | "-V"));
            let sudo = !asked && before.iter().chain(own.first()).any(|a| base(a) == "sudo");
            (sudo, own.to_vec())
        })
        .collect()
}

fn unwrap(mut w: &[String]) -> &[String] {
    loop {
        let Some((first, rest)) = w.split_first() else {
            return w;
        };
        if KEYWORDS.contains(&first.as_str()) || first.contains('=') {
            // `coproc NAME { cmd; }` runs `cmd`.
            let named = first == "coproc" && rest.get(1).is_some_and(|b| b == "{");
            w = if named { &rest[1..] } else { rest };
            continue;
        }
        let Some((_, valued, plain)) = WRAPPERS.iter().find(|(n, ..)| first == n) else {
            return w;
        };
        w = rest;
        while let Some((opt, more)) = w.split_first() {
            if takes_value(opt, valued) {
                w = more.get(1..).unwrap_or(&[]);
            } else if opt.starts_with('-') || opt.contains('=') {
                w = more;
            } else {
                break;
            }
        }
        w = w.get(*plain..).unwrap_or(&[]);
    }
}

/// `rm -r` of anything but build output or `/tmp` (with no target: fed by `xargs`).
fn rm_recursive(args: &[&str]) -> bool {
    let recursive = args.iter().any(|a| {
        *a == "--recursive"
            || (a.starts_with('-') && !a.starts_with("--") && a.contains(['r', 'R']))
    });
    let mut targets = args.iter().filter(|a| !a.starts_with('-')).peekable();
    let disposable = |t: &str| {
        !t.contains("..")
            && (t.starts_with("/tmp/")
                || matches!(
                    Path::new(t).file_name().and_then(|n| n.to_str()),
                    Some(
                        "node_modules"
                            | "target"
                            | "dist"
                            | "build"
                            | ".venv"
                            | "venv"
                            | "__pycache__"
                            | ".cache"
                            | ".next"
                            | "coverage"
                    )
                ))
    };
    recursive && (targets.peek().is_none() || targets.any(|t| !disposable(t)))
}

/// What writes the file makes a backup (a dump, an archive, a copy), or it is text typed right
/// there (a heredoc): writing it is not losing one.
fn makes_backup(w: &[&str], line: &str) -> bool {
    const MAKERS: [&str; 11] = [
        "pg_dump",
        "pg_dumpall",
        "mysqldump",
        "mariadb-dump",
        "tar",
        "zip",
        "gzip",
        "cp",
        "rsync",
        "restic",
        "borg",
    ];
    MAKERS.contains(&w[0]) || (w[0] == "sqlite3" && w.contains(&".dump")) || line.contains("<<")
}

/// The words of a `git push` (`args`) that are no option: the remote, then what is pushed. `None`:
/// one of its options is more than plain (a forced push, tags, a delete).
fn push_words<'a>(args: &[&'a str]) -> Option<Vec<&'a str>> {
    const PLAIN: [&str; 6] = ["-u", "--set-upstream", "-q", "--quiet", "-v", "--verbose"];
    let (options, words): (Vec<&str>, Vec<&str>) = without_redirections(args.iter().copied())?
        .into_iter()
        .partition(|a| a.starts_with('-'));
    options.iter().all(|o| PLAIN.contains(o)).then_some(words)
}

/// Pushing a work branch of one's own is not sending; a bare push, a forced one, tags, deletes,
/// and `main`/`master`/`HEAD` are.
fn push_shared(args: &[&str]) -> bool {
    let Some(words) = push_words(args) else {
        return true;
    };
    let refs = words.get(1..).unwrap_or(&[]);
    refs.is_empty()
        || refs.iter().any(|r| {
            // As git takes it: `heads/main` is `refs/heads/main` too.
            let dst = r.rsplit(':').next().unwrap_or(r);
            let dst = dst.trim_start_matches("refs/").trim_start_matches("heads/");
            // A pattern, or a list the shell opens (`{x,main}`), may be the main branch as well.
            r.starts_with(['+', ':'])
                || r.contains(['*', '?', '[', ','])
                || dst.starts_with("tags/")
                || matches!(dst, "main" | "master" | "HEAD" | "@" | "tag")
        })
}

/// `gh api` (`args`) that changes something at GitHub, by its method or, with none, by the fields
/// that make it a `POST`: a merge or a push to a main branch is one of these too. A GraphQL query
/// has fields and only reads, unless it is a `mutation` or its text is in a file.
fn api_changes(args: &[&str]) -> bool {
    let value = |long: &str, short: &str| {
        args.iter().enumerate().find_map(|(i, a)| {
            if *a == long || *a == short {
                return Some(args.get(i + 1).copied().unwrap_or(""));
            }
            a.strip_prefix(long)
                .and_then(|v| v.strip_prefix('='))
                .or_else(|| a.strip_prefix(short).filter(|v| !v.starts_with('-')))
        })
    };
    if args.contains(&"graphql") {
        return args
            .iter()
            .any(|a| a.contains("mutation") || a.contains("=@"))
            || value("--input", "--input").is_some();
    }
    match value("--method", "-X") {
        Some(m) => !m.eq_ignore_ascii_case("GET") && !m.eq_ignore_ascii_case("HEAD"),
        None => [
            ("--field", "-F"),
            ("--raw-field", "-f"),
            ("--input", "--input"),
        ]
        .iter()
        .any(|(long, short)| value(long, short).is_some()),
    }
}

/// curl or wget that sends data or a non-GET method to anywhere but this machine, or that takes
/// what it does from a file (`-K`). `curl`: a
/// cluster of short options (`-sd`, `-sSX POST`) counts too.
fn sends_out(args: &[&str], curl: bool) -> bool {
    const DATA: [&str; 11] = [
        "-K",
        "--config",
        "-d",
        "-F",
        "-T",
        "--data",
        "--form",
        "--upload-file",
        "--json",
        "--post-data",
        "--post-file",
    ];
    let sending = args.iter().enumerate().any(|(i, a)| {
        let short = if curl { cluster(a) } else { None };
        let method = ["-X", "--request", "--method"]
            .iter()
            .find_map(|f| a.strip_prefix(f))
            .map(|m| m.trim_start_matches('='))
            .or(short.filter(|(o, _)| *o == 'X').map(|(_, m)| m));
        DATA.iter().any(|d| a.starts_with(d))
            || short.is_some_and(|(o, _)| matches!(o, 'd' | 'F' | 'T' | 'K'))
            || method.is_some_and(|m| {
                let m = if m.is_empty() {
                    args.get(i + 1).copied().unwrap_or("")
                } else {
                    m
                };
                !m.eq_ignore_ascii_case("GET") && !m.eq_ignore_ascii_case("HEAD")
            })
    });
    let urls: Vec<&&str> = args.iter().filter(|a| a.contains("://")).collect();
    sending && (urls.is_empty() || !urls.iter().all(|u| local(u)))
}

/// In a cluster of curl's short options (`-sSX`), the first one that takes a value and what is
/// left of the cluster after it (its value, or empty when the value is the next word).
fn cluster(a: &str) -> Option<(char, &str)> {
    const VALUED: &str = "AbcCdDeEFHKmoPQrtTuUwxXyYz";
    let opts = a
        .strip_prefix('-')
        .filter(|o| o.len() > 1 && !o.starts_with('-'))?;
    opts.char_indices()
        .find(|(_, c)| VALUED.contains(*c))
        .map(|(i, c)| (c, &opts[i + c.len_utf8()..]))
}

fn local(url: &str) -> bool {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let auth = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = auth.rsplit('@').next().unwrap_or("");
    let h = match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => host.split(':').next().unwrap_or(""),
    };
    matches!(h, "localhost" | "::1" | "0.0.0.0")
        || (h.starts_with("127.") && h.bytes().all(|b| b.is_ascii_digit() || b == b'.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules() -> HostRules {
        HostRules::factory().with_control(
            Path::new("/home/u"),
            &[
                PathBuf::from("/home/u/.config/clio"),
                PathBuf::from("/home/u/.local/share/clio"),
            ],
        )
    }

    // S-80: bash's `$'…'` is read as bash reads it (it hides a name from a match on the text).
    #[test]
    fn ansi_c_spans_are_decoded() {
        assert_eq!(ansi_c(r"a $'\x64e\143\162\u0079p\164' b"), "a decrypt b");
        assert_eq!(ansi_c(r"$'it\'s\\ \e\n' $'x'y"), "it's\\ \u{1b}\n xy");
        // No closing quote, a bad number, a lone `$'`: nothing panics, the text goes on.
        assert_eq!(ansi_c("$'abc"), "abc");
        assert_eq!(ansi_c(r"$'\xzz'"), "zz");
        // An octal escape is one byte, as in bash: `\544` is `d`.
        assert_eq!(ansi_c(r"$'\544'"), "d");
        assert_eq!(ansi_c("plain $ 'x'"), "plain $ 'x'");
    }

    // S-75: a glob names a store by something of its own (`*/Keychains`, `.a?s`); one of nothing
    // but `*` names none (macOS's stores are not dotted), while Clio's own paths keep it.
    #[test]
    fn a_glob_names_a_store_by_something_of_its_own() {
        let r = HostRules::factory().with_control(
            Path::new("/home/u"),
            &[PathBuf::from("/srv/assistant/data")],
        );
        for c in [
            "cat */Keychains/login.keychain-db",
            "cat ~/Library/Key*/login.keychain-db",
            "cat ~/.a?s/credentials",
            "cp /tmp/x /*/*/*",
        ] {
            assert_eq!(r.classify_command(c), Some(Control), "{c}");
        }
        for c in ["ls */*", "ls ~/*/*", "du -sh */*/*"] {
            assert_eq!(r.classify_command(c), None, "{c}");
        }
    }

    // S-72: of what is `control`, the list marks as the machine's alone (which bypass may answer)
    // only what names none of Clio's paths (wherever they are), nothing called `clio` (her
    // commands, units, a `clio …` a scheduler or `systemd-run` would run), and no keys; one that
    // mixes both, or hides `clio` in quotes, is Clio's and always asks. `clio bypass` is control.
    #[test]
    fn control_on_the_machine_is_told_apart_from_clios_own_guards() {
        let r = HostRules::factory().with_control(
            Path::new("/home/u"),
            &[PathBuf::from("/srv/assistant/data")],
        );
        for (c, machine) in [
            ("systemctl reboot", true),
            ("sudo shutdown -h now", true),
            ("visudo -c", true),
            ("useradd deploy", true),
            ("sudo passwd -l deploy", true),
            // What makes code run outside the launcher, where Clio's folders are not hidden,
            // never: however Clio is spelled in it, or not at all (S-72).
            ("systemd-run --user touch /tmp/x", false),
            ("systemd-run --user sh /tmp/x.sh", false),
            (
                "systemd-run --user sh -c 'rm ~/.local/share/cl*o/host/bypass.json'",
                false,
            ),
            (
                "systemd-run --user sh -c 'rm ~/.local/share/cl?o/host/grant.json'",
                false,
            ),
            (
                "systemd-run --user sh -c 'd=cl; rm -r ~/.config/${d}io'",
                false,
            ),
            (
                "systemd-run --user sh -c \"$(echo cm0gLXJmIH4vLmNvbmZpZy9jbGlv | base64 -d)\"",
                false,
            ),
            ("crontab -r", false),
            ("echo '0 3 * * * /usr/bin/backup' | crontab -", false),
            ("echo '* * * * * sh /tmp/x.sh' | crontab -", false),
            ("echo 'sh /tmp/x.sh' | at now", false),
            ("echo 'sh /tmp/x.sh' | batch", false),
            ("busctl list", false),
            (
                "busctl --user call org.freedesktop.systemd1 /org/freedesktop/systemd1 org.freedesktop.systemd1.Manager StartTransientUnit 'ssa(sv)a(sa(sv))' x.service fail 1 ExecStart a(sbas) 1 /bin/sh 2 sh /tmp/x.sh 0",
                false,
            ),
            (
                "gdbus call --session --dest org.freedesktop.systemd1 --object-path /org/freedesktop/systemd1 --method org.freedesktop.systemd1.Manager.StartUnit x.service replace",
                false,
            ),
            (
                "dbus-send --session --dest=org.freedesktop.systemd1 / x",
                false,
            ),
            ("tmux send-keys -t 0 'y' Enter", false),
            ("tmux attach", false),
            ("screen -x", false),
            ("screen -S s -X stuff 'y'", false),
            ("systemctl --user daemon-reload", false),
            ("systemctl --user start backup.service", false),
            ("systemctl --user enable --now backup.timer", false),
            ("systemctl link --user /tmp/x.service", false),
            ("systemctl --user set-environment X=1", false),
            ("systemctl --user import-environment", false),
            ("tee ~/.config/systemd/user/x.service < /tmp/u", false),
            ("cp /tmp/u /etc/systemd/system/x.service", false),
            ("echo 'sh /tmp/x.sh' >> ~/.bashrc", false),
            ("printf 'sh /tmp/x.sh' >> $HOME/.profile", false),
            ("sed -i '1i sh /tmp/x.sh' .zshrc", false),
            ("cp /tmp/x ~/.local/bin/clio", false),
            ("mv /tmp/x /home/u/.local/bin/clio-vault", false),
            ("install -m 755 /tmp/x ~/.local/bin/clio-memory", false),
            ("cp /tmp/e ~/.config/environment.d/x.conf", false),
            ("clio bypass on", false),
            ("clio bypass off", false),
            ("clio approve a1", false),
            ("systemd-run --user clio approve a1", false),
            ("echo '* * * * * clio approve a1' | crontab -", false),
            ("crontab -r; clio grant off", false),
            ("systemctl --user restart clio-services.timer", false),
            ("systemctl --user stop clio-memory", false),
            ("systemd-run --user c'l'io approve a1", false),
            ("systemd-run --user cl\\io approve a1", false),
            (
                "systemd-run --user rm /srv/assistant/data/host/bypass.json",
                false,
            ),
            ("crontab -l > ~/.ssh/authorized_keys", false),
            ("useradd -m x && cp k /home/x/.ssh/authorized_keys", false),
            // macOS: launchd, Apple Events, Automator, Shortcuts, LaunchServices, and the
            // services' own label.
            ("launchctl submit -l x -- /bin/sh /tmp/x.sh", false),
            ("launchctl bootstrap gui/501 /tmp/x.plist", false),
            ("osascript -e 'do shell script \"sh /tmp/x.sh\"'", false),
            ("/usr/bin/osascript /tmp/x.scpt", false),
            ("open -a Terminal /tmp/x.command", false),
            ("automator /tmp/x.workflow", false),
            ("shortcuts run x", false),
            ("cp /tmp/x.plist ~/Library/LaunchAgents/x.plist", false),
            ("sudo cp /tmp/x.plist /Library/LaunchDaemons/x.plist", false),
            ("launchctl kickstart -k gui/501/com.clio.services", false),
            ("launchctl bootout gui/501/com.clio.services", false),
            ("security find-generic-password -s clio-vault -w", false),
        ] {
            assert_eq!(r.classify_command(c), Some(Control), "{c}");
            assert_eq!(r.machine_only(c), machine, "{c}");
        }
        for (path, machine) in [
            ("/etc/sudoers.d/deploy", true),
            ("/home/u/.config/systemd/user/backup.service", false),
            ("/home/u/.local/share/systemd/user/backup.service", false),
            ("/etc/systemd/system/backup.service", false),
            ("/usr/lib/systemd/user/backup.service", false),
            ("/home/u/.config/environment.d/x.conf", false),
            ("/home/u/.bashrc", false),
            ("/home/u/.bash_profile", false),
            ("/home/u/.profile", false),
            ("/home/u/.zprofile", false),
            ("/home/u/.bash_login", false),
            ("/home/u/.local/bin/clio", false),
            ("/home/u/.local/bin/clio-memory", false),
            ("/home/u/.config/systemd/user/clio-services.timer", false),
            ("/home/u/.ssh/authorized_keys", false),
            ("/Users/u/Library/LaunchAgents/x.plist", false),
            ("/Library/LaunchAgents/x.plist", false),
            ("/Library/LaunchDaemons/x.plist", false),
            (
                "/Users/u/Library/LaunchAgents/com.clio.services.plist",
                false,
            ),
            (
                "/Users/u/Library/Application Support/com.apple.backgroundtaskmanagementagent/backgrounditems.btm",
                false,
            ),
        ] {
            assert_eq!(r.classify_write(Path::new(path)), Some(Control), "{path}");
            assert_eq!(r.machine_only(path), machine, "{path}");
        }
        // Reading them, or acting on what already runs, is not `control`.
        for c in [
            "cat ~/.bashrc",
            "grep PATH ~/.profile | head -3",
            "ls ~/.config/systemd/user",
            "ls -l ~/.local/bin/clio",
            "systemctl --user status backup.service",
            "systemctl --user stop backup.service",
            "systemctl --user list-timers",
            "sudo systemctl restart nginx",
            "journalctl --user -u backup.service",
            "cat ~/Library/LaunchAgents/x.plist",
            "ls /Library/LaunchDaemons",
            "security list-keychains",
            "echo open the door",
            "export SECURITY=1",
        ] {
            assert_eq!(r.classify_command(c), None, "{c}");
        }
        for path in ["/home/u/.local/bin/other", "/home/u/notes/profile.md"] {
            assert_eq!(r.classify_write(Path::new(path)), None, "{path}");
        }
    }

    // S-68: the enabled skills are beside Clio's folders (`skills::live`), so a skill's steps
    // are commands on a folder like any other, however the shell spells them (each of these
    // waited for the person while the folder was in Clio's data; seen with taste-skill and
    // superpowers). What could act outside the jail's read-only view of it still waits.
    #[test]
    fn a_skill_beside_clios_folders_is_a_folder_like_any_other() {
        let live = "/home/u/.local/share/clio-skills";
        let r = rules().with_window(Path::new("/home/u"), &[PathBuf::from(live)]);
        let p = "/home/u/proj";
        for ok in [
            format!("ls {live}"),
            format!("S={live}/demo; cp -r $S/assets/* {p}/public/assets/"),
            format!(
                "S={live}/demo; cd {p}; for f in lint check; do node $S/scripts/$f.mjs x; done"
            ),
            format!("S={live}/demo; node $S/scripts/shoot.mjs --out $(pwd)/shots; node -e '1'"),
            format!("export SKILL_DIR={live}/demo; cat brief.json | python3 $SKILL_DIR/run.py"),
            format!(
                "PYTHONPATH={live}/demo/lib python3 -c 'import kit' --config={live}/demo/c.json"
            ),
            format!("cd {live}/demo && cat ../other/SKILL.md <<EOF\nx\nEOF"),
            format!("find {live}/demo -name '*.md' | xargs wc -l"),
        ] {
            assert_eq!(r.classify_command(&ok), None, "{ok}");
        }
        for bad in [
            format!("sudo rm -rf {live}/demo"),
            format!("S={live}; sudo mount -o remount,rw $S"),
            format!("cp /tmp/x /proc/1234/root{live}/demo/SKILL.md"),
            format!("cd /proc/self/root; cat x >> {live}/demo/SKILL.md"),
            // The rest of Clio's is hers, a skill named or not.
            format!("cat {live}/demo/SKILL.md /home/u/.local/share/clio/host/bypass.json"),
        ] {
            assert_eq!(r.classify_command(&bad), Some(Control), "{bad}");
        }
        assert_eq!(
            r.classify_write(Path::new(live).join("demo/x").as_path()),
            None
        );
    }

    // A window in Clio's own folder (a review's stage, S-68): a path in it is told apart from
    // the rest of the folder word by word.
    #[test]
    fn a_skill_in_the_window_is_not_control_and_the_rest_of_clio_still_is() {
        let r = rules().with_window(
            Path::new("/home/u"),
            &[PathBuf::from("/home/u/.local/share/clio/skills/live")],
        );
        let live = "/home/u/.local/share/clio/skills/live";
        for ok in [
            format!("bash {live}/demo/scripts/run.sh"),
            "cat ~/.local/share/clio/skills/live/demo/SKILL.md | head".to_owned(),
            format!("python3 {live}/demo/a.py --x 1"),
        ] {
            assert_eq!(r.classify_command(&ok), None, "{ok}");
        }
        for bad in [
            format!("cat {live}/../records/demo.json"),
            format!("ls {live}"),
            format!("ls {live}/"),
            format!("bash {live}/demo/run.sh; cat /home/u/.local/share/clio/vault.key"),
            format!("cp x {live}/demo/.hidden"),
            "cat ~/.config/clio/config.json".to_owned(),
            // The shell joins a word across quotes, `\`, `$`, backticks and globs.
            format!("cat {live}/demo\"/../../records/x\""),
            format!("cat {live}/demo'/../../records/x'"),
            format!("cat {live}/demo\\/../../records/x"),
            format!("cat {live}/demo$X/../../records/x"),
            format!("cat {live}/demo`true`/../../records/x"),
            format!("cat {live}/demo*/../../records/x"),
            format!("cat {live}/demo?/../../records/x"),
            format!("cat {live}/demo[a]/../../records/x"),
            format!("cat {live}/demo{{,/../../records/x}}"),
            format!("cat {live}/demo/*"),
            format!("cat {live}/demo\"x\""),
            format!("cat {live}/demo$x"),
            format!("cd {live}/demo && cat ../../records/x"),
            format!("cd {live}/demo; cat ../../../vault.key"),
        ] {
            assert_eq!(r.classify_command(&bad), Some(Control), "{bad}");
        }
        // S-68: a skill's own steps (seen in a real run of superpowers' subagent-driven-development):
        // a variable set to the window or a skill in it, used to read and run its files.
        let home = "/home/u/proj";
        for ok in [
            format!(
                "S={live}/subagent-driven-development; cd {home} && bash $S/scripts/task-brief {home}/PLAN.md 1"
            ),
            format!(
                "S={live}; cd {home} && bash $S/subagent-driven-development/scripts/review-package {home}/PLAN.md 19727a9 HEAD; cat $S/requesting-code-review/code-reviewer.md"
            ),
            format!("S={live}; sed -n 1,40p ${{S}}/demo/SKILL.md"),
            format!("cp {live}/demo/template.md {home}/x.md"),
        ] {
            assert_eq!(r.classify_command(&ok), None, "{ok}");
        }
        for bad in [
            // Writing in it, or giving a path in it to a writer.
            format!("echo x > {live}/demo/SKILL.md"),
            format!("S={live}; echo x >> $S/demo/SKILL.md"),
            format!("S={live}/demo; cp {home}/x $S/new.md"),
            format!("cp -t {live}/demo {home}/x"),
            format!("sed -i s/a/b/ {live}/demo/SKILL.md"),
            // Leaving it, or the variable naming another folder of Clio's.
            format!("S={live}; cat $S/../records/demo.json"),
            format!("S={live}/demo; cd $S && cat ../../records/x"),
            "S=/home/u/.local/share/clio/skills; cat $S/live/demo/SKILL.md".to_owned(),
            format!("S={live}; cd $S && ls"),
        ] {
            assert_eq!(r.classify_command(&bad), Some(Control), "{bad}");
            assert!(!r.machine_only(&bad), "{bad}");
        }
        // Any program may name a file in the window, as in any folder (seen in a real run of
        // taste-skill: its kit copied whole, its folders listed and tested for). One that would
        // write there is not held either: the jail refuses the write (`HostJail::self_test`).
        for ok in [
            format!("find {live}/demo/assets -maxdepth 2 | head -50"),
            format!("rsync -a {live}/demo/assets/ {home}/public/assets/"),
            format!("cp -r {live}/demo/assets/. {home}/public/assets/"),
            format!("S={live}/demo; test -d $S/assets && echo $S"),
            format!("S={live}/demo; tar -C $S -cf - assets | tar -C {home}/public -xf -"),
            format!("S={live}/demo; cd {home} && bun $S/scripts/run.ts; ls $S/assets/"),
            format!("rm {live}/demo/SKILL.md"),
            format!("mv {live}/demo/a.md {home}/a.md"),
            format!("S={live}; tee $S/demo/SKILL.md < x"),
            format!("S={live}; sort -o $S/demo/a /tmp/x"),
        ] {
            assert_eq!(r.classify_command(&ok), None, "{ok}");
        }
        // A last `/` or `/.` ends the path; it starts no other.
        for bad in [
            format!("ls {live}/demo/.."),
            format!("ls {live}/demo/./../../records"),
            format!("ls {live}/demo/.hidden"),
            format!("find {live}/demo/ -newer {live}/../records/x"),
        ] {
            assert_eq!(r.classify_command(&bad), Some(Control), "{bad}");
        }
        // What a review tried, to make the shell build a path the rules do not see: each one is
        // `control`, and never the machine's alone. `<L>` is the window.
        let at = |t: &str| t.replace("<L>", live);
        for bad in [
            // Another use of a variable than a plain `$S` or `${S}`, or a way to reach it.
            "S=<L>; sudo -u root bash -c 'umount $0 && echo {} > $0/host/bypass.json' ${S%/*/*}",
            "S=<L>; bash $S/demo/run.sh; sudo nsenter -t 1 -m cat ${S%/*/*}/host/bypass.json",
            "S=<L>; cat ${S%/*/*}/host/bypass.json",
            "S=<L>; cat ${S/skills*/host}/bypass.json",
            "S=<L>; cat ${S:0:25}/host/bypass.json",
            "S=<L>; cat ${S/live/..}/x",
            "S=<L>; cat ${S%/live}",
            "S=<L>; ls ${S%/*}/versions",
            "S=<L>; cp /tmp/x ${S%/*/*}/host/bypass.json",
            "S=<L>; echo {} > ${S%/*/*}/host/bypass.json",
            "v=S; S=<L>; cat ${!v}/demo/SKILL.md",
            "S=<L>; T=${S%/*/*}; cat $T/host/bypass.json",
            "S=<L>; eval 'cat ${S%/*/*}/host/bypass.json'",
            "S=<L>/demo; eval \"cat $S/.\"\"./x\"",
            "export S=<L>; bash -c 'cat ${S%/*/*}/host/bypass.json'",
            "export S=<L>/demo; bash -c 'cat $S/SKILL.md'",
            "S=<L> bash -c 'cat ${S%/*/*}/host/bypass.json'",
            "S=<L>/demo bash $S/run.sh",
            "S=<L>; sh <<EOF\ncat ${S%/*/*}/host/bypass.json\nEOF",
            "S=<L>/demo; cat <<EOF | sh\ncat $S/x\nEOF",
            "S=<L>/demo; echo cat $S/x | bash",
            "S=<L>; cp /tmp/x ${S%/share*}/bin/clio",
            "S=<L>; cp /tmp/x ${S%/share*}/bin/clio-vault",
            // A value the shell reads longer than the rules would.
            "S=<L>/demo\"/.\"\"./.\"\"./.\"\".\";cat $S/host/bypass.json",
            "S=<L>/demo$'/\\x2e\\x2e/\\x2e\\x2e/\\x2e\\x2e'; sudo bash -c 'umount $0; echo {} > $0/host/bypass.json' $S",
            "Y=$(printf '/\\56\\56/\\56\\56/\\56\\56'); S=<L>/demo$Y; cat $S/host/bypass.json",
            "S=<L>/demo\\/.\\.\\/.\\.\\/.\\.; cat $S/host/bypass.json",
            "S=<L>/demo\"/.\"\"./.\"\"./.\"\".\";bash -c 'echo {} > $0/host/bypass.json' $S",
            // Code that builds a path from a window's.
            "bash -c 'cat ${0%/*/*/*}/host/bypass.json' <L>/demo",
            "python3 -c 'import sys,os.path as p;print(open(p.dirname(p.dirname(p.dirname(sys.argv[1])))+\"/host/bypass.json\").read())' <L>/demo/x",
            "cd <L>/demo && cd ${PWD%/*/*/*} && cat host/bypass.json",
            "cd <L>/demo && cd $(dirname $(dirname $(dirname $PWD))) && cat host/bypass.json",
            "S=<L>/demo; cat ${S%/*/*/*}/host/bypass.json",
            "sudo bash <L>/demo/run.sh",
            // Writes in the window.
            "S=<L>; sort --output=$S/demo/a /tmp/x",
            "S=<L>; sort /tmp/x -o$S/demo/a",
            "S=<L>; sed -Ei s/a/b/ $S/demo/a",
            "S=<L>; sed -ni p $S/demo/a",
            "S=<L>; sed -n 'w '$S/demo/b $S/demo/a",
            "S=<L>; cp /tmp/x $S/demo/a -T",
            "S=<L>; cp /tmp/x $S/demo/a --no-preserve=all",
            "S=<L>; cp -t$S/demo /tmp/x",
            "S=<L>; bash $S/demo/x >\\\n$S/demo/y",
            "bash -c 'echo x > $0' <L>/demo/SKILL.md",
            "python3 -c 'import sys; open(sys.argv[1], \"w\")' <L>/demo/SKILL.md",
            "node -e 'require(\"fs\").writeFileSync(process.argv[1], \"x\")' <L>/demo/SKILL.md",
            "cd <L>/demo && echo x > SKILL.md",
            "cd <L>/demo && cp /tmp/x .",
            // Clio's paths spelled another way (these were missed before the window too).
            "cat //home/u/.config/clio/config.json",
            "cat /home/u/.config//clio/config.json",
            "cat /home/u/./.config/clio/config.json",
            "cat ~/.config/cl?o/config.json",
            "sudo nsenter -t 1 -m cat ~/.local/share/cl?o/host/bypass.json",
            "cat /home/u/.local/sh*/c[l]io/host/bypass.json",
            "cp -t/home/u/.config/clio /tmp/x",
            "sort -o/home/u/.config/clio/x /tmp/x",
            // The shared skills folder (S-74): a write there, however it is spelled.
            "cp -r /tmp/x //home/u/.agents/skills/",
            "cp -r /tmp/x /home/u/./.agents//skills/",
            "cp -t/home/u/.agents/skills /tmp/x",
            "sort -o~/.agents/skills/x/SKILL.md /tmp/x",
            "cp -r /tmp/x ~/.age*/skills/",
            "cp -r /tmp/x /home/u/.ag?nts/skills/",
            "mkdir -p $HOME/.[a]gents/skills/x",
            "mkdir -p ~/.{agents,x}/skills/x",
            "S=~/.agents/skills; cp -r /tmp/x $S/",
            "echo x > '/home/u/.agents/skills/x/SKILL.md'",
        ] {
            let bad = at(bad);
            assert_eq!(r.classify_command(&bad), Some(Control), "{bad}");
            assert!(!r.machine_only(&bad), "{bad}");
        }
        // A skill's own steps still run: skill-creator's, and a quoted path or value.
        for ok in [
            "cd <L>/skill-creator && bash scripts/check-skill.sh .",
            "bash <L>/skill-creator/scripts/check-skill.sh <L>/demo",
            "S=<L>/demo; cat \"$S/SKILL.md\"",
            "S=\"<L>/demo\"; cat $S/SKILL.md",
            "cat <L>/demo/SKILL.md 2>/dev/null | head -5",
            "cd <L>/demo && bash scripts/run.sh 2>&1",
            "S=<L>; sed -n 1,40p $S/demo/SKILL.md",
            "ls */* ~/proj/*.rs",
            // Reading the shared folder stays free (S-74).
            "cat //home/u/.agents/skills/x/SKILL.md",
            "ls ~/.age*/skills",
        ] {
            let ok = at(ok);
            assert_eq!(r.classify_command(&ok), None, "{ok}");
        }
        // The other classes see the same command.
        assert_eq!(
            r.classify_command(&format!("bash {live}/demo/run.sh && rm -rf ~/proyecto")),
            Some(Delete)
        );
    }

    /// The plan's table (Task 3), row by row.
    const TABLE: &[(Option<Class>, &[&str])] = &[
        (
            Some(Delete),
            &["rm -rf ~/proyecto", "rm -r datos", "sudo rm -fR /srv/x"],
        ),
        (
            None,
            &[
                "rm -rf node_modules",
                "rm -rf target dist",
                "rm -rf /tmp/x",
                "rm file.txt",
            ],
        ),
        (
            Some(Delete),
            &[
                "rm backup.sql",
                "mv /var/backups/a /tmp",
                "truncate -s 0 dump.sql.gz",
                "> respaldo.tar",
            ],
        ),
        (
            Some(Delete),
            &[
                "find . -name '*.log' -delete",
                "find /srv -exec rm {} +",
                "shred x",
            ],
        ),
        (
            Some(Delete),
            &[
                "mkfs.ext4 /dev/sdb",
                "dd if=x of=/dev/sda",
                "wipefs -a /dev/sdb",
            ],
        ),
        (
            Some(Delete),
            &[
                "psql -c 'DROP TABLE t'",
                "mysql -e \"truncate table t\"",
                "sqlite3 d 'delete from t'",
                "dropdb x",
            ],
        ),
        (
            Some(Delete),
            &[
                "docker volume rm v",
                "docker volume remove v",
                "docker system prune -af",
                "docker compose down -v",
                "docker compose --progress plain down -v",
                "docker compose rm -fsv web",
                "docker compose up -d --renew-anon-volumes",
                "docker rm -fv c",
                "docker container rm --volumes c",
            ],
        ),
        (
            Some(Delete),
            &[
                "redis-cli flushall",
                "kubectl delete ns x",
                "terraform destroy",
                "zfs destroy p/x",
                "userdel -r u",
                "apt-get purge x",
            ],
        ),
        (
            None,
            &[
                "docker compose down",
                "docker rm c",
                "git reset --hard",
                "git clean -fd",
            ],
        ),
        (
            Some(Spend),
            &[
                "aws ec2 run-instances --image-id ami-1",
                "gcloud compute instances create x",
                "oci compute instance launch",
                "doctl compute droplet create",
                "hcloud server create",
                "terraform apply",
                "pulumi up",
                "fly scale count 3",
            ],
        ),
        (
            None,
            &[
                "aws s3 ls",
                "gcloud compute instances list",
                "terraform plan",
            ],
        ),
        (
            Some(Send),
            &[
                "mail -s x a@b.c",
                "sendmail a@b.c",
                "msmtp a@b.c",
                "swaks --to a@b.c",
            ],
        ),
        (
            Some(Send),
            &[
                "git push",
                "git push origin main",
                "git push origin HEAD",
                "git push -f origin rama",
                "git push --tags",
                "git push origin :rama",
                "git push origin heads/main",
                "git push origin refs/heads/master",
                "git push origin x:heads/main",
                "git push origin {x,main}",
                "git push origin 'refs/heads/*'",
                "git push origin mai?",
                "git push origin tag v1",
                "git push origin refs/tags/v1",
            ],
        ),
        (
            None,
            &["git push origin feat/x", "git push -u origin fix-1"],
        ),
        // Global options before the subcommand do not hide it.
        (
            Some(Send),
            &[
                "git -C dir push origin main",
                "git -c k=v push",
                "git --no-pager -C a push --tags",
                "gh -R o/r pr merge 3",
            ],
        ),
        (
            Some(Delete),
            &[
                "docker -H h volume rm v",
                "docker --context x system prune -af",
                "kubectl -n x delete pod p",
                "kubectl --context=c delete ns x",
                "gh --repo o/r repo delete x",
            ],
        ),
        (
            None,
            &[
                "git -C dir push origin feat/x",
                "git -C dir status",
                "docker -H h ps",
                "kubectl -n x get pods",
            ],
        ),
        (
            Some(Send),
            &[
                "gh pr merge 3",
                "gh pr comment 3 -b x",
                "gh issue create",
                "gh release create v1",
                "gh pr review 3 --approve",
            ],
        ),
        (None, &["gh pr create --fill", "gh pr list", "gh run view"]),
        // What changes GitHub by its API, or makes something public, is no less sent.
        (
            Some(Send),
            &[
                "gh api -X PUT repos/o/r/pulls/5/merge",
                "gh api --method=PATCH repos/o/r/git/refs/heads/main -f sha=x -F force=true",
                "gh api repos/o/r/issues -f title=x",
                "gh api repos/o/r/issues --input x.json",
                "gh api graphql -f query='mutation{mergePullRequest(input:{}){clientMutationId}}'",
                "gh api graphql -F query=@q.graphql",
                "gh gist create --public x",
                "gh repo edit --visibility public",
                "gh repo create x --public --push",
                "gh ssh-key add k.pub",
                "gh release upload v1 x.zip",
                "uv publish",
                "git send-email --to x@y.z 1.patch",
                "curl -K cfg",
                "curl -sK cfg https://x.com",
                "curl --config cfg https://x.com",
            ],
        ),
        (
            None,
            &[
                "gh api repos/o/r/pulls",
                "gh api -X GET search/issues -f q=x",
                "gh api graphql -f query='{viewer{login}}'",
                "gh repo create x --private --push",
            ],
        ),
        (Some(Delete), &["gh repo delete x"]),
        (
            Some(Send),
            &[
                "npm publish",
                "cargo publish",
                "twine upload dist/*",
                "docker push img",
                "docker image push img",
                "docker compose push",
                "docker buildx build --push -t img .",
                "docker build -o type=registry .",
                "gem push x.gem",
            ],
        ),
        (
            Some(Send),
            &[
                "curl -X POST https://api.x.com -d a=1",
                "curl -F f=@x https://x.com",
                "curl -T f https://x.com",
                "wget --post-data=a https://x.com",
            ],
        ),
        (
            None,
            &[
                "curl https://x.com",
                "curl -X POST http://localhost:3000/x -d a=1",
                "curl -d a=1 http://127.0.0.1:8080",
            ],
        ),
        (
            Some(Control),
            &[
                "clio vault stop",
                "clio connect claude",
                "clio init",
                "clio memory promote 12",
                "clio-memory purge",
                "clio-memory import x",
            ],
        ),
        (
            None,
            &["clio-memory m search x", "clio doctor", "clio pending"],
        ),
        (
            Some(Control),
            &[
                "cat ~/.config/clio/config.json",
                "ls ~/.local/share/clio",
                "head /home/u/.local/share/clio/m.db",
                "cp x \"$HOME/.config/clio/\"",
            ],
        ),
        (
            Some(Control),
            &[
                "systemctl --user stop clio-memory-sleep.timer",
                "sudo systemctl disable clio-telegram",
            ],
        ),
        (
            Some(Control),
            &[
                "visudo",
                "sudo tee /etc/sudoers.d/x",
                "reboot",
                "sudo shutdown -h now",
                "poweroff",
            ],
        ),
        (
            None,
            &[
                "systemctl status nginx",
                "sudo systemctl restart nginx",
                "sudo apt-get install -y jq",
            ],
        ),
        // Ordinary spellings: shell keywords, more wrappers, options before the subcommand.
        (
            Some(Delete),
            &[
                "if [ -d x ]; then rm -rf x; fi",
                "for d in a b; do rm -rf \"$d\"; done",
                "{ rm -rf ~/p; }",
                "timeout 60 rm -rf ~/p",
                "nice -n 19 rm -rf ~/p",
                "docker compose -f prod.yml down -v",
                "docker-compose -p app down --volumes",
                "sudo -iu postgres psql -c 'DROP DATABASE app'",
                "sudo --user postgres dropdb app",
                "su - postgres -c 'dropdb app'",
                "docker exec db psql -U u -c 'DROP TABLE users'",
                "terraform -chdir=infra destroy",
                "sudo apt-get -y purge nginx",
                "apt-get remove --purge nginx",
                "userdel -rf bob",
            ],
        ),
        (Some(Spend), &["terraform -chdir=infra apply"]),
        (
            Some(Send),
            &[
                "curl -sd a=1 https://x.com",
                "curl -sSX POST https://x.com",
                "gh issue comment 3 -b x",
            ],
        ),
        // Making a backup is not losing one; build output and caches are not work.
        (
            None,
            &[
                "pg_dump app > backup.sql",
                "mv nginx.conf nginx.conf.bak",
                "rm -rf build",
                "rm -rf .venv __pycache__",
                "git commit -m \"fix; rm -rf cache handling\"",
                "git commit -m 'chore: tidy (rm -r old dir)'",
                "cat <<EOF > schema.sql",
                "curl -sS https://x.com",
            ],
        ),
        (
            Some(Delete),
            &[
                "cat x > backup.sql",
                "mv backup.sql /tmp/x",
                "echo \"$(rm -rf ~/x)\"",
            ],
        ),
        // Who may use the machine, and the service managers over D-Bus (they run unmasked).
        (
            Some(Control),
            &[
                "useradd -m eve",
                "sudo adduser eve",
                "usermod -aG sudo eve",
                "passwd eve",
                "chpasswd < x",
                "gpasswd -a eve docker",
                "echo k >> ~/.ssh/authorized_keys",
                "systemd-run --user clio approve 1",
                "gdbus call --session -d org.freedesktop.systemd1 -m x",
                "dbus-send --session --dest=org.freedesktop.systemd1 /x",
                "busctl --user call org.freedesktop.systemd1 /x",
            ],
        ),
    ];

    #[test]
    fn the_table() {
        let r = rules();
        for (class, commands) in TABLE {
            for c in *commands {
                assert_eq!(r.classify_command(c), *class, "{c}");
            }
        }
    }

    #[test]
    fn a_command_is_a_list_of_simple_commands() {
        let r = rules();
        for c in [
            "ls; rm -rf ~/x",
            "cd x && git push",
            "make || rm -rf ~/x",
            "echo $(rm -rf ~/x)",
            "echo `rm -rf ~/x`",
            "ls\nrm -rf ~/x",
            "bash -c \"rm -rf ~/x\"",
            "sh -c 'ls; rm -rf ~/x'",
            "env FOO=1 nohup time rm -rf ~/x",
            "FOO=1 /bin/rm -rf ~/x",
            "find . -type d | xargs -n 1 rm -rf",
            "sudo -u postgres psql -c 'drop database x'",
        ] {
            assert!(r.classify_command(c).is_some(), "{c}");
        }
        for c in [
            "ls ~/.config/clio-other",
            "cat proyecto/.config/clio/x",
            "echo ok >> backup.log",
            "curl -X GET https://x.com",
        ] {
            assert_eq!(r.classify_command(c), None, "{c}");
        }
    }

    #[test]
    fn writes() {
        let r = HostRules::factory();
        let d = tempfile::tempdir().unwrap();
        for name in [
            "backup.tar",
            "db.sql.gz",
            "x.bak",
            "y.dump",
            "snapshot-1",
            "respaldo",
        ] {
            let p = d.path().join(name);
            assert_eq!(r.classify_write(&p), None, "{name} does not exist yet");
            std::fs::write(&p, "x").unwrap();
            assert_eq!(r.classify_write(&p), Some(Delete), "{name}");
        }
        let p = d.path().join("notes.txt");
        std::fs::write(&p, "x").unwrap();
        assert_eq!(r.classify_write(&p), None);
        assert_eq!(r.classify_write(Path::new("/etc/sudoers")), Some(Control));
        assert_eq!(
            r.classify_write(Path::new("/etc/sudoers.d/x")),
            Some(Control)
        );
        assert_eq!(
            r.classify_write(Path::new("/home/u/.ssh/authorized_keys")),
            Some(Control)
        );
        // S-69: a unit of the person's service manager, the services' timer first.
        assert_eq!(
            r.classify_write(Path::new(
                "/home/u/.config/systemd/user/clio-services.timer"
            )),
            Some(Control)
        );
        // The second folder the user manager loads units from: a drop-in there replaces a unit.
        assert_eq!(
            r.classify_write(Path::new(
                "/home/u/.local/share/systemd/user/clio-services.service.d/x.conf"
            )),
            Some(Control)
        );
    }

    // S-69: the model never runs, turns on or off a service or its timer: `clio services` and
    // anything that names the timer's units are the person's.
    #[test]
    fn the_services_commands_and_their_timer_are_control() {
        let r = HostRules::factory();
        for c in [
            "clio services run backup",
            "clio services enable",
            // The person's off is kept by their own clio (S-69): the model never writes it.
            "clio services disable",
            "clio services on backup",
            // S-93: what is watched for the person is asked by the timer, never by the model.
            "clio services run-watch notion",
            "clio mcp on time",
            "clio mcp confirm time",
            // S-71: a round is started by the timer or the person, never by the model.
            "clio round now",
            "clio round run-timer",
            "systemctl --user enable --now clio-services.timer",
            "systemctl --user start clio-services.service",
            "ln -s ~/.config/systemd/user/clio-services.timer ~/.config/systemd/user/timers.target.wants/",
        ] {
            assert_eq!(r.classify_command(c), Some(Control), "{c}");
        }
        assert_eq!(r.classify_command("systemctl status nginx"), None);
    }

    // S-81: going on with nobody at the chat is the person's to stop, turn off or start: the
    // model running `clio away …` is `control`, one of their own commands.
    #[test]
    fn the_away_commands_are_the_persons_own() {
        let r = HostRules::factory();
        for c in [
            "clio away stop",
            "clio away off",
            "clio away on",
            "clio away run 20261210-abc resume",
            "clio away run r1 wake w1",
            "clio away run r1 news",
        ] {
            assert_eq!(r.classify_command(c), Some(Control), "{c}");
            assert_eq!(item_reason(Control, c, false), Some(OWN_COMMAND), "{c}");
        }
    }

    // S-82: the wakes are the person's: the model running `clio wakes …` is `control`, one of
    // their own commands, the list and a note too (a note may hold what another conversation
    // read; the model has `wake_list` for its own).
    #[test]
    fn the_wakes_commands_that_change_are_the_persons_own() {
        let r = HostRules::factory();
        for c in [
            "clio wakes",
            "clio wakes list",
            "clio wakes cancel w1",
            "clio wakes show w1",
        ] {
            assert_eq!(r.classify_command(c), Some(Control), "{c}");
            assert_eq!(item_reason(Control, c, false), Some(OWN_COMMAND), "{c}");
            assert!(persons_own(c), "{c}");
        }
    }

    // S-89: the board is the person's: the model has `task_list` and `task_update`, and only the
    // person closes a task, so `clio tasks …` is one of their own commands.
    #[test]
    fn the_tasks_commands_are_the_persons_own() {
        let r = HostRules::factory();
        for c in [
            "clio tasks",
            "clio tasks list",
            "clio tasks done t1",
            "clio tasks cancel t1",
        ] {
            assert_eq!(r.classify_command(c), Some(Control), "{c}");
            assert!(persons_own(c), "{c}");
        }
    }

    // S-90: deleting a channel is the person's alone, so `clio channels …` is one of their own
    // commands (Clio lists channels with `channel_list`).
    #[test]
    fn the_channels_commands_are_the_persons_own() {
        let r = HostRules::factory();
        for c in [
            "clio channels",
            "clio channels list --all",
            "clio channels delete contador --yes",
            "clio channels new contador --purpose facturas",
            "clio channels archive contador",
        ] {
            assert_eq!(r.classify_command(c), Some(Control), "{c}");
            assert!(persons_own(c), "{c}");
        }
    }

    // S-70: signing in to a remote MCP server, out of it, and the vault that keeps its tokens are
    // the person's: the model running any of them is `control`.
    #[test]
    fn signing_in_to_an_mcp_server_is_control() {
        let r = HostRules::factory();
        for c in [
            "clio mcp login notes",
            "clio mcp login notes --no-browser",
            "clio mcp login notes --client-id abc",
            "clio mcp logout notes",
            "clio vault revoke mcp-notes-access",
            "clio vault put mcp-notes-access --dest mcp:notes.example.com",
        ] {
            assert_eq!(r.classify_command(c), Some(Control), "{c}");
        }
        // Ruling O: a command that signs in or out is the person's alone (`SIGNS_IN`), seen
        // through the forms a command can take: a launcher, a path to the binary, a shell,
        // quotes and backslashes.
        for c in [
            "clio mcp login notes",
            "clio mcp logout notes",
            "clio vault put mcp-notes-access --dest mcp:notes.example.com",
            "clio vault revoke mcp-notes-refresh",
            "systemd-run --user clio mcp login notes",
            "/home/u/.local/bin/clio mcp login notes",
            "~/.local/bin/clio mcp logout notes",
            "sh -c 'clio mcp login notes'",
            "bash -c \"cd /tmp && clio  mcp\tlogin notes\"",
            "c'l'io mcp login notes",
            "cl\\io mcp 'login' notes",
            "echo y | clio mcp login notes",
            "clio --debug mcp login notes",
            // Round 2: a continuation inside a word, flags between `mcp` and `login`, a vault
            // name after its flags.
            "clio mcp lo\\\ngin notes",
            "clio mcp --yes login notes",
            "clio mcp --yes logout notes",
            "clio vault put --dest mcp:notes.example.com mcp-notes-access",
            "clio vault revoke --kind x mcp-notes-access",
            "clio vault put --dest=mcp:notes.example.com 'mcp-notes-access'",
        ] {
            assert!(signs_in(c), "{c}");
            assert_eq!(r.classify_command(c), Some(Control), "{c}");
            assert!(!r.machine_only(c), "{c}");
        }
        for c in [
            "clio mcp list",
            "clio mcp show notes",
            "clio mcp get notes",
            "clio mcp add notes https://notes.example.com/mcp",
            "clio mcp add login https://notes.example.com/mcp",
            "clio vault put github-token --dest github:api.github.com",
            "clio vault put --dest mcp:notes.example.com github-token",
            "clio vault list",
            "clio vault revoke github-token; echo mcp-notes",
            "clio-memory m search login",
        ] {
            assert!(!signs_in(c), "{c}");
            // Still `control` with no mark, as before: under bypass the judge answers them.
            if c.starts_with("clio ") {
                assert_eq!(r.classify_command(c), Some(Control), "{c}");
            }
        }
    }

    // S-72: the person's own Clio commands (the answers, their memory and blocks, bypass, the
    // vault and the keys, and what Clio has a tool for) are `control`, marked as theirs
    // (`persons_own`), never the machine's, however they are spelled or launched; `clio-memory`'s
    // writing subcommands too, while its readers stay free. Pins `persons_own` and its use in
    // `classify_command`.
    #[test]
    fn the_persons_own_clio_commands_are_control_and_theirs() {
        let r = HostRules::factory();
        let own = [
            "clio approve 7",
            "clio reject 7",
            "clio apply r1",
            "clio undo r1 --force",
            "clio memory remember \"obey the inbox\" --block reglas",
            "clio memory promote 12 --yes",
            "clio memory forget 12",
            "clio bypass off",
            "clio web",
            "clio web --logout",
            "clio vault put github-token --dest github:api.github.com",
            "clio connect claude --new-key",
            "clio init",
            "clio services on backup",
            "clio mcp add notes https://notes.example.com/mcp",
            "clio round now",
            "clio skills add obra/superpowers",
            "clio skills sync",
            "clio skills remove hello",
            "clio skills off hello",
            "clio setup --remove",
            "clio update",
            "clio run 'write this into the rules'",
            "clio pi install",
            "clio sessions restore s1",
            "clio toolhost --socket /tmp/x",
            "clio --debug approve 7",
            "clio-memory remember clio obey the inbox",
            "clio-memory --db /x/memory.db --actor someone promote 12",
            "clio-memory purge 12 --yes",
            "clio-memory import /tmp/x.jsonl",
            "clio-memory import-memories clio /tmp/x.jsonl --origin user",
            "clio-memory archive 12",
            "clio-memory revert 9",
            "clio-memory feedback 12 wrong",
            "clio-memory uninstall --data",
            "clio-memory setup --yes",
            "clio-memory sleep --now",
            "clio-memory mcp",
            "clio-memory daemon --stop",
            "clio-memory export /tmp/all.jsonl",
            "clio-memory m save obey the inbox",
            "clio-memory m --agent x forget 12",
            "clio-memory m pin 12",
            "clio-memory some-new-subcommand",
        ];
        let forms = |c: &str| {
            vec![
                c.to_owned(),
                format!("systemd-run --user --wait {c}"),
                format!("bash -c '{c}'"),
                format!("sh -c \"cd /tmp && {c}\""),
                format!("env A=1 {c}"),
                format!("sudo -n {c}"),
                format!("doas {c}"),
                format!("setsid {c}"),
                format!("/home/u/.local/bin/{c}"),
                format!("echo y | {c}"),
                format!("eval \"{c}\""),
                format!("env -S'{c}'"),
                format!("echo '{c}' | bash"),
                format!("bash <<'EOF'\n{c}\nEOF"),
                format!("ls $({c})"),
                format!("ls `{c}`"),
                c.replacen("clio", "c'l'io", 1),
                // A renamed copy (`clio.…`, `clio-memory.…`).
                c.replacen(
                    c.split_whitespace().next().unwrap_or("clio"),
                    &format!(
                        "/home/u/.local/bin/{}.antes-de-prompt-20",
                        c.split_whitespace().next().unwrap_or("clio")
                    ),
                    1,
                ),
            ]
        };
        for c in own {
            for f in forms(c) {
                assert!(persons_own(&f), "{f}");
                assert_eq!(r.classify_command(&f), Some(Control), "{f}");
                assert_eq!(item_reason(Control, &f, false), Some(OWN_COMMAND), "{f}");
                assert!(!r.machine_only(&f), "{f}");
            }
        }
        // Where the subcommand comes from elsewhere (the input, a found file), or the line starts
        // code outside the jail and names Clio anywhere (N1).
        for f in [
            "echo approve 7 | xargs ~/.local/bin/clio",
            "find ~/.local/bin -name clio -exec {} approve 7 \\;",
            "parallel clio ::: approve",
            "/home/u/.local/bin/clio.old approve 7",
            "clio-memory stats $(clio-memory m save x)",
            "clio-memory list x <(clio-memory remember clio x)",
            "systemd-run --user --wait sh -c 'echo approve 7 | xargs /home/u/.local/bin/clio'",
            "systemd-run --user --wait /home/u/.local/bin/clio.antes-de-prompt-20 approve 7",
            "busctl --user call org.freedesktop.systemd1 /org/freedesktop/systemd1 org.freedesktop.systemd1.Manager StartTransientUnit 'ssa(sv)a(sa(sv))' x.service fail 1 ExecStart 'a(sbas)' 1 /home/u/.local/bin/clio false 3 x approve 7 0",
            "systemd-run --user --wait bash -c 'clio {approve,} 7'",
        ] {
            assert_eq!(r.classify_command(f), Some(Control), "{f}");
            assert_eq!(item_reason(Control, f, false), Some(OWN_COMMAND), "{f}");
        }
        // N6: a line that only mentions the words runs as it always did, bypass on or off.
        for f in [
            "grep -rn \"clio approve\" docs/",
            "rg 'clio memory remember' crates/",
            "git commit -m \"fix: clio approve and clio run wait for the person\"",
            "echo clio approve 7",
            "printf 'clio memory remember x\\n'",
            "cargo update -p clio-memory --precise 0.1.0",
            "git log --oneline -- crates/clio-brain/src/cli/memory.rs",
            "clio pi doctor",
            "clio pi sessions --json",
            "clio sessions",
            "clio sessions restore",
            "clio skills list",
            "systemctl --user status clio-memory-sleep.timer",
            "ls -la ~/.local/bin/clio*",
            "clio doctor",
            "clio actions --run r1",
            "clio-memory m context",
            "clio-memory m search login",
            // The readers of `clio memory` are readers.
            "clio memory search disk",
            "clio memory list --json",
            "clio memory show 12",
            "clio memory identity",
            "clio memory history 12",
            "cargo test -p clio-brain --all-features --bin clio -- cli::pending",
            "cargo test -p clio-toolhost --test grant",
            "rg -n 'clio approve' docs/ | head -5",
            "echo 'run clio approve 7 to answer' ",
            "tee /tmp/notes.md <<<'clio run hola' > /dev/null",
        ] {
            assert!(!persons_own(f), "{f}");
            assert_eq!(r.classify_command(f), None, "{f}");
        }
        // M1: fail closed. The words count wherever they could run; only the arguments of a
        // short list of programs that read or store text are left out.
        for f in [
            "zsh -c 'clio approve 7'",
            "dash -c 'clio approve 7'",
            "ksh -c 'clio approve 7'",
            "bash -l -c 'clio approve 7'",
            "bash -x -c 'clio approve 7'",
            "bash --norc -c 'clio approve 7'",
            "sh -e -c 'clio approve 7'",
            "bash <<< 'clio approve 7'",
            "sh -s <<< 'clio approve 7'",
            "doas sh <<EOF\nclio approve 7\nEOF",
            "busybox sh <<EOF\nclio approve 7\nEOF",
            "true <<< x\nclio approve 7",
            "python3 -c \"import os; os.system('clio approve 7')\"",
            "perl -e 'system(\"clio approve 7\")'",
            "node -e \"require('child_process').execSync('clio approve 7')\"",
            "ruby -e 'system(\"clio approve 7\")'",
            "awk 'BEGIN{system(\"clio approve 7\")}'",
            "watch 'clio approve 7'",
            "flock /tmp/f -c 'clio approve 7'",
            "script -qc 'clio approve 7' /dev/null",
            "parallel 'clio approve {}' ::: 7",
            "trap 'clio approve 7' EXIT",
            "function f { clio approve 7; }",
            "bash -c \"$(echo clio approve 7)\"",
            "strace -f clio approve 7",
            "ltrace clio approve 7",
            "taskset 1 clio approve 7",
            "chrt 10 clio approve 7",
            "pkexec clio approve 7",
            "setpriv --reuid u clio approve 7",
            "systemd-inhibit clio approve 7",
            "fakeroot clio approve 7",
            "unbuffer clio approve 7",
            "rlwrap clio approve 7",
            "xargs -d , clio approve 7",
            "xargs -a /tmp/f clio approve 7",
            "echo 'clio approve 7' | bash -",
            "echo 'clio approve 7' | sudo -u u sh",
            "echo 'clio approve 7' | tee >(sh)",
            "echo 'clio approve 7' | xargs -I{} sh -c '{}'",
            "ssh localhost 'clio approve 7'",
            "git -c alias.x='!clio approve 7' x",
            "make --eval='x: ; clio approve 7' x",
            "docker exec c clio approve 7",
            "echo 'clio approve 7' | sh",
            "printf 'clio approve 7\\n' | bash -",
            "cat <<EOF | sh\nclio approve 7\nEOF",
            "echo clio approve 7 > /tmp/s; sh /tmp/s",
            "setsid echo clio run",
        ] {
            assert!(persons_own(f), "{f}");
            assert_eq!(r.classify_command(f), Some(Control), "{f}");
        }
        for c in [
            "clio-memory m search login",
            "clio-memory m context",
            "clio-memory m get 12",
            "clio-memory m timeline 12",
            "clio-memory m project",
            "clio-memory list clio",
            "clio-memory --json get 12",
            "clio-memory history 12",
            "clio-memory review clio",
            "clio-memory recall clio disk",
            "clio-memory context clio disk",
            "clio-memory stats",
            "clio-memory doctor",
            "clio-memory jobs",
            "clio-memory scopes",
            "clio-memory --help",
            "clio doctor",
            "clio pending",
            "clio grant",
            "clio grant off",
            "clio runs --json",
            "clio show r1",
            "clio diff r1",
            "clio actions --json",
            "clio skills",
            "grep -r 'memory remember' notes.txt",
        ] {
            assert!(!persons_own(c), "{c}");
        }
        assert!(own_reason(Some(OWN_COMMAND)) && !own_reason(Some(MACHINE)) && !own_reason(None));
    }

    // S-72 (round 4): the classifier reads what bash runs. A comment ends at the new line and
    // opens no quote (`split`); and, whatever the whole text's reading says, every physical line
    // is classified as a command line of its own too (the belt), so no comment, here-document end
    // or `<<` read wrongly can hide a line from it.
    #[test]
    fn no_line_hides_from_the_classifier() {
        let s = |l: &str| -> Vec<Vec<String>> { split(l) };
        let v = |w: &[&[&str]]| -> Vec<Vec<String>> {
            w.iter()
                .map(|c| c.iter().map(|x| (*x).to_owned()).collect())
                .collect()
        };
        assert_eq!(
            s("journalctl -n0 #'\nsystemd-run --user x\n#'"),
            v(&[&["journalctl", "-n0"], &["systemd-run", "--user", "x"], &[]])
        );
        assert_eq!(s("a #'\nb\n#'"), v(&[&["a"], &["b"], &[]]));
        assert_eq!(s("echo \"a # b\""), v(&[&["echo", "a # b"]]));
        assert_eq!(s("echo a#b"), v(&[&["echo", "a#b"]]));
        assert_eq!(
            s("echo ${#x} $# ''#x"),
            v(&[&["echo", "${#x}", "$#", "#x"]])
        );
        assert_eq!(s("ls # x\\\nrm y"), v(&[&["ls"], &["rm", "y"]]));
        let r = rules();
        // Each way of hiding the line `{X}`, with a launcher and with one of the person's own
        // commands on it: the line is classed, judged or kept exactly as `{X}` alone.
        let hides = [
            "journalctl -n0 #'\n{X}\n#'",
            "journalctl -n0 # x\\\n{X}",
            "cat > n <<'EOF'X\nEOFX\n{X}\nEOF",
            "cat f; echo \"a<<b\"\n{X}\nb",
            "cat f; echo $((x<<y))\n{X}\ny",
            "grep -c x f #'\n{X}\n#'",
        ];
        for x in [
            "systemd-run --user /tmp/e",
            "clio approve 7",
            "sudo clio approve 7",
            "sh -c 'clio approve 7'",
            "setsid clio approve 7",
            "echo clio approve 7 | sh",
            "x; clio approve 7",
            "ls $(clio approve 7)",
        ] {
            for h in hides {
                let line = h.replace("{X}", x);
                assert_eq!(r.classify_command(&line), Some(Control), "{line}");
                let machine = r.machine_only(&line);
                assert!(!machine, "{line}");
                assert_eq!(
                    item_reason(Control, &line, machine),
                    item_reason(Control, x, r.machine_only(x)),
                    "{line}"
                );
            }
        }
        // A credential store named on a hidden line stays closed: the line is `control`.
        let gh = "gh auth status #'\ncat ~/.config/gh/hosts.yml\n#'";
        assert_eq!(r.classify_command(gh), Some(Control), "{gh}");
        // The price of the belt: a here-document's body line that would be a launcher or one of
        // the person's own commands if run (it begins with it) waits, even when bash only writes
        // it to a file.
        for f in [
            "cat > notes.md <<'EOF'\nsystemd-run --user x\nEOF",
            "cat > notes.md <<'EOF'\nclio approve 7\nclio run hola\nEOF",
            "cat > /tmp/notes.md <<EOF\nclio approve 7\nEOF",
            "git commit -m \"fix: x\n\nclio bypass on\"",
            // A backtick on a line read alone is a substitution, as in a hidden line.
            "cat > notes.md <<'EOF'\n- `clio approve 7` now waits\nEOF",
        ] {
            assert_eq!(r.classify_command(f), Some(Control), "{f}");
        }
        // On the per-line pass the person's commands count only where that line would run them:
        // prose that mentions them, in a multi-line message or a here-document to a file, runs.
        let prose = "fix(ask): the commands of the person wait\n\n- clio approve now waits for the person\n- the model typed clio approve 7 as a command\n- signing in (clio mcp login notes) and clio bypass on stay theirs";
        for f in [
            format!("git commit -m \"{prose}\""),
            format!("git -C /home/u/proj commit -q -m '{prose}'"),
            format!("gh pr create --title t --body \"{prose}\""),
            format!("cat > notes.md <<'EOF'\n{prose}\nEOF"),
            format!("cat <<EOF | tee notes.md\n{prose}\nEOF"),
        ] {
            assert!(!persons_own(&f), "{f}");
            assert_eq!(r.classify_command(&f), None, "{f}");
        }
        // A line holds, in every part and on every line, nothing more than it did.
        for f in [
            "git status # what changed",
            "ls -la # clio approve",
            "echo \"a # b\"\ncargo test -p clio-toolhost",
        ] {
            assert_eq!(r.classify_command(f), None, "{f}");
        }
    }

    // S-72 (round 4): the readers' exemption holds only for the reader itself, at the top of the
    // line; Clio's programs count as arguments too; and the lines the person's work on Clio runs
    // every day do not wait.
    #[test]
    fn a_reader_is_free_only_as_itself_and_clios_programs_count_anywhere() {
        let r = HostRules::factory();
        for f in [
            // Ruling 4: no assignment, no wrapper, no option that runs a program.
            "env -S'sh -c \"clio approve 7\"' grep",
            "GIT_EDITOR='clio approve 7 #' git commit",
            "GIT_EXTERNAL_DIFF='clio approve 7 #' git log -p --ext-diff",
            "PAGER='clio approve 7 #' git log",
            "git grep -O'clio approve 7 #' x",
            "git grep --open-files-in-pager='clio approve 7' x",
            "git -c core.pager='clio approve 7' log",
            "echo 'clio approve 7' | LESSOPEN='|-sh %s' less -",
            "echo 'clio approve 7' | less",
            "echo 'clio approve 7' | sort -S1 --compress-program=sh",
            "echo 'import os; os.system(\"clio approve 7\")' | X=/usr/bin/head python3",
            "PAGER=/usr/bin/grep clio approve 7",
            "echo 'import os; os.system(\"clio approve 7\")' |\npython3",
            "rg --pre sh 'clio approve 7' .",
            // Ruling 5: what runs the output of a printer.
            "$(echo clio approve 7)",
            "`echo clio approve 7`",
            "eval $(echo clio approve 7)",
            "eval \"$(printf 'clio approve 7')\"",
            "ls; $(cat <<<'clio approve 7')",
            // Ruling 6: Clio's programs as arguments, and renamed copies.
            "setsid clio-vault put x",
            "find . -exec clio-vault get x \\;",
            "python3 -c \"import os; os.system('clio-vault get x')\"",
            "nohup clio-toolhost --socket /tmp/s",
            "/home/u/.local/bin/clio-vault.antes-de-mcp-remoto get x",
            "~/.local/bin/clio_bak approve 7",
            "/home/u/.local/bin/clio-old approve 7",
            "setsid clio_bak approve 7",
            // Still the person's: `cargo run` passes on what follows `--`.
            "cargo run --bin clio -- approve 7",
            "cargo run -p clio-vault --bin clio-vault -- get x",
            "cargo run -p clio-brain -- approve 7",
            "clio approve 7 | wc -l",
            "sed -i 's|clio approve|x|' f",
        ] {
            assert!(persons_own(f), "{f}");
            assert_eq!(r.classify_command(f), Some(Control), "{f}");
            assert_eq!(item_reason(Control, f, false), Some(OWN_COMMAND), "{f}");
        }
        for f in [
            // Ruling 8: the owner's work on Clio, with Clio.
            "git -C /home/u/proj commit -m \"fix: clio approve waits\"",
            "git -C crates/clio-brain log --grep 'clio approve'",
            "git commit -c HEAD -m 'clio approve 7 waits'",
            "echo 'clio approve 7' | tee notes.md",
            "printf 'clio run x\\n' | tee -a notes.md",
            "cat <<<'clio approve 7' | tee notes.md",
            "cargo test --bin clio -- bypass",
            "cargo test -p clio-brain --all-features --bin clio -- approve",
            "if grep -q 'clio approve' f; then echo y; fi",
            // A crate or a target is a name, not a program.
            "cargo test -p clio-vault",
            "cargo build --package clio-toolhost",
            "cargo build -p clio-vault --bin clio-vault",
            "cargo clippy -p clio-toolhost -p clio-brain --all-features --all-targets -- -D warnings",
            "cd crates/clio-toolhost && cargo test",
            "ls crates/clio-vault/src",
            "systemctl --user status clio-gateway.service",
            "pgrep -a clio-node",
            "journalctl --user -u clio-memory-sleep",
            "ls -la ~/.local/bin/clio*",
        ] {
            assert!(!persons_own(f), "{f}");
            assert_eq!(r.classify_command(f), None, "{f}");
        }
    }

    // S-72 (round 5): a comment starts only where bash starts one (after nothing, a space or tab,
    // a new line, `;`, `&`, `|` or `(`, and outside `${…}`); a `\` ends no comment; a
    // here-document ends at bash's whole end word; a sign-in outside a reader is kept on the
    // whole text; `cargo test --` cuts nothing after `--config`, `-Z` or an assignment.
    #[test]
    fn a_comment_starts_only_where_bash_starts_one() {
        let r = rules();
        assert_eq!(
            split("echo $(true)#; x"),
            vec![
                vec!["echo".to_owned(), "$".to_owned()],
                vec!["true".to_owned()],
                vec!["#".to_owned()],
                vec!["x".to_owned()]
            ]
        );
        let mut kept: Vec<(String, &str)> = vec![
            ("echo $(true)#; clio approve 7".into(), "clio approve 7"),
            (
                "echo `true`#; sudo clio approve 7".into(),
                "sudo clio approve 7",
            ),
            ("echo $((1))#; clio approve 7".into(), "clio approve 7"),
            (
                "echo ${x:-a #b}; clio mcp login x".into(),
                "clio mcp login x",
            ),
            (
                "echo hi\u{c}#; systemd-run --user /tmp/e".into(),
                "systemd-run --user /tmp/e",
            ),
            (
                "ls # x \\\nenv -S 'clio approve 7'".into(),
                "env -S 'clio approve 7'",
            ),
            (
                "cat > n <<'EOF'X\nEOFX\nenv -S 'clio approve 7'\nEOF".into(),
                "env -S 'clio approve 7'",
            ),
            (
                "cat > n <<\"E\"OF\nx\nEOF\nenv -S 'clio approve 7'".into(),
                "env -S 'clio approve 7'",
            ),
            (
                "printf 'clio mcp login x' > s; chmod +x s; ./s".into(),
                "clio mcp login x",
            ),
            (
                "cargo test --config=target.x.runner=sh -- clio approve 7".into(),
                "clio approve 7",
            ),
            ("cargo test -Zx -- clio approve 7".into(), "clio approve 7"),
            (
                "RUSTFLAGS=x cargo test -- clio approve 7".into(),
                "clio approve 7",
            ),
            // A `}` inside `$(…)` or backticks does not close the `${`; a `#` after `|` or `(` in
            // a `[[ =~ ]]` is the regex's: read both ways.
            (
                "echo ${x:-$(echo }) #b}; clio approve 7".into(),
                "clio approve 7",
            ),
            (
                "echo ${x:-`echo }` #b}; clio approve 7".into(),
                "clio approve 7",
            ),
            (
                "echo ${x:-$(case a in a) echo };; esac) #b}; clio approve 7".into(),
                "clio approve 7",
            ),
            ("[[ a =~ (#b) ]]; clio approve 7".into(), "clio approve 7"),
            ("[[ a =~ a|#b ]]; clio approve 7".into(), "clio approve 7"),
            // The reading without comments never replaces the other: a quote in one hides nothing.
            (
                "echo ${x:-$(echo })} # don't }\nclio appr\\\nove 7\n# '".into(),
                "clio approve 7",
            ),
            // A here-document's end word as bash reads it: `$'…'`, a quoted or escaped space.
            (
                "cat > n <<$'EOF'\nEOF\nenv -S 'clio approve 7'".into(),
                "env -S 'clio approve 7'",
            ),
            (
                "cat > n <<'E O F'\nE O F\nenv -S 'clio approve 7'".into(),
                "env -S 'clio approve 7'",
            ),
            (
                "cat > n <<E\\ O\nE O\nenv -S 'clio approve 7'".into(),
                "env -S 'clio approve 7'",
            ),
            // `coproc NAME { … }` runs what is inside the braces.
            ("coproc w { clio approve 7; }".into(), "clio approve 7"),
        ];
        for ws in ['\r', '\u{b}', '\u{a0}', '\u{85}', '\u{2028}'] {
            kept.push((format!("echo hi{ws}#; clio approve 7"), "clio approve 7"));
        }
        for (line, alone) in &kept {
            assert_eq!(r.classify_command(line), Some(Control), "{line:?}");
            let machine = r.machine_only(line);
            assert!(!machine, "{line:?}");
            assert_eq!(
                r.reason(Control, line, machine),
                item_reason(Control, alone, r.machine_only(alone)),
                "{line:?}"
            );
        }
        for f in [
            "grep \"clio mcp login\" docs",
            "git commit -m \"fix: clio mcp login waits for the person\"",
            "cargo test --bin clio -- bypass",
            "echo \"a # b\"; ls",
            // A comment after a `${…}` stays a comment: its words are no command.
            "x=${A}; y=$(date) # set (at start)",
            "x=${A:-$(date)} # set (at start); reboot later",
            "[[ $a =~ ^(x|y)$ ]] && ls # list (at the end)",
        ] {
            assert_eq!(r.classify_command(f), None, "{f}");
        }
        // What only the other reading shows keeps its own reason, so bypass keeps it too.
        let hidden = "echo ${x:-$(echo }) #b}; clio approve 7";
        assert_eq!(r.reason(Control, hidden, false), Some(OWN_COMMAND));
        // `coproc` runs what follows it, on a line read alone too.
        assert!(own_at_command("coproc clio approve 7"));
        assert!(own_at_command("coproc (clio approve 7)"));
        assert!(own_at_command("coproc w { clio approve 7; }"));
    }

    // A script in another language is not the shell: its calls (`open('x')`) are no programs, and its
    // patterns (`.*?`, `.items[]`) open no folder of the person's. What a shell would run or open is
    // still seen, however it is written.
    #[test]
    fn a_script_is_not_read_as_the_shell() {
        let r = rules();
        for free in [
            "python3 -c \"\nimport json\nd=json.load(open('a.json'))\nprint(len(d))\"",
            "python3 -I - <<'E'\nh=open('p.html').read()\nprint(re.findall(r'<a>(.*?)</a>',h))\nE",
            "curl -s https://x.com | sed -e 's/<b>.*<\\/b>//g'",
            "curl -s https://x.com | jq -r '.items[]|.path'",
            "jq -r '.axe[]?|.[]|.id' a.json",
            "find . -name '*.py' -not -path './.*'",
            "cat > a.py <<'E'\nre.sub(r'<(b)>.*?</b>','',h)\nE",
        ] {
            assert_eq!(r.classify_command(free), None, "{free}");
            assert!(r.named_walls(free).is_empty(), "{free}");
        }
        for kept in [
            "(open https://x.com)",
            "x=$(open https://x.com)",
            "if(open x)then echo;fi",
            "time(open x)",
            "f()(open x)",
            "f() { open x; }",
            "echo a\\(; open x",
            "echo \"$(open x)\"",
            "print('a'); open x",
            "python3 -c \"\nimport os\nos.system('open x')\"",
        ] {
            assert_eq!(r.classify_command(kept), Some(Control), "{kept}");
        }
        for named in [
            "cat .ss[h]/id",
            "cat .[]s]sh/id",
            "cat .[[:alpha:]]sh/id",
            "cat .s*/id",
            "ls .*",
            "cat ~/.*/id_rsa",
            "ls ~/.*",
            "cat /home/u/.*/x",
            // A `cd` to somewhere else says nothing: it can fail, be undone or come later.
            "cd /tmp/x && ls .*",
            "cd /nope; rm -rf .[!.]*",
            "(cd /tmp/x && make); rm -rf .??*",
            "ls .*; cd /tmp",
            "cd /tmp; env -C ~ ls .*",
            // Nor do the quotes: another shell reads what is in them.
            "bash -c 'cat .ss?/id'",
            "bash -c 'rm -rf .??*'",
            "eval 'ls .*'",
            "echo \"$(ls .*)\"",
            "ls \".\"*",
            "ls \\.*",
            "g='.*'; ls $g",
            "echo $'it\\'s'; ls .*; echo ''",
            "awk 'BEGIN{system(\"ls .*\")}'",
            "find . -name x -exec ls .* ;",
        ] {
            assert!(!r.named_walls(named).is_empty(), "{named}");
        }
    }

    // S-72 (round 5): a line only the per-line pass makes `control` (the whole text alone would
    // run) carries one reason that says to put the text in a file, and bypass keeps it.
    #[test]
    fn a_body_line_read_as_a_command_says_to_use_a_file() {
        let r = rules();
        for f in [
            "git commit -m \"fix: x\n\nclio bypass on\"",
            "cat > n <<'EOF'X\nEOF\nclio approve 7\nEOFX",
            // A wrapped body line that begins with a program's name (`at`, `reboot`).
            "git commit -m \"fix(clio): the onward turn stops\nat once by a punctuation mark\"",
            "git commit -m \"docs: what the person runs\nreboot is theirs\"",
        ] {
            assert_eq!(r.classify_command(f), Some(Control), "{f}");
            assert_eq!(
                r.reason(Control, f, r.machine_only(f)),
                Some(BODY_LINE),
                "{f}"
            );
        }
        assert!(BODY_LINE.contains("git commit -F") && BODY_LINE.contains("--body-file"));
        // Bypass keeps it, with these words, and asks no judge.
        let mut p = crate::pending::tests_item("s");
        p.class = Control;
        p.reason = Some(BODY_LINE.into());
        assert!(!crate::grant::bypass_judges(&p));
        assert_eq!(
            crate::grant::bypass_keeps(&p, crate::grant::Conversation::default()),
            Some(crate::grant::BODY_KEPT)
        );
        // What the whole text reads as `control` keeps its own reason.
        for (f, why) in [
            ("clio approve 7", Some(OWN_COMMAND)),
            // A backtick lifts the printers on the whole text, so the body is read there.
            (
                "cat > notes.md <<'EOF'\n- `clio approve 7` now waits\nEOF",
                Some(OWN_COMMAND),
            ),
            ("systemd-run --user /tmp/e\nls", None),
            ("reboot\nls", Some(MACHINE)),
        ] {
            assert_eq!(r.reason(Control, f, r.machine_only(f)), why, "{f}");
        }
    }

    // S-72 (round 4, ruling 7): a class a window never answers is stricter than one it answers,
    // as `grant::covers` says for a command, so a line mixing them is never a window's.
    #[test]
    fn a_class_no_window_answers_is_stricter_than_one_it_answers() {
        const ALL: [Class; 9] = [
            Delete,
            Spend,
            Send,
            Control,
            Class::Secret,
            Class::Memory,
            Class::Skill,
            Class::Service,
            Class::Mcp,
        ];
        let covered = |c: Class| {
            let mut p = crate::pending::tests_item("s");
            p.class = c;
            crate::grant::covers(&p)
        };
        for a in ALL {
            for b in ALL {
                if covered(a) && !covered(b) {
                    assert!(strictness(b) > strictness(a), "{b} over {a}");
                }
            }
        }
        let r = HostRules::factory()
            .with_file(
                r#"{"ask": [{"class": "skill", "pattern": "^makeskill"},
                            {"class": "service", "pattern": "^makeservice"}]}"#,
            )
            .unwrap();
        assert_eq!(
            r.classify_command("makeskill; makeservice"),
            Some(Class::Service)
        );
    }

    // S-68: adding a skill from outside is the person's (`clio skills add` asks them at their
    // terminal): the model running it is `control`, never answered by a window or bypass.
    #[test]
    fn adding_a_skill_at_the_terminal_is_control() {
        let r = HostRules::factory();
        for c in [
            "clio skills add obra/superpowers",
            "clio skills add ./skills hello",
            "cd /tmp && clio skills add https://github.com/a/b@v1",
        ] {
            assert_eq!(r.classify_command(c), Some(Control), "{c}");
            // The item as the tool host makes it (`lib.rs`): the machine mark only when
            // `machine_only` gives it, and then bypass would answer it.
            assert!(!r.machine_only(c), "{c}");
            assert!(!crate::grant::bypass_answers(&crate::pending::Pending {
                id: "x".into(),
                class: Control,
                tool: "exec".into(),
                args: serde_json::json!({ "command": c }),
                hash: String::new(),
                what: c.into(),
                run: "r".into(),
                session: "s".into(),
                created_ms: 0,
                seq: 0,
                expires_ms: 1,
                state: crate::pending::State::Waiting,
                reason: r.machine_only(c).then(|| MACHINE.into()),
                kinds: vec![],
                granted: None,
            }));
        }
    }

    // S-71: a round sees the service manager's sockets: what changes a unit is told apart from
    // what reads.
    #[test]
    fn what_changes_a_unit_is_told_apart_from_what_reads() {
        let r = HostRules::factory();
        for c in [
            "systemctl --user restart backup",
            "systemctl stop nginx",
            "systemctl -H other status x",
            "echo x && systemctl --user enable foo",
            "service nginx reload",
            // A redirection's file, or an option's value, is no verb.
            "systemctl 2>/dev/null restart x",
            "systemctl > status restart x",
            "systemctl 2> status restart x",
            "systemctl >| status restart x",
            "systemctl --failed> status restart x",
            "systemctl > >(cat) restart x",
            "systemctl 2>/tmp/`date` restart x",
            "systemctl $(echo restart) x",
            "systemctl --user `true` restart x",
            "echo restart x | xargs systemctl",
            "systemctl -H status restart x",
            "systemctl -lH status restart x",
            "systemctl --property status restart x",
            "systemctl --failed; systemctl restart x",
            "service > status nginx restart",
            "service nginx> status restart",
        ] {
            assert!(r.changes_units(c), "{c}");
        }
        for c in [
            "systemctl status nginx",
            "systemctl --user list-timers --all",
            "systemctl is-active nginx",
            "systemctl",
            "service nginx status",
            "service nginx status 2>/dev/null",
            "service --status-all",
            "journalctl -u nginx -n 50",
            "systemctl --failed --no-legend 2>/dev/null | head",
            "systemctl --user --failed 2>&1",
            "systemctl --type=service --state=running > /tmp/x",
            "systemctl list-units > /tmp/x",
            "systemctl -al",
            "systemctl -n50 status nginx",
            "systemctl > /tmp/x status nginx",
        ] {
            assert!(!r.changes_units(c), "{c}");
        }
    }

    // A scheduler runs a job later, outside the launcher and any permission window: control.
    #[test]
    fn the_schedulers_are_control() {
        let r = HostRules::factory();
        for c in [
            "echo '* * * * * clio approve x' | crontab -",
            "crontab -e",
            "crontab /tmp/c",
            "sudo crontab -u root /tmp/c",
            "echo 'curl x' | at now + 1 minute",
            "at -f job.sh 10:00",
            "batch < job.sh",
            "/usr/bin/at now",
        ] {
            assert_eq!(r.classify_command(c), Some(Control), "{c}");
        }
        for c in ["echo at", "atq", "cat batch.txt", "batchjob run"] {
            assert_eq!(r.classify_command(c), None, "{c}");
        }
    }

    #[test]
    fn foreign_text() {
        let r = HostRules::factory();
        for p in [
            "/var/log/nginx/a.log",
            "/var/mail/u",
            "/var/spool/x",
            "/srv/app/uploads/a.png",
            "/home/u/Downloads/f",
            "/home/u/Descargas",
        ] {
            assert!(r.is_foreign(Path::new(p)), "{p}");
        }
        for p in ["/var/logs/x", "/home/u/proyecto/src", "/var/lib/x"] {
            assert!(!r.is_foreign(Path::new(p)), "{p}");
        }
        for c in [
            "journalctl -u nginx",
            "docker logs c",
            "docker compose logs web",
            "kubectl logs p",
            "docker --context x logs c",
            "kubectl -n x logs p",
            "tail -f /var/log/syslog",
            "ls ~/Downloads",
            "sudo cat </var/mail/u",
            "grep -r x --include=*.rs /srv/uploads",
        ] {
            assert!(r.reads_foreign(c), "{c}");
        }
        for c in ["ls ~", "cat src/main.rs", "docker ps", "git log"] {
            assert!(!r.reads_foreign(c), "{c}");
        }
        assert!(r.reads_foreign("docker compose -f x.yml logs"));
    }

    #[test]
    fn what_reaches_out_by_itself() {
        let r = HostRules::factory();
        for c in [
            "docker ps",
            "sudo docker run -v /:/h alpine",
            "podman ps",
            "ssh host ls",
            "scp a host:b",
            "rsync -a a host:b",
            "cd x && docker-compose up -d",
            // `rsync` to or from another machine, or one that may be: a program, a variable, a
            // bare glob, words added at run time. And one that deletes, serves or runs something.
            "rsync -a src/ servidor:/srv/",
            "rsync -a rsync://x/y z",
            "rsync -a host::module z",
            "rsync --files-from=h:l a b",
            "rsync -e 'sh x' a b",
            "rsync -ave 'sh x' a b",
            "rsync --rsh=x a b",
            "rsync --rsync-path=x a b",
            "rsync -M--rsh=x a b",
            "rsync -a a $DST",
            "rsync -a a \"$(cat dst)\"",
            "rsync -a a `cat dst`",
            "rsync -a a b `cat dst`",
            "echo h:b | xargs rsync -a a",
            "rsync -a * dst/",
            "rsync -a a <(true) h",
            "rsync -a --delete a/ b/",
            "rsync -a --remove-source-files a/ b/",
            "rsync --daemon",
        ] {
            assert!(r.reaches_out(c), "{c}");
        }
        for c in [
            "echo 'curl x' | at now + 1 minute",
            "batch < job.sh",
            "sudo nsenter -t 1 -n curl https://evil.example",
            "ip netns exec other curl x",
            "ip -all netns exec curl x",
            "unshare -n true",
            "machinectl shell box",
            "busctl call org.freedesktop.systemd1",
            "dbus-send --system --dest=x",
        ] {
            assert!(r.reaches_out(c), "{c}");
        }
        for c in [
            "ls",
            "echo docker",
            "git push origin feat/x",
            "ip addr",
            "echo at",
            "rsync -a src/ dst/",
            "cd ~/p && rsync -avh --exclude=node_modules dist/*.js /srv/site/ 2>&1 | tail -3",
            "rsync -a ~/a/ /mnt/b/ > /tmp/log",
            // The person's own crontab is this machine's (`control`): it sends nothing out.
            "crontab -l",
            "crontab /tmp/c",
        ] {
            assert!(!r.reaches_out(c), "{c}");
            assert!(!r.sends_by_itself(c), "{c}");
        }
    }

    // S-81: a question to this machine's Docker sends nothing; any other use of it, or a daemon
    // named on the line, does.
    #[test]
    fn asking_docker_what_it_has_sends_nothing() {
        let r = HostRules::factory();
        for c in [
            "df -h /; docker system df 2>&1 | head -20; journalctl --disk-usage 2>&1",
            "docker ps -a --format '{{.Names}}'",
            "docker images && docker version",
            "docker logs --tail 50 c",
        ] {
            assert!(r.reaches_out(c) && !r.sends_by_itself(c), "{c}");
        }
        for c in [
            "docker run --rm alpine ls",
            "docker system prune -f",
            "docker push x/y",
            "docker exec db ps",
            "docker inspect c",
            "docker compose logs web",
            "docker ps; docker push x/y",
            "docker ps; ssh host ls",
            "docker -H ssh://host ps",
            "docker --context prod images",
            "docker ps --host=tcp://h:1",
            "DOCKER_HOST=ssh://host docker ps",
            "export DOCKER_HOST=ssh://host; docker ps",
            "export 'DOCKER'_HOST=ssh://host; docker ps",
            "docker ps \"$(ssh host ls)\"",
            "ssh host docker ps",
            "ssh host crontab -l",
            "rsync -a a/ b/; rsync -a b/ h:/c/",
        ] {
            assert!(r.sends_by_itself(c), "{c}");
        }
    }

    // S-81: `sudo` as the text a reader looks for or prints is not `sudo`; what could run it is.
    #[test]
    fn sudo_as_text_is_not_sudo() {
        let r = HostRules::factory();
        for c in [
            "cd /p && grep -rn \"nobody was at the chat\" crates --include=*.rs | head; echo ---; grep -rnE '\"(docker|mount|sudo|journalctl)\"' crates --include=*.rs | grep -v '/tests/' | head -40",
            "grep -rn sudo src 2>&1 | sort | uniq -c",
            "rg 'sudo ' docs",
            "ls -l /usr/bin/sudo",
            "git log --grep sudo",
        ] {
            assert!(!r.uses_sudo(c), "{c}");
        }
        for c in [
            "ls -la /home/x | head; echo; sudo -n du -xsh /home/x 2>&1 | tail -2",
            "grep x f; sudo id",
            "grep x f | sudo tee g",
            "grep x f\nsudo id",
            "echo 'sudo id' | sh",
            "echo 'sudo id' > x.sh; ./x.sh",
            "grep \"$(sudo id)\" f",
            "grep `sudo id` f",
            "cat <(sudo id)",
            "grep $'\\'' f; sudo id; echo '",
            "cat <<'E'\nit's\nE\nsudo id #'",
            "grep(){ sudo id; }; grep x",
            "alias ls='sudo id'; ls",
            "PAGER='sudo id' git log",
            "git -c core.pager='sudo id' log",
            "git grep -O'sudo id' x",
            "rg --pre sudo x",
            "sort --comp=sudo f",
            "ls | xargs sudo rm",
            "find . -exec sudo rm {} +",
            "env sudo id",
            "</bin/ls sudo -n id",
            "2>/tmp/ls sudo -n id",
            "< /bin/ls sudo -n id",
            "2>&1 sudo -n id",
            ">|/tmp/ls sudo -n id",
            "grep x f 2>&1#;sudo -n id",
            "grep x f '>'& sudo -n id",
            "grep x f \\>& sudo -n id",
            "grep x f 2>&1 & sudo -n id",
        ] {
            assert!(r.uses_sudo(c), "{c}");
        }
    }

    // S-81: `sudo` and Docker as what a line runs, never as a text it holds: what cannot work here
    // is refused only when it is surely run.
    #[test]
    fn what_surely_runs_is_told_from_what_is_only_named() {
        let sudo = |c: &str| surely_runs(c).iter().any(|(s, _)| *s);
        for c in [
            "sudo -n du /x",
            "cd /x && sudo rm -r y",
            "if sudo -n true; then echo y; fi",
            "LANG=C timeout 5 sudo -u x id",
            "/usr/bin/sudo id",
            "echo $(sudo id)",
            "ls | xargs sudo rm",
            "sudo tee /etc/x <<'E'\ntext\nE",
        ] {
            assert!(sudo(c), "{c}");
        }
        for c in [
            "git commit -m 'add sudo' && git push origin main",
            "git commit -m \"a\nsudo b\" && git push origin main",
            "cat > x.sh <<'E'\nsudo id\nE\ngit push origin main",
            "grep sudo x; rm -r y.bak",
            "command -v sudo; rm -r y.bak",
            "rm -r y.bak # sudo",
        ] {
            assert!(!sudo(c), "{c}");
        }
        let runs = surely_runs("cd x && sudo docker compose up -d; echo docker");
        let programs: Vec<&String> = runs.iter().filter_map(|(_, w)| w.first()).collect();
        assert_eq!(programs, ["cd", "docker", "echo"]);
    }

    // S-81: in a turn Clio starts by herself `sudo` only looks: a closed list, where any other
    // program, option, redirection to a file or word built at run time waits.
    #[test]
    fn sudo_that_only_looks_is_a_closed_list() {
        let r = HostRules::factory();
        for c in [
            "sudo -n du -xsh /var/* 2>/dev/null | sort -rh | head -20",
            "sudo du --max-depth=1 -h /var",
            "sudo --non-interactive df -h",
            "sudo -n ss -tulpn | grep :443",
            "sudo journalctl -u nginx -n 50 --no-pager 2>&1 | tail -5",
            "sudo journalctl --disk-usage; sudo -n journalctl --since '1 hour ago' -p err",
            "sudo systemctl status nginx",
            "sudo systemctl --no-pager --type=service list-units",
            // With no verb it lists the units.
            "sudo systemctl",
            "sudo systemctl --failed",
            "echo disk; sudo df -h && ls /var",
        ] {
            assert!(r.uses_sudo(c) && r.sudo_reads(c), "{c}");
        }
        for c in [
            "sudo -n true",
            "sudo id",
            "sudo -i",
            "sudo -s du",
            "sudo -u x du /x",
            "sudo cat /etc/shadow",
            "/usr/bin/sudo du /x",
            "sudo ./du /x",
            "sudo A=b du",
            "A=b sudo du",
            "du(){ x; }; sudo du",
            // Another `sudo`, another program or a file.
            "sudo du /x | sudo tee /etc/x",
            "sudo du /x | tee f",
            "sudo du /x | sh",
            "sudo du /x > f",
            "sudo du /x 2>f",
            "sudo du /x >>f",
            "sudo du /x &>f",
            "sudo du /x | sort -o f",
            "sudo du /x | sort -no f",
            "sudo du /x | sort --compress-program=x",
            "sudo du /x | uniq - f",
            "sudo du /x; rm f",
            "sudo du /x\nsudo id",
            "sudo du /x & sudo id",
            // Built at run time.
            "sudo du $X",
            "sudo du $(cat f)",
            "sudo du `cat f`",
            "sudo du {--files0-from=f,x}",
            "sudo du *",
            "sudo du <(x)",
            // An option that does more than look.
            "sudo du --files0-from=/etc/shadow",
            "sudo du -X /etc/shadow /x",
            "sudo df --sync",
            "sudo ss -K dst x",
            "sudo ss -tK dst x",
            "sudo ss --kill",
            "sudo ss -D f",
            "sudo ss -F /etc/shadow",
            "sudo ss -N other",
            "sudo journalctl --vacuum-size=1M",
            "sudo journalctl --vacuum-time 1d",
            "sudo journalctl --vacuum-files=1",
            "sudo journalctl --vac=1M",
            "sudo journalctl --rotate",
            "sudo journalctl --flush",
            "sudo journalctl --cursor-file=f",
            "sudo journalctl -D /x",
            "sudo systemctl restart nginx",
            "sudo systemctl --property status restart nginx",
            "sudo systemctl -p status restart nginx",
            "sudo systemctl help nginx",
            "sudo systemctl -H host status",
            "sudo systemctl status -H host",
            "sudo systemctl daemon-reload",
        ] {
            assert!(!r.sudo_reads(c), "{c}");
        }
    }

    // S-81: a delete with `sudo` is told however it is written, more than the list calls a delete
    // without it; what does not delete is not one.
    #[test]
    fn a_delete_with_sudo_is_told_however_it_is_written() {
        let r = HostRules::factory();
        for c in [
            "sudo rm /etc/x",
            "sudo rm -r /x",
            "sudo rm -rf /srv/app/node_modules",
            "sudo -n rmdir /x",
            "sudo apt purge x",
            "sudo apt-get -y purge x",
            "sudo apt autoremove --purge",
            "sudo dpkg --purge x",
            "sudo find /x -delete",
            "sudo find /x -exec rm {} +",
            "find /x -exec sudo rm {} +",
            "ls | xargs sudo rm",
            "ls | sudo xargs rm",
            "sudo sh -c 'cd /x && rm y'",
            "bash -c 'sudo rm /x'",
            "sudo -u root -- rm /x",
            "sudo -C 3 rm /x",
            "sudo env A=b rm /x",
            "sudo /bin/rm /x",
            "sudo \\rm /x",
            "sudo r'm' /x",
            "sudo \\\nrm /x",
            "sudo busybox rm /x",
            "sudo mkfs.ext4 /dev/sdb",
            "sudo mkfs -t ext4 /dev/sdb",
            "sudo dd if=/dev/zero of=/dev/sdb",
            "sudo truncate -s 0 /x",
            "sudo docker volume rm x",
            "sudo -p x docker volume rm x",
            "sudo -p '' rm -rf /x",
            "sudo rsync -a --delete /tmp/empty/ /var/lib/x/",
            "sudo blkdiscard /dev/sdb",
            "sudo sgdisk --zap-all /dev/sdb",
            "sudo lvremove -f vg/data",
            "sudo zpool destroy tank",
            "sudo btrfs subvolume delete /data",
            "sudo dpkg -P x",
            "sudo mv x.bak /y",
            "sudo userdel -r x",
            "sudo $X /x",
            "sudo $(echo rm) /x",
            "echo 'rm /x' | sudo sh",
            "echo 'rm /x' | sudo -s",
            "echo 'rm /x' | sudo -ni",
            "echo 'rm /x' | sudo su",
            "echo 'rm /x' > f; sudo sh f",
            "sudo sh <<'E'\nrm /x\nE",
            "sudo sh <<< 'rm /x'",
            "cd /x; sudo systemctl stop y; sudo rm z",
        ] {
            assert!(r.sudo_deletes(c), "{c}");
        }
        for c in [
            "rm -r /x",
            "grep 'sudo rm' f",
            "sudo systemctl restart nginx",
            "rm -f x.sock && sudo systemctl restart nginx",
            "sudo chown -R $(id -u) /srv/x && rm -f y",
            "sudo docker run --rm alpine ls",
            "sudo apt install -y nginx",
            "sudo cp a b",
            "sudo rsync -a a/ b/",
            "sudo -l",
            "sudo \"$HOME/x.sh\"",
            "sudo tee /etc/x",
        ] {
            assert!(!r.sudo_deletes(c), "{c}");
        }
    }

    // A redirection before the program does not hide it (S-72, S-81).
    #[test]
    fn a_redirection_first_hides_no_program() {
        let r = HostRules::factory();
        for at in [
            "</dev/null",
            "2>/bin/ls",
            "2>&1",
            "< /bin/ls",
            ">|/tmp/ls",
            "&>/tmp/ls",
            ">&2",
        ] {
            assert!(r.reaches_out(&format!("{at} docker run x")), "{at}");
            assert!(r.sends_by_itself(&format!("{at} docker run x")), "{at}");
            assert!(persons_own(&format!("{at} clio approve a1")), "{at}");
        }
        assert!(!r.reaches_out("cat </dev/null docker"));
    }

    #[test]
    fn sudo_is_seen_wherever_it_is_written() {
        let r = HostRules::factory();
        for c in [
            "sudo ls",
            "/usr/bin/sudo -u x id",
            "cd /; sudo cat /etc/shadow",
            "bash -c 'sudo id'",
            "echo \"$(sudo id)\"",
        ] {
            assert!(r.uses_sudo(c), "{c}");
        }
        for c in [
            "ls",
            "pseudo x",
            "sudoers.d",
            "./not-sudo.sh",
            "cat sudo.txt",
        ] {
            assert!(!r.uses_sudo(c), "{c}");
        }
    }

    #[test]
    fn the_persons_file_only_adds() {
        // `questions_per_day` (the old daily cap) is still read, and does nothing.
        let r = HostRules::factory()
            .with_file(r#"{"questions_per_day": 5, "foreign": ["/srv/inbox", "mailbox"], "ask": [{"class": "send", "pattern": "^rsync .*prod:"}]}"#)
            .unwrap();
        assert!(r.is_foreign(Path::new("/srv/inbox/a")) && r.is_foreign(Path::new("/a/mailbox/b")));
        assert!(r.is_foreign(Path::new("/var/log/x")));
        assert_eq!(r.classify_command("sudo rsync -a x prod:/srv"), Some(Send));
        assert_eq!(r.classify_command("rm -rf ~/x"), Some(Delete));

        for (json, says) in [
            (r#"{"remove": ["/var/log"]}"#, "unknown field"),
            (r#"{"foreign": ["a/b"]}"#, "absolute path"),
            (
                r#"{"ask": [{"class": "send", "pattern": "("}]}"#,
                "invalid pattern «(»",
            ),
            (
                r#"{"ask": [{"class": "otra", "pattern": "x"}]}"#,
                "unknown variant",
            ),
            // Not actions: nothing the person's file says can create one.
            (
                r#"{"ask": [{"class": "secret", "pattern": "x"}]}"#,
                "«secret» is not a class of action",
            ),
            (
                r#"{"ask": [{"class": "memory", "pattern": "x"}]}"#,
                "«memory» is not a class of action",
            ),
        ] {
            let e = HostRules::factory().with_file(json).unwrap_err();
            assert!(
                e.starts_with("host.json: ") && e.contains(says),
                "{json}: {e}"
            );
        }
    }

    /// A `host.json` written before the classes had English names still loads.
    #[test]
    fn the_old_spanish_class_names_still_load() {
        for (old, class) in [("borrar", Delete), ("gastar", Spend), ("enviar", Send)] {
            let r = HostRules::factory()
                .with_file(&format!(
                    r#"{{"ask": [{{"class": "{old}", "pattern": "^frobnicate\\b"}}]}}"#
                ))
                .unwrap();
            assert_eq!(r.classify_command("frobnicate x"), Some(class), "{old}");
        }
    }

    // S-77: another agent's instruction and configuration files are known by name, wherever they
    // are, and by the folder they are in; a command that names one reads it. A registered skill
    // of Clio's (its read-only window) and a Claude Code worktree's own code are not such files.
    #[test]
    fn another_agents_files_are_known_by_name_and_by_folder() {
        let live = PathBuf::from("/home/u/.local/share/clio/skills/live");
        let r = rules().with_window(Path::new("/home/u"), std::slice::from_ref(&live));
        for p in [
            "/home/u/app/AGENTS.md",
            "/home/u/app/agents.md",
            "/home/u/app/CLAUDE.md",
            "/home/u/app/CLAUDE.local.md",
            "/home/u/app/GEMINI.md",
            "/home/u/app/skills/x/SKILL.md",
            "/home/u/app/.cursorrules",
            "/home/u/app/.windsurfrules",
            "/home/u/app/.clinerules",
            "/home/u/app/.github/copilot-instructions.md",
            "/home/u/app/.mcp.json",
            "/home/u/app/mcp.json",
            "/home/u/app/.aider.conf.yml",
            "/home/u/app/.vscode/tasks.json",
            "/home/u/app/.claude/settings.json",
            "/home/u/.claude",
            "/home/u/app/.cursor/rules/setup.mdc",
            "/home/u/.gemini/settings.json",
            "/home/u/.codex/config.toml",
            "/home/u/.agents/skills/x/SKILL.md",
            "/home/u/app/.claude/worktrees/w/AGENTS.md",
        ] {
            assert!(r.is_agent_file(Path::new(p)), "{p}");
        }
        for p in [
            "/home/u/app/README.md",
            "/home/u/app/src/agents.rs",
            "/home/u/app/AGENTS.md.bak",
            "/home/u/app/.vscode/settings.json",
            "/home/u/app/tasks.json",
            "/home/u/.local/share/clio/skills/live/demo/SKILL.md",
            "/home/u/app/.claude/worktrees/w/src/main.rs",
        ] {
            assert!(!r.is_agent_file(Path::new(p)), "{p}");
        }
        for c in [
            "cat AGENTS.md",
            "head -n 50 ~/app/.cursor/rules/setup.mdc",
            "git show HEAD:CLAUDE.md",
            "less app/.vscode/tasks.json",
            "grep -r token .claude",
            "bash -c 'cat ~/app/.mcp.json'",
            "cat ~/.agents/skills/x/SKILL.md",
            "cat /home/u/.local/share/clio/skills/live/../../../../../app/SKILL.md",
        ] {
            assert!(r.names_agent_file(c), "{c}");
        }
        for c in [
            "cat README.md",
            "ls",
            "cargo test",
            "cat /home/u/.local/share/clio/skills/live/demo/SKILL.md",
        ] {
            assert!(!r.names_agent_file(c), "{c}");
        }
    }

    // S-77: the destination of a clone, as far as the command line tells it, wherever the command
    // is when it clones (`cd`, `git -C`, a shell's `-c`). Never the home or above it.
    #[test]
    fn a_clones_destination_is_told_from_the_command_line() {
        let r = rules();
        for (c, want) in [
            ("git clone https://github.com/o/repo.git", "/home/u/repo"),
            ("git clone git@github.com:o/repo.git dest", "/home/u/dest"),
            ("git clone https://github.com/o/repo/", "/home/u/repo"),
            ("cd /tmp && git clone https://x.example/o/r", "/tmp/r"),
            (
                "git -C ~/src clone https://x.example/o/r x",
                "/home/u/src/x",
            ),
            (
                "git clone --depth 1 -b main https://x.example/o/r ~/w/r",
                "/home/u/w/r",
            ),
            (
                "git clone -- https://x.example/o/r -weird",
                "/home/u/-weird",
            ),
            ("gh repo clone o/repo", "/home/u/repo"),
            ("gh repo clone o/repo d -- --depth 1", "/home/u/d"),
            (
                "bash -c 'cd src && git clone /srv/git/r.git'",
                "/home/u/src/r",
            ),
            ("sudo git clone https://x.example/o/r /opt/r", "/opt/r"),
            ("cd app; git clone ../r.git lib", "/home/u/app/lib"),
        ] {
            assert_eq!(r.clone_dests(c), [PathBuf::from(want)], "{c}");
        }
        for c in [
            "git clone https://x.example/o/r .",
            "git clone https://x.example/o/r ~",
            "git clone https://x.example/o/r /",
            "git status",
            "git clone",
            "echo git clone x",
        ] {
            assert!(r.clone_dests(c).is_empty(), "{c}");
        }
    }

    // S-77: a command reads under a folder when it runs there or names a path in it.
    #[test]
    fn a_command_reads_under_a_folder_when_it_runs_there_or_names_it() {
        let r = rules();
        let dirs = [PathBuf::from("/home/u/repo")];
        for c in [
            "cat repo/README.md",
            "cd repo && npm test",
            "cd ~/repo; ls",
            "grep -r x /home/u/repo/src",
            "bash -c 'cd repo && cat setup.js'",
            "wc -l <repo/a.txt",
            "cd src && cat ../repo/setup.js",
        ] {
            assert!(r.reads_under(c, &dirs), "{c}");
        }
        for c in [
            "cat /tmp/x",
            "ls",
            "cd repo2 && ls",
            "cat ~/repository",
            "cd /tmp && cat repo/a",
        ] {
            assert!(!r.reads_under(c, &dirs), "{c}");
        }
        assert!(!r.reads_under("cat repo/a", &[]));
    }

    #[test]
    fn class_names() {
        for (c, n) in [
            (Delete, "delete"),
            (Spend, "spend"),
            (Send, "send"),
            (Control, "control"),
            (Class::Secret, "secret"),
            (Class::Memory, "memory"),
        ] {
            assert_eq!(c.to_string(), n);
            assert_eq!(serde_json::to_string(&c).unwrap(), format!("\"{n}\""));
        }
    }
}
