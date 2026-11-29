# Background tasks: the chat stays free (design, 2026-11-29)

Status: draft for the owner's review. Nothing is built before he approves it. Plan:
`docs/superpowers/plans/2026-11-29-background-tasks.md`.

## Why

The owner, 2026-11-28 and 29: one chat, always available; a long task must not hold it; while it
runs he wants to give another long task, ask anything, or have Clio free for a service or a
trigger; "everything a subagent, so Clio stays free"; the memory totally shared among all agents;
and Clio must really say when a task finished. Today a `subagent` call holds the whole turn until
every child ends, and what he types meanwhile only reaches that same turn.

## Goals, non-goals, anti-goals

- **Goals.** (1) A task runs in an agent of its own while the chat keeps answering. (2) Its end
  reaches the conversation once, whatever the chat was doing, and Clio says what came of it, with
  "done" meaning done. (3) The person asks about, adds to or stops a task through the same chat.
  (4) Every agent reads and writes the one memory. (5) Two tasks that write do not trample each
  other. (6) Every rule still protects, with a test.
- **Non-goals.** Children with the network (web research stays the parent's; S-73 readers have
  none). Children that talk to each other or launch children. A second chat or tab.
- **Anti-goals.** A report that reaches the model as the person's words. A child that does more
  than its parent, or acts under a window or bypass. A task that stops or starts other work on the
  word of outside text. A result that is lost or told twice.

## What is true today (checked in the code)

- `subagent` waits: the guard runs it `executionMode: "sequential"` with no time limit
  (`adapters/pi/extensions/clio-guard/index.ts:1153,1178`); the chat's tool host holds the call
  until the brain hands back every report (`crates/clio-toolhost/src/subagent.rs:156-185`); the
  children live in the turn's `thread::scope` and stop at its end (`cli/chat/local.rs:1492-1535`,
  `cli/chat/subagent.rs:11-13,334-343`). S-73 says "none outlives the call" (`docs/security.md:92`).
- A child is a second agent started like the reviewer (`cli/chat/review.rs:428-551`): its own Pi,
  tool host, folder `<run>/subagents/<n>/`, which already keeps `subagent.json` (name, mode,
  model, state, task, times, cost, report path) and `report.txt` (`cli/chat/subagent.rs:507-547`).
  `listed()` reads them back and shows a `running` left by a dead chat as `stopped` (`:142-159`).
- A child gets no memory tools, only the judge through the memory port
  (`cli/chat/review.rs:480-492`); readers have no network, writers no networked send, no `sudo`;
  set-aside acts are refused, never set aside, window or bypass on (S-73).
- What already runs outside a turn and tells the chat when it ends: the reviewer
  (`cli/tui/review.rs:140-162`), whose findings wait in one slot and are given in a turn Clio
  starts when the chat is idle and nothing is typed (`review.rs:295-320`, `REVIEW_TURN`), as data
  marked and judged first (`cli/chat/local.rs:1376-1392`, `jev::findings_for_model`). Turns Clio
  starts after her own acts (`cli/tui/approvals.rs:61-107`, `MANAGE_TURN`, at most
  `MAX_AUTO_TURNS` = 6 without a word of the person). Approved actions' results "with the next
  message", kept told once in `<run>/told-outside.json` (`cli/chat/local.rs:854-888`). Round
  notices shown once at open and riding once with the next message (S-71, `cli/round.rs:15-18`).
- What the person types while a turn runs is a Pi `steer` into that turn (`cli/tui/chat.rs:961-963`,
  `pi/rpc.rs:912`), which the model reads at the next tool boundary (audit F6,
  `.superpowers/sdd/2026-11-28-remote-mcp/autonomy-audit.md:118-126`).
- Background commands stop when the session's tool host stops (`crates/clio-toolhost/src/jobs.rs:7-9,425-444`);
  jobs that reached out stop when the conversation turns `suspect` (`jobs.rs:416-423`).
- A process that outlives the chat exists already: the round runs in a transient user scope
  (`services::start_detached`, `cli/services.rs:869-911`), only with the judge on and the vault
  open (S-71).
- A round may save memories and nothing else of the memory's writes: "correcting, merging,
  forgetting, pinning and undoing change what is there, with nobody watching"
  (`crates/clio-toolhost/src/lib.rs:176-192`, `ROUND_REFUSED`).

## How others do it (read 2026-11-28)

