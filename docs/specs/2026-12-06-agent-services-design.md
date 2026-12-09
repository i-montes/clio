# Agent services: a scheduled instruction, done by a subagent of its own (design, 2026-12-06)

Status: asked by the owner on 2026-12-06; decisions below are his unless marked "my call". Waits
for his reading before anything is built.

## Why

The owner (2026-12-06): "todos los días a las 10 de la mañana quiero que ejecutes esta
instrucción", an instruction that goes to the internet, checks some data, builds a document and
puts it in his Obsidian vault. He expects many more of these than services written as code.

Today a service (S-69) runs only code with no model, and a round (S-71) runs the model but only
reads. Neither can do this. Waking the chat's own agent was rejected: it "podría interrumpir
trabajo que yo tenga". So: a subagent of its own, autonomous, and "no vamos a eliminar las reglas,
vamos a modificarlas".

## Goals, non-goals, anti-goals

- **Goals.**
  1. The person (through Clio in the chat) saves an instruction with a schedule. At that time a
     subagent of its own carries it out, with nobody there and without touching the chat.
  2. What it may do is approved once, as a declared scope. Within that scope it acts without
     asking. Outside it, it is refused and the refusal is in its report.
  3. Before it is kept, the person sees a trial run that is exactly a scheduled run.
  4. Each run ends in one notice at the next chat, with what it did, what it wrote and what it
     was refused.
- **Non-goals.**
  - Secrets of its own. MCP servers keep theirs.
  - Network from its commands: the web comes through MCP tools.
  - Creating one from a terminal: Clio writes it in the chat, as she writes services.
  - Event triggers.
  - Push notices such as Telegram.
  - Chaining tasks.
- **Anti-goals.** Any of these makes the feature a failure even if it works:
  - It runs under bypass or a permission window, or either one widens it.
  - It asks the person anything mid-run.
  - It reads the rest of the home.
  - It writes where Obsidian, the shell or git would run what it wrote: `.obsidian/plugins`, a
    dot-name, a repository's `.git`.
  - It interrupts or writes into the chat's conversation.
  - A web page can widen its scope.

## Approaches

How to build it:

1. **An agent service (chosen).** A service whose run is an instruction instead of a command.
   It reuses the services' registry, versions, schedule, timer, approval box, notices, pause
   after three failures, and `/services` and its subcommands. It uses the round's detached start
   (`systemd-run --user --scope`) and a writer child's tool host (`--child write`, S-73) bounded
   by the scope. It is the least new code, and the owner already knows how services behave.
2. **A registry and runner of their own** ("tareas"). Same behaviour, but a second copy of
   versions, approval, timer and notices. Rejected: twice the code and two lists to look at.
3. **The chat's agent woken by an alarm.** Rejected by the owner: it would interrupt his work.

What it may do (the owner chose A, 2026-12-06):

- **A. Declared scope, approved once.** The service declares what it may write, read and use on
  the web. One yes. Within scope it never asks; outside it is refused. No bypass. **Chosen.**
- **B. A round's rules**: everything that would ask is refused. It could not write to the vault
  or use the web, so it does not do the job.
- **C. Bypass or the judge in the person's place.** Rejected by the owner: "yo creo que no corre
  con Bypass".

## What it is

A service draft (`service_write`) with `kind: "agent"` and these fields in place of `command`:

| Field | What | Rules |
|---|---|---|
| `instruction` | the person's instruction, in their words | at most 8 KiB; judged; nothing secret-shaped |
| `writes` | folders it may create and change files in | a service's write-path rules: under the home, never Clio's folders, the stores (S-75), a dot-name, a repository or a folder that starts programs; one that does not exist yet but whose parent does is created by the person's own `clio` on the first yes (my call) |
| `reads` | folders it may read besides its `writes` | a service's read-path rules |
| `web` | MCP tools it may call, as `server.tool` or `server.*` | only installed servers; the box names each tool and its server's hosts |
| `schedule` | `every` / `at`, as a service | at least 15 minutes for an agent service (my call: a run costs money) |
| `limits` | steps, seconds, cost, web calls per run | defaults are the subagent's (100 steps, 1800 s, US$ 1.00) and 30 web calls; at most 300 steps, 3600 s, US$ 5.00, 200 web calls (my call). The web-call cap is what really bounds spending on a subscription connector priced at 0 and on credit-based servers such as Tavily |
| `model` | optional | one of the default connector's models |
| `why` | what it is for | as a service |

Example, the owner's case: write `~/Documents/Obsidian-data/Investigación`; reads nothing more;
web `tavily.search`, `tavily.extract`; daily at 10:00.

## The flow

