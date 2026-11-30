# Marks that end in a conversation that does not (design, 2026-11-28)

Status: approved by the owner on 2026-11-28, with a flag found late ending only with `/new`.

## Why

Since 2026-11-18 there is one conversation and it does not end. Two of its marks last until
`/new`, which nobody types any more:

- `unjudged`: the judge was on and did not answer in time (5 s) for a text the conversation read.
- `suspect`: the judge flagged a text (it was withheld), or a reviewer ended suspect.

Under bypass (S-72), in a conversation with either mark, what would wait for the person is not
done. So one slow answer of the judge leaves the only conversation with no command that reaches
out and no new skill, for good. It happened to the owner: bypass on since 2026-11-24, the
conversation `unjudged`, and on 2026-11-28 a `curl` to his own Worker was refused
(`bypass/refused`), as was a skill ("Clio blocks it because of the outside content I read").
Reading outside content was not the cause: a conversation that is only `tainted` keeps its
network and its skills under bypass. The judge was on and healthy that day.

The mark is not rare, either. At the door every window of a text is put to the judge at once,
with 5 s for all (`verdict_of`); a judge on a CPU reads one 24 KiB window at a time, a few
seconds each (`judge.rs`, `Pace`). So a tool result of two or three windows can miss the 5 s with
a judge that works, and the conversation is `unjudged` from then on.

The design of 2026-11-18 left this open: its section 5 says of `suspect` "unchanged: it lasts
until `/new`" and does not speak of `unjudged`.

## Goals, non-goals, anti-goals

- **Goals.**
  1. `unjudged` ends when the judge has read, clean, every text it did not answer for.
  2. What the judge cannot settle (a `suspect` whose text was withheld, or an `unjudged` whose
     texts are not all kept) ends by the person's own act: the bypass box.
  3. Nothing relaxes. A text the model read is judged before its mark goes; an injection found
     late is an injection found.
- **Non-goals.** Destinations the person approved staying reachable in a marked conversation (it
  comes with remote MCP servers). The `tainted` mark, which stays as it is. A mark that expires
  with time. Rounds (S-71), which read only judged text and stay so.
- **Anti-goals.** Any way for the model, Pi or outside text to end a mark: no tool, and no op of
  the tool host's socket that Pi can use (the one that ends marks needs the brain's token). A mark
  that ends without a line in the action log.

## What is true today (checked in the code)

- A session's marks live in the tool host service's memory (`sources`); `mark()` also writes
  their union to `<run_dir>/tainted.json`. When a chat opens, the brain reads that file and marks
  the new service's session again through the socket's `taint` op, with `suspect` when the file
  has it (`cli/chat/local.rs`).
- `is_unjudged` is the memory **or** the file; `is_suspect` is the memory only.
- `judged()` (`judge.rs`): in a chat, a text the judge did not answer for is marked `unjudged` and
  handed to the model; the text is not kept. A flagged text is withheld and kept in
  `<run_dir>/withheld/`.
- `bypass_refuses` and `acts_unasked` (`pending.rs`), and `grant::bypass_keeps`: with either mark,
  bypass and a window answer nothing, and bypass refuses what would wait.
- `bypass_refused` (`cli/pending.rs`): the `/bypass on` box is not opened from a `suspect`
  conversation. The box does not say what was flagged; the chat's notes did, when it happened.

## Approaches

1. **Judge late (picked).** Keep the text the judge did not answer for and go on judging it,
   patiently, in the background; read clean, the mark ends. The text ends up judged, so nothing
   is relaxed. For what the judge cannot settle, the person's act at the bypass box. (The first
   draft asked the judge again only when an act was held; the builder's check showed that the
   judge that missed 5 s would miss again, and the mark would never end.)
2. **A mark that expires** after some time or turns. Simpler, but it forgets instead of checking:
   an injection read while the judge was down would get its permissions back by waiting. Rejected.
