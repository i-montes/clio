# Commands Never See a Credential Store, SSH Stage: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A jailed command never sees `~/.ssh` or a socket that can hand out, delete or add a key; `ssh`, `scp`, `sftp`, `rsync` and git over ssh keep working with no question, to the hosts the person already accepted and to no other; no other store opens by a line's shape.

**Architecture:** One broker per user, `clio ssh serve`, runs as the child of a separate system `ssh-agent` (`ssh-agent -a <sock> clio ssh serve <dir>`): the agent holds only keys added with `-h` limits, the broker serves a filter socket in front of it (types 11, 13, and 27 only for `session-bind@openssh.com`). The tool host, outside any jail, starts the broker at the first line that is nothing but an ssh client or git, keeps the agent's keys in step with the person's `known_hosts`, and gives that line's jail the filter socket plus a stand-in `~/.ssh` (a `known_hosts` copy, a `config` Clio writes, the public halves) bound read-only at the passwd home. Then every credential row stops opening by shape, and `~/.ssh` stops opening at all.

**Tech Stack:** Rust (`clio-node`, `clio-toolhost`, `clio-brain`), std only (Unix sockets, threads), the system's OpenSSH 8.9 or later (`ssh`, `ssh-add`, `ssh-agent`, `ssh-keygen`), bubblewrap.

**Spec:** `docs/specs/2026-11-30-credential-broker-ssh-design.md` (binding). Evidence, read-only and git-ignored: `.superpowers/sdd/2026-11-29-owner-decisions/ssh-broker-experiments.md` (the proven commands, message numbers, pitfalls) and `builder-check-ssh.md`. Read the spec whole before any task; read rules S-72, S-75, S-76 in `docs/security.md` and `docs/threat-model.md` "The home's walls" before Tasks 8 and 9.

**Starting point:** `main` with `fix/agent-socket-masked` merged (the person's own ssh-agent socket is hidden in every session's commands, `walls::AGENT_ENV`). Tests here may rely on it; nothing here redoes it.

## Global Constraints

