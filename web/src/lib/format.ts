/** `HH:MM` today, or the date and `HH:MM` on another day, in the browser's zone. */
export function when(ms: number): string {
  const d = new Date(ms);
  const time = d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  return d.toDateString() === new Date().toDateString()
    ? time
    : `${d.toLocaleDateString([], { day: "numeric", month: "short" })} ${time}`;
}

/** The hour of a message, as a phone's chat writes it: `9:05`, `2:18 p. m.`. */
export const hour = (ms: number) => new Date(ms).toLocaleTimeString([], { hour: "numeric", minute: "2-digit" });

/** The day of `ms` in the browser's zone: `words`' today or yesterday, or the date in `lang`. */
export function dayOf(ms: number, words: { today: string; yesterday: string }, lang: string, now = new Date()): string {
  const d = new Date(ms);
  if (d.toDateString() === now.toDateString()) return words.today;
  const before = new Date(now.getFullYear(), now.getMonth(), now.getDate() - 1);
  if (d.toDateString() === before.toDateString()) return words.yesterday;
  const year = d.getFullYear() === now.getFullYear() ? undefined : "numeric";
  return d.toLocaleDateString(lang, { day: "numeric", month: "long", year });
}

/** Micro-USD as dollars. */
export const usd = (micro: number) => `$${(micro / 1_000_000).toFixed(micro && micro < 10_000 ? 4 : 2)}`;

/** What a sum of the register is worth; messages with no known price alone are not `$0`. */
export const worth = (s: { value_micro_usd: number; unpriced_messages: number }) =>
  s.value_micro_usd === 0 && s.unpriced_messages > 0 ? "—" : usd(s.value_micro_usd);

/** A length of time in ms, short: `850 ms`, `12 s`, `3 min 5 s`. */
export function took(ms: number): string {
  if (ms < 1000) return `${ms} ms`;
  const s = Math.round(ms / 1000);
  if (s < 60) return `${s} s`;
  const m = Math.floor(s / 60);
  return s % 60 ? `${m} min ${s % 60} s` : `${m} min`;
}
