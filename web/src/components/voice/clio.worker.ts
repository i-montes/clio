import { ask } from "../../lib/ask";
import { LONGEST, Phrases, RATE, Resampler } from "../../lib/voice";
import { Failed } from "./store";
import type { VoiceIn, VoiceOut } from "./voice.worker";

// The other ear, for a device that cannot run the model: it speaks the same messages as
// `voice.worker`, but hands each phrase, at its pause, to Clio's own machine to be written.

const ctx = self as unknown as {
  onmessage: ((e: MessageEvent<VoiceIn>) => void) | null;
  postMessage: (m: VoiceOut) => void;
};

/** How long a phrase waits for the network, and for its turn, before it is said to be lost. */
const PATIENCE = 2 * 60_000;

let csrf: string | null = null;
let lang = "es";
let resampler: Resampler | undefined;
let phrases = new Phrases();
let ended: { x: Float32Array; at: number }[] = [];
let heard = 0;
let stopping = false;
let busy = false;

const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));

/** 16 bits, in base64: what the route takes. */
function packed(x: Float32Array): string {
  const s = Int16Array.from(x, (v) => Math.max(-1, Math.min(1, v)) * 32767);
  const b = new Uint8Array(s.buffer);
  let out = "";
  for (let i = 0; i < b.length; i += 0x8000) out += String.fromCharCode(...b.subarray(i, i + 0x8000));
  return btoa(out);
}

type Answer = { id?: number; running?: boolean; text?: string | null; error?: string | null };

/** `undefined` when it is worth asking again: the network was cut, or another phrase is going. */
async function call(query: string, body?: object): Promise<Answer | "gone" | undefined> {
  const init = {
    method: body ? "POST" : "GET",
    headers: { "Content-Type": "application/json", ...(csrf && { "X-Clio-Web": csrf }) },
    body: body && JSON.stringify(body),
  };
  const got = await ask(`/api/voice/write${query}`, init, !body);
  if (!got || got.res.status === 429) return undefined;
  if (got.res.status === 404) return "gone";
  const said = JSON.parse(got.text) as Answer;
  if (!got.res.ok) throw new Failed("clio", said.error ?? `HTTP ${got.res.status}`);
  return said;
}

async function write(x: Float32Array): Promise<string> {
  const phrase = { lang, sound: packed(x) };
  for (const until = Date.now() + PATIENCE; Date.now() < until; await wait(1000)) {
    const sent = await call("", phrase);
    while (typeof sent === "object" && Date.now() < until) {
      await wait(400);
      const a = await call(`?id=${sent.id}`);
      // Clio started again, and with her the phrase: it is sent again.
      if (a === "gone") break;
      if (!a || a.running) continue;
      if (a.error) throw new Failed("clio", a.error);
      return a.text ?? "";
    }
  }
  throw new Failed("cut", "");
}

/** What waits, as much as goes in one: the engine takes longer to start than to write, and one
 * phrase at a time it would fall behind. */
function next() {
  const first = ended.shift();
  if (!first) return undefined;
  let x = first.x;
  for (let p = ended[0]; p && x.length + p.x.length <= LONGEST; p = ended[0]) {
    const both = new Float32Array(x.length + p.x.length);
    both.set(x);
    both.set(p.x, x.length);
    x = both;
    ended.shift();
  }
  return { x, at: first.at };
}

async function turn() {
  if (busy) return;
  busy = true;
  try {
    for (let p = next(); p; p = next()) {
      const from = Date.now();
      const text = await write(p.x);
      const now = Date.now();
      const work = (now - from) / 1000 / (p.x.length / RATE);
      ctx.postMessage({ type: "firm", text, pace: { late: (now - p.at) / 1000, work } });
    }
    if (stopping) {
      stopping = false;
      ctx.postMessage({ type: "done" });
    }
  } catch (e) {
    const said = e instanceof Error ? e.message : String(e);
    ctx.postMessage({ type: "failed", why: e instanceof Failed ? e.why : "clio", said });
  } finally {
    busy = false;
  }
}

ctx.onmessage = ({ data: m }) => {
  if (m.type === "load") {
    csrf = m.csrf;
    ctx.postMessage({ type: "ready", seconds: 0, gpu: "" });
  } else if (m.type === "start") {
    lang = m.lang;
    resampler = new Resampler(m.rate);
    phrases = new Phrases();
    ended = [];
  } else if (m.type === "sound") {
    heard = m.at;
    ended.push(...phrases.push(resampler?.push(m.x) ?? new Float32Array()).map((x) => ({ x, at: heard })));
    void turn();
  } else {
    const last = phrases.finish();
    if (last) ended.push({ x: last, at: heard });
    stopping = true;
    void turn();
  }
};
