import type { ChatEvent, Events, Msg } from "../api/contract";

/**
 * A line the page draws before the history has it: the person's message while it goes (its
 * `client_id`, whether it `waits` in the channel's line, and the `turn` that took it once a
 * `turn_start` says so, or the `turn_start`'s own words when the terminal or another device sent
 * them), and the running turn's cards and notes.
 */
export type Item = Msg & {
  client_id?: string;
  waits?: boolean;
  turn?: number;
  failed?: boolean;
};

const has = (ids: ChatEvent["client_ids"], m: Item) => !!m.client_id && !!ids?.includes(m.client_id);

/**
 * The channel's events on top of what is drawn. A turn draws no text nor tool as it works: only the
 * messages it took (`turn`), Clio's reaction to the last one, its cards and its notes. `error` marks the messages it carried as not
 * sent. On `turn_end` the caller has read the history again, with its answer, so the turn's lines
 * go, and so do its messages, unless they failed or wait again.
 */
export function apply(items: Item[], events: ChatEvent[]): Item[] {
  let out = [...items];
  for (const e of events) {
    const id = `live:${e.seq}`;
    const ts = e.at_ms ?? Date.now();
    switch (e.kind) {
      case "turn_start":
        // A new turn: what the last one said went wrong is done with.
        out = out
          .filter((m) => m.role !== "note" && !(m.role === "person" && m.failed))
          // Its hour is the turn's, as the history will have it.
          .map((m) => (has(e.client_ids, m) ? { ...m, turn: e.turn ?? undefined, ts } : m));
        // Words this page did not send (the terminal's, another device's): drawn from the event, with
        // their id, so what comes next (it waits again, it did not run) finds them.
        if (e.text && !out.some((m) => has(e.client_ids, m)))
          out.push({ id, role: "person", text: e.text, ts, turn: e.turn ?? undefined, client_id: e.client_ids?.[0] });
        break;
      case "reaction": {
        const at = out.findLastIndex((m) => m.role === "person" && m.turn !== undefined);
        out = out.map((m, n) => (n === at ? { ...m, reaction: e.text } : m));
        break;
      }
      case "card":
        if (e.pending_id) out.push({ id, role: "card", card: { pending_id: e.pending_id }, ts });
        // Once a turn: the yes to it on the page and the turn it came in may both say it.
        else if (e.sign_in && !out.some((m) => m.sign_in === e.sign_in)) out.push({ id, role: "card", sign_in: e.sign_in, ts });
        break;
      case "note":
        // One with its turn is kept in the history too: it goes with the turn's lines.
        out.push({ id, role: "note", text: e.text ?? "", ts, turn: e.turn ?? undefined });
        break;
      case "error":
        out = out.map((m) => (has(e.client_ids, m) ? { ...m, failed: true } : m));
        out.push({ id, role: "note", text: e.text ?? "", ts, failed: true });
        break;
      case "turn_end":
        out =
          e.outcome === "waiting"
            ? out.map((m) => (m.turn === e.turn ? { ...m, turn: undefined, reaction: undefined } : m))
            : out.filter((m) => (m.role === "note" || m.role === "person") && (m.failed || m.turn === undefined || m.turn !== e.turn));
        break;
    }
  }
  return out;
}

/** What Clio reads as she works: the person's apps she looked in, the last thing she did being that,
 * and whether it is her first look at them (they have just signed in). */
export type Reading = { apps: string[]; first: boolean };

/** `r` after `events`. Anything else she sets to work on ends it, but for looking up a tool or her
 * memory between one app and the next. */
export function reading(r: Reading, events: ChatEvent[]): Reading {
  for (const e of events) {
    if (e.kind === "turn_start") r = { apps: [], first: !!e.client_ids?.some((id) => id.startsWith("signin:")) };
    else if (e.kind === "turn_end") r = { apps: [], first: false };
    else if (e.kind === "tool" && e.state === "start" && e.app) r = r.apps.includes(e.app) ? r : { ...r, apps: [...r.apps, e.app] };
    else if (e.kind === "tool" && e.state === "start" && !/^(mcp_tools|memory_)/.test(e.name ?? "") && r.apps.length) r = { ...r, apps: [] };
  }
  return r;
}

