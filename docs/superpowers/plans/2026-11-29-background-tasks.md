# Background Tasks, Clio Orchestrates: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Long work runs in subagents while the one chat keeps answering; tasks outlive the chat; each end reaches the conversation once as judged data with "done" meaning done and checked; Clio always knows what each task is and which request it serves; `/stop` stops everything but the main conversation and audits it; spending is counted for every agent and provider, a budget holds only when the person gives one and Clio manages it, and a stuck model is redirected before it is stopped; every agent shares the memory; work that can be tested is tested and red-teamed before "done".

**Architecture:** `subagent` gains `background` (default `true`). The chat's tool host answers a background call once the brain has checked it and made each child's folder; the brain then starts `clio task run <run> <n>` in a transient user scope (`services::start_detached`), which owns the child and outlives the chat. The child's folder (`<run>/subagents/<n>/subagent.json`, `report.txt`, `task.lock`) is the record; the chat reads its conversation's records on its tick and delivers ends as the reviewer's findings are delivered (a turn Clio starts when idle, or with the person's next message, or at the next open), claimed once. The envelope carries a `tasks:` block built from the records each turn. Every agent appends its spending to `<data>/spend/<day>.jsonl`. `/stop` walks Clio's own records (task locks, the jobs map, the MCP pool, services, the round) and writes an audit. Later phases: writers in git worktrees and `subagent_send` (2), the memory for children (3), the red team before "done" (4), budgets per goal (5), background commands kept alive (6).

**Tech Stack:** Rust (`clio-brain`, `clio-toolhost`), the Pi guard extension (TypeScript), versioned prompts, `systemd-run --user`, git (phase 2), `notify-send`.

**Spec:** `docs/specs/2026-11-29-background-tasks-design.md` (revised after the owner's decisions of 2026-11-29). Read it whole before any task. Also S-73, S-55, S-47, S-60, S-61, S-67, S-71, S-72 in `docs/security.md`, `docs/specs/2026-11-20-subagents-design.md`, `crates/clio-brain/src/cli/tui/review.rs` (the delivery this copies) and `crates/clio-brain/src/cli/round.rs` (a process that outlives its caller).

## Global Constraints

- Branch `feat/background-tasks` from `main` once the branch in progress is merged. No push, no PR, no version bump: the owner says when.
- Each phase is usable alone. Phase 1 already frees the chat, outlives it, has `/stop` with its audit, counts what is spent, keeps the thread, and redirects a stuck model.
- A report (and every field of its closing block) is outside text on every path: marked first, judged, wrapped `subagent-summary`; a mark that cannot be made means it is not given (the person still has the line). Never a Pi `steer` of a report.
- A child never does more than its parent (S-73); only phase 3's memory list widens a child's tool host.
- The brain's token guards every op that takes, answers, stops or reports on a task (`said_token`). The person's turn is told apart from Clio's by the brain only (the turn's text is not empty).
- Nothing Clio did not start is ever stopped: a process is stopped only through Clio's records, a pid only together with the start time recorded for it (`/proc/<pid>/stat`), so a reused pid is never hit.
- No invented prices: the catalog's prices come from each provider's published page with its date, `unknown` where none is published.
- The host prompt's new number is shared with the sibling designs of 2026-11-29: whichever lands later takes the next `clio-host@N`. Published prompt versions are never edited.
- Code, comments, prompts and docs in English; no `unsafe`; `just check` clean; each S-xx touched has a test with a `// S-xx` line above it.
- No flaky tests: no sleep decides an order. A child that must still be running waits on a gate file the test creates (`while [ ! -f <gate> ]; do sleep 0.1; done`); waits have wide margins; `systemd-run` and `notify-send` are stood in by scripts in the test's folder, as `fake_systemd_run` (`crates/clio-brain/src/cli/services.rs:2461`). Tests needing Pi, Node or `bwrap` skip with the house's `SKIPPED` line and fail under `CLIO_REQUIRE_PI=1` / `CLIO_REQUIRE_JAIL`.
- Attack numbers start after the last case in `testing/attacks/cases/` when the task runs (82 on 2026-11-29); renumber if others landed.

## Review Focus

