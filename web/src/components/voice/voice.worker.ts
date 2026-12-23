import { Phrases, RATE, Resampler } from "../../lib/voice";
import { Cohere } from "../../vendor/cohere-nano/cohere.js";
import { logMel } from "../../vendor/cohere-nano/mel.js";
import { Tokenizer } from "../../vendor/cohere-nano/tokenizer.js";
import { Failed, type ModelFile, Store, type VoiceFail } from "./store";

// The page's ear, on this device: it keeps the model's files on the device's disk, puts the model
// on its GPU, and writes what the microphone hears. The sound stays in this worker's memory: it is
// never stored, sent or logged.

export type VoiceIn =
  | { type: "load"; files: ModelFile[]; csrf: string | null }
  | { type: "start"; lang: string; rate: number }
  | { type: "sound"; x: Float32Array; at: number }
  | { type: "stop" };

/** How it goes on this device: seconds from the last sound written to its text, and seconds of
 * work for each second of sound. */
export type Pace = { late: number; work: number };

export type VoiceOut =
  | { type: "got"; got: number }
  | { type: "loading" }
  | { type: "ready"; seconds: number; gpu: string }
  | { type: "open"; text: string; pace: Pace }
  | { type: "firm"; text: string; pace: Pace }
  | { type: "done" }
  | { type: "failed"; why: VoiceFail; said: string };

const ctx = self as unknown as {
  onmessage: ((e: MessageEvent<VoiceIn>) => void) | null;
  postMessage: (m: VoiceOut) => void;
};

/** The open phrase is written again only when that takes less than this: a text that comes late
 * and changes in jumps is worse than one that comes at the pause. */
const SOON = 2;

let model: Cohere | undefined;
let words: Tokenizer | undefined;
let lang = "es";
let resampler: Resampler | undefined;
let phrases = new Phrases();
/** The phrases that ended and wait to be written, and when each did. */
let ended: { x: Float32Array; at: number }[] = [];
/** When the last sound was heard, and how much of the open phrase was written. */
let heard = 0;
let shown = 0;
let work = 0;
let stopping = false;
let busy = false;

async function load(files: ModelFile[], csrf: string | null) {
  const store = await Store.open(files);
  try {
    await store.fill(csrf, (got) => ctx.postMessage({ type: "got", got }));
    ctx.postMessage({ type: "loading" });
    const from = performance.now();
    const adapter = await navigator.gpu?.requestAdapter({ powerPreference: "high-performance" });
    if (!adapter) throw new Failed("nogpu", "no WebGPU adapter");
    const device = await adapter.requestDevice();
    void device.lost.then((l) => failed(new Failed("gpu", l.message)));
    // Out of memory comes this way too: no call fails, and what it writes is nonsense.
    device.onuncapturederror = (e) => failed(new Failed("gpu", e.error.message));
    const loaded = await Cohere.fromBytes(device, store.json("manifest.json"), store.weights(), {
      timestamps: false,
      maxSeconds: 25,
    });
    words = new Tokenizer(store.json("tokenizer.json"));
    // The first pass compiles the kernels: now, not in the first phrase. What is said meanwhile waits
    // for `model`: the engine writes one sound at a time.
    await write(loaded, new Float32Array(RATE));
    model = loaded;
    ctx.postMessage({
      type: "ready",
      seconds: (performance.now() - from) / 1000,
      gpu: [adapter.info.vendor, adapter.info.architecture].filter(Boolean).join(" "),
    });
  } finally {
    store.close();
  }
  void turn();
}

async function write(model: Cohere, x: Float32Array) {
  await model.encode(logMel(x));
  // Nobody says 12 tokens in a second: past that it is the model repeating itself.
  const maxLength = Math.min(512, 40 + Math.ceil((12 * x.length) / RATE));
  const { ids } = await model.decode(model.prompt(lang, "verbatim"), { maxLength });
  return words?.decode(ids).trim() ?? "";
}

/** Writes what there is to write, one phrase at a time: those that ended first, then the open one. */
async function turn() {
  if (busy || !model) return;
  busy = true;
  try {
    for (;;) {
      const whole = ended.shift();
      const x = whole?.x ?? (stopping ? undefined : phrases.open());
      if (!x) break;
      const secs = x.length / RATE;
      if (!whole && (x.length - shown < RATE / 2 || secs * work > SOON)) break;
      if (!whole) shown = x.length;
      const [from, last] = [Date.now(), whole?.at ?? heard];
      const text = await write(model, x);
      const now = Date.now();
      work = (now - from) / 1000 / secs;
      if (whole) shown = 0;
      // One that ended meanwhile comes next, whole.
      ctx.postMessage({ type: whole ? "firm" : "open", text, pace: { late: (now - last) / 1000, work } });
    }
    if (stopping) {
      stopping = false;
      ctx.postMessage({ type: "done" });
    }
  } catch (e) {
    failed(e);
  } finally {
    busy = false;
  }
}

function failed(e: unknown) {
  const said = e instanceof Error ? e.message : String(e);
  ctx.postMessage({ type: "failed", why: e instanceof Failed ? e.why : "gpu", said });
}

ctx.onmessage = ({ data: m }) => {
  if (m.type === "load") {
    void load(m.files, m.csrf).catch(failed);
  } else if (m.type === "start") {
    lang = m.lang;
    resampler = new Resampler(m.rate);
    phrases = new Phrases();
    ended = [];
    shown = 0;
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
