//! What would let somebody into this machine (S-96): a key or a user of its own, its SSH or `sudo`
//! settings, a terminal served to others, a tunnel to its SSH. Refused at one point (`lib.rs`),
//! before any class, whoever asks and whatever answers.
//!
//! It reads the command as the rest of the list does (`ask`), so it is a list, not a wall: a
//! program that does the same by itself is not seen here. What changed is looked at after each
//! turn (`clio away`'s `doors`).

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

use super::{
    HEREDOC, HostRules, READERS, RUNS_ARGS, SHELLS, bare, joined, local, past_redirections,
    piped_stages, script, split, unwrap,
};
use crate::ssh;

/// Programs that serve a terminal of the machine they run on (`ttyd.x86_64`, `sshx@latest` too).
const TERMINALS: &str = r"(tmate|ttyd|gotty|sshx|wetty|upterm|shellinaboxd?|dropbear|code-server|openvscode-server|(in\.)?telnetd|tty-share|webssh|wssh|cockpit|x11vnc|(x0|tiger|tight)?vncserver|xrdp|rustdesk)([._-][\w.-]*)?(@\S*)?";

/// Matched against each simple command, normalized as `FACTORY`'s. `{T}`: `TERMINALS`.
const ACCESS: [&str; 23] = [
    // Who may use the machine, and the keys that open it.
    r"^(useradd|adduser|usermod|passwd|chpasswd|gpasswd|newusers|vipw|vigr|visudo)( |$)",
    r"^(ssh-import-id(-gh|-lp)?|sysadminctl|groupmems|groupmod|chsh|systemd-sysusers)( |$)",
    r"^chage -(-[^l]|[^l-])",
    r"^homectl( -\S+)* (create|update|passwd|unlock|activate|with)( |$)",
    r"^dscl .*-(create|append|passwd)( |$)",
    r"^systemsetup .*-setremotelogin on( |$)",
    // A terminal of this machine for others.
    r"^{T}( |$)",
    r"^(code|code-insiders|codium|cursor|windsurf)( -\S+)* (tunnel|serve-web)( |$)",
    r"^((uvx|uv( tool)? run|pipx run|python3? -m) )?jupyter(-\w+)? .*--(\w+\.)?ip[= ](0\.0\.0\.0|\*|::)",
    r"^nix(-shell|-env)? .*[ #]{T}( |$)",
    r"^(npx|bunx|uvx)( \S+)* (\S*/)?{T}( |$)",
    r"^(pipx|uv|npm|pnpm|yarn|bun|apt|apt-get|dnf|yum|apk|pacman|snap|brew|cargo|go|pip3?)( \S+)* (install|i|add|exec|dlx|x|run|-S)( \S+)* (\S*/)?{T}( |$)",
    r"^systemctl( \S+)* (start|restart|enable|reenable|reload-or-restart)( \S+)* {T}( |$)",
    r"^systemctl( \S+)* (start|enable|reenable|unmask)( \S+)* sshd?(\.\w+)?( |$)",
    r"^(curl|wget)( \S+)* (https?://)?sshx\.io/get\b",
    // A tunnel to its SSH, or to a bare port: a project's page goes over http.
    r"^tailscale( \S+)* --ssh(=true)?( |$)",
    // This machine in somebody else's network.
    r"^(tailscale( \S+)* (login( |$)|--(auth-?key|login-server)[= ])|zerotier-cli( -\S+)* join( |$))",
    r"^ngrok( \S+)* tcp( |$)",
    r"^cloudflared .*(ssh|tcp|rdp|smb)://",
    r"^(bore|frpc|chisel|rathole|zrok|lt|localtunnel|tailscale|devtunnel)( .*)?[ :=]22($|[ ,/])",
    r"(?i)^socat .*listen.*:22($|[ ,])",
    // A shell for whoever is at the other end.
    r"^(nc|ncat|netcat|nc\.\w+)( \S+)* (-[a-zA-Z]*[ec]|--(sh-|lua-)?exec)",
    r"(?i)^socat .*\b(exec|system|shell):",
];

