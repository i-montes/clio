# Preguntas pendientes Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `clio update` asks, once, only the setup questions nobody ever answered: Clio's own (`vault`, `model`, `judge`, `mcp`) and those of each piece (`memory.cloud` of clio-memory). It asks only in a terminal. Without one, it says how many are left.

**Architecture:**

- clio-memory 0.16.0 gets a registry of its questions and two orders: `setup --pending` lists the ids, and `setup --ask` asks them.
- Clio gets its own registry in `crates/clio-brain/src/cli/setup/questions.rs`. Each entry has an id, a step, a `pending(dirs)` and an `ask(run)` that wraps the existing `ask_*`. The answers go to `<data>/answers.json`.
- `clio setup` records what the person answered.
- `clio update`, after its steps, asks what is pending in a terminal, through `Plain` in a new line mode, applies the answers with the existing steps, and then runs each piece's `--ask`. Without a terminal it prints the count. `clio doctor` shows the same count.

**Tech Stack:** Rust (edition 2024) in two repos: clio-memory (`src/bin/clio-memory/`) and Clio (`crates/clio-brain`), with `serde_json`, `clio_core::child`, and Python 3 for the pty test.

**Spec:** `docs/superpowers/specs/2026-12-09-preguntas-pendientes-design.md` (approved 2026-12-09). Read it first.

## Global Constraints

- **Ids:**
  - Clio: `vault`, `model`, `judge`, `mcp`.
  - clio-memory: `memory.cloud`.
- **When a question is pending:** it was never answered, **and** what it configures is not already done. While it is pending, nothing new turns on.
- **`answers.json`:**
  - It is `<data>/answers.json`, mode 0600.
  - Shape: `{ "<id>": { "answer": "yes" | "no" | "later" | "<value>", "version": "<Clio version that asked>" } }`.
  - It never holds a secret.
- **Cancellation:** Ctrl-C, Esc, or a question the person left (`Ui::ask` returned `None`) records nothing.
- **No question without a terminal,** which means stdin **and** stderr are terminals, and none to an agent.
- **Without a terminal:** one line with the number of questions left (Clio's and the pieces' together), and the same exit code as always.
- **Doctor:** a line «pending questions: N (run `clio update` in a terminal)» when N > 0.
- **`clio setup --yes` does not change:** it asks nothing and applies its flags.
- **Dependencies:** none new.
- **Texts:**
  - The installer's are in Spanish and English, in `crates/clio-brain/src/cli/setup/text.rs`.
  - The doctor's lines stay English, as all of the doctor's are.
- **The pieces' contract:**
  - `<piece> setup --pending` prints the pending ids, one per line, writes nothing and exits 0.
  - `<piece> setup --ask` asks them, once each and only with a terminal. It never makes its caller fail.
- **How Clio calls a piece:** it runs `~/.local/bin/clio-memory` with `CLIO_MEMORY_DATA=<dirs.data>`. A missing binary, a non-zero exit, or a version without `--pending` counts 0 and is never asked.
- **Clio's child processes:** `std::process::Command::new` is forbidden by clippy. Use `clio_core::child::command` (no terminal) or `clio_core::child::command_foreground` (the person's terminal; set stdin to `Stdio::inherit()` yourself, its default is null).
- **clio-memory:** the person's orders go through `write::persons_only`.
- **Checks before each commit:**
  - Clio: `cargo fmt --all --check` and `cargo clippy --workspace --all-targets --all-features -- -D warnings`.
  - clio-memory: `cargo fmt --check` and `cargo clippy --all-targets --all-features -- -D warnings`.
- **Commits:**
  - Each message ends with the two lines `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` and `Claude-Session: https://claude.ai/code/session_01JYqQ68XaPHxkgLFJpCB4pV`.
  - clio-memory work goes on a branch `feat/preguntas-pendientes` off `main`. Clio work goes on its branch `feat/preguntas-pendientes`.
- **Releases:**
  - clio-memory's version is **0.16.0**, published per `docs/releases.md`.
  - The tag is pushed by the controller, never by a task.

## Review Focus

1. **An unattended `clio update`** (a timer, a script, an agent: stdin null, or stderr not a terminal) never waits for input and never writes `answers.json`. It prints the line and keeps its exit code. Tested in Task 8.
2. **A question that cannot be asked right now must not be counted forever.** Examples: a model or a judge with no vault open and none coming, or a vault answered «later». Each `pending` holds the same guards as its `ask_*`. Tested in Task 5.
3. **An older clio-memory** (0.15.0 exits 2 on `setup --pending`), a missing binary, or one that prints garbage counts 0 and gets no `--ask`. Tested in Task 7.
4. **The guard against agents:**
   - clio-memory counts `clio` as an agent ancestor, so Clio's `--ask` needs `CLIO_MEMORY_AS_PERSON=1`. Tested in Task 7.
   - `--pending` must answer even when an agent runs `clio update`. Tested in Task 1.