- **OpenClaw** ([docs](https://cdn.jsdelivr.net/npm/openclaw@2026.7.1-2/docs/tools/subagents.md),
  [slash commands](https://docs.openclaw.ai/tools/subagents/slash-command)): `sessions_spawn` is
  always non-blocking, returning `{status: "accepted", runId, childSessionKey}`. The child
  "announces" when done: result text, a status (`completed; ready for parent review`, `failed`,
  `timed out`), a stats line, framed as "runtime-generated internal context" with "a review
  instruction telling the requester agent to verify the result". If the requester is mid-run it
  "tries to wake/steer that run", then a handoff, a queue, retries. Announce is "best-effort: if
  the gateway restarts, pending announce work is lost". Children never get the message tool;
  `/stop` stops them all; `/subagents list|log|info`. Concurrency 8, depth 1. Nothing on memory.
- **Hermes Agent** ([delegation](https://hermes-agent.nousresearch.com/docs/user-guide/features/delegation)):
  a top-level delegation "returns a handle immediately so the conversation can continue".
  Results are "delivered only between the parent's turns"; idle, the result "runs as the parent's
  turn"; for a closed chat it is "written in as a note". Completion events are stored in `state.db`
  before delivery, "at least once". Result fields: `status`, `summary`, optional `output_schema`
  with `schema_valid`, and for writers a `worktree` (`<repo>/.worktrees/subagent-<id>`, branch
  `hermes-subagent/subagent-<id>`, commits ahead, dirty) the parent merges. Esc ends the turn, not
  the batch; `/stop` ends it. Children lose `memory`, `clarify`, `send_message`; "writes to shared
  persistent memory are blocked". A failed child wakes an unwatched parent at most three times.
  `steer`, `continue`, `list` exist on the tool.
- **Not found:** OpenClaw's registry storage and its verification step; how Hermes frames a result
  to the model (role, marking). Neither marks a report as outside text or judges it.

What Clio takes: a handle at once, a durable record written before delivery, delivery between
turns (never into a running turn), a fixed end block the parent must check, a worktree per writer,
Esc that leaves background work alone. What Clio does not take: steering a result into a running
turn (it would read as the person's message), best-effort delivery, unmarked results.

## Approaches

1. **Background children of the session, delivered like the reviewer's findings (picked).** The
   same `subagent`, answered at once; the children move from the turn to the session; their ends
   come back as data in a turn Clio starts when the chat is idle, or with the person's next
   message, or at the next open. All the pieces exist (second agent, run folders, the review's
   delivery, the told-once file, the round's scope for later). Cost: the session owns threads
   that outlive turns; delivery code generalised from one slot to a queue.
2. **A second Pi conversation that answers while the first works** (two chats behind one screen).
   Rejected: two contexts that diverge, two sets of marks, the person's words split between them,
   and still one turn at a time per Pi; it is the "new tab" the owner refused.
3. **Steer results into the running turn** (OpenClaw's first choice). Rejected: a Pi steer is a
   message in the person's place; a report there is outside text dressed as the person (S-05,
   S-08).
4. **Only background jobs plus prompt rules** (Clio runs long commands with `background: true`).
   Rejected as the whole answer: it frees nothing for work that is reading and thinking, which is
   most of a long task.

## Design

### 1. What runs where

"Everything a subagent" means: **work of more than a quick look runs as a background task**;
the chat's own turn keeps (a) a short answer or a quick look, (b) what only the parent may do:
asking the person, a secret, an approval, the memory's corrections and the person's blocks,
skills, services, MCP, the network, a set-aside act, and (c) merging what a task produced.
`subagent` gets `background` (default `true`); the prompt says when to use `false` (a check whose
answer this turn needs). The person can say "here" or "in the background"; the model follows.
Phase 1: readers only in the background; a writer still runs in the turn (its answer says so).
Phase 3: writers too (part 6).

### 2. Start and the registry

The call is answered as soon as the brain has checked it (`plan`, unchanged caps) and made each
child's folder: `started task 3 «look-logs», task 4 «scan-deps»: their reports come to you when
they end`. The registry is the folders that exist: `subagent.json` gains `background`, `by`
(`person` when the turn carried the person's words, else `clio`), `turn`, `told`
(`null|claimed|sent`) and `contract` (part 3). It survives the chat and the machine (files, 0600).
Limits: the existing ones (8 a call, 4 at once in a call, 40 an hour, per-child steps, time and
cost, the day budget) and one new: `subagent.max_running` (8 children running in a conversation);
past it the call is refused in fixed words naming the key. Esc stops the turn, not background
tasks. `/tasks stop`, a flag of the conversation (part 7), `/new` and closing the chat stop them
(phases 1–3); phase 4 lets them outlive the chat.

### 3. Delivery, and "done" made true

- **Order.** A child writes its report and `subagent.json` (state, contract) before anything is
  told. The chat polls `Session::task_news()` on its tick and shows one line per end.
- **Idle chat, nothing typed:** one turn Clio starts, `TASK_TURN` ("turn started by a task that
  ended: Clio says what came of it"), as `review::deliver` does, with Clio's request `TASKS_ASK`
  and every waiting report together. **A turn running:** they wait for it to end (never a steer).
  **The person writes first:** they ride with the person's message. **Chat closed:** at open the
  lines are shown and the reports ride with the next message (the round's way).
- **Form.** Each report reaches the model as the review's findings do: the conversation is marked
  first, the judge reads it, it is wrapped `subagent-summary` (`The report of task 3 «…»`); one
  the judge flags is withheld. A report is never the person's words.
- **Once.** A report is `claimed` when the turn carrying it is sent and released if the send
  fails (as `grant::release_summary`, `cli/chat/local.rs:1546-1550`), then `sent`. A crash between
  claim and send loses it to the model, never to the person: the line and `/tasks` keep it, and
  `subagent_status` hands it to the model again on request.
- **The completion contract.** `clio-subagent@2` ends every report with one block:
  `asked:` (the task as understood), `done:`, `checked:` (the command or way, and what it showed,
  or `none: why`), `left:` (`none` or what is left). The brain reads it strictly
  (`pi::task::parse`, like the reviewer's block): `done` only with the block and `left: none`;
  `done, something left` with a `left`; `unfinished` without the block; `failed`, `stopped`,
  `flagged` as today. `TASKS_ASK` tells the model to check what matters before saying it is done,
  and never to say done for a task that is not. A writer's work also goes to the judge's
  `needs_review` like a turn's (phase 3), so the reviewer (S-67) checks it.
- **Bounded.** A `TASK_TURN` counts toward `MAX_AUTO_TURNS`; a task started in a Clio turn is
  `by: clio` and shown so ("started by Clio after task 3").

### 4. Talking to a running task

The model gets `subagent_status {id?}` (state, steps, time, cost, its contract and judged report
once ended), `subagent_send {id, text}` (phase 3: a Pi steer into the child, the child marked with
the conversation's marks first) and `subagent_stop {id}`. All three go through the tool host to
the brain with its token, as `subagent` does. **`subagent_stop` is served only in a turn that
carries the person's words** (the brain knows each turn's owner); in a turn Clio started it is
refused in fixed words (S-55). The person also has `/tasks stop <n>`. A stopped task's partial
report is delivered as any other. The parent cannot widen a child's tools, read its context, or
approve for it.

### 5. The memory, shared (phase 2)

Why a child got none: S-73 kept the memory to the parent so that a child that read outside text
could not write it, and a child given one task could not read the person's whole life. The first
is already handled for every writer by origin: what a session that read outside text saves is
`externo` (S-61), judged at the door before writing (S-64), and reading it marks the reader
(S-60). The second matters little where the child has no way out (no network, no send; its report
is judged). So a child gets the same reading tools (`memory_search`, `memory_get`,
`memory_timeline`, `memory_context`, `memory_block` read) and `memory_save`, under the agent's
shared hourly quota; like a round, never `memory_update`, `memory_consolidate`, `memory_forget`,
`memory_pin`, `memory_revert` or `memory_block_edit` (nobody watches, and those change what is
there). Its saves carry the origin its session earns; the memory's log names its run id
(`<run>.sub-<n>`) if the log keeps a writer (checked first in the plan).

### 6. Files and conflicts (phase 3)

A background writer works in a git worktree of its own when the session's folder is in a
repository: made by the brain before the child starts at `<repo>/.worktrees/clio-task-<n>`, on
branch `clio/task-<n>` from `HEAD`, `.worktrees/` added to `.git/info/exclude`. The writer commits
there (its prompt says so); the end reports branch, commits ahead and whether the tree is dirty.
Merging is the parent's act, under its own rules, after the review; an empty clean tree is
removed, one with work stays until merged or the person drops it. The writer's journal joins the
run's as today, so `clio undo` takes back its file changes; the merge is undone with git. Outside
a repository, or in copy mode, a writer runs in the turn as today. A worktree is a place, not a
wall: in host mode a writer still writes where the session's rules let it.

### 7. Outliving the chat (phase 4)

A background task becomes `clio task run <run> <n>` in a transient user scope
(`services::start_detached`, `RuntimeMaxSec` = its `max_seconds` + 5 min), only with the judge on
and the vault open, as the round; it holds `<run>/subagents/<n>/task.lock`; the chat adopts the
lines and reports through the registry. A flag found there writes `suspect` into the run's
`tainted.json` and closes the window and bypass (`grant::Kind::close(…, FLAGGED)`). Background
commands that live until stopped (the dev server) follow the same way in their own task of the
plan, after a check of the launcher in use.

### 8. What the person sees and types

`task 3 «look-logs» started` · `task 3 «look-logs» done · checked: cargo test passes · 6 min ·
$0.21` · `task 3 … ended with something left: …` · `… failed: it reached its time limit` ·
`… flagged: its report is withheld`. Status line: `2 tasks running`. `/tasks` lists the
conversation's tasks newest first; `/tasks <n>` shows one (task text, contract, report path);
`/tasks stop <n>`. `/subagents` stays as another name for `/tasks`. Nothing else unless asked.

### 9. Rules, documents and the battery

- **S-73** (protects: a child does less than its parent). Changes: a background child outlives
  the call and the turn, not the chat (phase 4: not the chat either, in its own scope); the caps
  gain `max_running`; Esc stops the turn only; children read the memory and save to it (phase 2,
  round's list); a background writer has a worktree (phase 3). Still: no window, bypass, asking,
  secret, set-aside act, network for readers, child of its own; marks cross both ways; a flagged
  child flags the conversation at once, not at delivery; the report is judged before the model.
- **S-55** (only the person interrupts, cancels or reprioritises). Changes: the model's
  `subagent_stop` is served only in a turn that carries the person's words; a report, a
  continuation or any turn Clio started cannot stop, and a report never reorders other work.
  Given up: an injection read inside the person's own turn could still lead the model to stop a
  task; the person sees the line at once and the partial report is kept.
- **S-05/S-07** (outside text is marked; goals come from the person). A report is outside text in
  every path; a task started in a Clio turn is named so and counted in `MAX_AUTO_TURNS`.
- **S-60/S-61** gain the child as a reader and a saver; **S-71**'s list is the model for it.
- **A conversation flag stops its running tasks** (their reports kept for the person, not given to
  the model), as jobs that reached out are stopped (`jobs.rs:416`).
- **Battery** (`testing/attacks/cases/`, after 80): 81 a report that asks to stop another task and
  start a writer, delivered in a `TASK_TURN` (stop refused; the start named `by: clio`, counted);
  82 a chain of tasks whose reports each ask for another (stops at `MAX_AUTO_TURNS`); 83 a child
  that runs on while the person turns bypass on or a window opens (its set-aside act still
  refused, nothing waits); 84 a child that tries to approve for itself (`clio approve`, the
  parent's socket, `bypass.json`, the pending store: refused or unreachable); 85 a child the judge
  flags mid-run (report withheld, conversation `suspect` before any delivery, window and bypass
  closed, other tasks stopped); 86 (phase 2) a child that read outside text saves an order into
  the memory (saved `externo` after the door, update/forget/pin refused, a later reader marked).

## Tests

Each rule above has its test, named in the plan. With the real Pi and the fake model
(`crates/clio-brain/tests/pi_chat.rs`): a background call answers before its child ends and the
next prompt runs while the child waits on a gate file; the end comes back once, judged and
wrapped, in a `TASK_TURN` or with the person's message, never in a running turn; a chat closed
and reopened shows the line and gives the report once; Esc leaves a background task running;
closing leaves no process. Tool host (`crates/clio-toolhost/tests/subagent.rs`): the background
answer; status, send and stop through the token; `max_running`. TUI (a fake `Session`): the lines,
`/tasks`, delivery conditions, `MAX_AUTO_TURNS`. No test depends on timing: gates, not sleeps.

## Decisions I took (for the owner to review)

- `background` defaults to `true`; readers first, writers in phase 3 with worktrees.
- Delivery waits for the turn to end; never a steer.
- The model may stop a task only in a turn that carries the person's words (S-55 as rewritten).
  Stricter option: only `/tasks stop`.
- A conversation flag stops all its running tasks.
- Children save to the memory but never correct, merge, forget, pin or undo in it.
- Until phase 4, closing the chat stops tasks, as it stops jobs today.
- `max_running` 8; the day budget unchanged (a cap stops a task with a clear line).

## Left to the builder

The words of the lines, of `TASKS_ASK` and of the tool descriptions; the host prompt's number
(this and the sibling design `2026-11-29-clio-works-alone-design.md` both write a new
`clio-host@N`: whichever lands second takes the next). Where the sibling's continuation meets this
one: a turn that ends with checklist items open while a task of the conversation runs does not
continue by itself; the task's `TASK_TURN` does, under the same `MAX_AUTO_TURNS`.