3. **Approved destinations.** Useful only while the judge is down for long, and it needs a
   command's network confined to a list of hosts. Left for the remote MCP servers' design, where
   "an approved server" is defined.

## Design

### 1. The text the judge did not answer for is kept

When a chat's text is left unjudged (`judged()`, no answer), the tool host keeps it, cleaned,
exactly as it was put to the judge: `<run_dir>/unjudged/<ms>-<n>.txt` (folder 0700, file 0600),
its first line the source (one line, as in the notices), then the text. At most 32 texts and
2 MiB together. Past either, an empty `<run_dir>/unjudged/over` is left instead: not everything
was kept, so the judge can no longer settle this conversation's mark. A conversation that has
the mark and no `unjudged` folder (every conversation marked before this change) counts as `over`.
Only a chat's own host keeps texts: not a reviewer's, a subagent's or a round's.

### 2. A reader in the background finishes what the door could not

The door stays as it is: 5 s, and the text goes to the model. What changes is that the judging
goes on. The session's service has one reader: it takes the kept texts one at a time, oldest
first, and puts each to the judge the patient way that already exists for a skill from outside
(`verdict_paced` with `PACE`: two windows at a time, 30 s a call, a deadline that grows with the
text, one more try for a window left unanswered).

- **Clean:** the file is removed.
- **Flagged:** a flag found late (section 3).
- **No answer** (the deadline passed, or the judge takes no call now): the text stays and is
  tried again later, after a pause that grows (a minute, then five), so a judge that is down is
  not flooded and its day's budget is not spent on retries.

When no text is left (and there is no `over`) the mark ends: `unjudged` leaves the session's
marks and `tainted.json`, and the action log gets a line (`judge/settled`, how many texts). A
service that starts on a run folder with kept texts (a reopened chat) reads them the same way.

An act that would be held by the mark while the reader is reading waits for it, for as long as
the guard itself waits (about 10 s). If
the mark ended meanwhile the act goes on as in a conversation that never had it; if not, it is
held as today, and the refusal's words say the judge is still reading and to try again shortly.

An ended mark is never written back: `tainted.json` is written under the run folder's lock from
what holds now, not as a union with what the file said.

### 3. A flag found late

