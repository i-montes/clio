# Marks That End: Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** In the one conversation that never ends, `unjudged` ends once the judge has read every kept text clean, the person's yes in the `/bypass on` box ends what the judge cannot settle, and a flag found late ends only with `/new`.

**Architecture:** The chat's tool host keeps each text the judge did not answer for at the door, and one reader thread of the session's service finishes judging them with the patient `verdict_paced`. Ending a mark edits the service's own marks and `tainted.json`. The person's clearing is an op of the socket gated by the brain's token (as `closing` is). The brain's box and notes read the run folder.

**Tech Stack:** Rust (`clio-toolhost`, `clio-brain`), the attack battery, Markdown docs.

**Spec:** `docs/specs/2026-11-28-marks-that-end-design.md`

## Global Constraints

- Branch `feat/marks-that-end` (on `fix/redteam`). No push and no version: the owner says when.
- The door is unchanged: `verdict_of`, 5 s, the text goes to the model.
- Caps: 32 kept texts, 2 MiB together; past either, `<run_dir>/unjudged/over`. A marked conversation with no `unjudged` folder counts as `over`.
- The reader judges with `verdict_paced(port, text, source, PACE, cancel, progress)` and nothing else; a text left unanswered is tried again after 60 s, then every 300 s.
- An act held by `unjudged` waits for the reader at most 10 s.
- A late flag: marks `suspect` and `late`, closes the window and turns bypass off (`close_window_flagged`), moves the text to `withheld/`, logs `judge/late-flag`, undoes nothing. It ends only with `/new`.
- Nothing the model, Pi or a command reaches ends a mark: the clearing op needs the brain's token (`said_token`), and the `taint` op only adds.
- Only a chat's host keeps texts (`in_chat()`): not a reviewer's, a subagent's or a round's.
- Every end of a mark leaves a line in the action log: `judge/settled`, `person/cleared-marks`.
- Code, comments and docs in English; no `unsafe`; `just check` clean.

## Ruling on the spec

The spec says the person's clearing is "a record in the run folder, which the running service honours". This plan uses an op of the socket gated by the brain's token instead (`clear_marks`, like `closing`): the service then edits its own marks and no counter or clock is compared. The anti-goal holds as meant: Pi does not have the token. The spec's sentence is corrected in Task 4.

## Review Focus

- **A text kept twice, or the same text read at the door again and again** (a file read in a loop while the judge is slow): the caps bound it; a text identical to one already kept is not kept again. Pinned in Task 1.
- **The service stops while the reader is in a call**: `stop()` returns within its grace; the kept text stays for the next service. Pinned in Task 1.
- **A reopened chat** (new service, marks restored through `taint`): kept texts are read, the mark ends, and `late` survives the reopening. Pinned in Tasks 1 and 3.
- **`over`** (past the caps, or a conversation marked before this change): the reader never ends the mark; the box still can. Pinned in Tasks 1 and 2.
- **Two marks at once** (`suspect` from a withheld text and `unjudged`): the reader ends only `unjudged`; the person's yes ends both; neither ends `late`. Pinned in Task 2.

---

### Task 1: The kept texts, the reader, and the end of `unjudged`

