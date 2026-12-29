# Backups with restic (S-40)

Clio's memory, the vault and the configuration live on the host's disk. These scripts make encrypted copies and check that they can be read back. They work the same on Linux and macOS (shared scripts are named `.unix.sh`; what belongs to one system, `.linux.` or `.macos.`). Decided on 2026-11-02: the tool is `restic`.

## Where the copies go

With no argument, `backup-init.unix.sh` creates the repository in a place that depends on the system and sits **outside Clio's data folder**, so deleting the data does not delete the copies:

| System | Default repository |
|---|---|
| Linux | `${XDG_DATA_HOME:-~/.local/share}/clio-backup/repo` |
| macOS | `~/Library/Application Support/clio-backup/repo` |

**That place is on the same disk as your data.** It protects against deleting or damaging files, not against losing the disk. To survive that, give a different destination when you create the repository: a folder on an external disk (`/run/media/$USER/DISK/clio-backup`, `/Volumes/DISK/clio-backup`), `sftp:user@host:/path`, `b2:bucket:path`. `check-host.sh` reminds you with a warning while the repository is on the same disk.

## How many copies

Only the **last 2** (`restic forget --keep-last 2 --prune` after each copy). Change it with `CLIO_BACKUP_KEEP=N` (an integer, 1 or more; it never deletes everything). With one copy a day that is two days of history: if a problem goes unnoticed longer, there is no earlier good copy. restic stores only what changed, so a higher number costs little space.

## What is backed up

- `~/.local/share/clio/memory.db` (a hot copy with `clio-memory backup` or `sqlite3 .backup`, never the file in use), if it exists.
- `~/.local/share/clio/vault.bin` (already encrypted by the vault; restic encrypts it again), if it exists.
- `~/.config/clio/config.json`.
- `~/.local/share/clio/services/` without its `locks/` (S-69): every approved version of each service (`service.json` and its files), the records (on, off, paused), the last 50 runs of each (their output already scrubbed), the notices, and each service's state folder (`state/<name>/`, what the service keeps between runs). A restored service runs only if its files still hash to its record; the timer's two unit files (`~/.config/systemd/user/clio-services.{service,timer}`) are not copied: the restored `clio` sets them up again when a chat opens (unless `services/timer-off`, restored with the rest, says the person turned the timer off), or `clio services enable` does.
- `~/.local/share/clio/mcp/` without `npm/` and `npm-cache/` (npm's scratch homes and its cache, S-70): every approved manifest (`versions/`), the records (on, off and why), each server's state (installed version, entry point, tree digest, integrity, its tools with their modes and flags), its data folder (`data/<name>/`, what it keeps), its logs, the notices, and the installed packages (`servers/<name>/<version>/`). A restored server starts only if its installed tree still hashes to its state (names, kinds, permissions and contents, which restic keeps); when it does not, it is turned off with a notice: remove it and approve it again.
- `~/.local/share/clio/artifacts/` (S-99): the documents Clio wrote for you, with their versions and comments.
- `~/.local/share/clio/runs/` without the working copies (`sandbox/` and `scratch/`): the records, diffs, effect logs and, for host sessions, the tool host's files (file backups for `clio undo`, what the judge withheld, background job output) stay.

The model key lives in the vault (`vault.bin`, which is already in the copy, encrypted). Not backed up: the vault's seal (`vault.sealed`, which opens only on this machine and this user, so a copy elsewhere opens nothing), what the installer noted (`answers.json`), the ideas Clio left you (`suggestions.json`), the local judge's opinions kept for Temis (`temis/opinions.jsonl`), the restic passphrase, what can be reinstalled (`pi/`, the private Node in `node/`, and the installer's notes `version` and `update.json`; `clio setup` or `clio update` puts them back), the trash of deleted conversations (`~/.local/share/clio/trash/sessions/`, kept 30 days, 0700: each entry holds the conversation and, for a copy-mode session, its working copy, which can weigh as much as the project; `clio sessions restore` brings one back whole), and the host-mode files outside `runs/` (`~/.local/share/clio/host/`: the action log, what is pending and the day's budget; `~/.config/clio/host.json`).

## The vault's passphrase (a new install)

On a new install Clio generates the vault's passphrase and seals it to this machine: you never typed it, and until you run `clio vault recovery` that sealed copy is the only one. **A copy of `vault.bin` restored on another machine, or on this one after its disk was lost, cannot be opened without that passphrase**, and the seal (`vault.sealed`) is not part of the backup and could not be decrypted anywhere else. Run `clio vault recovery` once, at a terminal, and keep the phrase it shows in a password manager, off this machine. `clio doctor` warns while you have not, and `clio vault seal --remove` refuses until you have. A vault whose passphrase you typed yourself has nothing of this: you know it.

## Setting it up (once)

```sh
infra/local/backup-init.unix.sh [REPOSITORY]   # creates the repository and the passphrase (0600)
infra/local/backup.unix.sh                     # first copy
infra/local/backup-restore-test.unix.sh        # checks that it can be restored
infra/local/install-backup.linux.sh            # daily copy: a systemd timer (Linux)
infra/local/install-backup.macos.sh            # daily copy: launchd (macOS, not tested on a Mac)
```

`infra/local/backup-selftest.unix.sh` tests all of this against throwaway repositories in a fake HOME, without touching anything real. Run it on a Mac before you trust the macOS installer.

## The passphrase

`backup-init` creates a random passphrase in `~/.config/clio/restic-password`. **It is on the same disk as the data**, so if the disk is lost the copies cannot be read even if they are elsewhere. Keep a copy of that passphrase off this machine (a password manager) right after you create the repository. The script never prints it.

## Restoring

```sh
set -a; . ~/.config/clio/backup.env; set +a
restic snapshots                              # pick a snapshot
restic restore latest --target /empty/path    # files come out under their original path
```

Copy by hand only what you need from `/empty/path` to its place; nothing is overwritten by itself.

## How it is checked

- `infra/local/check-host.sh` (Linux) warns if no repository is configured, if the last snapshot is more than 8 days old, or if the repository is on the same disk.
- `backup-restore-test.unix.sh` restores the last snapshot into a throwaway folder and checks that the memory passes `integrity_check` and that the vault and the configuration are not empty. Run it every month (S-40: "a restore tested every month").
