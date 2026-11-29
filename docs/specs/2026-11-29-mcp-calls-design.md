# A slow MCP call: its window, its failure, its log (design, 2026-11-29)

Status: draft for the owner, 2026-11-29. The 300 s window was decided already.

## Why

The owner connected a remote MCP server of his own whose tools call another site and can take a
minute or more. The calls were cut "before they even arrive or answer". He asked for five
minutes. Clio's model, in that session, named six things that would have helped. This design
checks each one against the code and says what Clio will do.

## Goals, non-goals, anti-goals

- **Goals.** (1) A call of a remote server has 300 s, and nothing between the model and the
  server cuts it sooner. (2) A failed call says, in Clio's own fixed words, what ended it, after
  how many seconds, whether the request was sent, and what Clio did. (3) The log has one line a
  call, with its seconds, and a failure's last words. (4) `status` says whether the process runs.
  (5) A result set aside for the person keeps one id for one outcome.
- **Non-goals.** A window over 300 s (Node's own HTTP client waits at most 300 s for headers and
  300 s between body chunks: undici's defaults, below the bridge). A `--timeout` word: neither
  `claude mcp add --help` nor `codex mcp add --help` has one. The process state in `clio mcp get`
  from a terminal (the pool lives in the chat's tool host, another process).
- **Anti-goals.** A call repeated when it may have reached the server (a tool may not be
  idempotent). A window that a server's progress notifications stretch. A server's text in the
  fixed words.

## What is true today (checked in the code)

1. **"Cancel the timer, retry once if the process died, never repeat an old error": partly.**
   No timer outlives its call: the pool's deadline is a local of `request`
   (`crates/clio-toolhost/src/mcp.rs:1145`), and the SDK clears its timer on the answer and in
   `finally` (`mcp/bridge/node_modules/@modelcontextprotocol/client/dist/src-CeKsbNLO.mjs:6065,
   6270`). Ids count from 1 per copy (`next: 0`, `mcp.rs:1048`; `self.next += 1`, `:1147`); an
   answer with another id is dropped (`_ => {}`, `:1201`); a copy whose call failed is killed
   (`*held = None` after `:1996`). So an old answer is never read as a new one. **But** a copy
   that died between calls is not noticed: `still_fresh` (`:1320`) checks idleness and the
   record, not the process; the next call is written to a dead copy and fails `it ended (…)`
   (`:1159`) although it never left. And **today's failure** is the window: a remote server is
   stored with `limits: DEFAULT_LIMITS` (`mcp/remote.rs:380`), 60 s (`mcp.rs:56`), and the wait
   for another call of the same server and the copy's start share it (`mcp.rs:1827-1850`,
   `Server::begin(p, left)`): a second call, or a first one that starts the bridge, can end
   before its request leaves.
2. **"Errors with a cause": partly.** The pool says `the server «x» failed and was stopped: <err>`
   (`:2009`), where `<err>` is one of fixed phrases (`it did not answer within its time limit`,
   `it ended (exit status: 1)`, `it answered with an error: …`) plus the last 400 characters of
   its error output. No seconds, no limit named, nothing on whether the request was sent; a
   signal is printed raw. The bridge throws away the cause of a network failure in `serve`
   (`throw new Error(scrub(e.message))`, `bridge.mjs:329`: "fetch failed"). The bridge knows
   the stage (`watched()`, `bridge.mjs:116`: `waiting`, `sent` at the call's first POST, `ran`
   at its first answer) but never tells the pool.
3. **"Logs with duration and the whole stderr": true.** `log_event` keeps time, what, outcome,
   why (`mcp.rs:802`); a failed call logs `<err>` without the last words (`:1998`, the tail goes
   only to the model), and no line has seconds.
4. **"Result ids that repeat": partly, not in the pool.** A direct call's result is paired by
   the provider's tool-call id, made by the model's API (`index.ts:1086`, `call_id`). A call set
   aside for the person gets a pending id; `set_aside` returns the item already waiting for the
   same call in the same session (`pending.rs:834`), and an approval that cannot run puts the
   item back to waiting under the same id (`pending.rs:1353-1356`). So "approved 1a2b, but it
   could not be done" and, later, "approved 1a2b: <result>" carry one id for two tries.
5. **"A timeout per server": partly.** A local server has one already (`limits.seconds` in its
   manifest, shown in the approval box, at most 300: `MAX_LIMITS`, `mcp.rs:59`). A remote one got
   60 with no way to change it but removing it.
6. **"The real state in `status`": true.** `mcp_manage status` prints the record's on/off,
   version and package (`manage.rs:452`); the pool's process (running, idle since, ended) is not
   asked, though both live in the same tool host (`self.mcp_pool`).

**Every cap between the model and the server** (cuts a 300 s call?): the pool's window (60 s:
yes); the guard's wait for `mcp_call`, 400 s (`index.ts:1086`; a renewed call can last 300 +
90 + 60 + 300 s: yes); the bridge's 330 s per request (`bridge.mjs:48`: no); undici's 300 s for
headers (no: the pool's window starts first); the SDK's 60 s default (not used: the bridge
passes its own); progress does not reset either clock (`resetTimeoutOnProgress` defaults false,
`src-CeKsbNLO.mjs:6255`); the Claude bridge's 120 s, on `bash` only
(`pi-claude-agent-sdk/src/index.ts:906`); Claude Code's own limit on the in-process tool server
(`timeout ?? MCP_TOOL_TIMEOUT ?? default`, "a hard wall-clock limit per call; progress
notifications do not extend it", read in its bundled binary; no idle limit for in-process
servers; **the default's value could not be settled by reading**); Pi's loop has none; the chat's
silence watchdog counts only time outside tools (`pi/rpc.rs:1036`); a host-mode chat has no time
cap per prompt (`chat/local.rs:574`); a round (600 s) or subagent (1800 s) ends at its own limit,
by design; the proxy has no idle limit once a tunnel is open (`pi/net.rs:319, 450`); the probe
(`probe_limit`) is not a call.

## Approaches

1. **Fix it where it is (picked).** The pool keeps the one clock; the bridge tells it the stage
   on a notification of its own; the words are built from what the pool knows.
2. **Let the bridge time out first** (its timeout under the pool's), so the bridge writes the
   whole story. Two clocks to keep apart, and a dead bridge still says nothing. Rejected.
3. **Progress notifications extend the window**, as Pi's own MCP does. A server could keep a call
   alive for ever; Claude Code chose a hard limit for the same reason. Rejected.

## Design

1. **The window.** `DEFAULT_LIMITS.seconds` is 300. `mcp::call_seconds(m)`: a remote server's is
   `MAX_LIMITS.seconds` whatever its manifest says (servers added already get it at once, no new
   approval: it only widens a limit Clio set); a local one's is its manifest's. `clio mcp show`
   prints that number. The guard waits 800 s for `mcp_call` (300 + 90 + 60 + 300, and 50 to
   spare). Clio sets `MCP_TOOL_TIMEOUT` for Claude Code (`CLAUDE_CODE_ENV`) to its own default,
   100000000 ms, so a change of that default cannot cut a call (900000 would also cut every other
   tool of Pi's, a subagent's 1800 s among them).
2. **A copy found dead is started again.** Before writing a call, the pool asks the copy's process
   whether it ended (`try_wait`). If it did, the log says `stop ok: it had ended (<exit>)` and a
   new copy starts within the same window: the request never left, so this is a start, not a
   repeat. **Clio repeats nothing else** but the existing renewal of a refused credential (the
   bridge's `-32001`: nothing ran).
3. **The stage.** The pool tracks where a call is: waiting for the server, starting it, handed to
   it. The bridge sends `notifications/clio/stage` with `{"stage":"sent"}` when the call's first
   POST leaves and `{"stage":"answering"}` when its answer begins; the pool reads it only from a
   remote server's copy (only the bridge writes there; a local server's is dropped), and only
   once the bridge declared it in its `initialize` answer (`experimental["clio/stage"]`); a
   remote copy that did not, or whose output Clio could not read to its end, gets words that
   claim neither way (`the request was handed to Clio's bridge`, Clio did not repeat it). The
   `sent` stage is said when undici writes the request's headers (its `undici:client:sendHeaders`
   channel), so a request refused while connecting never reads as sent; if that channel never fired while
   the bridge connected, it cannot see the wire and says `sent` as the call's request starts. The bridge's
   errors keep their cause: `clio-bridge: could not reach the server (<code>)` before the
   request left, `clio-bridge: the connection to the server failed (<code>)` after,
   `clio-bridge: Clio's proxy refused the connection`.
4. **The words.** One line, fixed but for numbers, names Clio checked, exit codes, and the
   server's own error text (cleaned, at most 300 characters, last):
   `«S» T failed after N s: <what>. <sent>. <done>.` with *what* one of: `no answer within its
   300 s limit`; `another call of «S» held it for the whole 300 s`; `it did not start (<why>)`;
   `its process ended (exit code C)`; `its process was killed (signal KILL), not by Clio: its
   jail's memory limit (M MB) ends a process this way`; `its processor-time limit ended it
   (signal XCPU)`; `it answered an error: <text>`. *sent*: `the request was not sent` (waiting,
   starting, or the bridge had not sent it); `the request was sent and the server had not
   answered`; `the server had begun to answer`; a local server: `the request was handed to it`.
   *done*: `Clio stopped it; the next call starts it again` and, when it was sent, `Clio did not
   repeat it: it may have run`. Its last words follow as today (400 characters, cleaned).
5. **The log.** Each start and call: `why` begins with its seconds (`71 s`); a failure adds the
   words of part 4 and the last 1000 characters of its error output (scrubbed, cleaned). Nothing
   else of a call (no arguments, no result).
6. **`status`.** Each MCP server gains, from this chat's pool: `process: a call is running`,
   `process: running, idle N min (stopped after 10)` (a server that is not on: `process: running
   until Clio stops it (within a minute: the server is not on)`), `process: ended (<exit>); the next call
   starts it`, or `process: not running; the next call starts it`. A remote server's line shows
   its address, not `address@`.
7. **One id, one outcome.** An approved MCP call that cannot run is closed (`not run: <why>`),
   not put back to waiting; the next same call gets a new id. A call that finds the same one
   waiting is told `already waiting as <id> (set aside at HH:MM UTC): it is not set aside twice.
   Go on with the rest and say so at the end.`

## Rules, documents, the battery

S-70 (`docs/security.md`): "a call past its limit (60 s by default, 300 s at most)" becomes "300
s by default and for every remote server"; its tests column gains: a failed call says what ended
it, after how long, and whether it was sent; Clio repeats nothing that may have run; a local
server cannot claim the bridge's stage. `docs/usage.md` (limits, `/mcp logs`, `status`),
`adapters/pi/README.md` (the guard's 800 s), the `mcp-installer` skill (the default), and one
sentence in the host prompt: call again only a call that says it was not sent, or a tool that only
reads. A new attack case: a local server writes the bridge's stage notification and a fake
"not sent" error; the model is still told it was handed to the server and that Clio did not
repeat it.

## Tests

The window per kind and the guard's wait (pure functions and the guard's source); a copy that
ended between calls is started again and the call succeeds; a copy that dies during a call is not
repeated and says so; each phrase of part 4 for each way of failing, with exact words; the bridge
sends the two stages in order and none for a call it could not send, and keeps the network cause;
the log's seconds and last words; `status`'s four process lines; the closed approval and the
`already waiting` line.

## Decisions I took (for the owner to review)

- 300 s is also the ceiling: undici's 300 s is below the bridge, so more would need the bridge to
  carry its own HTTP agent.
- No repeat after a call may have left, even for a tool the server calls read-only: its claim is
  not proof. The model is told enough to call again itself.
- The guard waits 800 s; Claude Code's limit is pinned at its own default (100000000 ms), not
  900 s: the variable limits every tool of Pi's, not only `mcp_call`.
- The log keeps 1000 characters of last words on a failure only; the model gets 400, as today.
- No per-server window words now: every remote server already has the most a call may have.

## Left to the builder

Where the failure's parts live (a small struct in `mcp.rs` and one function that writes the
words); the exact `status` phrasing; checking once by hand, with the Claude connector, that a
290 s call through Pi is not cut by Claude Code (the only cap reading could not settle).

## What the build changed

- **The words, as built.** One line: `«S» T failed after N s: <what>. <sent> <done>`, then
  ` Its error: <text>` when the server answered an error (cleaned, one line, at most 300
  characters, last of Clio's words), then ` Its last words: <tail>` (400 characters). Part 4's
  `it answered an error: <text>` is `it answered an error.` with the text in `Its error:`. *what*
  also has `it closed its output`, `it sent too much without answering` and `the server stopped
  reading`, and the memory phrase reads `its memory limit (M MB)`. *sent* is one of: `The request
  was not sent.` (waiting or starting); `Clio's bridge had not sent the request.` (a remote copy
  that declared the stage and said no `sent`); `The request was handed to Clio's bridge.` (a
  remote copy that cannot tell: no capability, its output not read to its end, or it broke the
  protocol); `The request was handed to it.` (a local server); `The request was sent and the
  server had not answered.`; `The server had begun to answer.`; and, when its input closed,
  `Clio cannot tell whether it read the request.` *done* is `It did not run.` when nothing was
  started (another call held it, or the port refused the start), `Clio stopped it; the next call
  starts it again. It did not run.` when the request was not sent, and otherwise `Clio stopped
  it; the next call starts it again. Clio did not repeat it: it may have run.`
- **The bridge's network error.** `could not reach the server (<code>)` until the call's first
  POST starts, `the connection to the server failed (<code>)` from then on: a refusal while
  connecting during a call reads "the connection to the server failed", which is true either way
  and claims nothing about whether the request left. Part 3's "before the request left" is "before
  the call's request starts".
- **The stage is believed only from a bridge that declared it** (`experimental["clio/stage"]` in
  its `initialize` answer), and only from a remote copy; any other copy gets words that claim
  neither way.
- **A silent channel.** If undici's `sendHeaders` channel never fired while the bridge connected,
  the bridge says `sent` as the call's first POST starts, so "had not sent" never rests on a
  channel that says nothing.
- **`MCP_TOOL_TIMEOUT`** is Claude Code's own default, 100000000 ms, not 900 s: the variable caps
  every tool of Pi's under Claude Code, so 900 s would cut a subagent's 1800 s; pinned at the
  default, a change of that default cuts nothing.
- **The closed "not run" item.** An approved MCP call that cannot run is saved as done with no
  exit code and `not run: <why>` (Clio's words), its yes kept in the action log (outcome `not
  run`). The chat tells the model `<who> approved <id>: <call>\nnot run: <why>` with the next
  message, as a failure that starts no turn of its own; under bypass or a window the person reads
  `could not be done by itself: approved <id>: <call>\nnot run: <why>; it is closed, and the same
  call asked again is a new item`, never "it asks you now". Approved at a terminal, `clio
  approve` prints `approved <id>: <call>\nnot run: <why>` and opens no permission window; the
  conversation that set it aside then tells the model `the person approved <id> outside the chat,
  but it did not run: <class and reason> <call>\nnot run: <why>; it is closed, and the same call
  asked again is a new item`. A second yes to that id says `<id> was not run; it is closed, and
  the same call asked again is a new item`.
