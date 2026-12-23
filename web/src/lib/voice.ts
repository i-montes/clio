// What the microphone's worker does with the sound before the model hears it, and what the page
// does with the text after. Pure, so it is tested without a browser.

/** Samples per second the model takes. */
export const RATE = 16_000;
/** The longest dictation. */
export const MAX_SECONDS = 5 * 60;

const gcd = (a: number, b: number): number => (b ? gcd(b, a % b) : a);

/**
 * The microphone's rate to 16 kHz, a piece at a time: a windowed sinc that takes out what 16 kHz
 * cannot carry. Not the browser's own (`new AudioContext({ sampleRate })`): Firefox refuses a
 * microphone in a context of another rate.
 */
export class Resampler {
  private step: number;
  private phases: number;
  private half: number;
  private kernels: Float32Array[] = [];
  private kept: Float32Array;
  /** Of the next sample out, in input samples × `phases`, from the start of `kept`. */
  private at: number;

  constructor(from: number) {
    const g = gcd(from, RATE);
    this.step = from / g;
    this.phases = RATE / g;
    const cut = Math.min(1, RATE / from) * 0.95;
    this.half = Math.ceil(12 / cut);
    for (let p = 0; p < this.phases; p++) {
      const k = Float32Array.from({ length: 2 * this.half }, (_, i) => {
        const x = i - this.half + 1 - p / this.phases;
        const w = Math.cos((Math.PI * x) / (2 * this.half)) ** 2;
        return w * cut * (x ? Math.sin(Math.PI * cut * x) / (Math.PI * cut * x) : 1);
      });
      this.kernels.push(k);
    }
    // Silence before the first sample, so that it comes out in its place.
    this.kept = new Float32Array(this.half);
    this.at = this.half * this.phases;
  }

  push(x: Float32Array): Float32Array {
    const all = new Float32Array(this.kept.length + x.length);
    all.set(this.kept);
    all.set(x, this.kept.length);
    const out: number[] = [];
    let i = Math.floor(this.at / this.phases);
    for (; i + this.half < all.length; i = Math.floor(this.at / this.phases)) {
      const k = this.kernels[this.at % this.phases] ?? new Float32Array();
      let sum = 0;
      for (let j = 0; j < k.length; j++) sum += (k[j] ?? 0) * (all[i - this.half + 1 + j] ?? 0);
      out.push(sum);
      this.at += this.step;
    }
    const from = Math.max(0, i - this.half);
    this.kept = all.slice(from);
    this.at -= from * this.phases;
    return Float32Array.from(out);
  }
}

const FRAME = RATE / 50;
/** Kept before the first loud frame: a word starts before it is loud. */
const BEFORE = 15 * FRAME;
/** A pause this long ends the phrase. */
const PAUSE = 35;
/** Kept of that pause. */
const AFTER = 15 * FRAME;
/** Loud frames a phrase needs: a click is not one. */
const LOUD = 6;
/** The frames that say how noisy the room is: 4 s. */
const ROOM = 200;
/** The longest phrase; the model takes 35 s, and a shorter one is written sooner. */
export const LONGEST = 24 * RATE;

const rms = (x: Float32Array) => Math.sqrt(x.reduce((s, v) => s + v * v, 0) / x.length);

/** Where to cut a phrase nobody paused in: its quietest tenth of a second of the last five. */
function quietest(x: Float32Array): number {
  const w = RATE / 10;
  let best = Infinity;
  let at = x.length;
  for (let i = Math.max(w, x.length - 5 * RATE); i + w <= x.length; i += w / 2) {
    const e = rms(x.subarray(i, i + w));
    if (e < best) [best, at] = [e, i + w / 2];
  }
  return at;
}

/**
 * Cuts what is heard into phrases at the pauses, by loudness against the room's own noise.
 * shortcut: loudness alone, not a voice model; a loud noise that is not speech goes to the model
 * too, which may write something for it. Silero's (1 MB) if that is ever seen.
 */
export class Phrases {
  private buf = new Float32Array(LONGEST + RATE);
  private len = 0;
  /** Of `buf`, already looked at. */
  private seen = 0;
  private speaking = false;
  private loud = 0;
  private quiet = 0;
  /** How loud each of the last frames was. */
  private levels: number[] = [];

  /** Adds 16 kHz sound; gives back the phrases that ended. */
  push(x: Float32Array): Float32Array[] {
    const ended: Float32Array[] = [];
    for (let i = 0; i < x.length; i += FRAME) {
      const piece = x.subarray(i, i + FRAME);
      this.buf.set(piece, this.len);
      this.len += piece.length;
      while (this.len - this.seen >= FRAME) {
        const p = this.frame(this.buf.subarray(this.seen, (this.seen += FRAME)));
        if (p) ended.push(p);
      }
    }
    return ended;
  }

  private frame(f: Float32Array): Float32Array | undefined {
    const level = rms(f);
    this.levels.push(level);
    if (this.levels.length > ROOM) this.levels.shift();
    // The room is what the quietest tenth of the last seconds had, the gaps between words included.
    const room = [...this.levels].sort((a, b) => a - b)[Math.floor(this.levels.length / 10)] ?? 0;
    if (level > Math.max(0.002, Math.min(0.01, room) * 3)) {
      this.loud++;
      this.quiet = 0;
      this.speaking ||= this.loud >= 3;
    } else {
      this.quiet++;
      if (!this.speaking) this.loud = 0;
    }
    if (!this.speaking) {
      if (this.seen > BEFORE + 3 * FRAME) this.drop(this.seen - BEFORE - 3 * FRAME);
      return undefined;
    }
    if (this.quiet >= PAUSE) return this.end(this.seen - PAUSE * FRAME + AFTER);
    if (this.seen >= LONGEST) {
      const cut = quietest(this.buf.subarray(0, this.seen));
      const p = this.buf.slice(0, cut);
      this.drop(cut);
      return p;
    }
    return undefined;
  }

  private drop(n: number) {
    this.buf.copyWithin(0, n, this.len);
    this.len -= n;
    this.seen -= n;
  }

  private end(at: number): Float32Array | undefined {
    const p = this.loud >= LOUD ? this.buf.slice(0, at) : undefined;
    this.drop(at);
    this.speaking = false;
    this.loud = this.quiet = 0;
    return p;
  }

  /** The phrase still being said, as far as it is heard. */
  open(): Float32Array | undefined {
    return this.speaking && this.loud >= LOUD ? this.buf.slice(0, this.len) : undefined;
  }

  /** What was being said when the dictation ended. */
  finish(): Float32Array | undefined {
    return this.speaking ? this.end(this.len) : undefined;
  }
}

/** `text` after what the box has, a space between them. */
export const after = (before: string, text: string) => (before && !/\s$/.test(before) ? ` ${text}` : text);

/** `m:ss`. */
export const clock = (seconds: number) => `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;
