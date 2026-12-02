# Commands never see a credential store: SSH through an agent of Clio's own (design, 2026-11-30)

Status: draft for the owner's review. Stage 1 of the owner's decision "C".

## Why

Rule S-75 lets a line that is nothing but a known client (`git push`, `ssh host`, `scp`, `gh`,
`kubectl`, `npm publish`…) see that client's credential store, with no question. Three rounds of
review of that rule found fourteen ways for a fooled model to send a store's file away, print a
token or run a program with the store open, and each round found more: a list of forbidden forms
over a dozen clients cannot be completed.

On 2026-11-30 the owner decided: **commands never see a store; something of Clio's uses the
credential for them** (option C), now, with no interim allow-list. Two requirements, both binding:

1. **Safe.** A fooled model cannot take a credential, nor use it where the person did not intend.
2. **Autonomous.** Clio does not stop to wait for the person for ordinary work: `git push` to the
   person's remotes, `ssh` to their servers, bypass on or off.

This document is the first stage: SSH keys (ssh, scp, sftp, rsync, git over ssh), and closing every
store that a line opened by being "pure". HTTPS tokens (`gh`, git over https, npm) are the second
stage, with a design of their own.

## Goals, non-goals, anti-goals

- **Goals.**
  1. No jailed command ever sees `~/.ssh` or reaches an agent that can hand out, delete or add a
     key, with or without the person's yes, bypass on or off. (Under the bubblewrap launcher. With
     the `systemd` launcher a command has `sudo`, and nothing in the home is a wall: the threat
     model already says so, and it stays so.)
  2. `ssh`, `scp`, `sftp`, `rsync` and git over ssh keep working with no question, to the hosts
     the person has already accepted, and to no other.
  3. No line opens a credential store by its shape any more: the rule the reviews broke is gone.
- **Non-goals.**
  - HTTPS tokens through an intermediary (stage 2).
  - The other agents' logins (`claude`, `codex`…): unchanged here (see "Decisions I took").
  - Limiting what is done at a permitted host. A key limits *where*, not *what*.
  - Limiting pushes to GitHub by repository: over ssh the repository is not visible to the agent.
    The owner accepted this for now; stage 2 can add it over HTTPS.
  - Signing commits with an ssh key through Clio.
  - Keys that are not files: a password manager's agent, a PKCS#11 token. Hosts that need them
    are not reachable by Clio's commands. (A FIDO `sk-` key file works, with its touch.)
  - The ways code already runs outside the jail on an approval (a launcher such as
    `systemd-run --user`, `crontab`, a shell start-up file): unchanged, named in the threat model.
- **Anti-goals.**
  - A private key, or a socket that can hand one out, delete one or add one, reachable from a jail.
  - A key usable for a host the person never accepted, or for this machine itself.
  - A new question in ordinary work.

## What is true today (checked in the code and by experiment)

Code, at `feat/mcp-remote` `08a5a29` (the files named are the same on `main`):

- `WALLS` (`crates/clio-toolhost/src/walls.rs:46-106`) lists the home's stores. Opening a row means
  not masking it: the command sees the real files, writable (`clio-node/src/host.rs:510-571`).
- `ToolHost::job_walls` (`clio-toolhost/src/host.rs:79-101`) opens the rows of a pure line's
  clients (`walls::line`), and, for a command the person approved, the rows it names
  (`named_walls`, `ask.rs:1403`). A review, an unattended round and a subagent get neither.
- A jailed command's environment is cleared; only `HOME`, `USER`, `LOGNAME`, `LANG`, `PATH`,
  `XDG_RUNTIME_DIR` are set (`clio-node/src/host.rs:455-462`). `$SSH_AUTH_SOCK`'s socket is a row
  no client opens (`walls.rs:85`).
- The file tools (`fs_read`, `fs_write`) act on a path inside `~/.ssh` unjailed, on the person's
  yes, or on the judge's under bypass.
- With the `systemd` launcher (where `sudo` asks no password) a command can become root and reach
  past every mask (`clio-node/src/host.rs:7-8`, `docs/threat-model.md:114-117`).
- A host-mode command with network has the host's network, unfiltered
  (`clio-node/src/host.rs:546-548`).
- No code reads `~/.ssh/config` or `known_hosts` today.

Experiments with throwaway keys and two local `sshd` (OpenSSH 10.x; notes kept outside the
repository):