/// Programs that run what follows them, but `RUNS_ARGS` (`access_by` peels `sudo` and the like).
const RUNNERS: [&str; 16] = [
    "gawk",
    "mawk",
    "nawk",
    "lua",
    "su",
    "runuser",
    "chroot",
    "systemd-run",
    "nsenter",
    "unshare",
    "sshpass",
    "tmux",
    "screen",
    "at",
    "batch",
    "crontab",
];

/// Programs that change nothing they name, besides `READERS`; or that name another machine's
/// files, or a container's.
const LOOKERS: [&str; 34] = [
    "echo",
    "printf",
    "cd",
    "pushd",
    "test",
    "[",
    "[[",
    "for",
    "case",
    "export",
    "cut",
    "tr",
    "du",
    "getent",
    "which",
    "type",
    "man",
    "whereis",
    "strings",
    "base64",
    "md5sum",
    "xxd",
    "namei",
    "getfacl",
    "tree",
    "ssh",
    "autossh",
    "sftp",
    "ssh-add",
    "sshd",
    "docker",
    "docker-compose",
    "podman",
    "gh",
];

/// Programs that change the files they name.
const WRITERS: [&str; 25] = [
    "tee", "sponge", "mv", "ln", "dd", "touch", "truncate", "rm", "shred", "unlink", "chmod",
    "chown", "chgrp", "setfacl", "chattr", "mkdir", "vi", "vim", "nvim", "nano", "ed", "ex",
    "emacs", "patch", "unzip",
];

/// How deep a line may nest what it runs (`find -exec find -exec …`): past it, it is no ordinary
/// work, and it is refused without reading on.
const DEEPEST: usize = 24;

/// A program's name without its folder; a word that is a redirection stays as it is.
fn program(w: &[String]) -> Vec<String> {
    let mut v = w.to_vec();
    if let Some(p) = v.first_mut().filter(|p| !p.contains(['<', '>', '='])) {
        *p = super::base(p).to_owned();
    }
    v
}

fn spaced(a: &str) -> bool {
    a.contains([' ', '\t', '\n'])
}

/// A program that runs the code it is given, in its words or its here-document.
fn interprets(p: &str) -> bool {
    p.starts_with("python") || matches!(p, "perl" | "ruby" | "node" | "php" | "bun" | "deno")
}

/// The file a word names here: `--out=f` and `of=f` too; not a URL or another machine's.
fn file(a: &str) -> Option<&str> {
    if spaced(a) || a.contains("://") || a.starts_with("if=") {
        return None;
    }
    let a = a.rsplit('=').next().filter(|f| !f.starts_with('-'))?;
    match a.split_once(':').filter(|(h, _)| !h.contains('/')) {
        Some((h, f)) => local(h).then_some(f),
        None => Some(a),
    }
}

/// The files `w` writes with a `>`, and its words without its redirections.
fn redirected(w: &[String]) -> (Vec<&str>, Vec<&str>) {
    let (mut to, mut words, mut next) = (Vec::new(), Vec::new(), None);
    for a in w {
        if let Some(out) = next.take() {
            if out {
                to.push(a.as_str());
            }
            continue;
        }
        let Some(i) = a.find(['<', '>']).filter(|_| !spaced(a)) else {
            words.push(a.as_str());
            continue;
        };
        let (head, tail) = a.split_at(i);
        // `x>>f` is a word and a redirection; `2>f`, a redirection.
        if !head.bytes().all(|b| b.is_ascii_digit()) {
            words.push(head);
        }
        let out = tail.contains('>');
        let file = tail.rsplit(['<', '>']).next().unwrap_or("");
        let named = file.trim_start_matches(['&', '|']);
        if named.is_empty() {
            next = Some(out);
        } else if out
            && !(file.starts_with('&') && named.bytes().all(|b| b.is_ascii_digit() || b == b'-'))
        {
            to.push(named);
        }
    }
    (to, words)
}