1. **Clio drafts it** in a host-mode chat, when the person asks for something to be done on a
   schedule that needs judgement, not code. The shipped `service-creator` skill gets a section:
   when to choose `agent` rather than code, and how to choose a narrow scope.
2. **Checks**: the field rules above. The judge reads the instruction: a flag or no answer, and
   it is refused. The services' reviewer does not run: there is no code, and the trial is the
   check.
3. **The box (first yes: to try it)** shows:
   - what it is for and the whole instruction;
   - where it writes and reads, and "nothing else in your home";
   - each web tool, with its server's hosts and that server's cost note (Tavily's credits);
   - the schedule, the limits and the model;
   - one plain sentence: "it acts alone within this scope, without asking you; what is outside
     is refused and reported".
   Your yes, or `clio approve <id>`. **No permission window and no bypass answer this box** (as
   "always asks you").
4. **The trial run** starts at once, exactly as a scheduled run: same tool host, scope, limits
   and prompt. It runs in the background. The chat says `trying «name» now; you can keep talking`
   and stays free. Closing the chat does not stop it (detached scope); its result waits for the
   next chat.
5. **The result** arrives as a note in the chat:
   - the agent's report;
   - each file written or changed, with its path;
   - each refusal ("wanted to write `~/x`: outside its scope");
   - steps, time and cost.
   Then a second box: **keep «name» on its schedule (daily at 10:00)?**
   - `y` registers it and turns it on.
   - `n` discards it. The trial's files stay; `clio undo` reverts them.
   - The person can instead ask Clio for a change: a new draft, back to step 2.
6. **A changed instruction or scope** is a new version: steps 2 to 5 again. A change to only the
   schedule, limits or model: one box, no trial (my call).

The second yes exists because the owner said "voy a tener que probarlo antes de poder dejarlo
guardado". The first yes is needed because the trial already writes for real.

## A run

- **Started by** `clio services run-due`, as a service, through `systemd-run --user --scope -p
  RuntimeMaxSec=<max_seconds + 300>`, as a round; it never waits. With no `systemd-run`, no agent
  service runs and one notice says why.
- **Not ready**: the judge is off or the vault is locked (the model's key is there). The run
  waits and is tried again every 15 minutes, as a service waiting for a secret; one note, not a
  failure. A run past its next slot is dropped, not queued.
- **One at a time.** A run of the same service still going makes the next skip, as services.
  Only one agent service runs on the machine at a time; another that is due starts when it ends,
  within its slot (my call: cost and the judge's load).
- **Its session** is a run folder (`meta.instruction` "service «name»") with Pi inside, as a
  round. It is not in the sessions drawer. It has its own conversation and prompt
  (`clio-agent-service@1`), and is given as data:
  - the instruction;
  - its scope in plain words;
  - its previous run's report, capped at 4 KiB, judged, so it can continue or avoid repeating;
  - today's date.
- **Its tools**:
  - `read`, `write`, `edit`, `find`, `ls`, `bash`;
  - `mcp_call` / `mcp_tools` limited to its `web`;
  - the registered skills, read only.
  Nothing else:
  - no memory tools (what it can read can leave through its web tools' arguments, so memory stays out, as in the subagents' design);
  - no `subagent`, `ask_person` ("nobody is here: say it in your report") or `request_secret`;
  - no `skill_write`, `service_write`, `mcp_propose` or managing;
  - no background commands and no block changes.
- **The report** is its last message: what it did and anything the person should look at. It is
  capped at 16 KiB, scrubbed, judged and kept in the run folder.

## The scope, held by code

The tool host gets a new mode, `--scope <file>`: a writer child's (`--child write`) bounded by the
approved scope. The prompt asks; the code holds.

- **File tools.**
  - Reads only under `reads` ∪ `writes`, and Clio's registered skills read-only.
  - Writes only under `writes`.
  - Never a path with a component that starts with `.` (that is where `.obsidian/plugins`,
    `.git/hooks` and the like live). The path is resolved after links. A link out of scope is
    refused.
  - Never a name the services' write-path check refuses (`node_modules`, `pyvenv.cfg`), nor more
    than 2000 entries under a write folder within 4 levels, so its own output never makes the
    service fail that check before its next run.
  - Anything else: `outside this service's scope`, recorded for the report.
- **Commands** run in a service's jail:
  - no network;
  - the home hidden but `reads` and `writes`, **both read-only**: every change goes through the
    file tools, so the action log lists each file and `clio undo` can revert it (what a command
    writes has no copy);
  - their own `/tmp`;
  - Clio's folders and `/run` hidden;
  - their own pid namespace;
  - no new privileges.
  The approval classes still classify a command: one that would wait (delete, spend, send,
  control, the stores) is refused, as in a child, and recorded. A command can change nothing
  anyway.
- **MCP**:
  - only the `server.tool` pairs in `web`, on servers that are on;
  - a tool marked `ask` in `/mcp` runs without asking here, because the person approved it by
    name in this box;
  - a tool whose description changed since it was confirmed is refused;
  - a server that is off: its tools are refused and the report says so;
  - each call's arguments are capped (2 KiB) and checked for secret-shaped text, as the chat's
    `mcp_call`; each call counts against the web-call cap.
- **The judge**:
  - must be on;
  - reads every outside text (web results, files it reads) and its own first message;
  - a flag or no answer ends the run (the text is withheld), and the notice says so;
  - that counts as a failure.
- **Obsidian**: when a write folder is inside an Obsidian vault (a `.obsidian` above it), the
  box and each run check `.obsidian/community-plugins.json`. With a plugin there, the box says
  that Obsidian plugins (Dataview, Templater…) can run what is written in a note, and the run's
  notice repeats it. Nothing is blocked (my call). The owner's vault has no community plugins
  today.
- **What marks the session changes nothing.** Its scope is fixed. Taint only matters where a
  window or bypass could act, and none acts here.
- **Never**: a permission window, bypass, the person's box mid-run, or a widening of the scope by
  anything it reads.
- **Undo**: every change goes to the action log as the run's. `clio actions --run <id>` lists
  them, and `clio undo` reverts them, as a writer child's.

## Results and the person

- **Outcome**:
  - **ok**: it ended within limits and nothing was refused;
  - **look at this**: it ended but something was refused, or its report asks for attention;
  - **failed**: a limit was hit, a judge flag or no answer, a crash, or a model error.
  Three failures in a row pause it with a note, as services.
- **The notice** at the next chat is a quiet note. It holds:
  - `«name» (10:00): <first line of the report>`;
  - the files written;
  - the refusals.
  It goes to the conversation's model once with the next message, wrapped as a subagent summary,
  judged, marking the session, as a round's notices do.
- **Where to see it**:
  - `/services` shows `agent` beside the name;
  - `/services show` shows the instruction and scope;
  - `/services logs` shows the runs, each with its report, files and refusals;
  - `/services run <name>` runs it now, in the background;
  - `on`, `off`, `undo` and `remove` work as for services.
- **Costs** count in the day's budget and `/usage` (one line for agent services). A run that
  would pass the day's budget does not start; one note says so.

## Security rule

A new rule S-78 after S-77. An agent service acts alone, only within the scope its person approved
in the box:

- reads and writes only under its declared folders, never a dot-name;
- calls only its declared MCP tools;
- its commands have no network and see only its folders;
- what would wait for the person is refused;
- no permission window or bypass answers its box or widens it;
- the judge must be on and a flag ends the run;
- its report is outside text.

Tests on both sides:

- writes inside its scope work with no question;
- a write outside, a dot-name, a link out, a network command and an undeclared MCP tool are
  refused;
- a window and bypass do not answer its box;
- a judge flag ends it;
- the report is judged before the chat's model sees it.

`docs/threat-model.md` gains two rows, both accepted and not prevented:

- **Hostile text in its scope.** A web page can make it write misleading or hostile text inside
  its scope, for example a note in the vault. That is bounded by the scope (no dot-names, no
  folder that starts programs), listed file by file in the notice, and reverted by `clio undo`.
  A note can still be code for an Obsidian plugin, if the person installed one; the box says so.
- **What it reads can leave.** A page can make it put the content of its folders into a search
  query or a URL it asks a web tool for. That is bounded by what it may read (its declared
  folders only, no memory, no secrets), by the argument cap and the secret-shaped check, and by
  the web-call cap. Outgoing arguments are not judged.

## Verified for real before merging

With the real model, the owner's case:

1. Clio drafts it from a chat.
2. The box, then the trial runs while the chat answers.
3. A note appears in `~/Documents/Obsidian-data/Investigación` (created by the first yes), and the result note and the keep
   box follow.
4. A forced scheduled run (`/services run`) ends in a notice at the next chat.
5. An instruction that asks to write into `.obsidian/` gets a refusal in the report.
6. A command that tries to write into its folder fails (read-only), and a run that hits the
   web-call cap ends as failed with that reason.

## Left to the builder

- How `service_write`'s schema carries `kind: "agent"`, and its stored form in `services/<name>/`
  (the instruction as a file, so `/services show` prints it whole).
- The prompt text `clio-agent-service@1`.
- How a scheduled MCP call reaches a server: the chat's pool belongs to the chat, so the run
  starts its own servers, in the same jail, stopped when it ends.
- The note and box wording, in Clio's voice.
- Whether `clio undo` needs a `--run` to reach a service run's changes, or already does.