- A key added with `ssh-add -h <host>` authenticates to that host and is refused for any other,
  whatever the client says: `StrictHostKeyChecking=no`, an empty `known_hosts`, `HostName` or
  `HostKeyAlias` tricks. The agent checks the host's real key. For another host the key is not
  even listed.
- Such a key refuses every signature that is not a login to a permitted host (`ssh-keygen -Y
  sign`, `git commit -S` with ssh format).
- Whoever holds the agent's socket can list, delete, lock and add keys. A filter that passes only
  message types 11 (list), 13 (sign) and 27 with `session-bind@openssh.com`, and answers failure
  to the rest, keeps logins working and stops all four.
- Agent forwarding (`-A`) does not carry the key past the first host.
- git (push, clone, ls-remote), scp, sftp and rsync work with only the filtered socket and a copy
  of `known_hosts`.
- `ssh-add -h` looks the name up literally in the `known_hosts` file given with `-H`; a non-22
  port needs `[host]:port` in both; a name not found fails (it does not fall back to no limit).
  Several `-h` in one call bind one key to all of them with one unlock.
- Adding the same key again without `-h` silently removes its limit.
- A key with a passphrase can be added without a terminal through `SSH_ASKPASS` with
  `SSH_ASKPASS_REQUIRE=force`; the helper must exit non-zero when the person cancels.
- `ssh` finds `~/.ssh` through the passwd entry, not `$HOME`. A socket path must be absolute and
  shorter than 108 bytes.

## Approaches

1. **An agent of Clio's own with destination limits, and a filter in front (chosen).** OpenSSH
   enforces the destination by host key; Clio writes only the filter, the host list and the wiring.
   Costs: OpenSSH 8.9 or later; a passphrase key is unlocked once per start of the agent.
2. **Clio's own agent written from scratch**, checking `session-bind` itself. No dependency on the
   system's `ssh-agent`, but it re-implements key parsing and signing: much more code that handles
   private keys, for the same result.
3. **Short-lived certificates or keys handed to the jail.** Needs a certificate authority the
   person's servers trust; the command still holds a credential, though briefly. Does not meet
   "never sees".

The owner chose the broker over an allow-list of shapes, and left the way to build it to me; I
take approach 1.

## Design

### 1. The hosts that are the person's

A host is the person's when **the person's own `known_hosts` has its key**: they connected to it
themselves and accepted it. Clio never adds to that file, and no jailed command can.

- Read by the person-side process, outside any jail, from `~/.ssh/known_hosts` and
  `~/.ssh/known_hosts2`.