/// `text` without the bodies of its here-documents.
fn without_bodies(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let (mut out, mut i) = (Vec::new(), 0);
    while let Some(l) = lines.get(i) {
        out.push(*l);
        i += 1;
        if let Some(c) = HEREDOC.captures(l) {
            let end = bare(&c[2]);
            // One with no end word (`1 << n`) opened none.
            i += (lines[i..].iter().position(|b| b.trim() == end)).map_or(0, |n| n + 1);
        }
    }
    out.join("\n")
}

/// `text` with each plain variable it sets (`D=/x; tee $D/y`) read where it is used after. One set
/// from a command, or in terms of itself, stays as it is.
fn with_values(text: &str) -> String {
    static SET: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?:^|[\s;&|('"])([A-Za-z_]\w*)=("[^"'`\\\n]+"|'[^'"\\\n]+'|[^\s;&|"'`()<>\\]+)"#,
        )
        .expect("a fixed pattern")
    });
    // A line made to grow is left as it is.
    const MOST: usize = 1 << 20;
    let (mut out, mut from) = (text.to_owned(), 0);
    for _ in 0..32 {
        let Some(c) = SET.captures_at(&out, from) else {
            break;
        };
        let value = c[2].trim_matches(['"', '\'']).to_owned();
        let used = Regex::new(&format!(r"\$({0}\b|\{{{0}\}})", &c[1])).expect("a plain name");
        from = c.get(2).map_or(out.len(), |m| m.end());
        let rest = &out[from..];
        if value.ends_with('$') || used.is_match(&value) {
            continue;
        }
        if out.len() + used.find_iter(rest).count() * value.len() > MOST {
            break;
        }
        let rest = used.replace_all(rest, regex::NoExpand(&value)).into_owned();
        out.truncate(from);
        out.push_str(&rest);
    }
    out
}

/// The line runs what it prints or writes: a shell with nothing of its own to run, or with a file
/// on a line that writes one, `eval`, or a pipe into what runs its input. As
/// `runs_what_it_prints`, but a substitution alone is no reason (`git commit -m "$(cat <<EOF …)"`
/// only stores its text).
fn runs_printed(text: &str) -> bool {
    let writes = text.contains('>') || text.contains("tee");
    let runs = |raw: &[String], fed: bool| {
        let w = program(unwrap(raw));
        let Some(p) = w.first().map(String::as_str) else {
            return false;
        };
        p == "eval"
            || (SHELLS.contains(&p)
                && match script(&w) {
                    Some(s) => s.contains("$(") || s.contains('`'),
                    None => writes || redirected(&w).1[1..].iter().all(|a| a.starts_with('-')),
                })
            || (fed
                && (RUNNERS.contains(&p)
                    || (RUNS_ARGS.contains(&p) && !matches!(p, "ssh" | "docker"))))
    };
    split(text).iter().any(|raw| runs(raw, false))
        || piped_stages(text)
            .iter()
            .any(|s| split(s).iter().any(|raw| runs(raw, true)))
}

/// A shell that takes its orders from the network: one with nothing of its own to run, in a line
/// that also opens a connection (`/dev/tcp`, `nc` but to look at a port).
fn shell_on_the_network(text: &str, cmds: &[(PathBuf, Vec<String>)]) -> bool {
    let opens = |w: &[String]| match w[0].as_str() {
        "nc" | "ncat" | "netcat" => !w
            .iter()
            .any(|a| a.starts_with('-') && !a.starts_with("--") && a.contains('z')),
        "telnet" | "socat" => true,
        "openssl" => w.get(1).is_some_and(|a| a == "s_client"),
        _ => false,
    };
    (text.contains("/dev/tcp/") || text.contains("/dev/udp/") || cmds.iter().any(|(_, w)| opens(w)))
        && cmds.iter().any(|(_, w)| {
            matches!(
                w[0].as_str(),
                "sh" | "bash" | "zsh" | "dash" | "ksh" | "fish"
            ) && redirected(w).1[1..].iter().all(|a| a.starts_with('-'))
        })
}