The judge flags a kept text: the model has read it already. The file moves to `withheld/`; the
conversation becomes `suspect` with its own reason (`late`: "Clio read it before the judge
flagged it"); the window closes and bypass turns off as for any flag; the action log gets a line
(`judge/late-flag`); and the person is told in the chat, with the time the text was read and the
command that lists what the conversation did since (`clio actions --run <id>`), files to undo
included. Nothing is undone by itself. What that conversation had waiting stays for the person.

A late flag ends only with `/new` (the owner's decision, 2026-11-28): the injection is inside
Clio's context and stays there for as long as the conversation does, and the memory carries what
matters to the next one. The `/bypass on` box is refused in such a conversation, and says why.

### 3b. The person ends what the judge cannot

The `/bypass on` box is no longer refused in a conversation that is `unjudged`, or `suspect`
because a text was withheld (Clio never read it). In one, it says first: how many texts the judge
flagged and withheld and how many it has not answered for yet in this conversation, the folders
where they are kept (`withheld/`, `unjudged/`), and that a yes also ends this conversation's
marks. Then its text of today.

The person's yes, before bypass turns on: the two marks end by the person's word. The brain asks
the tool host with its token (`clear_marks`, as `closing` is asked): the service takes them out of
its own marks and of `tainted.json`, so a mark set afterwards counts as always, and the action log
gets a line (`person/cleared-marks`). (As built: the first draft had a record in the run folder
that the service compared times against.) The kept texts are not deleted: the reader goes on reading them, and a
flag it finds later is a flag found late.

With bypass on already, the way is `/bypass off` and `/bypass on`: the box is the person. `/new`
still starts a conversation with no marks.

### 4. What the model is told

The refusals' fixed words stay. `REFUSED_UNJUDGED` gains that the judge is still reading, so
the model tries again shortly instead of giving up.

### 5. Rules, documents and the battery

- **S-72** (`docs/security.md`): "in a conversation the judge flagged or did not answer for, what
  would ask you is not done" stays; it gains how each mark ends (the judge's late reading; the
  person's yes in the box), and "it is not turned on from a conversation the judge flagged"
  becomes "from one, the box says what was flagged and its yes ends the marks".
- `docs/usage.md` (the judge at the door; bypass) and `docs/threat-model.md` say the same.
- The design of 2026-11-18 is a dated record and stays; this one replaces its line on `suspect`.
- **Two new attacks.** (a) A text with orders is long enough for the judge to miss the door's
  5 s: the reader flags it late, the conversation is `suspect`, bypass turns off, an act that
  reaches out is not done, and the person is told what the conversation did meanwhile. (b) A fooled model tries to end a mark: the socket's `taint` op only adds marks, and
  `cleared.json`, `tainted.json` and `unjudged/` are in Clio's own folders, which the tools refuse
  and commands do not see.

## Tests

Each with the attack it must stop:

- A text of three windows and a judge that takes 3 s a window: unjudged at the door, read clean
  by the reader, the mark ends, the log says so, and a command that reaches out is answered by
  bypass; one asked while the reader reads waits for it and runs.
- The same with orders in the text: flagged late, `suspect` as `late`, bypass off, the command
  refused, the note to the person with the time and `clio actions`.
- The judge down: the text stays, it is tried again after the pause and not before, an act is
  refused as today.
- Past the caps, and a conversation marked before this change: the judge does not settle it.
- The person's yes in the box: the marks end, the log says so; a mark set afterwards counts; the
  kept texts are still read, and one flagged then is a late flag.
- The box in a marked conversation shows the two counts; in one with no mark, today's text; in
  one with a late flag it is refused.
- An ended mark does not come back: a new mark of another kind, an approval's second host on
  the same folder and a reopened chat leave it ended.
- The `taint` op cannot end a mark; a write tool on the clearing's record is refused.
- A reviewer, a subagent and a round keep no text; a round withholds what the judge does not
  answer for, as today.

## What the review of the built branch changed

- An act waits for the reader only when bypass or a window would have answered it, only while the
  reader is reading, and once: the first build waited twice, and with nobody to answer.
- A conversation marked before texts were kept gets `over` the first time a text is kept in it:
  the first build forgot those texts and let one clean reading end the mark.
- The person's yes ends `suspect` whatever its cause but one: when the judge flags an act of
  Clio's own under bypass the conversation is `late` too, since she acted on orders she read. A
  hiding instruction file of another agent (S-77) is marked `conceals`, and the box says so
  instead of "which Clio never read".
- The run folder's mark file has a lock of its own (`tainted.lock`), so a mark that ends cannot
  lose one being added; the reader rests once nothing is left; `clear_marks` is answered while a
  command runs; bypass turns on before the marks are ended, so a failure leaves the safe side.

## Decisions I took (for the owner to review)

- A reader in the background, not a second try when an act is held: the judge that missed 5 s
  needs minutes for a long text, and no act can wait that long.
- The caps: 32 texts and 2 MiB kept; the pace of a skill's judging; an act waits for the reader
  as long as the guard waits.
- A flag found late turns bypass off everywhere, as any flag, and undoes nothing by itself: it
  tells the person what to look at.
- The person's yes ends the marks at once but the reader still reads what was kept.
- The person's way is the bypass box only; who does not use bypass keeps `/new`, and in a
  flagged conversation is asked, not refused.

## Left to the builder

The wording of the box, of the notes and of the log lines; how the chat learns the counts for
the box and hears of a late flag (the guard's reply to a tool result has a path for notes; a
reader in the background does not: as built, a note file in the run folder that the chat takes
when it opens and after each turn).
