import type { ChatEvent, Msg } from "../api/contract";

/** A line the page draws before the server has it: the person's while it goes, a turn's text. */
export type Item = Msg & { failed?: boolean };

/**
 * The turn's events on top of what is drawn: each `text_delta` joins the last Clio line of this
 * turn (a new one after anything else), the rest are lines of their own. `turn_end` adds nothing:
 * the caller reads the messages again then.
 */
export function apply(items: Item[], events: ChatEvent[]): Item[] {
  const out = [...items];
  for (const e of events) {
    const last = out[out.length - 1];
    if (e.kind === "text_delta") {
      if (last?.role === "clio" && last.id.startsWith("live:")) {
        out[out.length - 1] = { ...last, text: (last.text ?? "") + (e.text ?? "") };
      } else {
        out.push({ id: `live:${e.seq}`, role: "clio", text: e.text ?? "", ts: Date.now() });
      }
    } else if (e.kind === "card" && e.card) {
      out.push({ id: `live:${e.seq}`, role: "card", card: e.card, ts: Date.now() });
    } else if (e.kind === "tool" || e.kind === "note" || e.kind === "error") {
      out.push({ id: `live:${e.seq}`, role: "note", text: e.text ?? "", ts: Date.now(), failed: e.kind === "error" });
    }
  }
  return out;
}

/** The events of the turn still running: those after the last `turn_end`. */
export function current(events: ChatEvent[]): ChatEvent[] {
  let start = 0;
  events.forEach((e, n) => {
    if (e.kind === "turn_end") start = n + 1;
  });
  return events.slice(start);
}

/** The last sequence number seen. */
export const lastSeq = (events: ChatEvent[], after: number) => events.reduce((m, e) => Math.max(m, e.seq), after);