/// Code given to an interpreter that runs one of the users' tools, opens what opens the machine
/// to write it, or joins a shell to a socket.
fn code_gives_access(code: &str) -> bool {
    static DOES: LazyLock<Regex> = LazyLock::new(|| {
        let door = r"(authorized_keys|\.ssh/|/etc/(ssh|sudoers|shadow|passwd|group)\b)";
        let rows = [
            r"(system|[pP]open|run|call|check_output|exec\w*|spawn\w*)\s*\(\W{0,6}(sudo\W+)?(useradd|adduser|usermod|passwd|chpasswd|gpasswd|visudo|ttyd|tmate|sshx|gotty)\b",
            &format!(r#"open\s*\([^\n;]*{door}[^\n;]{{0,12}},\s*(mode\s*=\s*)?['"][a-z+]*[awx+]"#),
            &format!(
                r"(writeFile\w*|appendFile\w*|copy\w*|move|rename\w*|symlink\w*|chmod\w*)\s*\([^)\n]*{door}"
            ),
            &format!(r#"{door}[^)\n]*\)\.(write|touch|chmod|open\(['"][awx])"#),
        ];
        Regex::new(&rows.join("|")).expect("a fixed pattern")
    });
    static SHELL: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"/bin/(ba|da|z|k)?sh\b|\bpty\b").expect("a fixed pattern"));
    DOES.is_match(code)
        || (["socket", "Socket", "fsockopen"]
            .iter()
            .any(|s| code.contains(s))
            && SHELL.is_match(code))
}

impl HostRules {
    /// `command` would let somebody into this machine (S-96): it makes a user or changes a
    /// password, writes a key, SSH's or `sudo`'s settings (`opens`), serves a terminal, or makes a
    /// tunnel to its SSH; by itself, behind `sudo` or another wrapper, in a shell's `-c`, or as
    /// a part of a longer line. What only names one of those (a search, a commit's message, a
    /// file's text) does not, and neither does what an `ssh` line does on another machine.
    pub fn gives_access(&self, command: &str) -> bool {
        self.line_gives_access(command, &self.home, 0)
    }

