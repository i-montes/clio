# 0002: Platform compatibility

## Decision

- Everything platform-specific is isolated and marked, so supporting another OS later means adding code beside it, never rewriting shared code. Linux and macOS are the targets for now.
- Shared code never touches OS APIs, paths or commands directly. It goes through a small platform interface (a trait in the crate that needs it); each OS implements it.
- Marking, instead of a dedicated folder:
  - Rust: platform code lives in a module named after the OS (`linux.rs`, `macos.rs`, `windows.rs`) behind `#[cfg(target_os = "...")]`, next to the interface it implements.
  - Code that is identical on several Unix systems lives in `unix.rs` behind `#[cfg(any(target_os = "linux", target_os = "macos"))]`: the list names each OS on purpose, so a new one still fails at compile time until someone checks it.
  - Everything else (scripts, service units, packaging in `infra/`): the OS is part of the file name, e.g. `install.linux.sh`, `clio.linux.service`.
- A platform-specific file is easy to find with `find . -name '*linux*'` and has no name that hides which OS it is for.
- A target without an implementation fails at compile time (`compile_error!`), not at runtime.
- CI and `just` recipes that only make sense on one OS say so in their name or comment.
- `scripts/platform-seams.sh` (in CI) keeps it so: a line that names one system's programs, paths or `target_os` outside its module fails, unless `scripts/platform-seams.allow` lists the file with a reason.

## Adding a system

Each of these modules has a `linux.rs` and a `macos.rs`; a new system writes its own beside them, and the build says which ones are missing:

- `clio-core`: `sys` (who the user is, the system's data, listening sockets).
- `clio-node`: `jail` (`run_tests`'s jail) and `host` (host mode's launcher, the units it leaves).
- `clio-toolhost`: `ssh::agent` (signalling the ssh agent's broker).
- `clio-brain`: `pi::jail` (Pi's jail and its network), `cli::outside` (a run stopped from outside past its time), `cli::timer` (the services timer), `cli::vault_seal` (the vault's seal), `cli::desktop` (the notifier, the clipboard's image, the browser).

Then the files left in `scripts/platform-seams.allow`, each with its reason. The walls (`walls.rs`) and the classifiers (`ask.rs`) are one table for every system: a row whose path is not there closes nothing, and a pattern for a program that is not there never matches, so a system adds its rows there.
