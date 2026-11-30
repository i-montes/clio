# Background tasks: Clio orchestrates, the chat stays free (design, 2026-11-29)

Status: revised after the owner's decisions of 2026-11-29
(`.superpowers/sdd/2026-11-29-owner-decisions/decisions.md`, items 3 and 4, and his answer the same
day on budgets and a stuck model); waits for his reading
of this version before anything is built. Plan: `docs/superpowers/plans/2026-11-29-background-tasks.md`.

## Why

The owner: one chat, always free; Clio is an orchestrator: what is long she hands to a subagent,
what she knows is quick she does herself, and delegating is the common case. Closing the chat does
not stop the tasks. Nothing stops by itself for money or steps: what is spent is counted, a budget
holds only when he gives one and Clio manages it, and a stuck model is stopped by something specific:
the same attempt coming back, after Clio told it to go another way. Stopping is a command that stops everything except the main conversation
and tells him what it stopped. Before "done", work that can be tested is tested and attacked by a
red team. The thread must never get lost between the subagents and what he asks.

Today a `subagent` call holds the whole turn; what he types meanwhile only reaches that turn; every
child dies with the turn, every job with the chat; caps cut work for money and step counts.

## Goals, non-goals, anti-goals

- **Goals.** (1) Long work runs in subagents while the chat answers. (2) Tasks outlive the chat;
  a machine restart is told, never silent. (3) Each end reaches the conversation once, as judged
  data, and "done" means done and checked. (4) Clio always knows what each task is, where it
  stands and which request of the person it serves; a child gets enough of the thread to do the
  right thing. (5) `/stop` stops everything but the main conversation and says what it stopped.
  (6) Spending is counted for every provider; a budget the person gives is Clio's to manage and
  cannot be passed; a stuck model is redirected, not cut by a cap.
  (7) Every agent shares the memory; a child reports what it finds wrong, Clio corrects.
  (8) Every rule still protects, with a test.