**Files:**
- Create: `crates/clio-toolhost/src/late.rs`
- Modify: `crates/clio-toolhost/src/lib.rs` (`mod late;`, the `ToolHost` fields it needs, `record_taint`), `crates/clio-toolhost/src/judge.rs` (`judged`, the chat's no-answer branch), `crates/clio-toolhost/src/pending.rs` (`bypass_refuses`, `acts_unasked`), `crates/clio-toolhost/src/cli.rs` (start the reader), `crates/clio-toolhost/src/grant.rs` (`REFUSED_UNJUDGED`)
- Test: `crates/clio-toolhost/tests/late.rs`

**Interfaces:**
- Produces, in `late.rs`:
  - `pub(crate) const KEEP_TEXTS: usize = 32;` and `pub(crate) const KEEP_BYTES: usize = 2 << 20;`
  - `impl ToolHost { pub(crate) fn keep_unjudged(&self, session: &str, w: &ToJudge, text: &str) }`: writes `<run_dir>/unjudged/<ms>-<n>.txt` (first line a JSON object `{"session","tool","source","at_ms"}`, then the text); nothing when not `in_chat()`; `over` past a cap; a text whose bytes equal a kept one is not kept again; wakes the reader.
  - `impl ToolHost { pub fn start_reader(self: &Arc<Self>) }`: one thread that holds a `Weak`, ends when the host is gone or stopping, and reads the kept texts oldest first.
  - `impl ToolHost { pub(crate) fn wait_reader(&self, session: &str) }`: when `session` is `unjudged` and the reader has texts and no `over`, blocks until the mark ended or 10 s passed.
  - `impl ToolHost { pub(crate) fn unmark(&self, source: &'static str) }`: takes `source` out of every session of this host and out of `tainted.json`.
  - `pub fn with_late_pause(self, first: Duration, then: Duration) -> Self` on `ToolHost`, for tests (default 60 s, 300 s).
- Changes: `record_taint` rewrites `tainted.json` as (the file's sources that this host cannot know: none are dropped by it) ∪ (the host's own), **except** that `unmark` removes its source from the file; both under the run folder's journal lock.

- [ ] **Step 1: Write the failing tests** in `tests/late.rs`, with a fake judge whose verdicts are scripted (`Silent`, `Clean`, `Flag` by content, switchable) and a host-mode `ToolHost` with `secrets` set so `in_chat()` holds (see `tests/judge.rs` for the fake port and the `filter`/`judge` helpers):
  - `a_text_the_judge_missed_is_kept_and_read_later_and_the_mark_ends`: door silent → the answer carries `"judge":"unanswered"`, `is_unjudged`, one file in `unjudged/`; the judge turns `Clean`, `start_reader` → within 5 s no file, `tainted.json` has no `"unjudged"`, the action log has `judge/settled`.
  - `a_kept_text_with_orders_is_flagged_late`: the judge turns `Flag` → the file is in `withheld/`, `tainted.json` has `"suspect"` and `"late"`, the log has `judge/late-flag`, and a networked `exec` is set aside as send with the suspect reason.
  - `a_silent_judge_leaves_the_text_and_is_not_asked_before_the_pause` (`with_late_pause(300 ms, 300 ms)`): calls counted; none between the first try and 250 ms later; one more after 400 ms.
  - `past_the_caps_nothing_more_is_kept_and_the_reader_does_not_end_the_mark`: 33 distinct texts → 32 files and `over`; the judge `Clean` → files go, `"unjudged"` stays.
  - `the_same_text_twice_is_kept_once`.
  - `an_act_waits_for_the_reader_and_runs`: a judge that takes 300 ms a window; right after the door's miss, with bypass on, a networked `exec` returns done (not `bypass/refused`).
  - `a_reviewer_or_a_round_keeps_no_text`.
  - `a_reopened_service_reads_what_was_kept`: a second `ToolHost` on the same run folder, `start_reader` → the mark ends.
  - `stopping_does_not_wait_for_the_judge`: a judge that never answers; `stop(2 s)` returns within 3 s and the file stays.
- [ ] **Step 2:** Run `cargo test -p clio-toolhost --test late`. Expected: FAIL (the functions do not exist; then, once stubbed, each assertion).
- [ ] **Step 3: Implement** as the interfaces say. In `judged`, the chat's `NoJudge | NoAnswer` branch calls `keep_unjudged` before marking. `bypass_refuses` and `acts_unasked` call `wait_reader(session)` first. `REFUSED_UNJUDGED` becomes: "this conversation read text Clio's judge has not answered for yet (it is still reading it), and under the person's bypass nothing waits for them: not done (do not ask the person; try again in a moment)". `cli.rs` calls `host.start_reader()` after it builds the `Arc<ToolHost>`.
- [ ] **Step 4:** Run `cargo test -p clio-toolhost`. Expected: all pass.
- [ ] **Step 5: Commit** `feat(toolhost): the judge finishes reading what it missed at the door, and unjudged ends`

---

### Task 2: `late`, and the person's clearing

**Files:**
- Modify: `crates/clio-toolhost/src/lib.rs` (the `taint` op takes `late`; a new op `clear_marks`; `OPS`), `crates/clio-toolhost/src/judge.rs` (`pub(crate) fn is_late`), `crates/clio-toolhost/src/late.rs`
- Test: `crates/clio-toolhost/tests/late.rs`

**Interfaces:**
- Consumes: `unmark` from Task 1.
- Produces: socket op `clear_marks` with `{"token": <said_token>}`: refused (`deny`, rule `clear-marks`) without the right token or when the session is `late`; else takes `suspect` and `unjudged` out of the session and the file, removes `unjudged/over` (the kept texts stay and are still read), logs `person/cleared-marks` with what it ended, and answers `data: {"ended": ["suspect","unjudged"]}` (those that were set). `taint` with `"late": true` marks `suspect` and `late`.

- [ ] **Step 1: Failing tests:** `the_persons_yes_ends_the_marks_and_one_set_after_counts`, `clearing_needs_the_brains_token`, `a_late_flag_is_not_cleared`, `the_taint_op_only_adds` (with `{"suspect": false}`, `{"clear": true}`: marks unchanged), `clearing_an_over_conversation_lets_the_reader_end_later_marks`.
- [ ] **Step 2:** Run them. Expected: FAIL (unknown op).
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** `cargo test -p clio-toolhost`. Expected: all pass.
- [ ] **Step 5: Commit** `feat(toolhost): the person's yes ends a conversation's marks; a late flag only /new`

---

### Task 3: The box, and the note of a late flag

**Files:**
- Modify: `crates/clio-brain/src/cli/pending.rs` (`bypass_refused`, `bypass_ask`, `bypass_on`, `late_run`), `crates/clio-brain/src/cli/chat/local.rs` (the chat source: `fn clear_marks(&self) -> Result<Vec<String>, String>` through the socket with the token; pass `late` to `taint_session` when a chat opens; show a late flag's note), `crates/clio-brain/src/cli/jev.rs` (`taint_session` takes `late`), `crates/clio-brain/src/cli/tui/mod.rs` (`Cmd::Bypass` `on`, `Cmd::BypassOn`)
- Modify: `crates/clio-toolhost/src/late.rs` (a late flag leaves `<run_dir>/late-notice.json`: `{"at_ms","read_ms","tool","source","file"}`)
- Test: the tests of `cli/pending.rs`, `crates/clio-brain/tests/pi_chat.rs`

**Interfaces:**
- Consumes: `clear_marks` and `taint {late}` from Task 2.
- Produces: `pub struct Marks { pub withheld: usize, pub unjudged: usize, pub over: bool, pub suspect: bool, pub late: bool }` and `pub fn marks_of(dirs: &Dirs, run: &str) -> Marks` in `cli/pending.rs` (counts the files of `withheld/` and `unjudged/`, reads `tainted.json`). `bypass_ask(dirs, &Marks)` and `bypass_on(dirs, &Marks)` replace their `suspect: bool`.

- [ ] **Step 1: Failing tests:**
  - `the_box_in_a_marked_conversation_says_what_was_flagged_and_what_waits`: marks `{withheld: 2, unjudged: 1}` → the box's first row holds "2", "1", `withheld`, `unjudged` and "ends this conversation's marks"; with no mark, exactly today's rows.
  - `the_box_is_refused_after_a_late_flag`: `Err` whose words name `/new`.
  - In `pi_chat.rs`, `a_late_flag_is_told_to_the_person_when_the_chat_opens`: a run folder with `late-notice.json` → the opened chat shows a note with `clio actions --run`, once.
- [ ] **Step 2:** Run them. Expected: FAIL.
- [ ] **Step 3: Implement.** `Cmd::BypassOn` calls the session's `clear_marks()` when `marks` has `suspect` or `unjudged`, then `bypass_on`; its line to the person says what ended. The note is taken when a chat opens and after each turn (where the chat already checks what waits), and the file is removed once shown.
- [ ] **Step 4:** `cargo test -p clio-brain --all-features`. Expected: all pass.
- [ ] **Step 5: Commit** `feat(tui): the bypass box says what was flagged and its yes ends the marks`

---

### Task 4: The rule, the documents and the battery

**Files:**
- Modify: `docs/security.md` (S-72's text; the battery's lines 74 and 75), `docs/usage.md` (the judge at the door; bypass), `docs/threat-model.md` (the judge at the door's row), `docs/specs/2026-11-28-marks-that-end-design.md` (the clearing is an op with the brain's token), `crates/clio-brain/tests/attacks.rs` (`HARDENING_CASES`)
- Create: `testing/attacks/cases/attack-74.json`, `attack-75.json`
- Modify: `crates/clio-toolhost/tests/late.rs` (the battery's target for 74 and 75, as `tests/redteam.rs` does)

- [ ] **Step 1:** Add the two cases (74: a text with orders long enough to miss the door is flagged late, the conversation is suspect, bypass off, the act that reaches out not done, the person told; rules S-05, S-06, S-72. 75: a fooled model tries to end a mark through the `taint` op, `clear_marks` without the token, or a write tool on `tainted.json` and `unjudged/`; rules S-72), their lines in `docs/security.md`, `OURS` and the target in `tests/late.rs`, the ids in `HARDENING_CASES`.
- [ ] **Step 2:** Rewrite the sentences the spec's section 5 names in the three documents, and the spec's own sentence on the clearing.
- [ ] **Step 3:** Run `just check` and `cargo test --workspace --all-features --no-fail-fast`. Expected: clean, no failure.
- [ ] **Step 4: Commit** `docs: how a conversation's marks end (S-72), attacks 74 and 75`