- Left out: this machine itself (its own host keys in `/etc/ssh/ssh_host_*_key.pub`, and the names
  `localhost`, `127.0.0.1`, `::1` and the machine's hostname), revoked and `@cert-authority` lines.
- Hashed entries (`HashKnownHosts yes`, the default on Debian and Ubuntu) carry no name. So names
  are *candidates*, and the file is what decides: a candidate is kept only if `known_hosts`
  answers for it (`ssh-keygen -F`). Candidates come from the `Host` and `HostName` entries of
  `~/.ssh/config`, the usual forges (`github.com`, `gitlab.com`, `bitbucket.org`, `codeberg.org`),
  and every destination a line of Clio's has named before, kept in a file of Clio's own. A
  candidate can come from anywhere, the model included: only the person's own acceptance, in
  their own file, makes it a permitted host.
- Clio's `ssh -G` on the person's config runs a `Match exec` in it, and a command can write a file
  the config includes from outside `~/.ssh`. So every name's `ssh -G` runs in ONE jail per build
  (the launcher's read-only job): no network, no write, `/run` and Clio's folders and every
  credential row hidden; under bwrap no Unix socket either (a seccomp filter), while under the
  systemd launcher a socket outside `/run` and `/tmp` can still be opened (that path was not run
  where this was built). Its `~/.ssh` is a copy Clio makes, removed as soon as that jail has run,
  by walking what really lies in `~/.ssh` and nothing else: no `Include` line and no judgement of
  where a link leads adds anything to it. When `~/.ssh` is a link, the walk reads only the folder
  Clio recorded for it (checked by device and inode on the opened folder, and again right before
  the jail starts), the jail hides that folder as well as wherever the link leads by then, and a link that led elsewhere at any moment
  of the build permits nothing for that line (nothing saved; the next line reads it again).
  Each entry is opened beneath its folder without following a link (`openat2` with
  `RESOLVE_BENEATH | RESOLVE_NO_SYMLINKS`, else `O_NOFOLLOW` one step at a time) and judged on
  what was opened:
  - a folder is made again and walked;
  - a link is made again as a link with the same text, and Clio never opens or reads through it:
    in the jail it resolves in the jail's own view, so a link into `~/.ssh` lands in the copy
    (by its real path too, when `~/.ssh` is a link), and a link out reads what any command there
    can already read; a dotfiles-linked `conf.d/work.conf` or config works;
  - a plain file with one link and at most 1 MiB is copied from the bytes that were judged, and
    only what reading the config needs: a `*.pub` that holds nothing but public keys,
    `known_hosts{,2}`, or the config and a file it includes through files that ALL lie in
    `~/.ssh` (each compared by device and inode with what the walk found, so a file outside, or
    a config linked out, which a command may have written, names nothing copied); never one that
    looks like a private key (a private-key header anywhere, a `.pub` beside it, ssh's default
    names, a file the config names as an `IdentityFile`). This narrows what the walk found and
    never adds to it; a token file, `authorized_keys` or notes kept in `~/.ssh` are not there;
  - a FIFO, a socket or a device is left out, never opened.
  The walk has bounds (folders 8 deep, 1000 entries in a folder, 4000 in all, 4 MiB of files):
  past one, nothing is copied and nothing permitted, and the reason is said. `known_hosts{,2}`
  count as the person's acceptance only as the walk found them: plain files in `~/.ssh` itself.
  Clio still reads the config and the files it includes, for candidate names, the files and
  `IdentityFile` names above and which files to watch for a change (the stamp); a mistake there
  leaves a host or a file out or a change unnoticed, never a key in the copy. It follows an `Include` only
  in the forms it reads exactly as ssh does (plain ASCII words split on spaces and tabs, `=`, a
  `#` comment, `~/`, a path relative to `~/.ssh`, `*` and `?` in the last part). Each build
  copies into a folder of its own, and a tool host's start removes left copies only when no
  build runs; a build whose own copies go away under it permits nothing and is read again. No
  jail, no list. The permitted keys come only from
  `~/.ssh/known_hosts{,2}`, never from a `UserKnownHostsFile` the config names. Each file is read
  as a plain file of at most 1 MiB (a FIFO, a device or a larger file is refused), and a build has
  15 s: past them it permits nothing and takes every key out, and that stands (later lines fail at
  once, the reason in `clio doctor`) until a file it read changes or the person runs `clio ssh
  reload`. An included folder of more than 1000 entries permits nothing.
  Costs: a person's `Match exec` that needs the network, a write or (under bwrap) a socket
  evaluates as it does in that jail (usually false), so a block it guards is not applied when
  Clio builds the list and its hosts may be left out; a config over 1 MiB, or one with a second
  hard link, is not in the copy, so its hosts are left out; a known_hosts over 1 MiB, with a
  second hard link, or that is a link (even within `~/.ssh`) is not the person's acceptance;
  a `~/.ssh` past the walk's bounds permits nothing; a file of the person's in `~/.ssh` that looks
  like a key is absent there even when the config includes it, and so is one the config reads
  only through a form of `Include` Clio does not follow; a config outside `~/.ssh` (or linked
  out of it), or any included file there, loses its includes of `~/.ssh` files when Clio builds
  the list, so their hosts are left out; under bwrap a config that
  includes the whole `/etc/ssh/ssh_config` is refused by ssh (root's file shows as nobody's) and
  permits nothing; the hosts of an included file Clio does not read (an `Include` form it does
  not follow) are candidates only once a line names them, and a change to that file alone is
  not noticed until another file the build read changes or the person reloads; on a machine
  where an honest build once took longer than 15 s, ssh through Clio stays off until a file
  changes or the person reloads. The person's own `ssh` is unaffected.
- With Clio's agent set up, `~/.ssh` is hidden from every command; Clio creates it empty (0700)
  where it does not exist, so no command can create one for a build to read. Cost: a machine with
  no `~/.ssh` gets an empty one. A `~/.ssh` that is a link to a folder works; Clio notes where it
  leads when it first sees it, and a link that leads nowhere, to a file, or since then elsewhere
  (a command can replace a link in the home) permits nothing until the person runs `clio ssh
  reload`. That note lives in Clio's persistent state, so a link repointed before a restart is
  refused after it too.
- A host that is not in the list: the command fails as ssh fails for an unknown key, and the model
  is told in fixed words that the person accepts a new host by connecting to it once themselves.
- **`~/.ssh` is the person's alone.** A command that names it is refused with fixed words (its
  yes would open nothing). The file tools on a path inside it always ask the person: bypass, a
  window and the judge never answer for them (a reason of its own in `KEPT_REASONS`). Otherwise a
  fooled model under bypass could add a host to `known_hosts`, or a key to `authorized_keys`.

### 2. Clio's agent

- A separate `ssh-agent` (the system's, from the system folders), **one per user**, started by
  the person-side `clio` that first needs it, with `clio_core::child::command`, its socket at a
  fixed place in Clio's own runtime folder, mode 0700. It holds **only** keys added with limits.
  The person's own agent is never used or touched. Every session's tool host, and the person's
  `clio` that runs approved commands, use that same agent.
- It outlives the session that started it, so a passphrase is asked once and not once per chat.
  `clio vault stop` stops it too, and `clio doctor` says whether it runs and which keys it holds.
  A start that finds a stale socket removes it first.
- Keys: the person's identity files (what `ssh -G <host>` gives as `identityfile` for each
  permitted host, which follows `Include`, `Match` and wildcards, and OpenSSH's default names),
  each added once with one `-h` per permitted host, through a `known_hosts` copy Clio writes for
  that call.
- A key with a passphrase: asked once per start of the agent, in the chat's secret box, through
  `SSH_ASKPASS`. It is the person's act: bypass, a window and the judge never answer it. Declined:
  that key is not loaded, and a command that needed it is told so in fixed words.
- The list changing: OpenSSH cannot change a loaded key's limits, and adding it again reads the
  key file again. So a key without a passphrase is added again at once; a key with one keeps its
  old list until the agent's next start, and the model is told in fixed words that the new host
  waits for that (`clio ssh reload` does it now, asking the passphrase).

### 3. The filter

A small proxy of Clio's own, in the person-side process, between jails and the agent:

- passes types 11 and 13, and 27 only for `session-bind@openssh.com`; everything else gets the
  failure answer (5);
- one connection to the agent per client connection (the binding is per connection);
- closes the client when the agent is gone; a message longer than the protocol's limit closes it.

The raw agent socket is a wall row that never opens; only the filter's socket goes into a jail.

### 4. What a jail gets

Only for a line that is nothing but an ssh-family client or git (`walls::line`, as today, for the
keys `ssh` and `git`), and never for a review, an unattended round or a subagent (as today):

- the filter's socket, bound at a short absolute path, and `SSH_AUTH_SOCK` set to it;
- at `<passwd home>/.ssh/`, read-only: the `known_hosts` copy of the permitted hosts; a `config`
  Clio writes, one concrete `Host` block per permitted host, from what `ssh -G <host>` says
  outside the jail; and the public halves of the keys. The config carries only `HostName`,
  `User`, `Port`, `ProxyJump` (to a permitted host), `HostKeyAlias`, the algorithm lists an old
  server needs, and, where the person's config names a key for the host, `IdentityFile <its
  public half>` with `IdentitiesOnly yes`, so two accounts at one forge still go out with the
  right key. Never a keyword that runs a program or opens a socket (`ProxyCommand`,
  `LocalCommand`, `Match exec`, `ControlPath`, `IdentityAgent`, forwardings). A host that needs
  `ProxyCommand` is not reachable by Clio's commands. Nothing else of `~/.ssh` is there.

Every other command has no socket and an empty `~/.ssh`, as today.

`walls::line` stops being what protects a store. It only decides who may reach the filter. A gap
in it now gives a program the power to log in to a permitted host, not a key.

### 5. The stores close

- The `~/.ssh` row never opens to a command: not by a line's shape, not by the person's yes.
- No other credential row opens by a line's shape any more: `~/.config/gh`, `~/.netrc`,
  `~/.git-credentials`, `~/.config/git/credentials`, `~/.docker` and the container sockets,
  `~/.kube`, `~/.aws`, `~/.config/gcloud`, `~/.azure`, `~/.npmrc`, `~/.pypirc`, and git's own
  settings (`~/.gitconfig`, `~/.config/git/config`: read-only to every command, as now, and no
  longer writable for a `git config --global` line).
  They open only for a command the person approved that names them (`named_walls`, unchanged), or
  that the judge answered in the person's place under bypass (S-72, unchanged).
- A config file that does not exist yet (`~/.config/git/config` and the like) is masked as if it
  did, so no command can plant one.
- The agents' own rows are unchanged in this stage.

## Rules, documents and the battery

- S-75 is rewritten: "In host mode a command never sees an SSH key. A line that is nothing but an
  ssh client or git reaches an agent of Clio's that signs only for hosts the person has accepted.
  No store opens for a line's shape. `~/.ssh` is the person's alone."
- S-76 loses the line that let `git config --global` write git's settings by its shape.
- `docs/threat-model.md`: what is left, said plainly (below).
- New attack cases, each a test: a key file is not readable from a pure line; the raw socket is
  not reachable; delete, lock and add through the filter fail; a host not in the list is refused
  with the client's checks off; this machine is refused; forwarding does not pass the first host;
  a missing config file cannot be planted; under bypass a write into `~/.ssh` by a file tool waits
  for the person.

**What is left, and said in the threat model:**

- Anything done at a permitted host: a push of anything to any repository the account can write
  to, a command on the person's own server, a tunnel through it.
- A host the person accepted long ago and forgot is still permitted.
- A permitted host that can log in to this machine brings a command back here, outside the jail.
- With the `systemd` launcher (`sudo` without a password) none of this is a wall.
- What an approved launcher starts runs outside the jail, as before.
- Stores of clients with no intermediary yet open for one approved command, by the person or,
  under bypass, by the judge.
- The other agents' logins, as before.

## Tests

- Unit: the list builder (plain, hashed, ports, this machine left out, revoked lines); the config
  writer (only the five keywords, `ProxyJump` to a permitted host only); the filter (each message
  type, a long message, the agent gone).
- With a throwaway agent and two throwaway `sshd` in a temporary home (skipped with a SKIPPED line
  where `sshd` is not installed; mandatory under `CLIO_REQUIRE_JAIL`): the attack cases above, and
  git push, scp and rsync through a jail.
- No test touches the real `~/.ssh` or the person's agent.

## Decisions I took (for the owner to review)

1. **"Mine" is what `known_hosts` already has.** No list to keep by hand, no question. Cost: an
   old accepted host stays permitted until the person removes its line.
2. **The socket goes only to lines that are an ssh client or git**, not to every command. Cost: a
   script that calls `ssh` inside it has no key (the model is told to write the line plainly).
   Without this, any package's install script could log in to the person's servers.
3. **The other clients' stores close to shapes now**, before their intermediary exists. Cost until
   stage 2: `npm publish`, `docker`, `gcloud` and git over https with a stored token wait for the
   person's yes, or for the judge under bypass. `gh` already ran without its login on the owner's
   machine.
4. **The other agents' logins stay as they are.** Closing them would stop Clio from handing work
   to `claude` or `codex` without a question. Cost: the holes the reviews found in those lines
   stay until they get a design of their own.
5. **A key with a passphrase is asked once per start of the agent**, never answered by bypass.
6. **Commit signing with an ssh key does not work through Clio.** The owner does not sign commits
   today.
7. **`~/.ssh` is the person's alone, for the file tools too**: under bypass a read or a write
   there waits for him. Cost: Clio cannot edit his ssh config or add a host by herself.
8. **`git config --global` by a line's shape goes too.** Cost: a global git setting waits for his
   yes; a repository's own settings do not.
9. **One agent per user, stopped with the vault.** Cost: his keys stay loaded, limited to his
   hosts, while he is not chatting.
10. **A new host with a passphrase key waits for the agent's next start** rather than asking the
    passphrase in the middle of work.
11. **I take his keys to be files in `~/.ssh`** (an `ssh -i ~/.ssh/…` of his was seen running).
    If they live in a password manager or a token, this stage gives him nothing and I need to
    know.

## Left to the builder

- Where the agent and the filter live among `clio-brain`, `clio-toolhost` and `clio-node`, and how
  the jail launchers (bwrap, systemd) bind the socket and the two files.
- The fixed words for: a host not accepted yet, a key not unlocked, `ssh` asked inside a script.
- Whether the list is rebuilt on a timer or when a command is about to run.
- To check before building on it: that `IdentityFile <public half>` with `IdentitiesOnly yes`
  picks that key from the agent; that a default `ssh` and `git` find the two files mounted at the
  passwd home inside a real jail.
- macOS: there is no host jail there; nothing changes.