5. **A broken `answers.json`** (corrupt JSON, wrong types) reads as empty. Its questions are asked again, and update and doctor never fail on it. Tested in Task 5.

---

## clio-memory (`/home/imontes/Projects/personal/agent/clio-memory`)

### Task 1: The question registry and `setup --pending`

**Files:**
- Create: `src/bin/clio-memory/questions.rs`
- Modify: `src/bin/clio-memory/main.rs` (the `mod` list at lines 6-19; a dispatch arm beside the `SetupCloud` one, ~line 166)
- Modify: `src/bin/clio-memory/args.rs` (the `Command` enum ~line 196; the generic `"setup"` branch ~line 686; `USAGE`)
- Test: `tests/cloud_setup.rs`

**Interfaces:**
- Produces:
  - `pub struct Question { pub id: &'static str, pub pending: fn(&Path) -> bool, pub ask: fn(&mut dyn setup_flow::Screen, &Env) }`.
  - `pub const QUESTIONS: &[Question]`, with one entry today:
    - `id` is `"memory.cloud"`.
    - `pending` is `matches!(clio_memory::cloud::load(data), Ok(Answer::Unasked))`. A file it cannot read is not pending.
    - `ask` is `cloud_flow::offer(screen, env, true)`.
  - `pub fn pending(data: &Path) -> Vec<&'static str>`, the ids in registry order.
  - `args::Command::SetupPending`.

- [ ] **Step 1: Write the failing tests** in `tests/cloud_setup.rs`.

```rust
#[test]
fn setup_pending_lists_the_cloud_until_it_is_answered() {
    let m = machine();
    let o = m.run(&["setup", "--pending"]);
    assert_eq!(code(&o), 0, "{}", said(&o));
    assert_eq!(String::from_utf8_lossy(&o.stdout), "memory.cloud\n");
    assert!(!m.data.join("cloud.json").exists());
    // an agent may count: --pending asks and writes nothing
    let mut cmd = m.cmd(&["setup", "--pending"]);
    cmd.env("CLIO_MEMORY_AGENT", "codex");
    let o = m.run_with(cmd, "");
    assert_eq!(code(&o), 0, "{}", said(&o));
    assert_eq!(String::from_utf8_lossy(&o.stdout), "memory.cloud\n");
    clio_memory::cloud::decline(&m.data).unwrap();
    let o = m.run(&["setup", "--pending"]);
    assert_eq!((code(&o), o.stdout.is_empty()), (0, true), "{}", said(&o));
}
```

Also add these to `bad_uses_of_setup_cloud_are_usage_errors`, each expecting exit 2:
- `&["setup", "--pending", "--yes"]`
- `&["setup", "--pending", "model"]`
- `&["setup", "--pending", "--agents", "codex"]`

- [ ] **Step 2: Run the tests and see them fail**

Run: `cargo test --all-features --test cloud_setup -- setup_pending bad_uses`
Expected: FAIL (`--pending` is an unknown flag, exit 2).

- [ ] **Step 3: Implement**
  - Parse `--pending` in the generic `setup` branch with `rest.switch`. It is valid only as `setup --pending` with nothing else: any other flag or subcommand is `usage(...)`.
  - `main.rs` prints each id of `questions::pending(commands::data_of(&db))` with `output::line` and returns `ExitCode::SUCCESS`. There is no `persons_only` here: it only reads.
  - Add `mod questions;`.

- [ ] **Step 4: Run the tests and see them pass**

Run: `cargo test --all-features --test cloud_setup`
Expected: PASS.

- [ ] **Step 5: Commit**: `feat(setup): setup --pending, the setup's questions never answered`.

### Task 2: `setup --ask`, and the docs