    /// `path` (resolved) opens this machine to whoever writes it: any `authorized_keys`, a `.ssh`
    /// folder, SSH's settings, `sudo`'s, PAM's, or the system's users.
    pub fn opens(&self, path: &Path) -> bool {
        static DOORS: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(
                r"(^|/)(authorized_keys2?|\.ssh)($|/)|^(/private)?/etc/((ssh|pam\.d)($|/)|(sudoers|passwd|shadow|group|gshadow)($|\W))",
            )
            .expect("a fixed pattern")
        });
        DOORS.is_match(&path.to_string_lossy()) || self.in_ssh_dir(path)
    }

    /// Call `tool` would (`gives_access`, `opens`): its `command`, or the file it writes, resolved.
    pub(crate) fn call_gives_access(
        &self,
        tool: &str,
        command: Option<&str>,
        file: Option<&Path>,
    ) -> bool {
        match tool {
            "exec" => command.is_some_and(|c| self.gives_access(c)),
            "fs_write" | "fs_mkdir" => file.is_some_and(|f| self.opens(f)),
            _ => false,
        }
    }

    fn line_gives_access(&self, line: &str, cwd: &Path, deep: usize) -> bool {
        // `command -v useradd` asks whether it is there.
        static ASKS: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"\bcommand\s+-[vV]\s").expect("a fixed pattern"));
        // `sudo -e f` edits `f`.
        static EDITS: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"\bsudo(\s+-\S+)*\s+(-\w*e|--edit)\s").expect("a fixed pattern")
        });
        let whole = joined(line);
        let whole = EDITS.replace_all(&whole, "sudo tee ");
        let whole = with_values(&ASKS.replace_all(&whole, "which "));
        let printed = runs_printed(&whole);
        let text = if printed {
            whole.clone()
        } else {
            without_bodies(&whole)
        };
        let mut cmds = Vec::new();
        self.walk_into(&text, cwd.to_path_buf(), &mut cmds);
        shell_on_the_network(&text, &cmds)
            || cmds
                .iter()
                .any(|(cwd, w)| self.access_by(cwd, w, (printed, &whole), deep))
    }

    /// Simple command `w`, run in `cwd`, does; `printed`: what the line prints, it runs too;
    /// `whole`: the line, with its here-documents; `deep`: how many lines or programs it is inside.
    fn access_by(
        &self,
        cwd: &Path,
        w: &[String],
        (printed, whole): (bool, &str),
        deep: usize,
    ) -> bool {
        if deep > DEEPEST {
            return true;
        }
        let line = |l: &str| self.line_gives_access(l, cwd, deep + 1);
        let by = |w: &[String]| self.access_by(cwd, w, (printed, whole), deep + 1);
        // `/usr/bin/sudo x`, `>f x`: what runs is further on.
        let w = &program(w);
        let peeled = unwrap(w);
        if !peeled.is_empty() && peeled.len() < w.len() {
            return by(peeled);
        }
        if past_redirections(w).is_some_and(by) {
            return true;
        }
        // Behind a wrapper named by its path, which the walk leaves whole.
        if let Some(s) = script(w) {
            return line(s);
        }
        // A quoted text among its words, as a line of its own.
        let quoted = |w: &[String]| (w.iter()).any(|a| spaced(a) && line(a));
        let Some(p) = w.first().map(String::as_str) else {
            return false;
        };
        let runs = match p {
            // Another machine's, unless it is this one, or an option runs something here.
            "ssh" | "autossh" => {
                let here = w[1..].iter().position(|a| local(a));
                here.is_some_and(|i| line(&w[i + 2..].join(" ")))
                    || w.iter()
                        .any(|a| a.split_once("Command=").is_some_and(|(_, c)| line(c)))
            }
            // What a container may open is its own rule's.
            "docker" | "docker-compose" | "podman" => false,
            "find" => {
                // What it finds: by name, under the first folder.
                let name = w.iter().position(|a| a == "-name" || a == "-iname");
                let found = name.and_then(|i| w.get(i + 1)).map_or("", String::as_str);
                w.iter()
                    .position(|a| a.starts_with("-exec") || a.starts_with("-ok"))
                    .is_some_and(|i| {
                        let run: Vec<String> = w[i + 1..]
                            .iter()
                            .take_while(|a| !matches!(a.as_str(), ";" | "+"))
                            .map(|a| a.replace("{}", &format!("{}/{found}", w[1])))
                            .collect();
                        by(&run)
                    })
            }
            "echo" | "printf" => printed && (quoted(w) || line(&w[1..].join(" "))),
            _ if interprets(p) => {
                code_gives_access(&w.join(" "))
                    || (w.iter().any(|a| a.starts_with("<<")) && code_gives_access(whole))
            }
            _ if RUNNERS.contains(&p) || RUNS_ARGS.contains(&p) => {
                quoted(w)
                    || (1..w.len())
                        // Its own options are a few words.
                        .take(16)
                        // `watch getent passwd` only looks.
                        .take_while(|i| {
                            let a = super::base(&w[*i]);
                            !READERS.contains(&a) && !LOOKERS.contains(&a)
                        })
                        .filter(|i| !w[*i].contains('/') || w[*i].contains("bin/"))
                        .any(|i| self.does(cwd, &program(&w[i..])))
            }
            // A quoted text where a program goes (code read as a line: `system("useradd x")`).
            _ => spaced(p) && line(p),
        };
        runs || self.does(cwd, w)
    }

    /// `w` itself (its program by its bare name), nothing it would run in turn.
    fn does(&self, cwd: &Path, w: &[String]) -> bool {
        static ROWS: LazyLock<Vec<Regex>> = LazyLock::new(|| {
            (ACCESS.iter())
                .map(|p| Regex::new(&p.replace("{T}", TERMINALS)).expect("a fixed pattern"))
                .collect()
        });
        let (to, words) = redirected(w);
        if to.iter().any(|f| self.opens(&self.resolve(cwd, f))) {
            return true;
        }
        let Some((p, args)) = words.split_first() else {
            return false;
        };
        // `passwd = …`: a line of code, not the command (`vncserver :1` is one).
        let code = |a: &str| a.starts_with('=') || a == ":" || a.starts_with(":=");
        if !args.first().is_some_and(|a| code(a)) {
            let line = words.join(" ");
            if ROWS.iter().any(|r| r.is_match(&line)) {
                return true;
            }
        }
        // Another SSH server, but `sshd -t`, `-T` and `-G`, which look at its settings.
        let server = *p == "sshd"
            && !args
                .iter()
                .any(|a| ["-t", "-T", "-G", "-V"].iter().any(|o| a.starts_with(o)));
        server
            || ssh::opens_back(w)
            || (*p == "ssh-copy-id" && args.iter().any(|a| local(a)))
            || self.writes_a_door(cwd, p, args)
    }

    /// `p args` changes a file that `opens` this machine. Of a program not known, naming one with
    /// its folder is changing it, but for the users' lists, which everything reads.
    fn writes_a_door(&self, cwd: &Path, p: &str, args: &[&str]) -> bool {
        let flag = |c: char, long: &str| {
            args.iter().any(|a| {
                a.starts_with(long) || (a.starts_with('-') && !a.starts_with("--") && a.contains(c))
            })
        };
        let opens = |a: &&str| file(a).is_some_and(|f| self.opens(&self.resolve(cwd, f)));
        let any = || args.iter().any(opens);
        match p {
            _ if READERS.contains(&p) || LOOKERS.contains(&p) => false,
            "cp" | "install" if flag('t', "--target") => any(),
            "cp" | "install" | "rsync" | "scp" => args.split_last().is_some_and(|(to, from)| {
                // Into a folder, each keeps its name: `cp x/.ssh /root`, `cp sudoers /etc`.
                opens(to)
                    || file(to).is_some_and(|to| {
                        let to = self.resolve(cwd, to);
                        (from.iter().filter(|a| !a.starts_with('-')))
                            .any(|a| self.opens(&to.join(super::base(a.trim_end_matches('/')))))
                    })
            }),
            "sed" | "perl" | "awk" | "gawk" => flag('i', "--in-place") && any(),
            "sort" => flag('o', "--output") && any(),
            "find" => {
                args.iter()
                    .any(|a| *a == "-delete" || a.starts_with("-fprint"))
                    && any()
            }
            "git" => {
                args.iter()
                    .any(|a| matches!(*a, "clone" | "init" | "worktree"))
                    && any()
            }
            "ssh-keygen" => !(flag('l', "-l") || flag('y', "-y") || flag('F', "-F")) && any(),
            _ if WRITERS.contains(&p) => any(),
            // What it runs is read apart (`access_by`).
            _ if !interprets(p) && (RUNNERS.contains(&p) || RUNS_ARGS.contains(&p)) => false,
            _ => args.iter().any(|a| {
                file(a).is_some_and(|f| {
                    let f = self.resolve(cwd, f);
                    self.opens(&f)
                        && (a.contains('/') || self.opens(cwd))
                        && !matches!(f.to_str(), Some("/etc/passwd" | "/etc/group"))
                })
            }),
        }
    }
}

#[cfg(test)]
mod tests;