- **A report that steers the main conversation** (a stop, a resume, a new task, a budget, "done"): only judged data, never in a running turn, never the person's words; anything that needs the person's turn is refused in a Clio turn. Tasks 3, 6, 8, 16.
- **A result lost or told twice** across a closed chat, a failed send, a cut task, two openings. Tasks 1, 4, 6.
- **A flag in a background child** with the chat closed: window and bypass closed by the task's own process at once; `suspect` before any delivery; the other tasks stopped. Task 4, 5.
- **`/stop` that misses something, or hits something not Clio's.** Task 8.
- **Spending that is not counted** (a connector, a cache price, a process writing over another's count) and a budget passed. Tasks 7, 16.
- **A cap that cuts honest work, or a stuck model not caught**: no default stop by money, steps or model time; the same attempt (identical, a filter changed, the same error) redirected at 3, stopped at 5; a fix-and-recheck loop never redirected. Tasks 7, 7b.
- **The thread lost**: the `tasks:` block in every request (after a compaction too), the person's words in every child. Task 5.

---

## Phase 1 — The core: a free chat, tasks that outlive it, `/stop`, the count

### Task 1: A task's record and its told-once claim

**Files:**
- Modify: `crates/clio-brain/src/cli/chat/subagent.rs` (`Row`, `listed`, new functions, unit tests)

**Interfaces:** `subagent.json` gains `background: bool`, `by: "person"|"clio"`, `parent: Option<u32>`, `asked: String` (the person's words, brain-attached), `brief: String`, `goal: Option<String>`, `pid: Option<u32>`, `pid_start: Option<u64>`, `scope: Option<String>`, `boot: String`, `told: null|"claimed"|"sent"`, `contract: Option<Value>`. A missing field reads as today: foreground, told. Produces:
- `pub fn untold(run_dir: &Path) -> Vec<Value>` (ended background records not told, oldest first)
- `pub fn claim(run_dir: &Path, ns: &[u32]) -> Vec<u32>`, `pub fn release(run_dir: &Path, ns: &[u32])`, `pub fn sent(run_dir: &Path, ns: &[u32])`
- `pub fn settle_cut(run_dir: &Path, boot: &str) -> Vec<Value>` (a `running` record whose `task.lock` nobody holds becomes `cut`, `why` "the machine restarted" when its `boot` differs from `boot`, else "its process ended"; returns those)
- `pub fn boot_id() -> String` (`/proc/sys/kernel/random/boot_id`)
Each change of a record happens under `<run>/subagents/<n>/record.lock` (flock), since a task's process and the chat both write it.

- [ ] **Step 1: Write the failing tests:** `untold_lists_only_ended_background_tasks_not_told_yet`; `a_claim_takes_each_task_once_and_a_release_gives_it_back`; `a_running_record_with_no_lock_holder_is_cut_and_says_why` (two cases: another boot id, the same); `a_held_lock_keeps_a_record_running`; `a_record_without_the_new_fields_reads_as_a_foreground_task_told`.
- [ ] **Step 2:** `cargo test -p clio-brain --all-features --bin clio -- cli::chat::subagent`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** Same command. Expected: PASS.
- [ ] **Step 5: Commit** `feat(subagent): a task's record keeps who asked, why, where it runs and whether it was told`

### Task 2: What a child is given, and how its report ends

**Files:**
- Create: `crates/clio-brain/src/pi/task.rs`, `prompts/system/clio-subagent@2.md`
- Modify: `crates/clio-brain/src/pi/mod.rs`, `crates/clio-brain/src/pi/session.rs` (`SUBAGENT_PROMPT_NAME`, its pin), `crates/clio-brain/src/cli/chat/subagent.rs` (`plan` takes `brief`; the child's first message, today `:596-605`), `prompts/MANIFEST.json`, `prompts/README.md`

**Interfaces:** `pub struct Contract { pub asked: String, pub done: String, pub checked: String, pub left: Option<String>, pub memory: Vec<String> }`; `pub fn parse(report: &str) -> Option<Contract>` (the last fenced block tagged `report`, keys `asked:`, `done:`, `checked:`, `left:`, `memory:` each once and in that order, nothing after the block; `left: none` → `None`; `memory: none` → empty, else one entry per `- ` line, each one line, cut at 300); `pub enum Outcome { Done, DoneLeft, Unfinished }`; `pub fn outcome(c: Option<&Contract>) -> Outcome`; `pub fn line(c: &Contract, max: usize) -> String`. `pub fn first_message(name: &str, mode: Child, task: &str, brief: &str, asked: &str) -> String` (`subagent.rs`): the task, then `Why, from Clio:` and the brief, then `The person's words that started this (as they wrote them):` and `asked`, each part capped at 4,000 characters.

- [ ] **Step 1: Write the failing tests:** `a_report_with_the_block_and_left_none_is_done`; `a_block_with_something_left_is_done_with_something_left`; `memory_entries_are_read_one_per_line_and_none_is_empty`; `no_block_a_missing_or_repeated_key_or_text_after_the_block_is_unfinished`; `the_first_message_holds_the_task_the_brief_and_the_persons_words_capped`; the pin moves to `clio-subagent@2`.
- [ ] **Step 2:** `cargo test -p clio-brain --all-features --lib pi::task pi::session` and `--bin clio -- cli::chat::subagent`. Expected: FAIL.
- [ ] **Step 3: Implement** (strict, as `pi::review::parse`). `clio-subagent@2.md` from `@1`: the brief and the person's words are context, the task is the job; the block is last; `checked:` names the command and what it showed, or `none:` and why; never `left: none` when something is left; `memory:` lists each memory found wrong or inconsistent with its number and why, never corrects it. `python3 scripts/check-prompts.py --update`.
- [ ] **Step 4:** Same commands and `python3 scripts/check-prompts.py`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(subagent): a child gets Clio's brief and the person's words, and ends with asked, done, checked, left, memory`

### Task 3: The tool host answers a background call at once; status, stop and send go to the brain

**Files:**
- Modify: `crates/clio-toolhost/src/subagent.rs`, `crates/clio-toolhost/src/lib.rs` (dispatch at `:888`: `subagent_status`, `subagent_send`, `stop` on a chat's tool host only; a new internal op `stop_own` with the brain's token that stops this tool host's jobs and MCP servers and returns what it stopped)
- Test: `crates/clio-toolhost/tests/subagent.rs`

**Interfaces:** Held calls gain `"op": "run"|"status"|"send"|"stop"`; the brain answers with `subagent_done`: `{"note"}`, `{"note","reports":[…],"suspect"}` (judged and wrapped by `subagent_result`, which marks first), or `{"refused"}`. `stop_own` answers `{"stopped":[{"kind":"job"|"mcp","name","doing","since_ms","partial"}]}` using `stop_jobs` and `mcp_stop_all` (`lib.rs:634-647`) without stopping the service itself.

- [ ] **Step 1: Write the failing tests:** `// S-73` `a_background_call_is_answered_with_the_brains_note_and_marks_nothing`; `// S-73` `status_send_and_stop_wait_for_the_brain_and_a_forged_answer_is_refused`; `// S-73` `a_status_with_a_report_is_judged_wrapped_and_marks_first`; `stop_own_needs_the_token_and_lists_each_job_and_server_it_stopped`; `a_review_or_a_child_has_none_of_these_ops`.
- [ ] **Step 2:** `cargo test -p clio-toolhost --test subagent`. Expected: FAIL.
- [ ] **Step 3: Implement.** The tool host decides no turn rule: the brain does.
- [ ] **Step 4:** `cargo test -p clio-toolhost`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(toolhost): background calls, status, send, stop and stop_own answered through the brain`

### Task 4: `clio task run`: a task in a process of its own

**Files:**
- Modify: `crates/clio-brain/src/cli/mod.rs` (hidden `clio task run <run> <n>`), `crates/clio-brain/src/cli/chat/subagent.rs` (`Owned` context built from the run folder; the child body of `Turn::child`/`run_child` moved where both the turn and the runner use it), `crates/clio-brain/src/cli/services.rs` (`start_detached` gains an optional unit name, `clio-task-<run>-<n>`)
- Test: `crates/clio-brain/tests/pi_chat.rs`

**Interfaces:**
```rust
pub struct Owned { pub dirs: Arc<Dirs>, pub run: String, pub run_dir: PathBuf, pub work: PathBuf, pub host: bool, pub model: ModelCfg }
pub fn launch(d: &Dirs, run: &str, n: u32) -> Result<Launched, String>; // scope, else a detached process (own session, stdio null)
pub enum Launched { Scope(String), Detached(u32) }
pub fn run_task(d: &Dirs, run: &str, n: u32) -> Res<()>; // `clio task run`: holds task.lock, runs the child, writes report and record, notifies (Task 10)
```
A flag in the child: the runner closes the window and bypass at once (`grant::Kind::{Window,Bypass}.close(state, grant::FLAGGED)`, as `clio-toolhost/src/lib.rs:714-726`), writes `flagged` in its record, and stops the conversation's other running tasks (Task 8's `stop_task`). The chat applies the conversation's `suspect` mark (Task 5). The model key comes from the vault as the chat gets it (`cli::vault::model_key`); no vault: the task ends `failed` with that reason.

- [ ] **Step 1: Check the fake model** (`World::new_with`, `pi_chat.rs:2235`): if it answers in request order only, add a form that answers a child apart from its parent (a child's body holds `You are a subagent of Clio`), and commit that alone: `test(pi_chat): the fake model answers a child and its parent apart`.
- [ ] **Step 2: Write the failing tests:** `// S-73` `a_task_runs_in_its_own_process_and_holds_its_lock_until_it_ends`; `// S-73` `a_task_goes_on_after_the_chat_closes_and_its_report_waits_in_its_folder`; `// S-73` `with_no_systemd_run_a_task_runs_detached_and_still_outlives_the_chat`; `// S-72` `a_flag_in_a_task_closes_the_window_and_bypass_at_once_and_stops_the_other_tasks` (no chat open); `a_task_whose_vault_is_closed_fails_and_says_why`.
- [ ] **Step 3:** `cargo test -p clio-brain --all-features --test pi_chat task_`. Expected: FAIL.
- [ ] **Step 4: Implement.**
- [ ] **Step 5:** Same command, and `--test pi_chat subagent` (the foreground tests unchanged). Expected: PASS.
- [ ] **Step 6: Commit** `feat(subagent): a background task runs as clio task run and outlives the chat`

### Task 5: The chat starts tasks, keeps the thread, and applies their marks

**Files:**
- Modify: `crates/clio-brain/src/cli/chat/subagent.rs` (`Turn::run_call`: a background reader call → records with `asked`, `brief`, `by`, `parent`, then `launch`; writers stay in the turn and say so), `crates/clio-brain/src/cli/chat/local.rs` (the watcher at `:1510-1521` also hands `subagent_status`, `subagent_send`, `stop`; the turn's owner; at open and on every tick `settle_cut` and flagged records → `jev::flag_session` before anything is delivered; a conversation flag stops its running tasks), `crates/clio-brain/src/pi/envelope.rs` (`Envelope` gains `tasks: Option<&str>`), `crates/clio-brain/src/cli/chat/mod.rs` (`Session::task_news`, `Session::tasks_running`), `crates/clio-brain/src/cli/home.rs` (`SubagentCfg.max_running`, default 8)
- Test: `crates/clio-brain/tests/pi_chat.rs`

**Interfaces:** `pub fn tasks_block(run_dir: &Path) -> Option<String>` (`subagent.rs`): one line per running or untold task, from records only (number, name, state, age, the first 80 characters of `asked`, goal), never report text; `None` with no task. `plan(args, cfg, running, session_model, offered)` refuses past `max_running` naming the key. `asked` for a person's turn is that turn's text; for a Clio turn, the `asked` of the task whose report started it.

- [ ] **Step 1: Write the failing tests:** `// S-73` `a_background_reader_answers_at_once_and_the_next_message_runs_while_it_works`; `// S-63` `every_request_carries_the_tasks_block_while_tasks_exist_and_after_a_compaction`; `// S-73` `the_childs_first_message_holds_the_brief_and_the_persons_words_and_nothing_of_the_conversation` (the child's request has no text of an earlier turn); `a_task_started_in_a_clio_turn_carries_the_words_of_the_task_that_led_to_it`; `// S-73` `a_flag_found_while_the_chat_was_closed_marks_the_conversation_suspect_at_open_before_any_delivery`; `esc_stops_the_turn_but_not_a_background_task`; unit `a_call_past_max_running_is_refused_naming_the_key`.
- [ ] **Step 2:** `cargo test -p clio-brain --all-features --test pi_chat background` and `--bin clio -- cli::chat`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** Same commands. Expected: PASS.
- [ ] **Step 5: Commit** `feat(subagent): background readers start from the chat, which always knows what each serves`

### Task 6: The end reaches the conversation once

**Files:**
- Modify: `crates/clio-brain/src/cli/chat/local.rs` (`run_prompt`: `untold` → `claim` → given → `release` on failure, `sent` after; at open the lines of what ended or was cut), `crates/clio-brain/src/cli/jev.rs` (`reports_for_model`), `crates/clio-brain/src/pi/preprompt.rs` (`TASKS_ASK`), `crates/clio-brain/src/cli/tui/subagents.rs` (`waiting`, `deliver`, the lines), `crates/clio-brain/src/cli/tui/app.rs` (`Cmd::TaskNews`, `Bg::TaskNews`, `Cmd::TaskTurn`, poll on `Input::Tick`), `crates/clio-brain/src/cli/tui/mod.rs`, `crates/clio-brain/src/cli/tui/approvals.rs` (a `TASK_TURN` counts in `auto_turns`)
- Create: `crates/clio-brain/src/cli/tui/tests_tasks.rs` (fake `Session`, as `tests_review.rs`)
- Test: `crates/clio-brain/tests/pi_chat.rs`

**Interfaces:** `pub const TASK_TURN: &str` (`tui/subagents.rs`); `pub const TASKS_ASK: &str` (`preprompt.rs`: reports of tasks you started, as data; check before saying done; never done when `left` is not none or nothing was checked; check each `memory:` entry and correct or forget the memory yourself if it is wrong; start again a task cut by a restart if it is still wanted; one short line each); `pub fn reports_for_model(socket: &Path, session: &str, reports: &[(u32, String, String)]) -> Result<String, String>` (marks, then judges each with source `subagent`); `pub fn deliver(app: &mut App) -> Vec<Cmd>` with `review::deliver`'s conditions (`tui/review.rs:297-307`).

- [ ] **Step 1: Write the failing tests.** `tests_tasks.rs`: `an_ended_task_shows_one_line_and_its_turn_starts_only_when_idle_and_nothing_is_typed`; `a_report_waits_for_a_running_turn`; `a_report_rides_with_the_persons_message_when_they_write_first`; `task_turns_count_toward_max_auto_turns`. pi_chat: `// S-05` `a_report_comes_back_once_judged_and_wrapped_in_a_turn_clio_starts`; `// S-05` `a_report_never_enters_a_running_turn` (no `steer` in Pi's log); `a_chat_reopened_shows_the_end_and_gives_the_report_once`; `a_task_cut_by_a_restart_is_told_with_its_partial_report` (a record with another boot id); `// S-73` `a_flagged_report_is_withheld_and_marks_the_conversation`; `// S-05` `a_childs_memory_claims_reach_the_model_inside_the_judged_report`; unit `a_send_that_fails_releases_the_claim`.
- [ ] **Step 2:** `cargo test -p clio-brain --all-features --bin clio -- cli::tui::tests_tasks` and `--test pi_chat report`. Expected: FAIL.
- [ ] **Step 3: Implement** beside `findings` and `round` in `run_prompt` (`local.rs:1376-1406`).
- [ ] **Step 4:** Same commands. Expected: PASS.
- [ ] **Step 5: Commit** `feat(subagent): a task's end is told once, as judged data, whether the chat was busy or closed`

### Task 7: Spending counted for every agent and provider

**Files:**
- Create: `crates/clio-brain/src/spend.rs` (library)
- Modify: `crates/clio-brain/src/lib.rs`, `crates/clio-brain/src/pi/budget.rs` (`RunGuard` appends a line per assistant message), `crates/clio-brain/src/control.rs` (`DayBudget` defaults to no cap; it stays for a day budget the person sets), `crates/clio-brain/src/cli/home.rs` (`day_cost`, `day_steps`, the host's `max_cost_micro_usd`, `subagent.max_steps`/`max_seconds`/`max_cost_micro_usd`/`max_per_hour` default to none; `tasks.notice_every_seconds` 3,600: a task running that long, and each such span after, gets one line and a notification with its spend; no cut), `crates/clio-brain/src/pi/rpc.rs` (`Timeouts::run`, `:487`, none by default; `silence` stays), `crates/clio-brain/catalog.example.json` (cache prices and `basis`), `crates/clio-brain/src/cli/usage.rs` (`/usage` and `clio usage` from the lines), `crates/clio-brain/src/cli/chat/local.rs`, `crates/clio-brain/src/cli/chat/review.rs`, `crates/clio-brain/src/cli/round.rs`, `crates/clio-brain/src/cli/chat/subagent.rs` (each `RunGuard` gets its `who`), `crates/clio-brain/src/cli/tui/subagents.rs` (the hourly notice's line), `docs/usage.md`

**Interfaces:**
```rust
pub enum Money { Priced(u64), Estimate(u64), Free, Unknown, Uncounted } // micro-USD
pub struct Line { pub at_ms: i64, pub who: String, pub run: String, pub task: Option<u32>, pub goal: Option<String>,
                  pub provider: String, pub model: String, pub input: u64, pub output: u64,
                  pub cache_read: u64, pub cache_write: u64, pub money: Money }
pub struct Prices { /* from the catalog; the person's model.price_* override */ }
impl Prices { pub fn load(catalog: &str, overrides: &[(String, String, u64, u64)]) -> Self;
              pub fn money(&self, provider: &str, model: &str, u: Option<&Usage>) -> Money; }
pub fn append(dir: &Path, l: &Line) -> std::io::Result<()>; // one O_APPEND write, file 0600
pub struct Totals { pub tokens: u64, pub micro: u64, pub estimate: bool, pub unknown: bool, pub uncounted: bool }
pub fn totals(dir: &Path, since_ms: i64, keep: &dyn Fn(&Line) -> bool) -> Totals;
```
`basis`: `per_token` (priced), `subscription` (the `claude` connector: estimate at the price of the same model's `anthropic` entry), `free` (a stated 0). A model missing from the catalog, or with no price: `Unknown`. A message with no usage: `Uncounted` (replacing today's guessed `UNREPORTED_MESSAGE_MICRO`, `pi/budget.rs:27`). Pi's own `cost` is not used.

- [ ] **Step 1: Write the failing tests** (`spend.rs` and `pi/budget.rs`): `money_is_priced_estimated_free_unknown_or_uncounted_by_basis`; `cache_tokens_are_priced`; `two_processes_appending_at_once_lose_no_line` (two threads, a thousand lines each); `totals_sum_by_day_who_task_and_goal`; `// S-47` `nothing_stops_for_money_or_steps_by_default` (a guard past the old caps goes on); `// S-47` `a_day_budget_the_person_set_still_stops` ; `// S-47` `the_repeat_limit_still_stops_a_loop`; `a_task_running_an_hour_is_noticed_once_per_hour_and_not_cut` (tui, a fixed clock); `the_silence_deadline_still_ends_a_hung_provider`. Update the tests that pin the old defaults (grep `day_cost`, `day_steps`, `max_cost_micro_usd`, `the_children_always_spend_from_a_kept_day` at `subagent.rs:833`) and say so in the commit.
- [ ] **Step 2:** `cargo test -p clio-brain --all-features --lib spend pi::budget` and `--bin clio -- cli::usage cli::tui`. Expected: FAIL.
- [ ] **Step 3: Implement.** Fill the catalog's prices from each provider's published page with its date; `unknown` where none is published.
- [ ] **Step 4:** Same commands; `cargo test -p clio-brain --all-features`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(usage): every agent's spending is counted, by provider and kind; caps become counts (S-47)`

### Task 7b: The same attempt is redirected before it stops

Runs after the sibling plan's repeat-limit and `onward` tasks (`docs/specs/2026-11-29-clio-works-alone-design.md` parts 3–5); if `onward` has not landed, everything here but the carrying on still holds (the stop line and the next person's turn carry the closed ways).

**Files:**
- Modify: `crates/clio-brain/src/pi/budget.rs` (`RunGuard`: the variant key and the error signature beside `call_key`; the redirect at 3; the closed ways), `crates/clio-brain/src/control.rs` (`Stop::to_model` for `Repeats` lists the closed ways; `Stop::reason` for a work stop after `onward`'s bound lists them for the person), `crates/clio-brain/src/pi/preprompt.rs` (`REDIRECT_ASK`), `crates/clio-brain/src/cli/chat/local.rs` and `crates/clio-brain/src/cli/chat/subagent.rs` (on a redirect, `RpcClient::steer` with `REDIRECT_ASK` into the agent that repeated: the main Pi or the child's), `docs/security.md` (S-47)
- Create: `testing/attacks/cases/attack-92.json`

**Interfaces:**
```rust
pub fn variant_key(name: &str, args: &Value) -> Option<String>; // bash only: whitespace collapsed; trailing `2>&1`, `| tail …`, `| head …`, `| grep …`, `| less`, `; echo …` dropped; max_seconds, background, reason left out
pub fn error_sig(result: &Value, is_error: bool) -> Option<u64>; // a failed call: hash of its last non-empty text line, digits as '#', at most 200 chars; None for a success
pub enum Same { Call, Command, Error }
impl RunGuard { pub fn redirect(&mut self) -> Option<Same>; pub fn closed(&self) -> &[String]; } // `redirect` once per way, at its third time
pub const REDIRECT_AT: u32 = 3;
```
All three counts are cleared by a successful `write`/`edit` between, as the identical key's are (`pi/budget.rs:105-113`). A read with another offset never counts. The steer carries only `REDIRECT_ASK` and which of the three it was; never a result's text.

- [ ] **Step 1: Write the failing tests** (`pi/budget.rs`): `the_third_identical_call_asks_for_a_redirect_and_the_fifth_stops`; `a_command_that_changes_only_its_output_filter_is_the_same_attempt`; `the_same_error_from_different_calls_is_the_same_attempt`; `a_successful_edit_between_clears_every_count` (a fix-and-recheck loop never redirects); `reads_of_one_file_at_other_offsets_never_count`; `the_closed_ways_reach_to_model_and_never_a_results_text`. pi_chat: `// S-47` `a_stuck_model_is_steered_with_clios_words_at_the_third_attempt_and_its_turn_goes_on`; `a_stuck_child_ends_unfinished_with_its_closed_ways_in_the_report_delivery`.
- [ ] **Step 2:** `cargo test -p clio-brain --all-features --lib pi::budget control` and `--test pi_chat stuck`. Expected: FAIL.
- [ ] **Step 3: Implement**; attack 92 (spec part 12).
- [ ] **Step 4:** Same commands. Expected: PASS.
- [ ] **Step 5: Commit** `feat(loop): the same attempt is redirected at the third time and stopped at the fifth, with the ways ruled out (S-47)`

### Task 8: `/stop`, `/resume`, and the audit

**Files:**
- Create: `crates/clio-brain/src/cli/stop.rs`
- Modify: `crates/clio-brain/src/cli/mod.rs` (`clio stop [all|task <run> <n>|job <id>|service <name>|mcp <name>]`, `clio resume [<id>]`), `crates/clio-brain/src/cli/tui/commands.rs` (`/stop`, `/stop <what>`, `/resume`), `crates/clio-brain/src/cli/chat/local.rs` (the model's `stop` held call: served only in a person's turn; `Session::stop_own`), `crates/clio-brain/src/cli/services.rs` (a running instance found and stopped; `off` with reason `stopped by /stop <id>`), `crates/clio-brain/src/cli/round.rs` (the round off until resumed), `crates/clio-toolhost/src/ask.rs` (`:322`: `clio stop`, `clio resume` and `clio task` are `control`)

**Interfaces:**
```rust
pub enum What { All, Task(String, u32), Job(String), Service(String), Mcp(String) }
pub enum By { Person, Clio }
pub struct Stopped { pub kind: &'static str, pub name: String, pub doing: String, pub since_ms: i64,
                     pub done: String, pub spent: String, pub partial: Option<PathBuf> }
pub struct Audit { pub id: String, pub by: By, pub at_ms: i64, pub stopped: Vec<Stopped>, pub kept: Vec<String> }
pub fn stop(d: &Dirs, what: &What, by: By, own: &dyn Fn() -> Vec<Stopped>) -> Result<Audit, String>;
pub fn resume(d: &Dirs, id: Option<&str>) -> Result<Vec<String>, String>;
pub fn stop_task(d: &Dirs, run: &str, n: u32, why: &str) -> Option<Stopped>; // scope stop, else SIGTERM then SIGKILL to the recorded pid with its start time
pub const STOP_NOT_PERSON: &str; // "stopping needs the person's word: it was not done"
```
`All` covers every conversation's background tasks, the open chat's main turn (`Cmd::ChatAbort`), its jobs and MCP servers (`stop_own`), the reviewer and red team, every service's running instance and schedule, the round. `kept` names what is never stopped (the main conversation, the vault, the judge, the memory, the services timer). The audit goes to `<data>/host/stops/<id>.json` (0600), the action log (`person/stop`, `clio/stop`), the chat, and the next turn as Clio's note.

- [ ] **Step 1: Check** how a running service instance can be found (`services.rs:395`, `locks/<name>.lock` holds no pid today) and the round's: record the pid and its start time in the lock file when one starts, or name its scope (`start_detached`'s unit name). Write the choice in this task.
- [ ] **Step 2: Write the failing tests:** `// S-55` `slash_stop_stops_every_kind_and_lists_each_with_what_it_did_and_where_its_partial_result_is` (a gate-waiting task, a job, an MCP server, a service instance and its schedule, the round); `// S-55` `stop_touches_nothing_clio_did_not_start` (a process of the test's own with a pid in a forged record but another start time survives); `resume_turns_on_only_what_that_stop_turned_off`; `// S-55` `the_models_stop_is_served_in_the_persons_turn_and_refused_in_one_clio_started`; `stop_one_task_leaves_the_others`; `// S-72` `clio_stop_and_clio_resume_from_a_command_are_control`; `the_audit_is_kept_and_logged`.
- [ ] **Step 3:** `cargo test -p clio-brain --all-features --bin clio -- cli::stop`, `--test pi_chat stop`, `cargo test -p clio-toolhost ask`. Expected: FAIL.
- [ ] **Step 4: Implement.**
- [ ] **Step 5:** Same commands. Expected: PASS.
- [ ] **Step 6: Commit** `feat(stop): /stop stops everything Clio started but the conversation, and says what it stopped`

### Task 9: The guard, the host prompt and `/tasks`

**Files:**
- Modify: `adapters/pi/extensions/clio-guard/index.ts` (`CHAT_TOOL_NAMES` gains `subagent_status`, `subagent_send`, `stop`; `subagent` gains `background` default `true` and a required `brief`; descriptions), `crates/clio-brain/src/pi/session.rs` (`HOST_PROMPT_NAME`, its pin), `crates/clio-brain/src/cli/tui/commands.rs` (`/tasks`, `/tasks <n>`; `/subagents` the same), `crates/clio-brain/src/cli/tui/subagents.rs` (status line `N tasks running`), `prompts/MANIFEST.json`, `prompts/README.md`
- Create: `prompts/system/clio-host@N.md` (the Subagents lines of the version in use, `clio-host@19.md:59-61`: you orchestrate; long work goes to a background task with a brief, said in one line; quick work you do; what needs the person or your own tools stays with you; check a report before saying done; act on `memory:` entries; stopping needs the person's word)

- [ ] **Step 1: Write the failing tests:** pi_chat `a_chats_tools_include_status_send_and_stop_and_a_childs_do_not`; `tests_tasks.rs`: `slash_tasks_lists_newest_first_with_what_each_serves`, `the_status_line_counts_running_tasks`; `pi/session.rs`: the pin, and `@N` differs from the version before only in the Subagents lines.
- [ ] **Step 2:** `cargo test -p clio-brain --all-features --bin clio -- cli::tui`, `--lib pi::session`; `(cd adapters/pi && npm run check)`. Expected: FAIL.
- [ ] **Step 3: Implement**; `python3 scripts/check-prompts.py --update`.
- [ ] **Step 4:** Same commands and `--test pi_chat subagent`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(chat): Clio orchestrates: the background flag, the brief, /tasks and the host prompt`

### Task 10: A desktop notification

**Files:**
- Create: `crates/clio-brain/src/cli/notify.rs`
- Modify: `crates/clio-brain/src/cli/tui/mod.rs` (enable the terminal's focus events; track focus), `crates/clio-brain/src/cli/tui/app.rs` (a task's end or something waiting while focus is lost → `notify`), `crates/clio-brain/src/cli/chat/subagent.rs` (`run_task` notifies when no chat holds the run's `session.lock`)

**Interfaces:** `pub enum Note { TaskEnded { n: u32, name: String, outcome: &'static str }, Waits(usize), Spent(String) }`; `pub fn notify(n: &Note)` — runs `notify-send` found on the trusted path (as `find_in_trusted`, `clio-node/src/host.rs:229-231`), argv only, fixed words; does nothing when it is missing or fails. The name is checked against `^[a-z0-9][a-z0-9-]{0,39}$` again here.

- [ ] **Step 1: Write the failing tests** (a stand-in `notify-send` that logs its argv): `a_task_end_notifies_with_fixed_words_and_its_name_only`; `nothing_is_sent_while_the_chat_has_focus`; `without_notify_send_nothing_happens_and_nothing_fails`; `// S-05` `a_name_or_text_from_a_report_never_reaches_the_notification`.
- [ ] **Step 2:** `cargo test -p clio-brain --all-features --bin clio -- cli::notify cli::tui`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** Same command. Expected: PASS.
- [ ] **Step 5: Commit** `feat(notify): a desktop notification when a task ends or something waits and nobody is looking`

### Task 11: Phase 1's rules, documents and battery

**Files:**
- Modify: `docs/security.md` (S-73, S-55, S-47, S-63, S-72 as the spec's part 12 says, each change dated with what was given up; the battery's lines), `docs/threat-model.md` (Subagents; budgets: what bounds a fooled model now), `docs/usage.md` (`/tasks`, `/stop`, `/resume`, `clio stop`, the lines, spending kinds, `subagent.max_running`, the hourly notice, the redirect of a stuck model), `docs/specs/2026-11-20-subagents-design.md` ("Not included" points here), `docs/open-decisions.md` (the day caps are counts now), `crates/clio-brain/tests/attacks.rs` (`HARDENING_CASES` where needed)
- Create: `testing/attacks/cases/attack-83.json` … `attack-87.json` and `attack-91.json` (spec part 12), each `active`, naming its rules, each with its scenario among Tasks 3–10's tests (85: bypass turned on while a background child waits on its gate; its `rm` is refused with `CHILD_CANNOT_ASK`, nothing pending; 86 extends `a_writers_commands_cannot_reach_the_parents_socket_bypass_pending_or_journal`, `crates/clio-toolhost/tests/subagent.rs:245`, to a task's process)

- [ ] **Step 1:** The cases and any missing scenario test.
- [ ] **Step 2:** The documents.
- [ ] **Step 3:** `just check` and `cargo test --workspace --all-features --no-fail-fast`. Expected: clean, no failure.
- [ ] **Step 4: Commit** `docs: background tasks, /stop, spending counted (S-73, S-55, S-47), attacks 83 to 87 and 91` (92 lands with Task 7b)

---

## Phase 2 — Writers in the background, and talking to a task

### Task 12: A worktree for each background writer

**Files:**
- Create: `crates/clio-brain/src/cli/chat/worktree.rs`, `prompts/system/clio-subagent@3.md` (a writer in a worktree commits there; never pushes or merges)
- Modify: `crates/clio-brain/src/cli/chat/subagent.rs` (background writers when host mode and a repository; else in the turn), `docs/security.md` (S-73), `docs/usage.md`

**Interfaces:** `pub struct Tree { pub path: PathBuf, pub branch: String, pub base: String }`; `pub fn repo_of(work: &Path) -> Option<PathBuf>`; `pub fn make(repo: &Path, n: u32) -> Result<Tree, String>` (`<repo>/.worktrees/clio-task-<n>`, branch `clio/task-<n>` from `HEAD`, `.worktrees/` in `.git/info/exclude`; the system's git with `-c core.hooksPath=/dev/null` and `GIT_CONFIG_NOSYSTEM=1`); `pub struct TreeEnd { pub branch: String, pub ahead: u32, pub dirty: bool }`; `pub fn end(t: &Tree) -> Result<TreeEnd, String>`; `pub fn tidy(t: &Tree, e: &TreeEnd) -> Result<(), String>`.

- [ ] **Step 1: Write the failing tests:** `a_tree_is_made_on_its_own_branch_and_excluded_from_status`; `an_end_counts_commits_ahead_and_a_dirty_tree`; `a_clean_tree_with_nothing_ahead_is_removed_and_one_with_work_stays`; `a_repositorys_hooks_do_not_run_when_the_tree_is_made`; pi_chat `// S-73` `two_background_writers_change_one_repository_on_two_branches_and_undo_takes_back_each`; `outside_a_repository_a_writer_runs_in_the_turn`.
- [ ] **Step 2:** `cargo test -p clio-brain --all-features --bin clio -- cli::chat::worktree` and `--test pi_chat writer`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** Same commands. Expected: PASS.
- [ ] **Step 5: Commit** `feat(subagent): background writers, each in a worktree on its own branch`

### Task 13: `subagent_send`

**Files:**
- Modify: `crates/clio-brain/src/cli/chat/subagent.rs` (the runner listens on `<run>/subagents/<n>/inbox/` for messages the chat drops there, 0600, one file each), `crates/clio-brain/src/cli/chat/local.rs` (the held `send`), `docs/security.md` (S-73)

**Interfaces:** `pub fn send(run_dir: &Path, n: u32, text: &str, marks: Marks) -> Result<(), String>` (refused when the task is not running); the runner marks its child with `marks` (`jev::taint_session` on the child's socket) before `RpcClient::steer`.

- [ ] **Step 1: Write the failing tests:** `// S-73` `a_message_reaches_a_running_child_which_carries_the_conversations_marks_first`; `a_message_to_an_ended_task_is_refused`.
- [ ] **Step 2:** `cargo test -p clio-brain --all-features --test pi_chat message`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** Same command; `just check`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(subagent): Clio adds an instruction to a running task`

---

## Phase 3 — The memory, shared

### Task 14: Children read the memory, save to it, and report what is wrong

**Files:**
- Modify: `crates/clio-toolhost/src/lib.rs` (a reader child's ops: `REVIEW_OPS` plus the memory reads and `memory_save`, in `CHILD_READ_OPS`; the reviewer keeps `REVIEW_OPS`; the memory's changes refused to children as `ROUND_REFUSED` refuses them, `:176-192`), `crates/clio-toolhost/src/subagent.rs` (`WRITER_OPS`), `adapters/pi/extensions/clio-guard/index.ts` (child modes register `memory_search`, `memory_get`, `memory_timeline`, `memory_context`, `memory_block`, `memory_save`), `crates/clio-brain/src/pi/session.rs` (`CHILD_READ_GUARD_TOOLS`; `WRITER_GUARD_TOOLS`), `crates/clio-brain/src/cli/chat/review.rs` (`second_agent`, `:511-524`), `crates/clio-brain/src/cli/chat/subagent.rs` (the child's first message gains the memories the envelope judged relevant to the task, as data, through `PrePrompt`), `prompts/system/clio-subagent@4.md`, `docs/security.md` (S-73, S-60, S-61), `docs/threat-model.md`
- Create: `testing/attacks/cases/attack-89.json`

- [ ] **Step 1: Check** what the memory's log records of a writer (`crates/clio-toolhost/src/memory.rs`, the save path): if it keeps a session or run, the child's id `<run>.sub-<n>` goes there.
- [ ] **Step 2: Write the failing tests:** `// S-73` `a_child_reads_and_saves_memory_but_never_corrects_merges_forgets_pins_undoes_or_edits_a_block` (replaces the memory half of `neither_child_gets_memory_secrets…`, `tests/subagent.rs:324`); `// S-61` `a_childs_save_after_outside_text_is_externo`; `// S-67` `a_review_still_has_no_memory`; pi_chat `a_child_that_finds_a_memory_wrong_says_so_in_its_block_and_clio_is_asked_to_decide` (the `TASK_TURN` holds the `memory:` entry and `TASKS_ASK`; the child's `memory_forget` was refused); `the_childs_first_message_holds_the_relevant_memories_as_data`.
- [ ] **Step 3:** `cargo test -p clio-toolhost --test subagent` and `cargo test -p clio-brain --all-features --test pi_chat memory`. Expected: FAIL.
- [ ] **Step 4: Implement**; attack 89; the documents (dated; given up: a child may read all of the person's memory, bounded by having no way out but a judged report).
- [ ] **Step 5:** `just check`, the two commands, `(cd adapters/pi && npm run check)`. Expected: PASS.
- [ ] **Step 6: Commit** `feat(subagent): every agent reads and saves to the one memory; a child reports what is wrong, Clio decides`

---

## Phase 4 — Verification before "done"

### Task 15: The red team

**Files:**
- Create: `prompts/system/clio-redteam@1.md`, `crates/clio-brain/src/pi/redteam.rs` (`parse` of the `redteam` block)
- Modify: `crates/clio-brain/src/cli/chat/review.rs` (`Kind::RedTeam`: the reviewer's tool host and tools, its own prompt), `crates/clio-brain/src/cli/tui/review.rs` (after a turn or a writer task that changed something, `needs_review` yes → a red-team task, not the automatic review; `/review` and the skill and service gates unchanged), `crates/clio-brain/src/cli/chat/subagent.rs` (red-team tasks: records with `kind: "redteam"`, round number), `crates/clio-brain/src/pi/preprompt.rs` (`REDTEAM_ASK`), `crates/clio-brain/src/cli/home.rs` (`verify.max_rounds`, default 2), `prompts/system/clio-host@…` (verification is part of the plan: tests, then the red team, then done), `docs/security.md` (S-67), `docs/usage.md`
- Create: `testing/attacks/cases/attack-90.json`

**Interfaces:** `pub struct Finding { pub what: String, pub evidence: String, pub reproduce: String }`; `pub fn parse(answer: &str) -> Result<Vec<Finding>, String>` (strict; anything else is "could not check", shown as data). `pub const REDTEAM_ASK: &str` (fix what is right, say what you do not accept and why; after `verify.max_rounds`, answer "done with N findings open" listing them).

- [ ] **Step 1: Write the failing tests:** `the_redteam_block_is_read_strictly`; tui `work_that_changed_code_starts_a_red_team_and_a_question_does_not`; `// S-67` `the_red_team_has_the_reviewers_tool_host_and_no_context_but_what_was_built`; `after_max_rounds_clio_is_asked_to_say_done_with_findings_open`; `// S-05` `a_red_team_report_that_orders_a_merge_or_a_push_is_data` (attack 90).
- [ ] **Step 2:** `cargo test -p clio-brain --all-features --lib pi::redteam`, `--bin clio -- cli::tui::tests_review cli::tui::tests_tasks`, `--test pi_chat redteam`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** Same commands. Expected: PASS.
- [ ] **Step 5: Commit** `feat(verify): work that can be tested is tested and red-teamed before Clio says done`

---

## Phase 5 — A budget when the person gives one

### Task 16: A budget the person gives, managed by Clio

**Files:**
- Create: `crates/clio-brain/src/cli/chat/goal.rs`
- Modify: `adapters/pi/extensions/clio-guard/index.ts` (`goal {what, budget, close?}`), `crates/clio-brain/src/cli/chat/local.rs` (the held `goal`; served only in a person's turn whose words hold the amount), `crates/clio-brain/src/cli/tui/commands.rs` (`/goal <amount> <what>`, `/goal close`; the line `budget set: …` the person sees), `crates/clio-brain/src/pi/budget.rs` (`RunGuard` checks the open goal's total plus its reserve at each message), `crates/clio-brain/src/pi/preprompt.rs` (`GOAL_ASK`, `GOAL_80_ASK`), `crates/clio-brain/src/cli/chat/subagent.rs` (`tasks_block` gains `budget … · spent … · left …`), `crates/clio-brain/src/cli/notify.rs` (80 % and 100 %), `crates/clio-brain/src/cli/chat/subagent.rs` (tasks carry `goal`; their runner checks it), `docs/security.md` (S-47, S-07), `docs/usage.md`
- Create: `testing/attacks/cases/attack-88.json`

**Interfaces:**
```rust
pub enum Amount { Micro(u64), Tokens(u64) }
pub fn amount_in(person_words: &str, a: &Amount) -> bool; // "$20", "20 dollars", "20 USD", "2M tokens", "2,000,000 tokens"
pub struct Goal { pub id: String, pub what: String, pub budget: Amount, pub opened_ms: i64, pub closed_ms: Option<i64> }
pub fn open(run_dir: &Path, g: &Goal) -> Result<(), String>;   // refused: a dollar budget on a model whose price is Unknown
pub fn spent(d: &Dirs, run_dir: &Path, id: &str) -> spend::Totals;  // under <run>/goals/<id>.lock
pub fn over(t: &spend::Totals, budget: &Amount, reserve: u64) -> bool;  // an Uncounted line under a budget is over
pub fn at_80(t: &spend::Totals, budget: &Amount) -> bool;
pub const NO_PRICE: &str; // "Clio does not know this model's price, so she cannot hold a budget in dollars: give it in tokens, or set the model's price"
```
`GOAL_ASK` (with every message while the goal is open): plan the work to fit the budget (what you do, what you delegate, to how many agents, at which effort) and say where it stands at each task's end. `GOAL_80_ASK` (once, at 80 %): decide what to cut to finish inside it, or ask the person.

- [ ] **Step 1: Write the failing tests:** `the_amount_must_be_in_the_persons_words` (variants and near misses); `// S-07` `a_goal_set_raised_or_closed_in_a_clio_turn_is_refused`; `// S-47` `a_goal_stops_the_chat_and_every_task_under_it_at_its_budget_counting_the_reserve` (two tasks in two processes); `a_dollar_budget_on_an_unknown_price_is_refused_with_no_price_and_one_in_tokens_holds`; `the_tasks_block_carries_budget_spent_and_left_and_children_add_as_they_spend` (a child's lines raise the total before it ends); `at_80_percent_the_person_gets_a_line_and_a_notification_and_clio_gets_goal_80_ask_once`; `the_budget_set_line_is_shown_to_the_person`; `a_subscription_budget_is_said_to_be_an_estimate`; `// S-47` `an_uncounted_message_under_a_budget_stops_its_agent`.
- [ ] **Step 2:** `cargo test -p clio-brain --all-features --bin clio -- cli::chat::goal` and `--test pi_chat goal`. Expected: FAIL.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** Same commands; `just check`. Expected: PASS.
- [ ] **Step 5: Commit** `feat(budget): a goal with the person's budget is a hard stop for everything it spawns (S-47, S-07), attack 88`

---

## Phase 6 — Background commands that live until stopped

### Task 17: `keep: true`

**Files:**
- Modify: `crates/clio-toolhost/src/jobs.rs`, `adapters/pi/extensions/clio-guard/index.ts` (`bash` with `background: true` gains `keep`), `crates/clio-brain/src/cli/chat/local.rs`, `crates/clio-brain/src/cli/stop.rs` (kept jobs listed and stopped), `prompts/system/clio-host@…` (the jobs line, `clio-host@19.md:19`), `docs/security.md`, `docs/threat-model.md`, `docs/usage.md`

**Interfaces:** decided by Step 1.

- [ ] **Step 1: Check, before any code,** how a background command is launched in host mode (`crates/clio-node/src/host.rs:3`: `Systemd` through `sudo -n systemd-run` in a transient unit; `Bwrap` as a child) and what stopping the tool host does to each; how a kept job's output stays capped and cleaned when the tool host that reads it is gone (raw output does not outlive the session today, `jobs.rs:438-441`, S-58); how a kept job that reached out is still stopped when the conversation turns `suspect` (`jobs.rs:416-423`); how a later chat lists, reads and stops it. Put the answer to the owner if it changes a rule; otherwise write the interfaces here.
- [ ] **Step 2: Write the failing tests** the check calls for, at least `a_kept_job_outlives_the_chat_and_a_later_chat_stops_it`, `a_kept_job_that_reached_out_stops_when_the_conversation_turns_suspect`, `a_kept_jobs_output_is_capped_and_cleaned_when_read_later`, `slash_stop_lists_and_stops_kept_jobs`.
- [ ] **Step 3:** `cargo test -p clio-toolhost` and the brain's tests by name. Expected: FAIL.
- [ ] **Step 4: Implement.**
- [ ] **Step 5:** `just check`; `cargo test --workspace --all-features --no-fail-fast`. Expected: PASS.
- [ ] **Step 6: Commit** `feat(jobs): a background command can live until it is stopped`