**Files:**
- Modify: `src/bin/clio-memory/args.rs` (`Command::SetupAsk`, the parse, `USAGE`)
- Modify: `src/bin/clio-memory/write.rs:48-63` (`persons_only`)
- Modify: `src/bin/clio-memory/main.rs` (the dispatch arm)
- Modify: `src/bin/clio-memory/questions.rs`
- Modify: `README.md` (the command list, ~line 243)
- Modify: `docs/instalador.md:170` (### La pregunta)
- Test: `tests/cloud_setup.rs`

**Interfaces:**
- Consumes: `questions::QUESTIONS` and `questions::pending` (Task 1).
- Produces:
  - `pub fn ask(screen: &mut dyn setup_flow::Screen, env: &Env)`: each pending question's `ask`, in order, each once.
  - `args::Command::SetupAsk`, which is persons-only.

- [ ] **Step 1: Write the failing tests**
  - Add `&["setup", "--ask"]` to the list in `the_persons_orders_refuse_an_agent` (exit 1, `REFUSAL`).
  - Add this test:

```rust
#[test]
fn setup_ask_without_a_terminal_asks_and_writes_nothing() {
    let m = machine();
    fake_wrangler(&m.bin, WranglerOpts::default());
    let o = m.run(&["setup", "--ask"]);
    assert_eq!(code(&o), 0, "{}", said(&o));
    assert!(!said(&o).contains("Cloudflare"), "{}", said(&o));
    assert!(!m.data.join("cloud.json").exists());
    assert!(m.wrangler().is_empty() && cloud_calls(&m.bin).is_empty());
    let o = m.run(&["setup", "--ask", "--pending"]);
    assert_eq!(code(&o), 2, "{}", said(&o));
}
```

- [ ] **Step 2: Run the tests and see them fail**

Run: `cargo test --all-features --test cloud_setup -- setup_ask the_persons_orders`
Expected: FAIL.

- [ ] **Step 3: Implement**
  - `persons_only` gets `Command::SetupAsk => true`.
  - The arm in `main.rs`, after `persons_only` lets the order through:
    - It sets `asks = stdin.is_terminal() && stderr.is_terminal()`.
    - Only when `asks` and `machine(data)` is `Ok`, it calls `questions::ask(&mut setup_flow::Plain { asks }, &env)`.
    - It always returns `ExitCode::SUCCESS`.
  - `setup cloud --ask` stays as it is.
  - The docs:
    - In `USAGE`, add two lines:
      - `setup --pending`: «the setup's questions never answered, one id per line (today memory.cloud); asks and writes nothing».
      - `setup --ask`: «asks them, once each and only in a terminal (a person only), as `clio update` does».
    - In `instalador.md`, replace the sentence about `clio update` with: it counts them with `clio-memory setup --pending` and asks them with `clio-memory setup --ask`, only in a terminal; `setup cloud --ask` asks only this one.
    - In `README.md`, add the two orders to the command list.

- [ ] **Step 4: Run the tests and see them pass**

Run: `cargo test --all-features --test cloud_setup`
Expected: PASS.

- [ ] **Step 5: Commit**: `feat(setup): setup --ask, every pending question for clio update`.

### Task 3: Release commit v0.16.0

**Files:**
- Modify: `Cargo.toml` (`version = "0.16.0"`), `Cargo.lock`
- Modify: `docs/releases.md` (a `### v0.16.0` section before `### v0.15.0`)

**Interfaces:**
- Produces: the commit that the controller merges and tags `v0.16.0`.

- [ ] **Step 1:** Set the version to `0.16.0` and run `cargo build` (updates `Cargo.lock`).
- [ ] **Step 2:** Write the notes, in the style of the others:
  - **What setup still has to ask:** `setup --pending` lists the ids of the questions never answered (today `memory.cloud`), without asking or writing anything. `setup --ask` asks them once, only in a terminal, and is the person's (refused to an agent without `CLIO_MEMORY_AS_PERSON=1`).
  - **For hosts (Clio):** the contract of the two orders. `setup cloud --ask` stays.

  `skill/SKILL.md` does not change, so `KNOWN_SKILLS` stays.
- [ ] **Step 3:** The full check.

Run: `cargo fmt --check && cargo clippy --all-targets --all-features -- -D warnings && cargo test --all-features`
Expected: all pass, and `target/debug/clio-memory --version` says `clio-memory 0.16.0`.
- [ ] **Step 4: Commit**: `chore: release v0.16.0`. Do not tag: the controller pushes `v0.16.0` once it is merged.

---

## Clio (`/home/imontes/Projects/personal/agent/clio`)

### Task 4: Bump Clio's pins to clio-memory 0.16.0

**The controller fills `<REV>` and `<SUMS_SHA>` after the v0.16.0 release is published:**
- `<REV>` = `git -C ../clio-memory rev-list -n1 v0.16.0`.
- `<SUMS_SHA>` = `curl -fsSL https://github.com/i-montes/clio-memory/releases/download/v0.16.0/SHA256SUMS | sha256sum`.

`git stash show -p stash@{0}` holds the same change for 0.15.0, for reference. Do not pop it.

**Files:**
- Modify: `crates/clio-brain/Cargo.toml:23-27`: `rev = "<REV>"`, and the comment says `clio-memory v0.16.0`.
- Modify: `crates/clio-brain/src/memory_daemon.rs:44`: `const LIBRARY: &str = "0.16.0";`
- Modify: `crates/clio-brain/src/cli/setup/fetch.rs:48,50`: `MEMORY_VERSION = "0.16.0"`, `MEMORY_SUMS_SHA256 = "<SUMS_SHA>"`
- Modify: `Cargo.lock` (by the build)

**Interfaces:**
- Produces: Clio installs clio-memory 0.16.0, which has `setup --pending` and `setup --ask`.

- [ ] **Step 1:** Edit the four places, then run `cargo build -p clio-brain`.
- [ ] **Step 2:** Run `cargo test -p clio-brain library_is_the_pinned_version`.
Expected: PASS (`LIBRARY` equals the `Cargo.lock` version, 0.16.0).
- [ ] **Step 3: Commit**: `chore: clio-memory 0.16.0`.

### Task 5: The registry and `answers.json`, recorded by `clio setup`

**Files:**
- Create: `crates/clio-brain/src/cli/setup/questions.rs`
- Modify: `crates/clio-brain/src/cli/setup/mod.rs:10-15` (`pub mod questions;`)
- Modify: `crates/clio-brain/src/cli/setup/steps.rs`:
  - `Answers` (129-151)
  - `ask_all` (198-225)
  - `all` (227-245)
  - `ask_mcp` (334)
  - `ask_vault` (947)
  - `connected` (1020)
  - `ask_model` (1027)
  - `ask_judge` (1145)
- Test: `crates/clio-brain/src/cli/setup/tests.rs`

**Interfaces:**
- Produces, in `questions.rs`:
  - `#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)] pub struct Record { pub answer: String, pub version: String, #[serde(default, skip_serializing_if = "Vec::is_empty")] pub seen: Vec<String> }`
  - `Record::new(answer: impl Into<String>) -> Record`, with `version = env!("CARGO_PKG_VERSION")`. The `seen` field is the catalog server names the `mcp` question showed.
  - `pub struct Question { pub id: &'static str, pub step: Step, pub pending: fn(&Dirs) -> bool, pub ask: fn(&mut Run<'_>) -> Option<Record> }`
  - `pub const QUESTIONS: [Question; 4]`: `vault` (Step::Vault), `model` (Step::Model), `judge` (Step::Judge), `mcp` (Step::Mcp), in that order.
  - `pub fn load(dirs: &Dirs) -> BTreeMap<String, Record>`. A missing file or one it cannot parse gives an empty map.
  - `pub fn note(dirs: &Dirs, said: Vec<(&'static str, Record)>)`. It merges into `load`, and writes with `crate::cli::write_private` (0600). It does nothing when `said` is empty or `dirs.data` is not a folder. It ignores write errors (an unrecorded answer is asked again).
  - `pub fn pending(dirs: &Dirs) -> Vec<&'static str>`: Clio's own pending ids.
- Produces, in `steps.rs`:
  - `pub(super) fn connected(dirs: &Dirs) -> Option<&'static Connector>`. `Run::connected` calls it.
  - `Answers.said: Vec<(&'static str, questions::Record)>`, `pub(super)`.
  - `ask_vault`, `ask_model`, `ask_judge` and `ask_mcp` become `pub(super) fn …(&mut self) -> Option<String>`.
- The `ask_*` contract:
  - They return `Some` only when the person answered through `self.ui.ask`.
  - They return `None` when nothing was asked (flags, `--yes`, a guard) or when the first `ui.ask` returned `None`.
- The values each `ask_*` returns:

  | Question | Answered | Returns |
  |---|---|---|
  | `vault` (new vault) | a passphrase | `"yes"` |
  | `vault` (new vault) | an empty passphrase | `"later"` |
  | `vault` (opening an existing vault) | anything | `None` (that vault is configured) |
  | `model` | `Choice(0..=2)` | `c.name` (also when the key or the sign-in is left for later) |
  | `model` | `Choice(3)` | `"later"` |
  | `judge` | `Choice(0)` | `"later"` |
  | `judge` | `Choice(1)` with a URL given | `"yes"` |
  | `judge` | `Choice(1)` with the URL left | `None` |
  | `mcp` | some servers ticked | their names, joined by `,` |
  | `mcp` | none ticked | `"no"` |

  The `mcp` entry's `ask` fills `seen` with the `mcp_servers::offered(&r.dirs)` names, taken before it asks.
- The `pending` functions:
  - `vault`: not in `load`, **and** `dirs.runtime.is_some()`, **and** `vault::state(dirs) == State::Missing`.
  - `model`: not in `load`, **and** `connected(dirs).is_none()`, **and** (`vault::unlocked(dirs).is_ok()` or vault is pending).
  - `judge`: not in `load`, **and** `!Config::load(dirs).is_ok_and(|c| c.jev.enabled)`, **and** (`vault::unlocked(dirs).is_ok()` or vault is pending).
  - `mcp`: `cfg!(target_os = "linux")`, **and** some `offered(dirs)` name is not in `load(dirs)["mcp"].seen`.
- What `ask_all` and `all` do:
  - `ask_all` asks through the registry: for each `q` in `QUESTIONS` whose `q.step` is in `steps`, `(q.ask)(self)`. A `Some(rec)` is pushed to `self.answers.said`. The sudo moment comes last, as today.
  - `Run::all` ends with `questions::note(&self.dirs, take(&mut self.answers.said))`.

- [ ] **Step 1: Write the failing tests** in `tests.rs`, with `FakeUi` and `run_on`. First create `dirs(home).data`.

```rust
#[test]
fn what_the_person_answers_is_noted_once_and_a_left_question_is_not() {
    // answers: vault Secret(PASS), model Choice(3), judge Choice(0), mcp Checks(all false)
    // r.ask_all(&[Step::Vault, Step::Model, Step::Judge, Step::Mcp]); r.all(&[]);
    let a = questions::load(&d);
    assert_eq!(a["vault"].answer, "yes");
    assert_eq!(a["model"].answer, "later");
    assert_eq!(a["judge"].answer, "later");
    assert_eq!(a["mcp"].answer, "no");
    assert_eq!(a["mcp"].seen, offered_names);
    assert_eq!(a["vault"].version, env!("CARGO_PKG_VERSION"));
    assert_eq!(crate::cli::mode(&d.data.join("answers.json")), Some(0o600));
    // the vault is still Missing (no step ran) but answered: nothing is pending
    assert!(questions::pending(&d).is_empty());
    // A second home where every question is left (FakeUi with no answers):
    // after ask_all + all(&[]), answers.json does not exist.
}

#[test]
fn a_question_is_pending_only_while_it_could_be_asked() {
    // fresh home: ["vault", "model", "judge", "mcp"] on Linux (no "mcp" elsewhere)
    // vault noted "later" (questions::note): model and judge are no longer pending
    // a vault.bin present and no vault running: "vault", "model", "judge" are not pending
    // mcp noted with seen = all offered but one: "mcp" is pending; with all: not
    // answers.json = "{not json": load is empty, pending is as for a fresh home
}
```

- [ ] **Step 2: Run the tests and see them fail**

Run: `cargo test -p clio-brain --bin clio -- setup::tests::what_the_person setup::tests::a_question_is`
Expected: FAIL (`questions` not defined).

- [ ] **Step 3: Implement** `questions.rs` and the `steps.rs` changes, as in the Interfaces block. The existing setup tests must keep passing unchanged. In particular, `the_mcp_checklist_comes_first…` and `web_search_comes_ticked…` still see the same questions in the same order.

- [ ] **Step 4: Run the tests and see them pass**

Run: `cargo test -p clio-brain --bin clio setup::`
Expected: PASS.

- [ ] **Step 5: Commit**: `feat(setup): every question has an id, and what the person answers is noted in answers.json`.

### Task 6: `Plain` asks in a terminal, line by line

**Files:**
- Modify: `crates/clio-brain/src/cli/setup/mod.rs:320-437` (`Plain`)
- Modify: `crates/clio-brain/src/cli/setup/text.rs` (two entries)
- Test: `crates/clio-brain/src/cli/setup/tests.rs`

**Interfaces:**
- Produces:
  - `Plain.asks: bool` is a new `pub` field. `Plain::new` sets it to `false`, so `--yes` and the update's steps still ask nothing but a secret.
  - `pub(super) fn line_answer(q: &Ask, line: &str) -> Option<Answer>`. `None` means the line is not an answer: the same question is shown again.
- How `line_answer` reads a line:
  - `Choice`: `""` is `default`. `"n"` (1-based, within the options) is `Choice(n-1)`.
  - `Text`: `""` is `value`. Anything else is the trimmed line.
  - `Checks`: `""` keeps `checked`. `"0"` is all `false`. A list of numbers separated by spaces or commas, all within the options, ticks exactly those.
- How `Plain::ask` uses it, when `self.asks && stdin.is_terminal()` and the question is a `Choice`, `Text` or `Checks`:
  - It prints the title, the lines and the numbered options to stderr, through `text::say` (`Checks` shows `[x]` and `[ ]`).
  - The prompts are `M::AskNumber` and `M::AskTicks`.
  - It reads one line from stdin. EOF (`read_line` returns `Ok(0)`) returns `None`.
  - `Secret` keeps its current path.
- The new texts:
  - `AskNumber: "Número [{}]: ", "Number [{}]: "`
  - `AskTicks: "Números a marcar, separados por espacios (Enter: como están; 0: ninguno): ", "Numbers to tick, separated by spaces (Enter: as they are; 0: none): "`

- [ ] **Step 1: Write the failing test**

```rust
#[test]
fn a_line_answers_a_choice_a_text_or_a_checklist() {
    let choice = Ask::Choice { title: "t".into(), lines: vec![], options: vec!["a".into(), "b".into(), "c".into()], default: 1 };
    assert!(matches!(super::line_answer(&choice, ""), Some(Answer::Choice(1))));
    assert!(matches!(super::line_answer(&choice, " 3 "), Some(Answer::Choice(2))));
    assert!(super::line_answer(&choice, "4").is_none() && super::line_answer(&choice, "x").is_none());
    let checks = Ask::Checks { title: "t".into(), lines: vec![], options: vec!["a".into(), "b".into(), "c".into()], checked: vec![true, false, false] };
    assert!(matches!(super::line_answer(&checks, ""), Some(Answer::Checks(v)) if v == [true, false, false]));
    assert!(matches!(super::line_answer(&checks, "0"), Some(Answer::Checks(v)) if v == [false, false, false]));
    assert!(matches!(super::line_answer(&checks, "2, 3"), Some(Answer::Checks(v)) if v == [false, true, true]));
    assert!(super::line_answer(&checks, "9").is_none());
    let text = Ask::Text { title: "t".into(), lines: vec![], label: "URL".into(), value: "https://x".into(), error: None };
    assert!(matches!(super::line_answer(&text, ""), Some(Answer::Text(u)) if u == "https://x"));
    assert!(matches!(super::line_answer(&text, " https://y "), Some(Answer::Text(u)) if u == "https://y"));
}
```

- [ ] **Step 2: Run the test and see it fail**

Run: `cargo test -p clio-brain --bin clio setup::tests::a_line_answers`
Expected: FAIL.

- [ ] **Step 3: Implement** `line_answer`, `Plain.asks` and the two `M` entries.

- [ ] **Step 4: Run the tests and see them pass**

Run: `cargo test -p clio-brain --bin clio setup::`
Expected: PASS, including `every_entry_is_in_both_languages…` and `every_entry_has_an_ascii_form`.

- [ ] **Step 5: Commit**: `feat(setup): the plain lines ask a choice, a text or a checklist in a terminal`.

### Task 7: The pieces: count with `--pending`, ask with `--ask`

**Files:**
- Modify: `crates/clio-brain/src/cli/setup/questions.rs`
- Test: `crates/clio-brain/src/cli/setup/tests.rs`

**Interfaces:**
- Produces:
  - `pub fn count_pieces(dirs: &Dirs) -> usize`
  - `pub fn ask_pieces(dirs: &Dirs)`
- Behavior:
  - The pieces are `const PIECES: [&str; 1] = ["clio-memory"]`, each at `dirs.home.join(".local/bin").join(name)`. Add the comment `shortcut: every piece gets clio-memory's variables; a second piece brings its own`.
  - Counting runs `clio_core::child::command(bin).args(["setup", "--pending"]).env("CLIO_MEMORY_DATA", &dirs.data)`, with stdin and stderr null, through `.output()`. It counts only on exit 0, and only the lines that are ids: 1 to 64 bytes of `[a-z0-9._-]`. A failure to start counts 0.
  - Asking happens only for a piece whose count is > 0. It runs `clio_core::child::command_foreground(bin).args(["setup", "--ask"])` with these settings, then `.status()`, ignoring the result:
    - `.env("CLIO_MEMORY_DATA", &dirs.data)`
    - `.env("CLIO_MEMORY_AS_PERSON", "1")`. clio-memory takes `clio` for an agent; the person is at this terminal.
    - `.stdin(Stdio::inherit())`
  - `ask_pieces` does not check for a terminal: its caller does.

- [ ] **Step 1: Write the failing test.** A fake `home/.local/bin/clio-memory` made with `script(...)`:

```sh
echo "$* $CLIO_MEMORY_DATA ${CLIO_MEMORY_AS_PERSON:-}" >> "$(dirname "$0")/calls.log"
[ -f "$(dirname "$0")/fail" ] && exit 2
case "$2" in --pending) printf 'memory.cloud\nnot an id!\n\nother.one\n';; esac
```

```rust
#[test]
fn a_piece_is_counted_by_its_ids_and_asked_as_the_person() {
    // no binary: count_pieces == 0, and ask_pieces runs nothing
    // with the fake: count_pieces == 2
    // ask_pieces: calls.log has "setup --ask <data> 1", and every --pending line has "<data>"
    // with <bin>/fail: count_pieces == 0, and ask_pieces adds no "setup --ask" line
}
```

- [ ] **Step 2: Run the test and see it fail**

Run: `cargo test -p clio-brain --bin clio setup::tests::a_piece_is_counted`
Expected: FAIL.

- [ ] **Step 3: Implement** `count_pieces` and `ask_pieces`, as in the Interfaces block.

- [ ] **Step 4: Run the test and see it pass**

Run: `cargo test -p clio-brain --bin clio setup::tests::a_piece_is_counted`
Expected: PASS.

- [ ] **Step 5: Commit**: `feat(setup): the pieces' questions, counted and asked through their own binary`.

### Task 8: `clio update` asks what is pending, or says how many are left

**Files:**
- Modify: `crates/clio-brain/src/cli/setup/steps.rs` (`Run::ask_pending`)
- Modify: `crates/clio-brain/src/cli/setup/questions.rs` (`after_update`)
- Modify: `crates/clio-brain/src/cli/setup/text.rs` (`QuestionsLeft`)
- Modify: `crates/clio-brain/src/cli/update.rs:1-3` (the module doc) and `17-96` (`run`)
- Modify: `README.md:39`, and `docs/usage.md:477` and `docs/usage.md:761`. Each now says that `clio update` asks, in a terminal, only the questions never answered, and installs a catalog server only on that yes.
- Test: `crates/clio-brain/tests/setup.rs`

**Interfaces:**
- Consumes:
  - `QUESTIONS`, `pending`, `note` (Task 5)
  - `Plain.asks` (Task 6)
  - `count_pieces`, `ask_pieces` (Task 7)
- Produces:
  - `pub fn ask_pending(&mut self) -> Vec<Step>` on `Run`:
    - For each `q` in `QUESTIONS`, evaluated just before it is asked: if `(q.pending)(&self.dirs)`, then `(q.ask)(self)`. A `Some(rec)` goes to `said`, and `q.step` goes to the result.
    - Then, if `!self.answers.packages.is_empty()`, it runs the sudo moment into `answers.system` and puts `Step::System` first.
  - `pub fn after_update(dirs: &Dirs, lang: Lang, terminal: bool)` in `questions.rs`.
  - `M::QuestionsLeft: "Hay preguntas nuevas ({}): corre «clio update» en una terminal.", "There are new questions ({}): run `clio update` in a terminal."`
- What `after_update` does:
  - With `terminal`, and only when `Opts::here()` is `Ok` (with `update = false`, so `mcp()` does not repeat `mcp_update` and the timer is not touched):
    1. It makes a `Plain::new(lang, vec![])` with `asks = true`, builds a run with `run_with(dirs, lang, Sys::from_env(), Pins::from_env(), opts, &mut ui)`, calls `steps = r.ask_pending()`, takes `r.answers` and drops the run.
    2. It sets `ui.rows` to the steps' labels, builds a second run with those answers, and calls `all(&steps)` and then `sign_in(&steps)`.
    3. It calls `ask_pieces(dirs)`.
  - Always, last: with `n = pending(dirs).len() + count_pieces(dirs)`, it prints `M::QuestionsLeft` with `n` when `n > 0`.
- The change in `update.rs`:
  - After the `UpdateNone` line, it calls `after_update(dirs, lang, stdin.is_terminal() && stderr.is_terminal())`. That happens on every path except the one that `reexec`s, where the new binary asks.
  - The exit code stays `i32::from(failed)`.

- [ ] **Step 1: Write the failing tests** in `tests/setup.rs`.
  - In `Fx::pins`, the fake clio-memory's body becomes the one below. It logs outside `HOME`, because the tree tests compare `HOME`.

```sh
#!/bin/sh
L="$(dirname "$0")/../../../memory-calls.log"
case "$1 $2" in
  "--version "*) echo clio-memory 0.14.0 ;;
  "setup --pending") echo "pending $CLIO_MEMORY_DATA" >> "$L"; [ -f "$L.asked" ] || echo memory.cloud ;;
  "setup --ask") echo "ask $CLIO_MEMORY_DATA ${CLIO_MEMORY_AS_PERSON:-}" >> "$L"; touch "$L.asked" ;;
esac
```

  - Add this test:

```rust
#[test]
fn update_without_a_terminal_asks_nothing_and_says_how_many_are_left() {
    let f = Fx::new();
    assert!(f.setup(&["--no-model"]).status.success());
    let o = f.clio(&["update"]); // stdin is null
    let out = all(&o);
    assert!(o.status.success(), "{out}");
    assert!(out.contains("There are new questions (") && out.contains("run `clio update` in a terminal."), "{out}");
    assert!(!f.data().join("answers.json").exists());
    let calls = std::fs::read_to_string(f.p("memory-calls.log")).unwrap();
    assert!(calls.contains(&format!("pending {}", f.data().display())), "{calls}");
    assert!(!calls.contains("ask "), "{calls}");
}

#[test]
fn update_in_a_terminal_asks_each_new_question_once() {
    // Run `clio update` in a pty, with a new inline Python const PTY_ANSWERS. It is like PTY, but:
    // the child keeps the pty as stdin; cfg has "args" and "say": [[expect, send], ...];
    // it prints {"code", "out"}.
    // say: ["Which model will Clio use?", "4\n"],
    //      ["The judge reads outside text before the model does.", "1\n"],
    //      ["Which MCP servers do you want?", "0\n"] (that one only on Linux)
    // assert: code 0
    // assert: answers.json has model "later", judge "later", and (Linux) mcp "no" with seen not empty
    // assert: memory-calls.log has "ask <data> 1" once
    // assert: out does not contain "new questions"
    // A second `clio update` in the pty asks nothing (`say` is empty) and exits 0.
}
```

- [ ] **Step 2: Run the tests and see them fail**

Run: `cargo test -p clio-brain --test setup update_`
Expected: the two new tests FAIL. `update_keeps_the_persons_data_byte_for_byte…` still passes.

- [ ] **Step 3: Implement** `ask_pending`, `after_update`, `QuestionsLeft`, the call in `update.rs` and the three doc sentences.

- [ ] **Step 4: Run the tests and see them pass**

Run: `cargo test -p clio-brain --test setup && cargo test -p clio-brain --bin clio setup::`
Expected: PASS.

- [ ] **Step 5: Commit**: `feat(update): the questions never answered, asked once in a terminal`.

### Task 9: `clio doctor` says how many questions are pending

**Files:**
- Modify: `crates/clio-brain/src/cli/doctor.rs` (a `questions_line` fn, called in `collect_live` right after `memory_report(&mut o, dirs)` at line 1058)
- Test: `crates/clio-brain/src/cli/doctor.rs` (its `tests` module)

**Interfaces:**
- Consumes: `setup::questions::{pending, count_pieces}` (Tasks 5 and 7).
- Produces: `fn questions_line(o: &mut Report, dirs: &Dirs)`. When `n > 0`, it says `Level::Warn`, `format!("pending questions: {n} (run `clio update` in a terminal)")`, with the hint `Some("clio update".into())`. When `n == 0`, it says nothing.

- [ ] **Step 1: Write the failing test.** It uses a `Dirs` on a tempdir, built as the module's other tests build theirs, with `runtime: Some(<missing folder>)`:

```rust
#[test]
fn doctor_counts_the_questions_never_answered() {
    let mut o = Report::default();
    questions_line(&mut o, &dirs); // fresh: "vault" is pending (no vault file)
    assert!(o.checks.iter().any(|c| c.level == Level::Warn && c.msg.starts_with("pending questions: ")
        && c.msg.ends_with("(run `clio update` in a terminal)")), "{:?}", o.checks);
    // note "vault" later, and "mcp" with seen = every offered name (questions::note)
    let mut o = Report::default();
    questions_line(&mut o, &dirs);
    assert!(o.checks.is_empty(), "{:?}", o.checks);
}
```

- [ ] **Step 2: Run the test and see it fail**

Run: `cargo test -p clio-brain --bin clio doctor::tests::doctor_counts`
Expected: FAIL.

- [ ] **Step 3: Implement** `questions_line` and its call in `collect_live`.

- [ ] **Step 4: Run the full check**

Run: `cargo fmt --all --check && cargo clippy --workspace --all-targets --all-features -- -D warnings && cargo test -p clio-brain`
Expected: PASS.

- [ ] **Step 5: Commit**: `feat(doctor): the number of setup questions never answered`.