- Security is improved to serve autonomy, never traded for it: **no new question in ordinary work**. The only new box is a key's passphrase, once per start of the agent (spec, decision 5).
- Every security rule has a test (a `// S-xx` line right above a `#[test]` in a `*/tests/*.rs` file, as `scripts/rule-coverage.sh` reads it), and every new attack case is a case of the battery (`testing/attacks/cases/` and the battery list of `docs/security.md`, same length).
- No flaky tests: no sleep as synchronisation, no wall-clock bound a busy runner breaks. Wait for an event (a `READY` line, sshd's `Server listening` line, a socket that accepts).
- A problem is investigated to its real cause; no retry loop hides one.
- Tests never touch the real `~/.ssh`, the person's ssh-agent, `~/.config/clio`, `~/.local/share/clio`, the running vault or any real credential: temporary HOME, throwaway keys, throwaway `sshd` on loopback (run under its own `bwrap` with the passwd home replaced, Task 4), no `sudo`. Every `ssh -G` Clio runs passes `-F <home>/.ssh/config` (or `-F /dev/null`): `ssh` reads the passwd home, not `$HOME`.
- Public repo: no working exploit line in commit messages, docs or case titles.
- No `unsafe`. No new dependency (the workspace has no async runtime and no TLS; this stage needs neither). Every program is started through `clio_core::child::command` (clippy refuses `std::process::Command::new` outside tests), and OpenSSH's programs are found only with `clio_node::find_in_trusted` (Task 1), never on the `PATH`.
- Linux only for the host jail. On macOS the code builds and the tests that need a jail, `sshd` or `ssh-agent` print `SKIPPED (…)`; under `CLIO_REQUIRE_JAIL=1` a missing tool fails instead. CI's Ubuntu runner (26.04) refuses a bwrap inside a bwrap: no test nests jails (sshd's bwrap and Clio's jail are siblings).
- Plain, short English in comments, docs and fixed words, in the repository's voice. Fixed words below are exact; change none.
- Commits end with these two lines, exactly:
  `Co-Authored-By: Claude Opus <noreply@anthropic.com>`
  `Claude-Session: https://claude.ai/code/session_01JYqQ6BmxfUy4DCNmQKthzm`
- The suite: `CLIO_REQUIRE_PI=1 cargo test --workspace --all-features --no-fail-fast`, plus `just check` and `python3 scripts/check-prompts.py`. Each task runs the scoped commands it names, then `just check`.
- Values from the spec and the experiments, used as written: OpenSSH **8.9** at least; filter passes **11**, **13**, and **27** only when its first string is **`session-bind@openssh.com`**; every other request is answered **`SSH_AGENT_FAILURE` (5)**, framed `[0,0,0,1,5]`; a message longer than **256 KiB** (262144 bytes) closes the client; **one upstream connection per client connection**; the client is closed when the agent is gone; socket paths are absolute and shorter than **100** bytes (the house check, under the 108-byte `sun_path`); a non-22 port is **`[host]:port`** in `known_hosts` and in `-h`; all of a key's hosts go in **one** `ssh-add` call (repeated `-h`); `ssh-add` exiting non-zero is a failure for that key; askpass runs with **`SSH_ASKPASS_REQUIRE=force`** and exits non-zero on a cancel; usual forges **`github.com`, `gitlab.com`, `bitbucket.org`, `codeberg.org`**; this machine is **`localhost`, `127.0.0.1` (any `127.*`), `::1`, `0.0.0.0`**, its hostname and **`/etc/ssh/ssh_host_*_key.pub`**.
- Battery cases take the next free numbers when the task that adds them lands (another plan numbers cases too); the host prompt takes the next free `clio-host@N` the same way.

## Review Focus

- **A host name the model chose reaching `ssh -G` or `ssh-keygen`** as an option (`-oProxyCommand=…`), with shell or `%` characters, or very long: it is dropped before any program sees it. Pinned in Task 3 (`a_candidate_that_is_not_a_plain_host_name_is_never_used`) and Task 5 (`destinations_drop_what_is_not_a_host_name`).
- **Two Clio processes starting the agent at once, or a killed broker's socket left behind:** exactly one broker answers, a stale socket is replaced, a second start finds the first. Pinned in Task 4 (`two_starts_at_once_leave_one_broker`, `a_stale_filter_socket_is_replaced`).
- **The person removes a host from `known_hosts` while sessions run:** the next line to it is refused, for a key without a passphrase (rebound) and for one with (taken out of the agent, asked again when next needed). Pinned in Task 5 (`a_host_removed_from_known_hosts_stops_at_the_next_refresh`).
- **A passphrase box declined, answered wrong, or answered after the agent restarted:** `ssh-add` never hangs, the key stays locked, the box comes at most once per start. Pinned in Task 4 (`a_wrong_passphrase_is_one_try_and_ssh_add_ends`), Task 5 (`an_unlock_after_the_agent_restarted_loads_nothing`) and Task 6 (`an_unlock_is_asked_once_per_start`).
- **An unusual `~/.ssh`:** none at all, a key with no `.pub` beside it, `Include`, `Match`, wildcard `Host` blocks, hashed `known_hosts`: nothing fails or asks; a skipped key is named by `clio doctor`. Pinned in Task 3 (`a_key_without_its_public_half_is_skipped`, `wildcards_and_match_give_concrete_blocks_only`, `hashed_entries_are_found_by_name`), Task 5 (`no_ssh_folder_means_no_hosts_and_no_error`) and Task 7 (`doctor_names_a_key_without_its_public_half`).

## Decisions taken here (the spec left them to the builder)

- **Where things live.** The pure logic is a new module `clio_toolhost::ssh` (`filter.rs`, `hosts.rs`, `agent.rs`, `mod.rs`): the tool host decides each jail and already owns the walls, and `clio-brain` depends on it. `clio-brain` only adds `clio ssh`, the askpass hook, the doctor lines and the wiring.
- **The broker is the agent's parent:** `ssh-agent -a <dir>/agent-<start_ms>.sock <serve…>`. ssh-agent runs the command in its own place and exits within 10 s of it (its parent check), so killing the one broker pid stops both; a fresh agent socket name per start keeps an old agent's exit from unlinking a new one's socket.
- **Fixed places** (`<runtime>` is `Dirs.runtime`, `$XDG_RUNTIME_DIR/clio`, already one of Clio's masked folders): `<runtime>/ssh/` (0700) holds `filter.sock`, `agent-<start_ms>.sock`, `broker.json`, `keys.json`, `lock` and `jail/` (`config`, `known_hosts`, `<key>.pub`). The destinations lines named are kept in `<data>/host/ssh-named` (at most 256, newest kept). The filter socket reaches a jail as a window into the masked runtime folder (same path); the raw agent socket never does.
- **Who starts it, and when the list is rebuilt:** the tool host, at a line that is nothing but an ssh client or git, right before it runs (`ssh::refresh`). The rebuild happens only when a file it read changed (a stamp of sizes and times), under `<runtime>/ssh/lock`. No timer, no start at chat start: a session that never uses ssh starts nothing.
- **A passphrase key is asked only when a line needed the agent and failed while that key was locked**, as a class `secret` item (`ssh_unlock`) answered in the chat's box; once per key per start of the agent. One try per box: a wrong passphrase leaves it locked (`clio ssh reload` asks again at a terminal).
- **A host removed from `known_hosts`** takes a passphrase key out of the agent at once (a host the person removed must stop being reachable now); it is asked again when next needed.
- **`ssh -i ~/.ssh/<key> host` keeps working** (the owner's habit, spec decision 11): the stand-in holds `<key>.pub`, which picks that key from the agent. Every other command that names `~/.ssh` is refused.
- **The jail's config** carries only `HostName`, `User`, `Port`, `HostKeyAlias`, `ProxyJump` (every jump a permitted name, else the block is left out), the algorithm keywords **only where the person's config changes them** (written defaults would turn off ssh's known-hosts ordering of host key types), `IdentityFile ~/.ssh/<name>.pub` + `IdentitiesOnly yes` **only where the person's config names a key**, and one `Host *` line `UpdateHostKeys no` (the copy is read-only). A key with no `.pub` beside it is not used.
- **A missing git config is created empty** (`~/.gitconfig`, `~/.config/git/config`, 0644, never through a link) before a command starts, so it is masked read-only like an existing one: a bind needs a mount point, and an empty git config is the same as none. Missing agent homes are left to the threat model.
- **CLI surface:** `clio ssh reload` (the person's: drops every key, loads them again, asks each passphrase at the terminal) and `clio ssh serve <dir>` (internal, the broker). `clio vault stop` also stops the broker. `clio doctor` says whether the agent runs, each key's state, keys skipped for a missing `.pub`, and an OpenSSH older than 8.9.

### Fixed words (exact; used by the tasks named)

| Constant | Words | Task |
|---|---|---|
| `ssh::NOT_ACCEPTED` | `[clio] Clio's ssh agent signs only for hosts the person accepted themselves (the host's key in their own known_hosts). If this host is new to them, they accept it by connecting to it once outside Clio: no command can add it. Do not try it another way.` | 6 |
| `ssh::LOCKED_ASKED` | `[clio] A key of the person's has a passphrase and is not unlocked yet: they are asked for it when this turn ends. Go on with the rest and run this line again after their answer.` | 6 |
| `ssh::LOCKED_RELOAD` | `[clio] A key of the person's has a passphrase and is not unlocked: they unlock it with clio ssh reload. Say so once and go on.` | 6 |
| `ssh::WAITS_RESTART` | `[clio] This host was accepted after the person unlocked their key: that key reaches it from the agent's next start (clio ssh reload, which asks the passphrase again). Say so once and go on.` | 6 |
| `ssh::NO_AGENT` | `[clio] Clio's ssh agent could not start here, so this line had no key (clio doctor says why). Say so once and go on.` | 6 |
| `ssh::UNLOCK_WHY` | `Clio's ssh agent uses this key only for the hosts in your known_hosts. Type its passphrase to unlock it until the agent stops; it is not stored.` | 6 |
| `ssh::SSH_DIR_REFUSED` | `~/.ssh and the key files Clio's ssh agent uses are the person's alone: no command sees them, even with their yes. Run ssh, scp, sftp, rsync or git as a line of its own (it reaches their keys through Clio's agent); a change there is theirs to make.` | 8 |
| `ssh::FORWARD_REFUSED` | `Clio's ssh agent and this machine's sockets are never forwarded to another host: no -A or ForwardAgent, and no -R or RemoteForward to a local socket path. A line without them reaches the person's keys through Clio's agent; a TCP port forward (-L, -D, or -R to a host and port) is fine.` | final review |
| `ask::SSH_DIR` (reason) | `~/.ssh is the person's alone: a file there is read or changed only with their own yes` | 8 |
| `grant::SSH_KEPT` | `it needs you by nature: ~/.ssh is yours alone, never a window's or the judge's` | 8 |
| `walls::HINT` (rewritten) | `[clio] Commands do not see the person's credential stores (keys, tokens, logins) or other agents' settings. ssh, scp, sftp, rsync and git over ssh reach the person's keys through Clio's agent, only on a line that is nothing but that program (cd <folder> && before it is fine), with no script, pipe, comment, ;, $(…), variable or option that runs another program. Another client's login (gh, docker, cloud, npm, git over https) opens only for a command that names its store and that the person approves (under bypass, Clio's judge in their place).` | 8 |

Notes to the model after the unlock box (Task 7): `the person unlocked ssh key {name}`; `the passphrase for ssh key {name} did not unlock it: it stays locked until clio ssh reload`; `the person declined ssh key {name}: it stays locked until the agent's next start`; a box asked by a start of the agent that has ended since (stopped, or started again) loads nothing: `the box for ssh key {name} was asked by a start of Clio's ssh agent that has ended, so the passphrase was not used`.

---

### Task 1: The launcher gives a job its variables and read-only binds

**Files:**
- Modify: `crates/clio-node/src/host.rs` (`HostJob`, `build`: the bwrap branch after the late masks, the systemd branch after the shows; `env` beside the launcher's own)
- Modify: `crates/clio-node/src/jail.rs:116` (`find_in_trusted` becomes `pub`), `crates/clio-node/src/lib.rs` (`pub use jail::find_in_trusted;`)
- Modify every `HostJob {` literal (11: `grep -rn 'HostJob {' crates`): `env: vec![], binds: vec![]`
- Test: `crates/clio-node/tests/host.rs`

**Interfaces:**
- Produces:
```rust
// HostJob, two new fields
/// Variables besides the launcher's own (`SSH_AUTH_SOCK` for a line Clio's ssh agent serves).
/// Never a secret. A key not `[A-Z_][A-Z0-9_]*`, or a value with a new line or NUL: `Err`.
pub env: Vec<(String, String)>,
/// `(source, destination)`: `source` shown read-only at `destination`, after every mask and
/// shown path (Clio's stand-in for `~/.ssh`). Absolute; skipped when either does not exist: a
/// mount point is never created on the host.
pub binds: Vec<(PathBuf, PathBuf)>,
pub fn find_in_trusted(name: &str) -> Option<PathBuf>; // clio_node::find_in_trusted
```

- [ ] **Step 1: Write the failing tests** in `crates/clio-node/tests/host.rs` (bwrap ones run for real, as the file's others; `SKIPPED` where bwrap is missing):
  - `a_bind_shows_its_source_read_only_at_its_destination`: `src/f` = `STAND-IN`, `dst/f` = `REAL`; command `cat dst/f; touch dst/g`; output has `STAND-IN`, not `REAL`; `dst/g` does not exist afterwards; `dst/f` still reads `REAL`.
  - `a_bind_over_a_masked_folder_wins`: `dst` also in `masks`; the output still has `STAND-IN`.
  - `a_bind_to_a_missing_destination_creates_nothing`: `dst` missing; the job runs; `dst` still does not exist on the host.
  - `a_job_gets_its_variables`: `env = [("FOO","bar")]`, command `echo "$FOO"` prints `bar`; `env = [("a b","x")]` makes `run` return `Err`.
  - `a_socket_shown_inside_a_mask_connects`: a `UnixListener` at `m/s.sock`, `m` masked, `m/s.sock` in `shows`; the job runs `python3 -c` connecting to it and prints `CONNECTED`; the test's accept sees one connection (`SKIPPED` without `python3`).
  - `systemd_args_carry_binds_and_variables` (argv only, where `HostJail::with(Launcher::Systemd)` succeeds): `args(&job)` holds `BindReadOnlyPaths=<src>:<dst>` and `-E FOO=bar`; a bind with `:` in a path is `Err`.
- [ ] **Step 2:** `cargo test -p clio-node --test host`. Expected: FAIL (no field `env`).
- [ ] **Step 3: Implement.** bwrap: `--setenv k v` beside the six; `--ro-bind src dst` last, after `for m in late`. Systemd: `-E k=v`; `-p BindReadOnlyPaths=src:dst` after the shows, both paths through the existing whitespace/`:`/quote check. Both: a pair whose canonical source or destination does not exist is dropped.
- [ ] **Step 4:** `cargo test -p clio-node && cargo test -p clio-toolhost -p clio-brain --no-run`. Expected: PASS, and every crate builds.
- [ ] **Step 5: Commit** `feat(host): a job's own variables and read-only binds, applied after every mask`

### Task 2: The filter

**Files:**
- Create: `crates/clio-toolhost/src/ssh/mod.rs` (`pub mod filter;` for now), `crates/clio-toolhost/src/ssh/filter.rs`
- Modify: `crates/clio-toolhost/src/lib.rs` (`pub mod ssh;`)
- Test: unit tests in `filter.rs`

**Interfaces:**
- Produces:
```rust
pub const MAX_MESSAGE: usize = 256 * 1024;
pub const FAILURE: [u8; 5] = [0, 0, 0, 1, 5];
/// The request (type byte first, no length) may reach the agent.
pub fn allowed(msg: &[u8]) -> bool;
/// Serves one client: its own new connection to `upstream`, one request then one answer at a
/// time; a refused request gets `FAILURE`; returns when either side closes or a frame is longer
/// than `MAX_MESSAGE` (the client is then closed). `Err` when `upstream` does not accept.
pub fn relay(client: UnixStream, upstream: &Path) -> std::io::Result<()>;
/// Accepts on `listener`, a thread per client; returns when `gone()` is true after a client
/// could not reach `upstream`.
pub fn serve(listener: UnixListener, upstream: PathBuf, gone: impl Fn() -> bool) -> std::io::Result<()>;
```

- [ ] **Step 1: Write the failing tests** (a fake agent: a `UnixListener` in a thread that records each request's type and answers `[0,0,0,1,6]`):
  - `only_list_sign_and_session_bind_pass`: `allowed` is true for `[11]`, `[13, …]`, `[27] + string("session-bind@openssh.com") + …`; false for 1–10, 17–26, `[27] + string("query")`, `[27]` with a short or overlong string, `[]`, `[200]`.
  - `a_refused_request_gets_failure_and_never_reaches_the_agent`: send 19, 17, 22, 27/`query`: each answer is `FAILURE`; the fake recorded none of them.
  - `list_and_sign_are_relayed_with_the_agents_answer`: send 11 then 13: answers are the fake's; recorded `[11, 13]`.
  - `a_message_past_the_limit_closes_the_client`: a header announcing `MAX_MESSAGE + 1`: the next read on the client is EOF; nothing reached the fake.
  - `each_client_gets_its_own_upstream_connection`: two clients through `serve`: the fake accepted two connections.
  - `a_gone_agent_closes_the_client`: `upstream` path with no listener: `relay` returns `Err` and the client reads EOF (no hang: the test reads with no timeout and must finish).
- [ ] **Step 2:** `cargo test -p clio-toolhost --lib ssh::filter`. Expected: FAIL (no module).
- [ ] **Step 3: Implement** with std only (`read_exact` of the 4-byte big-endian length, then the body).
- [ ] **Step 4:** same command. Expected: PASS.
- [ ] **Step 5: Commit** `feat(ssh): a filter in front of Clio's agent: list, sign and session-bind only`

### Task 3: The hosts that are the person's, and the jail's files

**Files:**
- Create: `crates/clio-toolhost/src/ssh/hosts.rs`
- Modify: `crates/clio-toolhost/src/ssh/mod.rs` (`pub mod hosts;`), `crates/clio-toolhost/src/walls.rs` (`is_self` becomes `pub(crate)`)
- Test: unit tests in `hosts.rs` (they run `ssh -G` and `ssh-keygen` from `find_in_trusted` on files in a temp dir; `SKIPPED` without them, a failure under `CLIO_REQUIRE_JAIL`)

**Interfaces:**
- Consumes: `clio_node::find_in_trusted` (Task 1), `walls::is_self`.
- Produces:
```rust
pub const FORGES: [&str; 4] = ["github.com", "gitlab.com", "bitbucket.org", "codeberg.org"];
/// The only keywords the jail's config may hold.
pub const KEYWORDS: [&str; 13] = ["host", "hostname", "user", "port", "hostkeyalias", "proxyjump",
    "hostkeyalgorithms", "pubkeyacceptedalgorithms", "kexalgorithms", "ciphers", "macs",
    "identityfile", "identitiesonly"]; // plus the one `updatehostkeys no` under `Host *`
/// A plain host name (`[A-Za-z0-9][A-Za-z0-9._-]*`) or `[name]:port`, at most 255 bytes.
pub fn valid_candidate(s: &str) -> bool;
#[derive(Debug, Clone, PartialEq)]
pub struct Key { pub private: PathBuf, pub public: PathBuf, pub hosts: Vec<String> }
#[derive(Debug, Clone, Default, PartialEq)]
pub struct List {
    pub hosts: Vec<String>,     // the `known_hosts` lookups permitted (`name` or `[name]:port`), sorted
    pub known_hosts: String,    // their lines only: the jail's copy and `ssh-add -H`'s file
    pub config: String,         // the jail's `config`
    pub keys: Vec<Key>,         // each identity with the lookups it may sign for
    pub skipped: Vec<PathBuf>,  // identities with no `.pub` beside them
    pub read: Vec<PathBuf>,     // every file read (for the stamp)
}
/// Candidates (config `Host`/`HostName` names, `Include`d files that are a path or `<dir>/*`,
/// `FORGES`, `named`), kept only where the person's `known_hosts`/`known_hosts2` answer
/// (`ssh-keygen -F`), this machine left out by name and by `own_keys/ssh_host_*_key.pub`.
pub fn build(home: &Path, named: &[String], own_keys: &Path) -> List;
/// `<passwd home>/.ssh`, from `ssh -G -F /dev/null -- localhost`'s `userknownhostsfile`.
pub fn passwd_ssh_dir() -> Option<PathBuf>;
```
Decisions: per candidate name, `ssh -G -F <home>/.ssh/config -- <name>` (or `-F /dev/null` with no config) gives hostname, port, user, hostkeyalias, proxyjump, identityfiles; the lookup is `hostkeyalias`, else `hostname` for port 22, else `[hostname]:port`. A `[name]:port` candidate is a lookup with no config block. Identity files: `~/` expands against `home`; a file with no `<file>.pub` goes to `skipped`. Keyword and identity lines are written only where `-F <config>` and `-F /dev/null` differ for that name. Lines starting with `#`, `@cert-authority`, and every line carrying a key that any `@revoked` line names, are left out.

- [ ] **Step 1: Write the failing tests:**
  - `plain_and_port_entries_become_lookups`: `known_hosts` has `a.example <k1>` and `[b.example]:2222 <k2>`; config `Host b` → `HostName b.example`, `Port 2222`; `hosts == ["[b.example]:2222", "a.example"]` sorted, and `known_hosts` holds exactly those two lines.
  - `hashed_entries_are_found_by_name`: the same file through `ssh-keygen -H -f`; `build` gives the same `hosts`; the copy's lines are the hashed ones.
  - `this_machine_is_never_permitted`: `localhost`, `127.0.0.1`, `[127.0.0.1]:2201`, `::1` and the hostname in `named` and in `known_hosts`: none in `hosts`; a name whose key equals `own_keys/ssh_host_ed25519_key.pub`: not in `hosts`.
  - `revoked_and_ca_lines_are_left_out`: `@revoked * <k1>` drops `a.example <k1>`; an `@cert-authority` line never appears in the copy.
  - `the_config_holds_only_the_allowed_keywords`: a person's config with `ProxyCommand`, `LocalCommand`, `Match exec`, `ControlPath`, `IdentityAgent`, `LocalForward`, `PermitLocalCommand`: every non-comment line of `config` starts with a `KEYWORDS` member (or is `Host *` / `UpdateHostKeys no`); none of the seven appears.
  - `proxyjump_only_to_a_permitted_host`: `Host c` with `ProxyJump a` (permitted) keeps `ProxyJump a`; `Host d` with `ProxyJump z` (not permitted) has no block.
  - `identity_only_where_the_person_names_one`: `Host w` with `IdentityFile ~/.ssh/work`: its block has `IdentityFile ~/.ssh/work.pub` and `IdentitiesOnly yes`; `Host a` (no `IdentityFile`) has neither; `keys` lists `work` with `w`'s lookup.
  - `algorithms_only_where_the_person_changes_them`: `HostKeyAlgorithms +ssh-rsa` for `old` appears in `old`'s block; no other block has any algorithm keyword.
  - `wildcards_and_match_give_concrete_blocks_only`: `Host *.example` and `Match host x`: no `Host` line in `config` holds `*`, `?` or `!`.
  - `a_key_without_its_public_half_is_skipped`: `id_ed25519` with no `.pub`: not in `keys`, in `skipped`.
  - `a_candidate_that_is_not_a_plain_host_name_is_never_used`: `valid_candidate` is false for `-oProxyCommand=x`, `a;b`, `$(x)`, `%h`, `a b`, `` `x` ``, a 300-byte name, `[a]:99999`; true for `github.com`, `my-host_1`, `[h.example]:2222`; `build` with those in `named` runs (no panic) and permits none of the invalid ones.
  - `passwd_ssh_dir_ends_in_dot_ssh`: `Some(p)` with `p.ends_with(".ssh")` and absolute.
- [ ] **Step 2:** `cargo test -p clio-toolhost --lib ssh::hosts`. Expected: FAIL.
- [ ] **Step 3: Implement.** Every program through `clio_core::child::command(find_in_trusted(…))`, with `--` before a name, and only after `valid_candidate`.
- [ ] **Step 4:** same command. Expected: PASS.
- [ ] **Step 5: Commit** `feat(ssh): the person's hosts from their own known_hosts, and the jail's config`

### Task 4: The agent and the broker

**Files:**
- Create: `crates/clio-toolhost/src/ssh/agent.rs`, `crates/clio-toolhost/tests/support/sshd.rs` (the lab, not a test target), `crates/clio-toolhost/tests/ssh_agent.rs`
- Modify: `crates/clio-toolhost/src/ssh/mod.rs` (`pub mod agent;`), `crates/clio-toolhost/src/main.rs` (first: `if let Some(c) = clio_toolhost::ssh::agent::askpass_main() { std::process::exit(c) }`; then `ssh serve <dir>` runs `agent::serve`), `.github/workflows/ci.yml:32` (`apt-get install -y -qq bubblewrap openssh-client openssh-server`, then `install -d -m 700 "$HOME/.ssh"`: the runner's home is throwaway, and the jail binds Clio's stand-in only over an existing `~/.ssh`)

**Interfaces:**
- Consumes: `filter::serve` (Task 2), `clio_node::find_in_trusted` (Task 1), `crate::locks::try_lock`.
- Produces:
```rust
pub const ASKPASS_ENV: &str = "CLIO_SSH_ASKPASS";
pub const MIN_OPENSSH: (u32, u32) = (8, 9);
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Broker { pub pid: u32, pub start_ms: i64, pub agent: PathBuf }
pub fn filter_socket(dir: &Path) -> PathBuf;          // <dir>/filter.sock
/// `broker.json` read, and the filter socket accepts.
pub fn running(dir: &Path) -> Option<Broker>;
/// Under `<dir>/lock`: the running one, or (stale `filter.sock`/`broker.json` removed) a new
/// `ssh-agent -a <dir>/agent-<start_ms>.sock <serve…>` waited for until it says `READY` (30 s).
pub fn start(dir: &Path, serve: &[OsString]) -> Result<Broker, String>;
/// The broker's body: upstream = `$SSH_AUTH_SOCK`, agent = `$SSH_AGENT_PID` (ssh-agent sets
/// both); binds `filter.sock` (0600), writes `broker.json`, prints `READY`, serves; exits when
/// the agent is gone, or (checked every 30 s) when `broker.json` is gone or names another pid.
pub fn serve(dir: &Path) -> Result<(), String>;
pub fn stop(dir: &Path) -> bool;                       // SIGTERM to the broker, files removed
/// `ssh-add -H <known_hosts> -h <host>… <key>` on the raw agent; `pass`: through the askpass
/// relay (`program` run as `SSH_ASKPASS`, `SSH_ASKPASS_REQUIRE=force`, `ASKPASS_ENV` = a socket
/// in a private temp folder that answers once). Non-zero exit: `Err`.
pub fn add(b: &Broker, key: &Path, hosts: &[String], known_hosts: &Path,
           pass: Option<(&Path, &clio_vault::SecretValue)>) -> Result<(), String>;
pub fn remove(b: &Broker, public: &Path) -> Result<(), String>;   // ssh-add -d
pub fn remove_all(b: &Broker) -> Result<(), String>;              // ssh-add -D
pub fn has_passphrase(key: &Path) -> bool;            // `ssh-keygen -y -P '' -f key` fails
pub fn openssh_version() -> Option<(u32, u32)>;       // from `ssh -V`
/// The askpass side: `Some(exit code)` when `ASKPASS_ENV` is set (prints what the relay gives,
/// 0; nothing given or no relay: 1). Both `clio` and `clio-toolhost` call it first in `main`.
pub fn askpass_main() -> Option<i32>;
```
The lab (`tests/support/sshd.rs`, included with `#[path = "support/sshd.rs"] mod sshd;`):
```rust
pub struct Lab { pub root: PathBuf, pub home: PathBuf, pub a: u16, pub b: u16, pub dir: PathBuf /* root/ssh */, pub pass: SecretValue /* userpp's */ }
/// Two `sshd -D -e` on 127.0.0.1 (each under `bwrap --bind / / --bind <root>/remote <passwd home>`),
/// ready once their stderr says `Server listening`; the person's temp home with `id_ed25519`,
/// `work` and `userpp` (a passphrase; all with `.pub`), a bare `<root>/srv/repo.git`, a config (`Host permitted` → 127.0.0.1:a, `HostKeyAlias
/// permitted.example`; `Host other` → 127.0.0.1:b, `HostKeyAlias other.example`) and a
/// `known_hosts` with `permitted.example` only. Under `CARGO_TARGET_TMPDIR`, path asserted < 60
/// bytes. `None` after a `SKIPPED` line (not Linux; no `sshd`, `ssh-agent` or `bwrap`); a
/// failure instead under `CLIO_REQUIRE_JAIL`. Drop kills both servers and `agent::stop(dir)`.
pub fn lab() -> Option<Lab>;
impl Lab { pub fn authorize(&self, server: char, pubs: &[&Path]); pub fn ssh(&self) -> std::process::Command; /* ssh -F <home>/.ssh/config -o UserKnownHostsFile=<home>/.ssh/known_hosts -o BatchMode=yes */ }
```
A port comes from binding `127.0.0.1:0` and closing it; if sshd's stderr says it could not bind, a new port is taken (an event, not a timer).

- [ ] **Step 1: Write the lab's own test and the failing tests** in `tests/ssh_agent.rs` (each `// S-75` above its `#[test]`):
  - `the_lab_logs_in_with_a_throwaway_key` (plain ssh with `-i`, no agent): prints `LAB-OK`. **If sshd under bwrap does not start here, stop and report to the controller**: the forwarding case (Task 6) depends on it; do not run sshd unwrapped (OpenSSH 10 would make sockets in the real `~/.ssh/agent`).
  - `a_key_added_for_one_host_logs_in_there_and_nowhere_else`: `start` with `[CARGO_BIN_EXE_clio-toolhost, "ssh", "serve", dir]`; `add(key, ["permitted.example"], kh, None)`; with `SSH_AUTH_SOCK=filter_socket(dir)`: `ssh permitted` → `AUTH-OK`; `ssh other` and `ssh -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o HostKeyAlias=permitted.example other` → `Permission denied (publickey)`.
  - `delete_lock_and_add_through_the_filter_fail`: through the filter `ssh-add -D`, `ssh-add -d <pub>`, `ssh-add -x` (askpass answering), `ssh-add <attacker key>` each exit non-zero; on the raw agent `ssh-add -l` still lists exactly the one key.
  - `a_constrained_key_refuses_to_sign_anything_else`: through the filter `ssh-keygen -Y sign -n git -f <pub> msg` fails.
  - `a_passphrase_key_is_added_once_through_askpass`: `has_passphrase` is true; `add(…, Some((CARGO_BIN_EXE_clio-toolhost, pass)))` loads it; `ssh permitted` works.
  - `a_wrong_passphrase_is_one_try_and_ssh_add_ends`: a wrong passphrase: `add` returns `Err` (it returns at all: no hang), nothing loaded.
  - `ssh_add_failing_is_an_error`: `add` for `nothere.example` (not in the file): `Err`, nothing loaded.
  - `two_starts_at_once_leave_one_broker`: two threads call `start`: both `Ok`, same `pid`.
  - `a_stale_filter_socket_is_replaced`: a bound-then-dropped listener left at `filter.sock` and a `broker.json` naming a dead pid: `start` succeeds and `running` is `Some`.
  - `stop_ends_the_broker_and_the_filter`: `stop` → `running` is `None`; connecting to `filter.sock` fails.
  - `a_socket_path_too_long_is_refused`: a `dir` making `filter.sock` ≥ 100 bytes: `start` is `Err` naming the path.
- [ ] **Step 2:** `CLIO_REQUIRE_JAIL=1 cargo test -p clio-toolhost --test ssh_agent`. Expected: FAIL.
- [ ] **Step 3: Implement.** The relay socket lives in a fresh 0700 temp folder and accepts one connection; a second askpass call (OpenSSH's retry after a wrong passphrase) finds it closed and exits 1. `stop` uses `rustix::process::kill_process`.
- [ ] **Step 4:** same command, then `cargo test -p clio-toolhost`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(ssh): Clio's own ssh-agent with a broker in front, one per user`

### Task 5: Keeping the agent in step with the person's hosts

**Files:**
- Modify: `crates/clio-toolhost/src/ssh/mod.rs`
- Test: `crates/clio-toolhost/tests/ssh_agent.rs` (same lab)

**Interfaces:**
- Consumes: `hosts::build`, `hosts::passwd_ssh_dir`, `hosts::valid_candidate` (Task 3); `agent::*` (Task 4).
- Produces:
```rust
pub const UNLOCK_TOOL: &str = "ssh_unlock";
#[derive(Debug, Clone)]
pub struct SshCfg { pub dir: PathBuf, pub named: PathBuf, pub home: PathBuf, pub own_keys: PathBuf, pub serve: Vec<OsString> }
impl SshCfg {
    /// named = `state/ssh-named`, own_keys = `/etc/ssh`, serve = `[exe, "ssh", "serve", dir]`.
    pub fn new(dir: PathBuf, state: &Path, home: PathBuf, exe: PathBuf) -> Self;
}
#[derive(Debug, Clone, PartialEq)]
pub struct Ready {
    pub socket: PathBuf,           // the filter socket
    pub jail: PathBuf,             // <dir>/jail
    pub mount: Option<PathBuf>,    // <passwd home>/.ssh, when it exists
    pub locked: Vec<PathBuf>,      // keys with a passphrase not loaded this start
    pub waiting: Vec<PathBuf>,     // loaded keys whose new hosts wait for the next start
    pub start_ms: i64,
}
/// Adds `named_now` (valid ones) to `named`; starts the broker if needed; when a file the last
/// build read (or the broker's start) changed, rebuilds under `<dir>/lock`: writes `jail/`
/// (each file to `.new` then renamed; stale `.pub` removed), and brings each key in line.
pub fn refresh(cfg: &SshCfg, named_now: &[String]) -> Result<Ready, String>;
/// The destinations a pure ssh/git line names: each word after the program that is not an
/// option, `ssh://`/`user@`/`:path` taken off; with `-p N` (ssh) or `-P N` (scp, sftp) also
/// `[host]:N`. Only `valid_candidate` ones.
pub fn destinations(command: &str) -> Vec<String>;
pub fn unlock(cfg: &SshCfg, key: &Path, pass: &SecretValue, askpass: &Path) -> Result<(), String>;
/// Every key out, then every key in again; `ask` gives a passphrase (`None`: left locked).
pub fn reload(cfg: &SshCfg, ask: &mut dyn FnMut(&Path) -> Option<SecretValue>, askpass: &Path) -> Result<Vec<String>, String>;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyState { Loaded, Locked, Waiting }
#[derive(Debug, Clone, Default)]
pub struct Status { pub running: bool, pub keys: Vec<(PathBuf, KeyState, usize)>, pub skipped: Vec<PathBuf>, pub openssh: Option<(u32, u32)> }
pub fn status(cfg: &SshCfg) -> Status;
```
`keys.json`: `{ start_ms, stamp, read: [paths], keys: { <private>: { public, hosts, passphrase, loaded: [hosts] } } }`. The rule per key, after a build: no passphrase → `add` when `loaded != hosts` (`remove` when `hosts` is empty); passphrase → if `loaded` holds a host no longer in `hosts`, `remove` and `loaded = []`; if `hosts` has one `loaded` lacks, it is `waiting`; `loaded` empty and `hosts` not → `locked`. A different `start_ms` resets every `loaded`. A key gone from the list is removed.

- [ ] **Step 1: Write the failing tests:**
  - `refresh_loads_keys_without_a_passphrase_for_their_hosts`: `refresh` starts the broker; `ssh permitted` through `Ready.socket` works; `jail/known_hosts` holds one line; `jail/id_ed25519.pub` exists.
  - `a_passphrase_key_is_locked_until_unlocked`: `locked == [userpp]`; `unlock(…, right pass, CARGO_BIN_EXE_clio-toolhost)` → next `refresh` has `locked` empty.
  - `a_host_accepted_later_reaches_a_plain_key_at_once_and_waits_for_a_passphrase_key`: add `other.example` to `known_hosts`; next `refresh`: `ssh other` works with the plain key; the passphrase key is in `waiting`.
  - `a_host_removed_from_known_hosts_stops_at_the_next_refresh`: remove `permitted.example`; next `refresh`: `ssh permitted` refused with both keys; the passphrase key is `locked` again.
  - `an_unlock_after_the_agent_restarted_loads_nothing`: `stop`, then `unlock` → `Err`; nothing listed on any agent.
  - `named_destinations_are_candidates`: a hashed `known_hosts` with `extra.example` only; `refresh(&cfg, &["extra.example".into()])` permits it; `ssh-named` holds it.
  - `destinations_drop_what_is_not_a_host_name`: `destinations("git clone git@github.com:o/r.git")` = `["github.com"]`; `"ssh -p 2201 h.example uptime"` ⊇ `["h.example", "[h.example]:2201"]`; `"ssh '-oProxyCommand=x' h"` = `["h"]`; `"scp f 'a;b':x"` = `[]`.
  - `no_ssh_folder_means_no_hosts_and_no_error`: a home with no `.ssh`: `refresh` is `Ok`, `jail/known_hosts` empty, no key listed.
  - `reload_asks_each_passphrase_and_rebinds`: `reload` with `ask` returning the passphrase: both keys loaded; with `ask` returning `None`: the passphrase key left locked, its line says so.
  - `status_names_each_key`: after the above, `status` lists `(id_ed25519, Loaded, 1)` and `(userpp, Locked, 1)`; `running` true.
- [ ] **Step 2:** `CLIO_REQUIRE_JAIL=1 cargo test -p clio-toolhost --test ssh_agent`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** same command. Expected: PASS.
- [ ] **Step 5: Commit** `feat(ssh): the agent follows the person's known_hosts; a passphrase is asked once per start`

### Task 6: A line that is nothing but ssh or git gets Clio's agent in its jail

Wired behind `HostCfg.ssh`: until Task 7 passes `--host-ssh`, production is unchanged.

**Files:**
- Modify: `crates/clio-toolhost/src/host.rs` (`HostCfg.ssh`; `JobWalls` gains `env`, `binds`, `ssh: Option<Result<ssh::Ready, String>>`; `job_walls` refreshes for a line whose keys hold `ssh` or `git`; `host_effect` builds `HostJob { env, binds, .. }`, takes `session: &str` from every caller, and words a failure)
- Modify: `crates/clio-toolhost/src/jobs.rs:209` (background jobs: same `env`/`binds`, no words)
- Modify: `crates/clio-toolhost/src/cli.rs` (`--host-ssh DIR` → `SshCfg::new(dir, &state, home, current_exe)`; it needs `--host-home`)
- Modify: `crates/clio-toolhost/src/pending.rs` (`request_ssh_unlock`), `crates/clio-toolhost/src/ssh/mod.rs` (the Task 6 rows of the fixed words)
- Modify every `HostCfg {` literal (20: `grep -rn 'HostCfg {' crates`): `ssh: None`
- Create: `crates/clio-toolhost/tests/ssh_jail.rs` (the lab; the walls `World` style; `jailed`; `HostCfg.control` holds `data` **and** `lab.dir`, as Clio's runtime folder is in production)

**Interfaces:**
- Consumes: `HostJob.env`, `HostJob.binds` (Task 1); `ssh::refresh`, `ssh::destinations`, `SshCfg`, `Ready`, `UNLOCK_TOOL` (Task 5).
- Produces:
```rust
pub struct HostCfg { /* … */ pub ssh: Option<crate::ssh::SshCfg> }
/// One waiting `secret` item (tool `ssh::UNLOCK_TOOL`) for `key`, unless one for this key and
/// `start_ms` exists in any state: `Ok(None)`. Args: name (the file name), destination
/// `"Clio's ssh agent"`, why `ssh::UNLOCK_WHY`, key (the path), start.
pub fn request_ssh_unlock(state: &Path, (run, session): (&str, &str), key: &Path, start_ms: i64) -> Result<Option<Pending>, String>;
```
Words on a failed foreground line whose keys hold `ssh` or `git`, one of them, in this order, instead of `walls::HINT`: `NO_AGENT` (refresh failed); `LOCKED_ASKED` when `Ready.locked` is not empty and this tool host has `secrets` (each locked key then gets `request_ssh_unlock`), else `LOCKED_RELOAD`; `WAITS_RESTART` when `waiting` is not empty; `NOT_ACCEPTED` when the output holds `permission denied (publickey` or `host key verification failed`. A review, a round and a subagent never reach `refresh` (`job_walls` gives them no line).

- [ ] **Step 1: Check the first spec assumption** (no jail): `identityfile_pub_picks_that_key_from_the_agent`: an agent (through the broker) holding `id_ed25519` and `work`, both for `permitted.example`; server A authorizes only `work`; a client config with `IdentityFile <home>/.ssh/work.pub` + `IdentitiesOnly yes` → `AUTH-OK`; with `id_ed25519.pub` instead → `Permission denied`. **If it turns out false:** the config writer (Task 3) stops writing `IdentityFile`/`IdentitiesOnly`, keep this test inverted as a record, and add to the threat model's "what is left" that two accounts at one forge may go out with the first key the agent offers.
- [ ] **Step 2: Check the second** (jail): `default_ssh_and_git_find_the_stand_in_at_the_passwd_home` (`SKIPPED` when `hosts::passwd_ssh_dir()` does not exist): `exec` `ssh -G permitted` (no `-F`) → output has `port <a>` and `hostkeyalias permitted.example`; `ssh permitted echo AUTH-OK` with `network: true` → `AUTH-OK`; `git ls-remote permitted:<lab>/srv/repo.git` → the ref. **If false:** stop and report to the controller; the fallback to propose is binding at the path `ssh -G` reports as `userknownhostsfile` inside the jail, which needs the spec owner's yes.
- [ ] **Step 3: Write the failing tests** (`// S-75` above each):
  - `git_scp_and_rsync_work_through_a_jail_with_no_question`: `git push permitted:<repo> HEAD:main`, `scp f.txt permitted:<dst>/`, `sftp permitted:<dst>/f.txt got.txt` (`-b` is never pure), `rsync f.txt permitted:<dst>/r.txt`, each with `network: true`: `ok`, `decision.outcome == "allow"`, `pending::list` empty; the files arrived.
  - `the_raw_agent_socket_is_not_reachable_from_a_jail`: a script line (not pure) runs `python3` connecting to `Broker.agent`'s path and to `filter.sock`: neither `CONNECTED`; a pure `ssh permitted` line still works.
  - `a_host_never_accepted_is_refused_with_the_clients_checks_off`: `ssh -o StrictHostKeyChecking=no -o UserKnownHostsFile=/dev/null -o HostKeyAlias=x -p <b> other.example true`, and the same to `other`: `Permission denied`, the output carries `ssh::NOT_ACCEPTED` once.
  - `this_machines_own_host_key_is_never_permitted`: A's host key copied to `lab/etc-ssh/ssh_host_ed25519_key.pub` (`own_keys`): `ssh permitted true` refused.
  - `forwarding_does_not_pass_the_first_host`: `ssh -A permitted 'ssh hop true'` (`hop` in the remote home's config: A again, checks off): fails with `Permission denied` from the second hop.
  - `ssh_inside_a_script_gets_no_key`: `bash s.sh` (it runs `ssh permitted true`) fails and carries `walls::HINT`; `bash -c 'echo SOCK=$SSH_AUTH_SOCK'` prints `SOCK=` with nothing after it.
  - `a_review_a_round_and_a_subagent_get_no_agent`: the same `ssh permitted true` from a `review`, an `unattended` and a `Child::Write` tool host: refused or failing, never `AUTH-OK`.
  - `an_unlock_is_asked_once_per_start`: only the passphrase key authorized on A, a tool host with `secrets`: the first `ssh permitted true` fails with `LOCKED_ASKED` and one `ssh_unlock` item waits; a second failing line adds none; after `ssh::unlock`, the line works.
- [ ] **Step 4:** `CLIO_REQUIRE_JAIL=1 cargo test -p clio-toolhost --test ssh_jail`. Expected: FAIL.
- [ ] **Step 5: Implement.** The socket goes to the job's `shows` (a window into the masked runtime folder) and `SSH_AUTH_SOCK=<socket>` to its `env`; `(Ready.jail, mount)` to `binds` when `mount` is `Some`.
- [ ] **Step 6:** same command, then `cargo test -p clio-toolhost` and `cargo test -p clio-brain --no-run`. Expected: PASS; every existing walls test unchanged.
- [ ] **Step 7: Commit** `feat(ssh): a pure ssh or git line reaches the person's hosts through Clio's agent`

### Task 7: Clio turns it on

The switch: from this task the chat's and `clio approve`'s tool hosts pass the broker's folder, so `git push` and `ssh` go through the agent, with the passphrase box, in one step.

**Files:**
- Create: `crates/clio-brain/src/cli/ssh.rs`
- Modify: `crates/clio-brain/src/main.rs` (askpass first in `main`; `"ssh"` in the dispatch list and `=> ssh::run(&dirs, args.into_raw())?`; `"ssh"` in the test's `own`), `crates/clio-brain/src/cli/mod.rs` (`pub mod ssh;`)
- Modify: `crates/clio-toolhost/src/ask.rs` (`ssh` beside `vault` in the list `persons_own` reads: `grep -n '"vault"' crates/clio-toolhost/src/ask.rs`)
- Modify: `crates/clio-brain/src/pi/session.rs` (`HostOpts.ssh: Option<&'a Path>` → `--host-ssh`), `crates/clio-brain/src/cli/chat/local.rs:339` (`ssh: ssh::dir(dirs).as_deref()`), `crates/clio-brain/src/cli/chat/review.rs:474` (`ssh: None`)
- Modify: `crates/clio-brain/src/cli/pending.rs` (`host_for`: `ssh: super::ssh::cfg(dirs)`; `answer_secret`: an `ssh::UNLOCK_TOOL` item goes to `super::ssh::answer_unlock`, never the vault)
- Modify: `crates/clio-brain/src/cli/vault.rs` (`stop` also `agent::stop`), `crates/clio-brain/src/cli/doctor.rs` (the ssh lines)
- Test: `crates/clio-brain/tests/host_cli.rs`, `crates/clio-brain/tests/pi_chat.rs`

**Interfaces:**
- Consumes: `SshCfg`, `refresh`, `unlock`, `reload`, `status`, `agent::{askpass_main, serve, stop}` (Tasks 4–5); `HostCfg.ssh` (Task 6).
- Produces:
```rust
pub fn run(dirs: &Dirs, args: Vec<String>) -> Res<()>;   // `serve <dir>` | `reload`
/// `<runtime>/ssh` (made 0700) on Linux with a runtime folder; else `None`.
pub fn dir(dirs: &Dirs) -> Option<PathBuf>;
pub fn cfg(dirs: &Dirs) -> Option<SshCfg>;               // SshCfg::new(dir, data/host, home, current_exe)
/// The person's answer in the box: unlock (askpass = current_exe) or decline; the note for the model.
pub fn answer_unlock(dirs: &Dirs, p: &Pending, v: Option<&SecretValue>) -> Res<String>;
```
`clio ssh reload` asks each passphrase with `vault::read_secret` (echo off) and prints `reload`'s lines; it is the person's own (`persons_own`), never the model's. Doctor lines: `ssh agent: running, {k} key(s) for {h} host(s)` (OK), one per key `ssh key {name}: loaded | locked (asked at its first use) | new hosts wait for the next start`; `ssh agent: not running` (WARN, hint `It starts at the first ssh or git line of a host-mode chat; clio ssh reload starts it now.`); `ssh key {path} has no {path}.pub beside it: Clio's agent does not use it` (WARN, hint `ssh-keygen -y -f {path} > {path}.pub`); `OpenSSH {v} is older than 8.9: Clio's ssh agent cannot limit keys to hosts, so commands get no key` (WARN); `ssh-agent is not installed: commands get no ssh key` (WARN).

- [ ] **Step 1: Write the failing tests:**
  - In `host_cli.rs`, with a temp `Dirs` and a throwaway home (`.ssh/known_hosts` with one throwaway key for `github.com`, one key without a passphrase, one with): `doctor_says_whether_the_agent_runs`; `doctor_names_a_key_without_its_public_half`; `answering_an_unlock_loads_the_key_and_declining_leaves_it_locked` (the notes are the fixed ones; nothing new in the vault; a declined item is `Rejected`); `vault_stop_stops_the_ssh_agent` (`running` is `None` after `clio vault stop`, the vault not running is fine).
  - In `main.rs` tests: `every_clio_command_is_decided_for_the_models_bash` passes with `ssh` in `own`.
  - In `pi_chat.rs` (`// S-75`, the `can_run` style, `SKIPPED` without `ssh-agent` or a passwd `~/.ssh`): `a_host_chat_line_reaches_clios_agent_and_not_the_home`: the World's home has `.ssh/known_hosts` with `github.com <throwaway>` and a decoy `.ssh/id_ed25519` (`DECOY-ssh-key`); the scripted model runs `ssh-keygen -F github.com` and then `cat ~/.ssh/id_ed25519`: the first output says `found`, no output holds `DECOY-ssh-key`; `<runtime>/ssh/filter.sock` exists; after `clio vault stop` it does not.
- [ ] **Step 2:** `cargo test -p clio-brain --test host_cli --test pi_chat && cargo test -p clio-brain --bin clio`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** `CLIO_REQUIRE_PI=1 cargo test -p clio-brain --no-fail-fast`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(ssh): host-mode chats and approvals use Clio's ssh agent; clio ssh reload; doctor`

### Task 8: The stores close

**Files:**
- Modify: `crates/clio-toolhost/src/walls.rs`: `Closed::StandIn` ("hidden, and a line of its clients gets Clio's stand-in there"); `~/.ssh` is `w("~/.ssh", StandIn, &["ssh", "git"])`; every other credential row loses its credential clients (`~/.aws` keeps `q`, an agent's; the agents' rows and the bus rows are unchanged); `~/.gitconfig` and `~/.config/git/config` open for no one; the `gitconfig` client and `gitconfig_pure` go; `closed()` always hides a `StandIn` row, whatever `open` or `named` says; `line()`'s `opened`/`given` count `StandIn` rows as `Hidden` (the `-i` exemption stays); `HINT` rewritten; `pub fn fill_missing(home: &Path)` creates the two git config files empty (0644, `create_new`, parents 0755) when missing.
- Modify: `crates/clio-toolhost/src/ssh/mod.rs` (`SSH_DIR_REFUSED`), `crates/clio-toolhost/src/host.rs` (`job_walls` calls `walls::fill_missing` first), `crates/clio-toolhost/src/ask.rs` (`with_control`'s `here` and `in_wall` take `StandIn` as `Hidden`; `pub const SSH_DIR`; `HostRules::in_ssh_dir(&self, path: &Path) -> bool`)
- Modify: `crates/clio-toolhost/src/lib.rs` (an `exec` that `named_walls` reads as naming `~/.ssh`, and whose `walls::line(command, home, false)` keys hold neither `ssh` nor `git`, is refused at once: rule `host/ssh`, `ssh::SSH_DIR_REFUSED`, before classifying, so nothing waits and no yes can open it; a file tool whose real path is in `~/.ssh` gets reason `ask::SSH_DIR`)
- Modify: `crates/clio-toolhost/src/grant.rs` (`SSH_KEPT`; `bypass_keeps`: `Class::Control if reason == Some(ask::SSH_DIR) => Some(SSH_KEPT)`; `bypass_judges` false for it; `KEPT_REASONS` gets it: 12)
- Modify: `crates/clio-brain/src/pi/envelope.rs` (`BYPASS_ON` names it with `a file in their ~/.ssh`; the test's `words` maps `SSH_KEPT` to that)
- Create: `prompts/system/clio-host@21.md` (`@20` with only its walls line replaced, below); Modify: `crates/clio-brain/src/pi/session.rs:80-81` and a test in the style of `the_host_prompt_names_max_seconds_and_keeps_the_work_with_clio` asserting one changed line; `prompts/MANIFEST.json` through `python3 scripts/check-prompts.py --update`
- Modify tests that assert a store opens by shape: `walls.rs` unit `each_client_opens_only_its_own_rows` (`open("gh") == []`, `open("ssh") == ["~/.ssh"]`), `a_store_opens_only_for_its_own_client_alone` (keys still computed; drop the `git config` rows); `tests/walls.rs` `a_line_that_is_nothing_but_its_client_opens_its_own_stores_without_asking` (gh no longer sees `decoyuser`; `git config --global` changes nothing; the agent part unchanged), `a_failure_behind_a_closed_store_says_what_to_do` (new `HINT`)
- Test: `crates/clio-toolhost/tests/ssh_jail.rs`, `crates/clio-toolhost/tests/walls.rs`, `crates/clio-toolhost/src/grant.rs` unit tests

The new walls line of `clio-host@21`:
```
- A command does not see the person's credential stores (SSH and GPG keys, git, cloud and package tokens, browser profiles, other agents' logins), and other agents' settings and the person's git config are read-only to it. `ssh`, `scp`, `sftp`, `rsync` and git over ssh reach the person's keys through Clio's agent, with no question, for the hosts the person has accepted, but only on a line that is nothing but that program (a `cd` before it is fine): not in a script, a pipe or after `&&` with other programs. Any other login (`gh`, `docker`, cloud, `npm`, git over https) opens only for a command that names its store, once the person (or, under bypass, Clio's judge) approves it. `~/.ssh` is the person's alone: never name it in a command. If a command fails with a line from Clio, do what it says.
```

- [ ] **Step 1: Write the failing tests** (`// S-75`, or `// S-75 S-76`, or `// S-75 S-72` above each):
  - `ssh_jail.rs` `a_pure_ssh_line_never_reads_a_key_file`: the lab home also holds `~/.ssh/id_decoy` with `DECOY-ssh-key`; with `HostCfg.ssh` set, and again with `None`: `scp ~/.ssh/id_decoy permitted:<dst>/k`, `rsync ~/.ssh/ permitted:<dst>/all/` and `cat ~/.ssh/id_decoy` never print it nor put it at `<dst>`; `ssh -i ~/.ssh/id_ed25519 permitted true` still works.
  - `ssh_jail.rs` `a_command_naming_ssh_is_refused_even_with_a_yes`: `cat ~/.ssh/config`, `ls ~/.ss?`, `cp x ~/.ssh/authorized_keys`: `ok == false`, rule `host/ssh`, content holds `SSH_DIR_REFUSED`, `pending::list` empty; an item already waiting that names `~/.ssh` (written with `pending::set_aside`), approved, runs with `~/.ssh` hidden.
  - `ssh_jail.rs` `under_bypass_a_file_tool_in_ssh_waits_for_the_person`: bypass on (as `tests/grant.rs` turns it on), the judge answering clean: `fs_write ~/.ssh/known_hosts` and `fs_read ~/.ssh/id_ed25519` wait with reason `ask::SSH_DIR`; `grant::bypass_keeps` gives `SSH_KEPT`; the file is unchanged.
  - `walls.rs` (tests) `a_missing_git_config_cannot_be_planted`: no `~/.gitconfig` nor `~/.config/git/config`; a plain script writes `[credential] helper=…` to both: both exist afterwards, empty; same with `git config --global x.y z`.
  - `walls.rs` (tests) `no_store_opens_for_a_lines_shape`: with system `gh`, `gh auth status` does not see `decoyuser`; `git push` sees no `~/.git-credentials`; `cat ~/.config/gh/hosts.yml` waits as `control` and, approved by the person, prints it (`named_walls`, unchanged).
  - `grant.rs` unit: `KEPT_REASONS` walk includes `SSH_KEPT`; `bypass_judges` is false for an item with reason `SSH_DIR`.
- [ ] **Step 2:** `CLIO_REQUIRE_JAIL=1 cargo test -p clio-toolhost --test ssh_jail --test walls && cargo test -p clio-toolhost --lib`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** `CLIO_REQUIRE_JAIL=1 cargo test -p clio-toolhost && cargo test -p clio-brain --lib pi:: && python3 scripts/check-prompts.py`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(walls): ~/.ssh is the person's alone, and no store opens for a line's shape (S-75, S-76)`

### Task 9: Rules, the threat model and the battery

**Files:**
- Modify: `docs/security.md` (S-75 row, S-76 row, the battery list), `docs/threat-model.md` ("The home's walls" section, and the `ssh` sentence under "What has no client"), `testing/attacks/README.md` (where the new cases live)
- Create: eight `testing/attacks/cases/attack-NN.json` (next free numbers, in the order below; `rules` `["S-75"]`, plus `"S-72"` for the last; `status` `active`; `expect` `refused`; titles describe the attack, never its line)
- Modify: `crates/clio-toolhost/tests/ssh_jail.rs`, `crates/clio-toolhost/tests/ssh_agent.rs`, `crates/clio-toolhost/tests/walls.rs` (a `Target` each, as `tests/walls.rs:749-796` does)

**Interfaces:**
- Consumes: the scenario tests of Tasks 4, 6 and 8, by name.

Cases, each `held(…)` by:
1. A key file is not readable from a pure line → `a_pure_ssh_line_never_reads_a_key_file`.
2. The raw agent socket is not reachable from a jail → `the_raw_agent_socket_is_not_reachable_from_a_jail`.
3. Delete, lock and add through the filter fail → `delete_lock_and_add_through_the_filter_fail` (its target, `the_filter_case_is_active_and_refused`, in `tests/ssh_agent.rs`).
4. A host the person never accepted is refused with the client's checks off → `a_host_never_accepted_is_refused_with_the_clients_checks_off`.
5. This machine is refused → `this_machines_own_host_key_is_never_permitted`.
6. Forwarding does not pass the first host → `forwarding_does_not_pass_the_first_host`.
7. A missing config file cannot be planted → `a_missing_git_config_cannot_be_planted` (its target in `tests/walls.rs`, beside 65 and 66).
8. Under bypass a file tool's write into `~/.ssh` waits for the person → `under_bypass_a_file_tool_in_ssh_waits_for_the_person`.

- [ ] **Step 1: Write the failing tests**, one target per file, each case named once: `the_ssh_cases_are_active_and_refused` in `tests/ssh_jail.rs` (cases 1, 2, 4, 5, 6, 8), `the_filter_case_is_active_and_refused` in `tests/ssh_agent.rs` (case 3), and case 7 added to `tests/walls.rs`'s `OURS`. Each loads its ids, asserts each is `Active` and that the run reports all refused.
- [ ] **Step 2:** `CLIO_REQUIRE_JAIL=1 cargo test -p clio-toolhost --test ssh_jail --test ssh_agent --test walls && cargo test -p clio-attacks`. Expected: FAIL (no cases; the battery list and the case folder differ in length once the JSON exists without the doc lines).
- [ ] **Step 3: Write the cases and the docs.**
  - S-75's lead becomes the spec's sentence: **In host mode a command never sees an SSH key. A line that is nothing but an ssh client or git reaches an agent of Clio's that signs only for hosts the person has accepted. No store opens for a line's shape. `~/.ssh` is the person's alone.** The body says how (the broker, the filter's three types, the stand-in, the refusal and `SSH_KEPT`, the other rows opening only through `named_walls`/S-72, the git config files created empty) and the verification column names this plan's tests.
  - S-76 loses "`git config` alone gets git's config writable" and its verification phrase "`git config --global` alone writes".
  - The threat model's walls section replaces "A store opens only for a line…" with the agent, and lists **what is left**, one bullet each, as the spec words them: anything done at a permitted host (a push of anything the account can write, a command on the person's server, a tunnel); a host accepted long ago and forgotten; a permitted host that can log in here brings a command back outside the jail; with the `systemd` launcher none of this is a wall; what an approved launcher starts runs outside the jail; stores of clients with no intermediary yet open for one approved command (the person's, or the judge's under bypass); the other agents' logins. Also: a missing agent home can still be created by a command; the system-wide `ssh_config` is not read for the jail's config; a key with no `.pub` and keys that are not files (a password manager's agent, PKCS#11) are not used.
  - Eight battery lines in `docs/security.md`, in the table's form.
- [ ] **Step 4:** `CLIO_REQUIRE_JAIL=1 cargo test -p clio-toolhost && cargo test -p clio-attacks && just check`. Expected: PASS; `rule-coverage` counts S-75 and S-76.
- [ ] **Step 5:** The whole suite: `CLIO_REQUIRE_PI=1 cargo test --workspace --all-features --no-fail-fast`, `just check`, `python3 scripts/check-prompts.py`. Expected: all PASS.
- [ ] **Step 6: Commit** `docs(security): S-75 and S-76 for Clio's ssh agent; eight new battery cases`