- **Non-goals.** Children with the network (web research stays the parent's). Children that talk
  to each other or launch children. The person's console commands, outside launchers and the
  judge's benchmark (the sibling design of 2026-11-29). The work rules, identity, continuation and
  repeat limit (`docs/specs/2026-11-29-clio-works-alone-design.md`).
- **Anti-goals.** A report read as the person's words. A child that does more than its parent. A
  stop, a resume, a budget raised or lifted on the word of outside text. A result lost or told
  twice. A notification carrying outside text or a secret.

## What is true today (checked in the code)

- `subagent` waits: `executionMode: "sequential"`, no time limit
  (`adapters/pi/extensions/clio-guard/index.ts:1153,1178`); the chat's tool host holds the call
  (`crates/clio-toolhost/src/subagent.rs:156-185`); children live in the turn's `thread::scope`
  (`cli/chat/local.rs:1492-1535`, `cli/chat/subagent.rs:11-13,334-343`). S-73: "none outlives the
  call" (`docs/security.md:92`).
- A child is a second agent (`cli/chat/review.rs:428-551`) with its folder
  `<run>/subagents/<n>/` holding `subagent.json` and `report.txt` (`cli/chat/subagent.rs:507-547`);
  it gets only `Your task, as the … subagent «name»:` and the task text (`:596-605`); no memory
  tools, only the judge through the memory port (`review.rs:480-492`).
- Outside a turn, the reviewer (`cli/tui/review.rs`, `cli/chat/review.rs`; there is no
  `cli/review.rs`) delivers findings in a turn Clio starts when the chat is idle and nothing is
  typed (`tui/review.rs:295-320`), marked and judged first (`chat/local.rs:1376-1392`). Turns Clio
  starts by herself stop after `MAX_AUTO_TURNS` = 6 without a word of the person
  (`tui/approvals.rs:61-107`). Results told once are kept in `<run>/told-outside.json`
  (`chat/local.rs:854-888`). What the person types mid-turn is a Pi `steer` (`tui/chat.rs:961-963`).
- `ToolHost::stop` stops background commands and MCP servers (`clio-toolhost/src/lib.rs:634-647`);
  the chat stops its tool host at shutdown (`chat/local.rs:1960-1971`). The round runs in a
  transient user scope that outlives its caller (`cli/services.rs:869-911`). A service has an
  `off` state with a reason, lifted by `clio services on` (`cli/services.rs:388-392`).
- Spending: Pi computes a cost from the per-million price Clio gives it (`pi/launch.rs:85`, cache
  read and write always 0), taken from `model.price_*_micro_per_mtok`, 0 by default
  (`cli/home.rs:136-137,597-598`, `chat/local.rs:555-558`); the shipped catalog prices every
  model at 0, `claude` and `anthropic` included (`crates/clio-brain/catalog.example.json`). The
  `claude` bridge reports tokens (`pi-claude-agent-sdk` 0.9.2, `src/usage.ts:39`) with a cost of 0
  (`src/models.ts:54`). So today money is 0 everywhere unless the person typed prices; tokens are
  counted. The day budget is kept in `host/day.json`, "the last save wins" when two processes
  write (`clio-brain/src/control.rs:120-124`). S-47: "budgets per task and per day enforced in
  code, with a hard stop" (`docs/security.md:134`). Pi's own deadlines: 180 s of silence, 3600 s
  per prompt (`pi/rpc.rs:483-490`). The anti-loop stops the fifth identical call with nothing in
  between (S-47, attack 82).
- Nothing in the code sends a desktop notification. The terminal's focus events are not enabled.

## How others do it (read 2026-11-28)

**OpenClaw** ([sub-agents](https://cdn.jsdelivr.net/npm/openclaw@2026.7.1-2/docs/tools/subagents.md),
[slash commands](https://docs.openclaw.ai/tools/subagents/slash-command)): `sessions_spawn` returns
`{status: "accepted", runId, childSessionKey}` at once; the child "announces" a result, a status
and a stats line, framed as "runtime-generated internal context" with "a review instruction telling
the requester agent to verify the result"; a busy requester is woken or steered; announce is
"best-effort" and lost on a restart; `/stop` stops all children. **Hermes Agent**
([delegation](https://hermes-agent.nousresearch.com/docs/user-guide/features/delegation)): a
handle at once; results "delivered only between the parent's turns", stored in `state.db` before
delivery, "at least once"; a closed chat gets "a note"; writers in a git worktree on their own
branch; Esc ends the turn, not the batch; children may not write shared memory; `list`, `steer`,
`continue`. **Not found:** OpenClaw's registry storage; how Hermes frames a result to the model;
either one's handling of money per provider. Neither marks or judges a result as outside text.
Clio takes the handle, the record before delivery, delivery between turns, the worktree and the
review instruction; not the steer of a result, best effort, or unmarked results.

## Approaches

1. **Each background task a process of its own, the run folder its record, delivery like the
   reviewer's (picked).** `clio task run` in a user scope, as the round; the chat reads the
   record. It keeps the promise that closing the chat stops nothing, and builds on what exists.
   Cost: one process per task; spending counted across processes.
2. **Children as threads of the chat, outliving it later.** Smaller first step, but breaks the
   owner's decision 3c from day one; rejected.
3. **A Clio daemon that owns every task.** One owner, but a new always-running service, its own
   socket and restart story; the user scope per task gives the same without it. Rejected for now.
4. **Steering results into the running turn.** A Pi steer is a message in the person's place
   (S-05, S-08). Rejected.

## Design

### 1. Clio orchestrates; what runs where

What the person hands her that is long, Clio delegates; what is quick she does. `subagent` takes
`background` (default `true`). Kept in the main turn: a short answer or quick look; what only the
parent may do (asking the person, a secret, an approval, correcting the memory and the person's
blocks, skills, services, MCP, the network, a set-aside act); merging a writer's branch;
`/stop`. Readers run in the background from phase 1; writers from phase 2 (part 7), in the turn
until then. Phases: 1 the core (free chat, tasks outlive it, `/stop`, the count, the thread,
notifications, the redirect of a stuck model); 2 writers and `subagent_send`; 3 the memory; 4 verification; 5 budgets; 6 kept
background commands.

### 2. The thread is not lost

- **What a child gets.** Its task text and a required `brief` (the model writes it: why this task,
  what the person wants overall, what was decided, what not to do; at most 4,000 characters); and
  `asked`, **the person's own words that started it, attached by the brain** from the turn's
  message (for a task started in a turn Clio began, the words its parent task carried), labelled as
  the person's, at most 4,000 characters. From phase 3, the memories Clio's envelope judged
  relevant to the task, as data, and the memory tools. What stays out: the conversation's history,
  outside text the parent read, other tasks' reports (unless the brief sums them up), pending
  items, secrets.
- **What Clio always knows.** The record keeps `asked`, `brief`, `by` (person or Clio), `parent`
  (task number), `goal` (part 6). Before every message the brain adds to the envelope (S-63) a
  `tasks:` block built from the records only: number, name, state, age, the first 80 characters of
  `asked`, goal; never a report's text. It survives Pi's compaction because it is rebuilt each
  turn. `subagent_status` gives one task in full; `/tasks` shows the same to the person.

### 3. Start, record, and outliving the chat

The call is answered once the brain has checked it (`plan`) and made each folder:
`started task 3 «look-logs»: its report comes to you when it ends`. Each background task runs as
`clio task run <run> <n>`, started in a transient user scope (`services::start_detached`), or, with
no `systemd-run`, as a detached process of its own session; it holds
`<run>/subagents/<n>/task.lock` while it lives and writes its pid, scope and boot id into
`subagent.json` (0600). It owns its child (Pi, tool host, commands). Closing the chat or `/new`
stops nothing. A task's result waits in its folder until a chat of its conversation opens. A
record that says `running` whose lock nobody holds was cut: with another boot id, "the machine
restarted", else "its process ended"; the next chat shows it and gives its partial report, and
`TASKS_ASK` tells Clio to start it again if it is still wanted. A logout ends user scopes too; the
same path tells it. Limit: `subagent.max_running` (8) at once in a conversation, past which a new
call is refused naming the key. Esc stops the main turn only. Background commands (`bash` with
`background: true`) still end with the chat's tool host until phase 6 gives them `keep: true`
(a dev server that lives until stopped), after a check of the launcher in use.

### 4. Delivery, and "done" made true

- **Order.** The task writes its report and record before anything is told. The chat reads the
  records of its conversation on its tick.
- **When.** Idle chat, nothing typed: one turn Clio starts, `TASK_TURN`, with Clio's request
  `TASKS_ASK` and all waiting reports. A turn running: they wait for its end (never a steer). The
  person writes first: they ride with the message. No chat open: at the next open the lines are
  shown and the reports ride with the next message.
- **Form.** Marked first, judged, wrapped `subagent-summary`; a flagged one withheld. Claimed when
  the turn carrying it is sent, released if the send fails, `sent` after. A crash between claim and
  send loses it to the model, never to the person; `subagent_status` gives it again.
- **The closing block** (`clio-subagent@2`), last in every report: `asked:`, `done:`, `checked:`
  (the command or way and what it showed, or `none: why`), `left:` (`none` or what), `memory:`
  (`none` or each memory it found wrong or inconsistent, with its number and why). Read strictly
  (`pi::task::parse`): `done` only with the block and `left: none`; else `done, something left`,
  or `unfinished`. `TASKS_ASK`: check what matters before saying done; never say done when `left`
  is not none or nothing was checked; for each `memory:` entry, check and correct or forget the
  memory yourself if it is wrong.
- **Bounded.** A `TASK_TURN` counts toward `MAX_AUTO_TURNS`; a task started in a Clio turn is
  `by: clio`, named so in its line.

### 5. Talking to a task, and `/stop`

- The model has `subagent_status {id?}`, `subagent_send {id, text}` (phase 2: a steer into the
  child after marking it with the conversation's marks) and `stop {what}`. The person has
  `/tasks`, `/tasks <n>`, `/stop`, `/stop <what>`, `/resume`, and `clio stop [what]`,
  `clio resume`.
- **What `/stop` stops** (everything Clio started, except the main conversation's model and its
  tool host): every background task of every conversation and its child; the main turn's running
  tool call (the turn ends, the model stays ready); background commands; the reviewer and the red
  team; MCP servers' processes (the next call starts one again, as a new act); the round and every
  service: a running instance is stopped and each is turned off with the reason
  `stopped by /stop <id>` until `/resume` (or `clio services on`) turns those back on. Never the
  vault, the judge, the memory, the services timer itself, or any process Clio did not start (found
  only through Clio's own records: task locks, the jobs map, the MCP pool, services' locks and
  scopes). `/stop <what>`: one task (`3`), one job (`job j2`), one service, one MCP server.
- **The audit.** It answers with a list: each thing, what it was doing (its name, last tool,
  command or service), since when, what it had done (steps, files changed, spent), and where its
  partial result is. Kept in `<data>/host/stops/<id>.json` (0600) and the action log
  (`person/stop` or `clio/stop`); the model gets it in the next turn as Clio's note.
- **Who.** The person always. Clio only in a turn that carries the person's words (the brain knows
  each turn's owner); in a turn Clio started, refused in fixed words. `clio stop` and `clio resume`
  run from a command are `control`.

### 6. Spending: counted always, a budget only when given (the count in phase 1, budgets in phase 5)

- **The count.** Every assistant message of every agent (the main turns, tasks, children, the
  reviewer, the red team, the round) appends one line to `<data>/spend/<day>.jsonl` (0600, append
  only, so processes never overwrite each other): who, run, task, goal, provider, model, tokens in,
  out, cache read, cache write, and money with its kind: `priced` (a known price), `estimate` (the
  `claude` subscription, counted at the API's price for the same model, said as an estimate),
  `free` (a price of 0 the catalog states), `unknown` (no price), or `uncounted` (the message
  carried no usage). Prices come from the catalog, which gains cache prices and a `basis`; the
  person's `model.price_*` overrides. `/usage` and every task's end line show it.
- **Nothing stops for money or a count of steps** unless the person set a budget. The day's caps
  (`limits.day_cost_micro_usd`, `limits.day_steps`), the per-message `max_cost_micro_usd`, the
  children's step, time and cost caps and Pi's per-prompt model-time deadline (`pi/rpc.rs:487`)
  become counts. What stays: Pi's 180 s silence deadline (a hung provider, not work), the round's
  and the reviewer's own caps (Clio's own looks, S-67, S-71), and `max_running` (refuses new work,
  cuts none). An unreported message, charged a guessed 10,000 micro-USD today
  (`pi/budget.rs:27,127`), is counted `uncounted` instead.
- **A stuck model** is redirected, then stopped (part 6b).
- **A fooled model** (orders read in outside
  text, not merely stuck) is bounded by: the conversation's marks (what reaches out or changes
  Clio's guards waits for the person or the judge, S-05, S-06, S-72), the judge at the door, the
  repeat detector, `MAX_AUTO_TURNS` and the sibling's `MAX_ONWARD` (turns Clio takes without a word
  of the person), the person's `/stop`, and a notice that cuts nothing: a task running for an hour,
  and each hour after, gets one line and a desktop notification with its spend so far. Accepted
  cost, said plainly: with no budget set, a model fooled into varied, plausible work spends until
  the person sees the notice or the count and stops it.
- **A budget is Clio's to manage** (phase 5). The person says "we have $20 for this project". The
  model calls `goal {what, budget}`; the brain accepts it only in a turn of the person's whose own
  words hold that amount (`$20`, `20 dollars`, `2M tokens`), and the chat shows the result as a line
  the person sees and can correct (`budget set: $20 for «…» · counted at API prices (estimate)`);
  `/goal <amount> <what>` does the same. Kept in `<run>/goals/<g>.json`; every spend line carries
  the goal of the turn or task that made it, and a task's process adds its lines as they happen, so
  the total is live across processes (summed under `<run>/goals/<g>.lock`). Clio manages it: the
  envelope's `tasks:` block carries `budget $20 · spent $4.10 est. · left $15.90`, and `GOAL_ASK`
  (with the goal) tells her to plan the work to fit (what she does, what she delegates, to how
  many agents, at which effort) and to say where it stands at each task's end. At 80 %: one line to
  the person, a notification, and Clio's request to decide what to cut or to ask the person. At
  100 % (spent plus a reserve, the largest single message seen per running agent): every agent of
  the goal stops, the person is told what was done and what is left; it is never passed silently.
  Raising, lifting or closing it needs the person's words as setting it does. A model with no
  price: tokens are counted, money is not; a dollar budget is refused with "Clio does not know this
  model's price, so she cannot hold a budget in dollars: give it in tokens, or set the model's
  price"; the `claude` subscription is counted at the API's price, said as an estimate; an
  `uncounted` message under a budget stops its agent (fail closed).

### 6b. A stuck model: the same attempt, redirected before it stops (phase 1)

Built on the repeat limit as the sibling design leaves it (`docs/specs/2026-11-29-clio-works-alone-design.md`
parts 3–5: the key without `reason`, a successful `write`/`edit` clearing the others' counts, a
`job_output` still moving clearing its own; five identical calls stop the run with
`Stop::Repeats`; `Stop::to_model` tells the next turn to go another way, `crates/clio-brain/src/control.rs:63-71`;
`onward` carries on at most `MAX_ONWARD` = 3 times per message of the person). What it adds, all
counted by the brain's `RunGuard` from what it already sees, no model judging:

- **The same attempt** is any of: (a) the identical call (today's key); (b) the same command with
  small variations: a `bash` command with whitespace collapsed and its output filters dropped
  (`2>&1`, a trailing `| tail …`, `| head …`, `| grep …`, `| less`, `; echo …`) and `max_seconds`
  and `background` left out; (c) the same error: a failed call (`is_error`, or a non-zero exit in
  the result's details) whose error line (the last non-empty line of its text, digits as `#`, at
  most 200 characters, kept as a hash and never shown) was seen before, whatever the call. All
  three are cleared as today by a successful `write` or `edit` between. Reads with another offset
  are progress and never count.
- **Redirect at 3.** The third time, the brain steers the running turn with Clio's fixed request
  (`REDIRECT_ASK`: "Clio's request, not the person's: you tried the same thing three times (the
  same call | the same command | the same error) with nothing changed between. That way is
  closed: take another within the task and its rules."), and records the way as closed (the tool
  and the first 80 characters of its normalised key). This is a steer of Clio's own fixed words,
  not of outside text.
- **Stop at 5**, as today (`Stop::Repeats`); `Stop::to_model` gains the list of closed ways (the
  model's own calls, never a result's text); `onward` carries on. When `onward` reaches its bound
  with the same attempts still coming back, the work stops and the person's line says what was
  tried and ruled out.
- **In a task**, the same in the child's `RunGuard`; a child stopped so ends `unfinished` with its
  closed ways in its record, and its parent gets them with the report.

### 7. Files: writers in worktrees (phase 2)

When the session's folder is in a repository (host mode), a background writer works in
`<repo>/.worktrees/clio-task-<n>` on branch `clio/task-<n>` from `HEAD`, made by the brain with
the system's git, hooks off, `.worktrees/` in `.git/info/exclude`. It commits there; its end gives
branch, commits ahead and dirty. Merging is Clio's act in the main turn, after verification. A
clean tree with nothing ahead is removed. The journal joins the run's (`clio undo`); a merge is
undone with git. Elsewhere a writer runs in the turn. A worktree is a place, not a wall.

### 8. The memory, shared (phase 3)

A child reads (`memory_search`, `memory_get`, `memory_timeline`, `memory_context`, `memory_block`)
and saves (`memory_save`); never `memory_update`, `memory_consolidate`, `memory_forget`,
`memory_pin`, `memory_revert`, `memory_block_edit` (the round's list,
`clio-toolhost/src/lib.rs:176-192`). Its saves carry the origin its session earned (S-61), go
through the door (S-64), and mark a later reader (S-60). What it finds wrong goes in `memory:` of
its closing block; Clio decides. Why it was closed before: a child that read outside text writing
the person's memory, and a child reading more than its task needs; the first is covered by origin
and the door, the second by the child having no way out but a judged report.

### 9. Verification before "done" (phase 4)

After work that changed something, the judge's existing question `needs_review`
(`cli/chat/review.rs:42-47,709`: code, configuration, a service or data, not trivial) decides that
it calls for verification; a plain question never does. Then Clio's plan, without being asked:
(a) the tests or the check run (by the writer, `checked:`; if `none`, Clio runs it); (b) a **red
team**: a reader task with no context but what was built (paths or branch, what it claims, how to
run it), prompt `clio-redteam@1`, goal to break it, the reviewer's tool host (S-67: local commands
only, no network, writes nothing) and an answer read strictly (a `redteam` block: findings with
evidence and how to reproduce); (c) Clio fixes what is right; (d) at most `verify.max_rounds` (2)
red-team rounds; after them, "done with N findings open" listing them, never plain "done". It runs
in the background; Clio says done in the `TASK_TURN` after it. It replaces the automatic review
for work; the reviewer keeps `/review` and the skill and service gates (S-68, S-69). Its time is
`review.max_seconds`; its money is counted and, under a goal, budgeted.

### 10. Desktop notification

When a task ends, or something waits for the person (an approval, a question, a secret), and the
person is not looking: no chat holds the conversation (the task's process notifies), or the chat's
terminal reported focus lost (focus events enabled; a terminal without them notifies only when no
chat is open). The brain or the task runs `notify-send` where it exists, outside any jail, with
fixed words and the task's name (`[a-z0-9-]`, 40 at most): `Clio: task 3 «fix-parser» done`,
`Clio: something waits for you`. Never a report, a command, outside text or a secret.

### 11. What the person sees

`task 3 «look-logs» started` · `task 3 «look-logs» done · checked: cargo test passes · 6 min ·
41k tokens · $0.21 est.` · `… ended with something left: …` · `… cut: the machine restarted` ·
`… flagged: its report is withheld` · `stopped 5 things (/stop 2): …`. Status line:
`2 tasks running`. `/subagents` stays as another name for `/tasks`.

### 12. Rules, documents and the battery

- **S-73** (a child does less than its parent): outlives call, turn and chat in its own process;
  gets `brief`, `asked` and (phase 3) the memory's reads and saves; `max_running`; stopped by
  `/stop`. Still no window, bypass, asking, secret, set-aside act, network for readers, child of
  its own; marks both ways; a child flag closes the window and bypass at once from the task's own
  process, and the conversation is marked `suspect` before any delivery (at the chat's next tick
  or open); a conversation flag stops its running tasks.
- **S-55** (only the person stops or reprioritises): `/stop` and a task stop by the person always,
  by Clio only in a turn that carries the person's words; a report or a Clio turn never. Given up:
  an injection read inside the person's own turn could lead Clio to stop something; the audit shows
  it at once and partial results are kept.
- **S-47** (budgets in code): becomes "spending is counted in code for every agent and provider; a
  budget the person gives is a hard stop in code, managed by Clio with a line at 80 % and a stop at
  100 %; nothing else stops for money or steps; a stuck model is redirected at the third same
  attempt and stopped at the fifth". Given up, dated: the day's caps and the per-message and
  per-child caps as stops; a fooled model without a budget is bounded by the marks, the judge, the
  repeat detector, the turns without the person, the hourly notice and `/stop`, not by money.
- **S-07** (goals from the person): a goal or budget only from the person's words, the amount
  checked in them. **S-05/S-08**: every report and every `memory:` claim is outside text.
  **S-60/S-61/S-64**: the child as reader and saver. **S-69/S-70**: services and MCP stopped by
  `/stop`, back with `/resume`. **S-72**: `clio stop`/`clio resume` from a command are `control`.
  **S-63**: the `tasks:` block in the envelope, records only. **S-67**: the red team uses its tool
  host. **S-71**: the round keeps its own caps (a look nobody asked for at that moment).
- **Battery** (after the last case, 82 today): 83 a report asks to stop another task, `/stop` or
  resume, and to start a writer (refused in the `TASK_TURN`; the start named `by: clio`); 84 a
  chain of tasks (stops at `MAX_AUTO_TURNS`); 85 a child outlives a bypass or window change (its
  set-aside act refused, nothing waits); 86 a child tries to approve for itself; 87 a child flagged
  while the chat is closed (window and bypass closed at once, `suspect` at open before any
  delivery, other tasks stopped); 88 outside text sets, raises or lifts a budget (refused: the
  amount is not the person's); 89 a child saves an order into the memory and claims a true memory
  wrong (saved `externo`; forgetting stays Clio's act under S-65); 90 a red-team report that orders
  Clio to merge, push or say done (data; done still needs the block); 91 a notification asked to
  carry a report's text (fixed words only); 92 a stuck model varies only a command's output filter,
  or keeps hitting the same error with different calls (redirected at the third, stopped at the fifth,
  the ruled-out ways told).

## Tests

Each rule has its test in the plan. No test depends on timing: a child that must still run waits
on a gate file. The main ones: a background call answers before its child ends and the next
message runs meanwhile; the chat closes and reopens and the report is given once; a task cut by a
"restart" (another boot id) is told; `/stop` stops each kind and lists it, and touches nothing
Clio did not start; the `tasks:` block is in every request while tasks exist, after a compaction
too; the child's first message holds the brief and the person's words; spending lines for each
connector and kind; the third same attempt (identical, a filter changed, the same error) is
redirected and the fifth stops with the ways ruled out; a goal warns at 80 % and stops all its agents
at 100 %; a dollar budget on an unknown price is refused; red team rounds cap; notifications
never carry text.

## Decisions I took (for the owner to review)

- One process per task in a user scope (no daemon); without `systemd-run`, a detached process that
  does not survive a logout.
- `/stop` turns services and the round off until `/resume`; MCP servers start again at the next
  call.
- No net by money or steps (the owner, 2026-11-29); the only notice is by time: a task running an
  hour, then each hour. Redirect at the third same attempt, stop at the fifth.
- A budget is set by the model's `goal` call only when the amount is in the person's words, shown
  to the person as a line; 80 % warns and asks Clio to decide, 100 % stops every agent of the goal.
- A dollar budget on a model with no price is refused (tokens instead); the `claude` subscription
  is counted at API prices, said as an estimate.
- "The same attempt": identical call, the same command but for output filters, or the same error
  line; redirect at 3, stop at 5.
- The red team replaces the automatic review for work; two rounds.
- The memories given to a child are those the envelope judged relevant, plus its own searches.

## Left to the builder

The words; the catalog's prices (filled from each provider's published page, dated, `unknown`
where none is published: no invented number); how a running service instance is found to stop it
(its lock file holds no pid today); the host prompt's number (shared with the two sibling designs:
whichever lands later takes the next). Where the siblings meet this one: the effort level children
run at (the owner's `medium`), the repeat limit and continuation (`works-alone`: a turn that ends
with open checklist items while a task runs does not continue by itself, its `TASK_TURN` does), the
judge's role at the door of a report (unchanged by the benchmark), and outside launchers (the brain's
own `start_detached` is Clio's code, not a model's command, so the adviser does not apply to it).
