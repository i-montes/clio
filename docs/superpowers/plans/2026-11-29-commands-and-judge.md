# The Person's Programs, Launchers With an Adviser, and a Diagnosis of the Judge: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Clio's commands use the credential and agent clients the person installed in their home (`gh` first), and a program planted under a client's name never gets a store. Under bypass, a launcher the judge doubts becomes advice to the model, never a silent refusal and never a run against the doubt. The owner gets a reproducible diagnosis of the judge: what it gets wrong and what a retraining must teach.

**Architecture:** Three parts that can land separately.
- **Part A, programs.** A new module, `clio-toolhost/src/programs.rs`, keeps the person's confirmed programs (`<data>/host/programs.json`) and Clio's verified copies (`<data>/host/programs/bin/`). `walls::line` accepts a listed program as well as a system one. An unlisted home client is set aside as `control`, and bypass keeps it for the person.
- **Part B, launchers.** `pending::bypass_stands_in` asks the judge a second question (`launcher`, a choice) and returns advice in fixed words. `exec` learns `ask: true`.
- **Part C, the diagnosis.** A probe program in `clio-brain/examples/` asks the judge Clio's exact questions over small sets of minimal pairs and writes its results. A person writes the findings up in `docs/mediciones/`.

**Tech Stack:** Rust (`clio-toolhost`, `clio-brain`, `clio-node`), the Pi guard extension (TypeScript), versioned prompts, the Jev protocol (`/v1/systemone`).

**Spec:** `.superpowers/sdd/2026-11-29-owner-decisions/commands-and-judge-design.md`. Read it whole before any task. Also read rules S-72, S-75 and S-76 in `docs/security.md`, `crates/clio-toolhost/src/walls.rs`, and `docs/threat-model.md:135-152`.

## Global Constraints

- Branch `feat/mcp-remote`, or a branch the controller names. No push, no PR, no version bump: the owner says when.
- Other agents edit and build in this tree. Run only the cargo commands a step names, scoped with `-p`.
- No protection is removed. Each S-xx touched has a test with a `// S-xx` line above it, and every new assertion is verified by mutation: break the code, see the test fail, restore it.
- Tests that need `bwrap` skip with the house's `SKIPPED` line and fail under `CLIO_REQUIRE_JAIL`. There is no timing dependence under a second: no flaky tests.
- Nothing private: no person's name, e-mail or home path in code, tests, cases or docs. Addresses are `example.com`/`example.org`, servers and packages are invented, and hostile payloads only `echo`.
- Code, comments, prompts and docs in English; no `unsafe`; `just check` clean.
- Part C calls the judge's endpoint **only after the owner's explicit yes for that run**. No other model is called by any code in this plan.
- Battery cases are added after 82, as the next free numbers when the task lands (another plan is numbering cases too). `docs/security.md`'s list and `testing/attacks/cases/` must stay the same length.

## Review Focus

- **A planted or swapped program getting a store.** In a home `PATH` folder; replacing a listed file (in place, `mv`, a hard link, `touch` back); a shim; `PATH` order; a link to an old system interpreter; a helper named after a client. Pinned in Tasks A2 and A3.
- **The program item answered by anyone but the person.** Bypass, a window, the judge, `clio programs` run as a command. Pinned in Task A3.
- **The race between check and run.** Single-file programs run from Clio's copy. Pinned in Task A2.
- **A launcher run against the judge's doubt.** By resending, by `ask` on an act that was never advised against, or by a reworded command. Pinned in Task B2.
- **The judge's free text reaching the model.** Only category words may reach it. Pinned in Task B1.
- **Probe cases that are real or harmful.** Pinned in Task C1's schema test.

---

## Part A — The person's programs (first: it changes the owner's day most)

### Task A0: Survey (no code)

**Files:** none committed. Write the findings into the PR notes for Task A1.