/** The events of the turn still running: those after the last `turn_end`. */
export function current(events: ChatEvent[]): ChatEvent[] {
  let start = 0;
  events.forEach((e, n) => {
    if (e.kind === "turn_end") start = n + 1;
  });
  return events.slice(start);
}

/** Whether the history is to be read before `r`, the events after `after`, is drawn: a turn ended,
 * or some events are missing: old ones were cut, or the page had seen none (0), and then the server
 * gives only the turn running now. On a first read (`null`), only a turn that ended just before it,
 * maybe after the history was read, which left it out while it ran. */
export function ended(r: Events, after: number | null, now = Date.now()): boolean {
  const last = r.events.at(-1);
  if (after === null) return last?.kind === "turn_end" && now - (last.at_ms ?? 0) < 10_000;
  return r.gap || (!after && !!last) || r.events.some((e) => e.kind === "turn_end");
}

/** What is drawn past the history once `r` is read. Of a first read, or with some events missing,
 * only a turn still running is drawn from its events; the page's own messages go with the turns that
 * took them, also one that began as the server was saying that none runs. */
export function advance(items: Item[], r: Events, after: number | null): Item[] {
  if (!r.gap && after) return inLine(apply(items, r.events), r.waiting ?? []);
  const now = current(r.events);
  const turn = now.find((e) => e.kind === "turn_start")?.turn;
  const mine = items.filter((m) => m.role === "person" && (m.failed || m.turn === undefined || m.turn === turn));
  const own = (out: Item[]) => out.filter((m) => mine.some((x) => x.id === m.id));
  const drawn = apply(own(apply(mine, r.events.slice(0, r.events.length - now.length))), now);
  return inLine(r.running ? drawn : own(drawn), r.waiting ?? []);
}

/** The messages that wait, after all the rest and as the server has them: one sent from another
 * tab, or before the page was opened again, is drawn too; one that left the line with no turn (it
 * was stopped) goes; one still on its way to the server stays last. */
function inLine(items: Item[], waiting: NonNullable<Events["waiting"]>): Item[] {
  const goes = (m: Item) => !!m.client_id && !m.failed && m.turn === undefined;
  const line = waiting.flatMap((w): Item[] => {
    const m = items.find((x) => x.client_id === w.client_id);
    if (!m) return [{ id: `wait:${w.client_id}`, role: "person", text: w.text, ts: w.at_ms, client_id: w.client_id, waits: true }];
    return goes(m) ? [m.waits ? m : { ...m, waits: true }] : [];
  });
  const sending = items.filter((m) => goes(m) && !m.waits && !line.some((x) => x.client_id === m.client_id));
  return [...items.filter((m) => !goes(m)), ...line, ...sending];
}

/** The ids of the messages that open a day: the first of each, in the browser's zone. */
export function openDays(items: Item[]): Set<string> {
  const ids = new Set<string>();
  let day = 0;
  for (const m of items) {
    const at = m.ts && (m.role === "person" || m.role === "clio") ? new Date(m.ts).setHours(0, 0, 0, 0) : 0;
    if (at <= day) continue;
    day = at;
    ids.add(m.id);
  }
  return ids;
}

/** The person's message as its words and the names of the files it carries (`[File: <path>]`, each
 * on a line of its own after the words, as the server writes them). Messages sent while Clio worked
 * come joined in one, so they may be in the middle. */
export function filesOf(text: string): { text: string; files: string[] } {
  const files: string[] = [];
  const rest = text.replace(/(^|\n)\[File: [^\n]*\/Adjuntos\/([^/\n]+)\](?=\n|$)/g, (_all, _start, name: string) => {
    files.push(name);
    return "";
  });
  return { text: files.length ? rest.trim().replace(/\n{3,}/g, "\n\n") : text, files };
}

/** The last sequence number seen. */
export const lastSeq = (events: ChatEvent[], after: number) => events.reduce((m, e) => Math.max(m, e.seq), after);

