# Commands that live as long as asked, and Clio keeps the work (design, 2026-11-28)

Status: proposed on 2026-11-28, waits for the owner's approval. A small change: three fixes that
belong together, because together they made Clio tell the person "run it in your terminal".

## Why

The owner asked Clio for a dev server. Clio answered that background commands fail with `File
exists (os error 17)`, that one that did start "would turn itself off in a while", and gave the
person the command to run by hand. Checked on his machine and in the code:

1. **Every command with no time limit dies at 120 s under the `claude` connector.** In `clio
   actions`, 9 of 9 background commands (`npm run dev`, `python3 -m http.server`) end exactly 120 s
   after they start. The bridge (`pi-claude-agent-sdk` 0.9.2, `src/index.ts`, `mapToolArgs`) sets
   `timeout = 120` on every `bash` call that carries none. Clio tells the model that leaving
   `timeout` out means no limit, so the model leaves it out, the bridge fills 120, and the tool host
   obeys it, in the foreground and in the background.
2. **A background command cannot start in a conversation that was reopened.** `job_start`
   (`crates/clio-toolhost/src/jobs.rs`) makes `<run>/toolhost/jobs/j<N>.log` with `create_new`, and
   `N` starts at 1 in every tool host. `stop_jobs` removes the folder when the session ends well;
   one that ended badly leaves its files (his run folder has `j1.log` to `j3.log` of 2026-11-24).
   Since the conversation is one and continuous (2026-11-18), the next chat opens the same run
   folder, and the first three starts fail.
3. **Clio hands the step to the person.** Nothing in the host prompt says not to, except for
   permissions (`clio-host@17`, the bypass sentences).

## Goals, non-goals, anti-goals

- **Goals.** A command with no limit runs until it ends or is stopped, under every connector. A
  background command starts at the first try. Clio does not give the person a step she can do on
  the machine.
- **Non-goals.** Commands that outlive the chat, and subagents in the background: both belong to
  the delegation design that follows this one. Changing or forking the bridge.
- **Anti-goals.** A fix that works only if the model remembers to send something. Any security
  rule relaxed: none changes here.

## Approaches

**The time limit.**

1. *Clio's own name for it (picked).* In host mode the `bash` tool takes `max_seconds`, not
   `timeout`. The guard extension passes `max_seconds` to the tool host as its limit and drops any
   `timeout` it receives. The bridge can only fill a field Clio no longer reads, so the fix does
   not depend on the model or on the bridge's version. Cost: one renamed argument, said in the tool's
   description and in the host prompt.
2. *`timeout` required, 0 for none.* Keeps the name, but holds only while the model always sends
   it (if it does not, the bridge fills 120 again, silently), and it pushes every model to invent
   a limit for every command.
3. *Treat 120 as none under the bridge, or patch the bridge at install.* A magic number tied to
   another project's source: it breaks, silently, the day they change it.

**The leftover files.**

1. *Empty the folder when the session's tool host service starts (picked).* The service (`clio
   toolhost`) that starts has no job, so every file there is a dead session's, raw and never to be
   read again: it goes, as `stop_jobs` would have done. `create_new` stays. Not in `ToolHost::new`:
   `clio approve` and an approval in the chat build a second `ToolHost` over the same folder while
   the session's commands run, and it would delete their output.
2. *Open with truncate instead of `create_new`.* Loses the refusal to write through a file that
   was already there.
3. *Number after the highest file.* Keeps dead sessions' raw output on disk for no one.

**Handing the step back.** One sentence in the host prompt (picked): there is no honest way to do
it in code, since a filter on the model's words would be guesswork.

## Design

1. **`adapters/pi/extensions/clio-guard/index.ts`** (host mode only; copy mode keeps `timeout` and
   its 120 s). The `bash` schema declares `max_seconds` in place of `timeout`. `execute` takes
   `max_seconds` (a number above 0, rounded up) as the limit, in the foreground and with
   `background: true`, and ignores `timeout`. `HOST_BASH_RULE`, `HOST_JOBS_RULE` and the argument's
   description say `max_seconds`. The tool host's own argument stays `timeout`: it is the wire
   between the extension and the host, and the bridge never touches it.
2. **`crates/clio-toolhost`.** The service (`cli.rs`, `run_with`) removes `<run_dir>/jobs`
   before it builds its `ToolHost` (missing is fine; a failure is written to standard error and the
   start goes on, as today's removal at the end does). One service runs per run folder (the chat
   holds the folder's lock; a reviewer, a subagent and a round have folders of their own).
3. **`prompts/system/clio-host@18.md`** (`@17` stays, as every published version does). Two
   changes: `timeout` becomes `max_seconds` in the two `bash` lines, and one rule is added:

   > Do the work yourself. Never tell the person to run a command, open a program or finish a step
   > that you can do with your tools. When a tool fails, read the error and try another way inside
   > these rules; if nothing works, say what failed and what you tried, and stop there. Only three
   > things are the person's: an approval Clio asks them for, a secret only they can type, and what
   > needs their hands on a device. Saying where something you started can be seen (an address to
   > open) is not handing a step back.

   `HOST_PROMPT_NAME` moves to `clio-host@18`, `MANIFEST.json` and `prompts/README.md` follow.
4. **`docs/usage.md`**: "Time limits" and "Background commands" say `max_seconds`.

## Tests

- `clio-toolhost`: the binary started on a run folder that holds `jobs/j1.log` says READY with
  the folder gone, and still starts when `jobs` is a file; a second `ToolHost` built on a run
  folder leaves a file in `jobs` alone.
- With the real Pi and the fake model (`clio run --host`, `crates/clio-brain/tests/pi_chat.rs`): a
  `bash` call that carries `timeout: 1` and no `max_seconds` outlives that second, in the
  foreground and with `background: true`; one with `max_seconds: 1` is killed at 1 s.
- `scripts/check-prompts.py` covers the new prompt file; a test checks that host sessions get
  `clio-host@18`.
- By hand, on the owner's machine with the `claude` connector: a dev server asked in the chat is
  still up after five minutes, and it started at the first try.

## Rules

None changes. No S-xx speaks of a command's time limit or of the jobs folder.

## Decisions I took (for the owner to review)

- The name `max_seconds`.
- A `timeout` the model sends in host mode is dropped without a word (under the bridge it cannot
  be told from the bridge's own).
- What only the person does: approvals, secrets, and what needs their hands. Giving the person the
  address of something Clio started (a page to open) is not handing back a step.

## Left to the builder

The exact wording of the tool descriptions and of the prompt lines, and how the `pi_real` test
makes the fake model send the call.