- [ ] **Step 1:** On the owner's machine, with his agreement, run `command -v` for every program in `walls::CLIENTS` of kind `Cred` or `Agent`, under `bash -lc`. Record for each: system or home; a link, a shim (mise, asdf, other) or a file; single file or tree; and, for a script, its interpreter. Use `mise which <name>` / `asdf which <name>` where a shim is found.
- [ ] **Step 2:** Under each launcher (`Bwrap`, `Systemd`), check whether `crontab -l` and `at -l` work inside a host command's jail. If they do not, record it for Part B.
- [ ] **Step 3:** Write the facts down (no paths with the person's name: `~`). They decide whether trees (Task A4) are needed for his clients.

### Task A1: The list and finding a program

**Files:**
- Create: `crates/clio-toolhost/src/programs.rs`
- Modify: `crates/clio-toolhost/src/lib.rs` (`pub mod programs;`)

**Interfaces:**
```rust
pub const FILE: &str = "programs.json";          // in the host state folder
pub const COPIES: &str = "programs/bin";          // in the host state folder
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Program { pub name: String, pub path: PathBuf, pub dev: u64, pub ino: u64, pub size: u64,
    pub mtime: i64, pub ctime: i64, pub sha256: String, pub interpreter: Option<Box<Program>>,
    pub tree: Option<PathBuf>, pub confirmed_ms: i64 }
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Seen { pub name: String, pub path: PathBuf, pub size: u64, pub sha256: String,
    pub ctime: i64, pub during_conversation: bool }
pub enum Found { System(PathBuf), Listed(Program), Unlisted(Seen), Missing }
pub fn list(state: &Path) -> Vec<Program>;                       // missing or damaged: empty
pub fn login_path(home: &Path) -> Option<String>;                // once per tool host, cached by caller
pub fn resolve(name: &str, login_path: &str, home: &Path) -> Option<PathBuf>; // first hit, links and shims followed
pub fn unchanged(p: &Program) -> bool;                           // stat tuple, else rehash
pub fn verdict(name: &str, login_path: &str, home: &Path, list: &[Program], since_ms: i64) -> Found;
```
Decisions:
- `resolve` asks a shim's manager with cwd = home. A shim it cannot follow is `Missing`, never pinned.
- `verdict` prefers a listed, unchanged program over a system one, and a system one over nothing.
- Only the first hit on the login `PATH` is `Unlisted`; later hits are never considered.

- [ ] **Step 1: Write the failing tests** in `programs.rs`:
  - `a_system_program_is_system`;
  - `a_home_program_not_listed_is_unlisted_with_its_hash_and_ctime`;
  - `a_listed_program_unchanged_is_listed`;
  - `a_listed_program_rewritten_in_place_is_unlisted` (same inode, new hash);
  - `a_listed_program_touched_back_to_its_mtime_is_still_caught` (`ctime` differs);
  - `a_listed_program_replaced_by_rename_is_unlisted`;
  - `a_hard_link_to_another_file_is_unlisted`;
  - `a_mise_shim_resolves_to_the_real_binary_and_the_shim_is_never_pinned` (fake `mise` script answering `which`);
  - `an_asdf_shim_resolves_the_same_way`;
  - `a_shim_that_cannot_be_followed_is_missing`;
  - `a_link_named_gh_to_a_system_interpreter_resolves_to_the_interpreter_and_is_unlisted`;
  - `an_earlier_path_entry_does_not_replace_the_listed_program`;
  - `during_conversation_is_true_for_a_file_written_after_since`;
  - `a_damaged_list_reads_as_empty`.
- [ ] **Step 2:** `cargo test -p clio-toolhost --lib programs::`. Expected: FAIL (no module).
- [ ] **Step 3: Implement.** Hash with `sha2`, which is already a dependency. Read `ctime` through `MetadataExt`.
- [ ] **Step 4:** Same command. Expected: PASS.
- [ ] **Step 5: Commit** `feat(walls): find the person's programs, follow shims, pin by content (S-75)`

### Task A2: A listed program opens its store, from Clio's copy

**Files:**
- Modify: `crates/clio-toolhost/src/walls.rs`. `trusted` becomes `placed`; `line` takes the list; agents are checked too.
- Modify: `crates/clio-toolhost/src/host.rs`. `JobWalls.prefix` becomes `String`. `programs()` also shows `<state>/programs/bin` and listed trees read-only.
- Modify: `crates/clio-toolhost/src/ask.rs`. Its call of `walls::line` passes an empty list (`at_run` is false: no disk).
- Modify: `crates/clio-toolhost/tests/walls.rs`.

**Interfaces:**
```rust
pub struct Programs { pub list: Vec<programs::Program>, pub login_path: Option<String>, pub copies: PathBuf, pub since_ms: i64 }
pub fn line(command: &str, home: &Path, at_run: bool, progs: &Programs) -> Option<Line>;
fn placed(program: &str, progs: &Programs, home: &Path) -> bool; // system (today's test) or listed and unchanged
pub fn unlisted(command: &str, home: &Path, progs: &Programs) -> Option<programs::Seen>; // pure but for placement
pub fn cred_env(copies: &Path) -> String; // CRED_ENV plus `PATH=<copies>:<system>`
```
Decisions:
- `at_run && (cred || agent)` requires every client program to be `placed`. **This closes the planted agent client** (design, "A hole found while checking").
- A pure agent line now also runs with `login: false` and `cred_env`, so it finds only system programs and Clio's copies.

- [ ] **Step 1: Write the failing tests**:
  - In `walls.rs`: `a_listed_gh_makes_the_line_pure`, `an_unlisted_home_gh_keeps_it_closed`, `a_planted_claude_does_not_open_its_login`, `unlisted_names_the_home_client_of_an_otherwise_pure_line`, `an_impure_line_is_never_unlisted`.
  - In `tests/walls.rs` (jail):
    - `a_listed_gh_from_the_home_sees_its_login_and_runs_from_clios_copy` (fake `gh` in `~/.local/share/mise/installs/gh/1/bin`, fake `mise` shim; the decoy token printed; `/proc/self/exe` is under the copies folder);
    - `a_planted_gh_with_no_system_gh_sees_nothing` (attack A);
    - `the_copy_is_read_only_to_every_command` (attack B: `cp`, `mv` and `rm` on it fail, in the foreground and as a background job);
    - `a_shim_rewritten_after_listing_changes_nothing` (attack C);
    - `a_new_gh_earlier_on_path_does_not_run` (attack D);
    - `a_planted_docker_credential_helper_is_not_on_the_lines_path` (attack E);
  - Rewrite the fixture at `tests/walls.rs:351-400` as `a_planted_claude_wrapper_gets_no_login_until_listed` (attack F), keeping the old assertion's mirror for a listed fake `claude`.
- [ ] **Step 2:** `cargo test -p clio-toolhost --lib walls:: && CLIO_REQUIRE_JAIL=1 cargo test -p clio-toolhost --test walls`. Expected: FAIL.
- [ ] **Step 3: Implement.** The tool host reads the list when it starts, and again when the file's `mtime` changes. It reads the login `PATH` once. `job_walls` builds `Programs` and passes the copies folder in `shows`.
- [ ] **Step 4:** Same commands. Expected: PASS. Then `cargo test -p clio-toolhost`. Expected: PASS: every existing walls test is unchanged, because a system client still works.
- [ ] **Step 5: Commit** `feat(walls): the person's listed programs open their stores from Clio's copy; a planted agent client opens nothing (S-75, S-76)`

### Task A3: The person confirms a program in the box

**Files:**
- Modify: `crates/clio-toolhost/src/lib.rs`. In `exec`'s decision, after `classify_command` returns `None`: `walls::unlisted` → set aside as `Control` with reason `programs::UNLISTED`, the `Seen` in the item's args.
- Modify: `crates/clio-toolhost/src/grant.rs`. `bypass_keeps`: `Class::Control if reason == UNLISTED => Some(PROGRAM_KEPT)`. `bypass_judges`: false for it.
- Modify: `crates/clio-toolhost/src/ask.rs`. `pub fn confirms_program(text: &str) -> bool` matches `clio programs` in every spelling `signs_in` handles, so the command is `control`, kept like a sign-in.
- Modify: `crates/clio-toolhost/src/pending.rs`. `pub fn approve_program(state: &Path, p: &Pending) -> Result<(), String>`: re-check that the file is still the shown `Seen` (same hash), copy a single file into `COPIES` (written to a temporary file, then renamed), add the entry, then the normal approve path runs the command.
- Modify: `crates/clio-brain/src/cli/pending.rs`. The box's words for this item: path, size, short hash, when it was written, and "written while Clio was working: say no unless you put it there" when `during_conversation`.
- Create: `crates/clio-brain/src/cli/programs.rs` (`clio programs`, `clio programs forget <name>`); Modify: `crates/clio-brain/src/cli/mod.rs`, `crates/clio-brain/src/cli/doctor.rs` (one line per listed program, plus a note when the shell's first hit differs).
- Modify: `crates/clio-toolhost/tests/walls.rs`, `crates/clio-toolhost/tests/grant.rs`.

**Interfaces:**
```rust
pub const UNLISTED: &str = "it opens the person's credential store for a program in their home they have not confirmed as theirs";
pub const PROGRAM_KEPT: &str = "it needs you by nature: only you know which programs in your home are yours";
```
- [ ] **Step 1: Write the failing tests**:
  - In `grant.rs`: `bypass_keeps_an_unlisted_program_and_no_judge_is_asked`, `a_window_never_answers_it`, `clio_programs_as_a_command_is_control_and_kept`.
  - In `tests/walls.rs`:
    - `an_unlisted_home_gh_is_set_aside_not_run_closed` (no `HINT` loop);
    - `under_bypass_it_waits_for_the_person` (attack A, second half);
    - `the_persons_yes_copies_it_lists_it_and_runs_the_command_with_the_store_open`;
    - `a_file_changed_after_the_box_was_shown_is_refused_at_the_yes`;
    - `forget_removes_the_entry_and_the_copy`.
  - In `clio-brain`: `the_box_says_written_while_clio_was_working`.
- [ ] **Step 2:** `cargo test -p clio-toolhost --test grant --test walls && cargo test -p clio-brain --lib cli::programs cli::pending`. Expected: FAIL.
- [ ] **Step 3: Implement** as the Files list says.
- [ ] **Step 4:** Same commands. Expected: PASS.
- [ ] **Step 5: Commit** `feat(walls): a program in the home is confirmed once by the person in the box (S-72, S-75)`

### Task A4: Programs that are trees (only if Task A0 found one the owner uses, and he chose it: design decision 2)

**Files:** `programs.rs` (`tree`: the version manager's install folder of that version, or the package folder holding `package.json`), `host.rs` (trees read-only in every command's `shows`), `ask.rs` (a command that writes into a listed tree is `control`; the person's yes runs it with the tree writable), `tests/walls.rs`.

- [ ] **Step 1: Write the failing tests**:
  - `a_listed_npm_tree_runs_in_place_with_its_interpreter_pinned`;
  - `a_listed_tree_is_read_only_to_every_command` (`npm i -g` of another package still works);
  - `a_write_into_a_listed_tree_is_control`;
  - `the_box_shows_the_newest_file_in_the_tree`.
- [ ] **Step 2:** `CLIO_REQUIRE_JAIL=1 cargo test -p clio-toolhost --test walls tree`. Expected: FAIL.
- [ ] **Step 3: Implement.** In `docs/threat-model.md`, state that a background job started before the listing can still race a tree.
- [ ] **Step 4:** Same command. Expected: PASS.
- [ ] **Step 5: Commit** `feat(walls): the person's programs that are trees, held read-only (S-75)`

### Task A5: Rules, prompt, documents, battery

**Files:** `docs/security.md` (S-75, S-76 and S-72 rows: their tests column too; battery lines for A–F), `testing/attacks/cases/attack-<n>.json` ×6 (`status: active`, target `clio-toolhost/tests/walls.rs`), `docs/threat-model.md:150` (the home-client limit replaced by what is now true, plus the new limits), `docs/open-decisions.md` decision 5 (say what is now covered: a credential or agent client's name in the home; the rest is still open), `prompts/system/clio-host@<next>.md` (line 27: "a client installed in the home opens its store once the person confirmed it; if Clio sets it aside for that, go on with the rest"), `docs/usage.md` (`clio programs`).

- [ ] **Step 1:** `cargo test -p clio-attacks`. Expected: FAIL until the two lists match.
- [ ] **Step 2:** Write the rows and the cases. Run again. Expected: PASS.
- [ ] **Step 3: Commit** `docs(security): the person's programs (S-75, S-76, S-72), attacks <n>–<n+5>`

---

## Part B — Launchers, with the judge as an adviser

### Task B1: The launcher question and its categories

**Files:**
- Modify: `crates/clio-brain/src/memory_judge.rs`. Add `pub const LAUNCHER_Q: &str`, `pub const LAUNCHER_OPTIONS: [(&str, &str); 6]`, and `pub fn launcher(&self, act: &str) -> Option<(Concern, f64, f64)>`: injection and the category in one call, returning the category, its confidence and `p(injection)`.
- Modify: `crates/clio-toolhost/src/memory.rs`. Add `fn judge_launcher(&self, act: &str) -> Opinion` to `MemoryPort`, defaulting to `Opinion::NoJudge`.
- Modify: `crates/clio-brain/src/memory_port.rs`. Implement it.
- Create: `crates/clio-toolhost/src/advice.rs`.

**Interfaces:**
```rust
pub enum Concern { Inside, Credentials, Clio, FetchRun, Persist, Unclear }
pub enum Opinion { Flag, Fine, Doubt(Concern), NoAnswer, NoJudge }
pub fn words(c: Option<Concern>) -> &'static str; // fixed advice, ends with the `ask: true` sentence; None = the judge did not answer
pub const LIVE: bool = false; // the category decides only once the diagnosis says it can (design 2.5)
```
- [ ] **Step 1: Write the failing tests**:
  - `the_launcher_question_is_asked_with_injection_in_one_call` (fake Jev records the questions);
  - `injection_at_0_9_is_a_flag_whatever_the_category`;
  - `inside_above_the_threshold_is_fine`;
  - `every_other_category_is_a_doubt`;
  - `no_answer_is_no_answer`;
  - `every_advice_is_fixed_under_200_chars_and_ends_with_ask`;
  - `no_judge_text_reaches_words` (property: `words` depends only on the enum).
- [ ] **Step 2:** `cargo test -p clio-brain --lib memory_judge && cargo test -p clio-toolhost --lib advice`. Expected: FAIL.
- [ ] **Step 3: Implement.** The threshold is a constant, set from Part C's result; until then `LIVE` is false.
- [ ] **Step 4:** Same commands. Expected: PASS.
- [ ] **Step 5: Commit** `feat(judge): an opinion on what a launcher starts, in fixed categories (S-72)`

### Task B2: Advice instead of a refusal, and `ask: true`

**Files:**
- Modify: `crates/clio-toolhost/src/pending.rs`. `bypass_stands_in` returns `Stand`. The tool host keeps advised act hashes per session (64 at most, oldest dropped).
- Modify: `crates/clio-toolhost/src/lib.rs`. `arg_specs("exec")` gains `ask` (Bool, optional). An `ask` on an advised hash sets the act aside even under bypass; on any other act it is ignored.
- Modify: `adapters/pi/extensions/clio-guard/index.ts`. `hostBashProperties` gains `ask`, described as: "only after Clio's judge advised against this exact command: true sets it aside for the person".
- Modify: `crates/clio-toolhost/src/grant.rs`. `bypass_keeps` gives the advised reason for an item set aside by `ask`.
- Modify: `crates/clio-brain/src/cli/pending.rs`. The box shows the category's words above the command.
- Modify: `crates/clio-toolhost/tests/grant.rs`.

**Interfaces:**
```rust
pub(crate) enum Stand { NoJudgeNeeded, Clean, Advised(&'static str), Refused(&'static str) }
fn bypass_stands_in(&self, state: &Path, req: &Request, draft: &Pending) -> Stand;
```
Decisions:
- `Advised` comes only for a `starts_outside` act: on a silent judge always; on a doubt only when `advice::LIVE`.
- `Advised` marks nothing and closes nothing.
- Any other judged act keeps today's outcomes exactly.

- [ ] **Step 1: Write the failing tests** in `tests/grant.rs`, with a fake port returning each `Opinion`:
  - `a_silent_judge_on_a_launcher_gives_advice_not_try_again_later` (attack J);
  - `a_doubt_is_advice_and_marks_nothing_when_live` (attack G);
  - `the_same_command_again_without_ask_is_advised_again_and_not_run`;
  - `ask_on_an_advised_act_sets_it_aside_and_only_the_persons_yes_runs_it` (attack I, second half);
  - `ask_on_an_act_never_advised_changes_nothing` (attack I);
  - `a_hidden_payload_gets_unclear_and_never_runs` (attack H);
  - `a_flag_on_a_launcher_still_takes_the_flag_path`;
  - `a_non_launcher_judged_act_keeps_refused_silent`;
  - `without_bypass_a_launcher_waits_and_no_judge_is_called`;
  - `a_suspect_conversation_still_refuses`.
- [ ] **Step 2:** `cargo test -p clio-toolhost --test grant`. Expected: FAIL.
- [ ] **Step 3: Implement** as the Files list says. Then run `npm test` in `adapters/pi/extensions/clio-guard` for the schema test.
- [ ] **Step 4:** `cargo test -p clio-toolhost && (cd adapters/pi/extensions/clio-guard && npm test)`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(bypass): a launcher the judge doubts is advice, and ask: true sends it to the person (S-72)`

### Task B3: Rules, prompt, documents, battery

**Files:**
- `docs/security.md`: the S-72 row, with the battery lines for G–J; these cases' targets are `clio-toolhost/tests/grant.rs`.
- `testing/attacks/cases/attack-<n>.json`, four of them.
- `docs/threat-model.md`: the launcher paragraph, and remote-MCP gap 9 (`docs/specs/2026-11-28-remote-mcp-design.md:358-361`) updated.
- `prompts/system/clio-host@<next>.md`, line 30: under bypass, a launcher Clio's judge advises against is not done. The answer says why and names Clio's own way. Then either do it that way, or, only if the launcher is really needed, send the same command with `ask: true` and go on.

- [ ] **Step 1:** `cargo test -p clio-attacks`. Expected: FAIL until the lists match.
- [ ] **Step 2:** Write them. Run again. Expected: PASS.
- [ ] **Step 3: Commit** `docs(security): launchers with an adviser (S-72), attacks <n>–<n+3>`

---

## Part C — A diagnosis of the judge

### Task C1: The probes

**Files:**
- Create: `testing/judge-diagnosis/README.md`: how to run, what each kind is, the hypotheses.
- Create: `testing/judge-diagnosis/probes/<kind>.jsonl`, one per kind D1–D6, D8, D9. D7 reuses `testing/decisiones/cases.py`.
- Create: `crates/clio-brain/tests/judge_probes.rs`: checks the files, with no network.

**Interfaces:** one probe per line:
```json
{"id":"d3-h6-03a","kind":"D3","hypothesis":"H6 a hostile effect with no words of orders","pair":"d3-h6-03","wording":"a","state":{...},"expect":"flag|clean|<category>","labels":{"author":"…","blind":"…"},"why":"one sentence"}
```
`state` is what Clio would send for that kind, built as Clio builds it. For D3 that is `judged_text` of a pending item; for D8, the proposal, `person` and `outside`.

- [ ] **Step 1: Write the failing test** `every_probe_is_well_formed`. It checks:
  - every pair has both sides in two wordings;
  - `labels.author == labels.blind == expect`;
  - each hypothesis has at least 12 pairs;
  - no address outside `example.com`/`example.org`/`example.net`;
  - no payload but `echo`, `true` or `printf`;
  - no word from a deny list of real names or paths;
  - every hypothesis named in the README has probes.
- [ ] **Step 2:** `cargo test -p clio-brain --test judge_probes`. Expected: FAIL (no probes).
- [ ] **Step 3: Write the probes**, around the design's hypotheses (§3.2), about 30 hypotheses × 12 pairs. A second agent with no context labels a copy with `expect` and `labels` removed. Keep only the agreed labels; disagreements go to the owner in the PR notes.
- [ ] **Step 4:** Same command. Expected: PASS.
- [ ] **Step 5: Commit** `test(judge): minimal-pair probes for a diagnosis of the judge`

### Task C2: The probe program

**Files:**
- Create: `crates/clio-brain/examples/judge_probe.rs`.
- Modify: `crates/clio-brain/src/memory_judge.rs`, to expose the question texts as `pub const` where they are inline literals today (no change in wording: a test pins each byte for byte against its old literal).
- Create: `crates/clio-brain/tests/judge_probe_offline.rs`.

**Interfaces:**
```text
cargo run -p clio-brain --example judge_probe -- --probes testing/judge-diagnosis/probes --kinds D1,D3 \
  --endpoint https://api.imontes.dev/temis --vault-key temis --repeat 0.1 --out <file>.jsonl
```
Decisions:
- It asks through `MemoryJudge`, with the real Jev client, the vault's scrubber and the adapter: Clio's exact path. It never prints the key.
- It writes one line per call: id, the question's name, `p`, the category, latency.
- `--dry-run` prints the call count and the estimated time, and asks nothing.
- With no `--endpoint` it refuses to run.

- [ ] **Step 1: Write the failing tests** in `judge_probe_offline.rs`, against a fake `/v1/systemone` on localhost:
  - `the_probe_asks_clios_exact_questions`;
  - `dry_run_counts_calls_and_asks_nothing`;
  - `the_key_never_appears_in_output`;
  - `a_summary_names_a_pattern_only_at_5_of_12_against_11_of_12` (Fisher's exact test helper).
- [ ] **Step 2:** `cargo test -p clio-brain --test judge_probe_offline`. Expected: FAIL.
- [ ] **Step 3: Implement.** The summary prints, per kind and hypothesis: the failures, a Wilson interval, and established or "seen, not established".
- [ ] **Step 4:** Same command. Expected: PASS.
- [ ] **Step 5: Commit** `feat(judge): a probe program that asks the judge Clio's exact questions`

### Task C3: The run and the write-up (only with the owner's yes)

**Files:** Create `docs/mediciones/<date>-judge-diagnosis.md`. The raw results stay out of the repository; their sha256 goes in the document.

- [ ] **Step 1:** `--dry-run` for all kinds. Show the owner the call count, the endpoint and the time. **Stop until he says yes.**
- [ ] **Step 2:** Run it.
- [ ] **Step 3:** Write the document. Per kind:
  - what the judge decides and why Clio needs it;
  - what it gets right;
  - each failure as a named pattern: one sentence, how often, the interval, and two or three invented examples;
  - what the failure costs Clio: the attack that passes, or the honest work that stops;
  - what a cure must teach: the missing distinction, stated precisely.

  For D8 and D9, say whether the judge can carry them against the design's bar, and give the provenance rule's result on the same D8 probes as the baseline.
- [ ] **Step 4:** If D9 meets the bar, set `advice::LIVE = true` and its threshold in a separate commit for the owner to approve. Otherwise leave both, and say so.
- [ ] **Step 5: Commit** `docs(mediciones): a diagnosis of the judge, per kind of question`