/** What is written in a channel's box. `failed`: the message that did not go and came back to it,
 * with its `client_id`: sent again as it was, it is the same message. */
export type Draft = { text: string; failed?: { id: string; text: string; files: string[] } };

/** Whether a key pressed with the focus at `at` (nowhere, a button) begins a message: a character or
 * an accent's dead key, no shortcut, and not where the letters are already somebody's. The space
 * stays the page's: it scrolls, and presses a button. */
export const beginsText = (e: Pick<KeyboardEvent, "key" | "ctrlKey" | "metaKey" | "altKey" | "getModifierState">, at: Element | null): boolean =>
  (e.key === "Dead" || (e.key !== " " && [...e.key].length === 1)) &&
  // AltGr (the @ of a Spanish keyboard) comes as Ctrl + Alt in Windows.
  (e.getModifierState("AltGraph") || !(e.ctrlKey || e.metaKey || e.altKey)) &&
  !at?.closest("input, textarea, select, [contenteditable], dialog, [role=menu], [role=listbox]");

/** The `client_id` a message goes with. */
export const idOf = ({ failed }: Draft, text: string, files: string[]): string =>
  failed && failed.text === text && failed.files.join("\n") === files.join("\n")
    ? failed.id
    : `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`;

/** A message that did not go, back in the box: over what is being written, after one that came back
 * before it. */
export const giveBack = (d: Draft, failed: NonNullable<Draft["failed"]>): Draft => ({
  text: (d.failed ? [d.text, failed.text] : [failed.text, d.text]).filter((t) => t.trim()).join("\n\n"),
  failed,
});

/** The box once `events` say what came of its `failed` message. A turn has it (only the answer was
 * lost): its words go. Its turn did not run: they stay, as a new message. */
export function settled(d: Draft, events: ChatEvent[]): Draft {
  const f = d.failed;
  const its = f ? events.filter((e) => e.client_ids?.includes(f.id)) : [];
  if (!f || !its.length) return d;
  if (its.some((e) => e.kind === "error")) return { text: d.text };
  if (d.text.trim() === f.text) return { text: "" };
  return { text: d.text.startsWith(`${f.text}\n\n`) ? d.text.slice(f.text.length + 2) : d.text };
}

/** `go`, and again after each wait when Clio did not answer; what she refuses is refused. */
export async function retried<T>(go: () => Promise<T>, waits = [1000, 2000, 4000]): Promise<T> {
  for (const ms of waits) {
    try {
      return await go();
    } catch (e) {
      const status = (e as { status?: number }).status ?? 0;
      if (status !== 0 && status < 500) throw e;
    }
    await new Promise((r) => setTimeout(r, ms));
  }
  return go();
}

/** The conversation as far as it is read, and the cursor of what is before it. */
export type Page = { items: Msg[]; before: string | null };

/** What tells a page from another: an approval card goes along at the end of the newest one. */
const idsOf = (items: Msg[]) => new Set(items.filter((m) => m.role !== "card").map((m) => m.id));

/** The newest page, and as many before it as it takes to reach something `drawn`: more turns than a
 * page holds, or a new session of the channel, leave no hole between the two. */
export async function newest(read: (before?: string) => Promise<Page>, drawn: Msg[]): Promise<Page> {
  const ids = idsOf(drawn);
  let page = await read();
  // shortcut: at most 10 pages; further behind, the conversation starts over from what was read.
  for (let n = 0; n < 10 && ids.size && page.before && !page.items.some((m) => ids.has(m.id)); n++) {
    const r = await read(page.before);
    page = { items: [...r.items, ...page.items], before: r.before };
  }
  return page;
}

/** What is drawn, with the newest page in the place of its end. */
export function joined(drawn: Page | undefined, page: Page): Page {
  const ids = idsOf(page.items);
  const at = drawn?.items.findIndex((m) => ids.has(m.id)) ?? -1;
  return drawn && at > 0 ? { items: [...drawn.items.slice(0, at), ...page.items], before: drawn.before } : page;
}
