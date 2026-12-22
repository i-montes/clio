/**
 * A small QR code encoder (ISO/IEC 18004): byte mode (the text as UTF-8), error correction level
 * M, the smallest of versions 1 to 10 (up to 213 bytes), and the mask of the lowest penalty, scored
 * as the common encoders score it. Enough for an address; no dependency.
 */

/** Data codewords' error correction codewords per block, and blocks, for level M (versions 1-10). */
const EC = [10, 16, 26, 18, 24, 16, 18, 22, 22, 26];
const BLOCKS = [1, 1, 1, 2, 2, 4, 4, 4, 5, 5];
/** All codewords of each version. */
const TOTAL = [26, 44, 70, 100, 134, 172, 196, 242, 292, 346];
/** Where the alignment patterns' centres go, on both axes. */
const ALIGN = [[], [6, 18], [6, 22], [6, 26], [6, 30], [6, 34], [6, 22, 38], [6, 24, 42], [6, 26, 46], [6, 28, 50]];

/** The most bytes a code here holds. */
export const MAX_BYTES = 213;

// Versions are 1 to 10, so these tables always have the entry.
const ecOf = (v: number) => EC[v - 1]!;
const blocksOf = (v: number) => BLOCKS[v - 1]!;
const dataCodewords = (v: number) => TOTAL[v - 1]! - ecOf(v) * blocksOf(v);
/** Mode, length and the bytes, in bits. */
const bitsFor = (v: number, n: number) => 4 + (v < 10 ? 8 : 16) + 8 * n;

// GF(256) with the polynomial 0x11D, as tables.
const EXP = new Uint8Array(512);
const LOG = new Uint8Array(256);
for (let i = 0, x = 1; i < 255; i++) {
  EXP[i] = x;
  LOG[x] = i;
  x = (x << 1) ^ (x & 0x80 ? 0x11d : 0);
}
for (let i = 255; i < 512; i++) EXP[i] = EXP[i - 255]!;
const mul = (a: number, b: number) => (a && b ? EXP[LOG[a]! + LOG[b]!]! : 0);

/** The Reed-Solomon remainder of `data`: its `n` error correction codewords. */
function reedSolomon(data: number[], n: number): number[] {
  // The generator (x - a^0)(x - a^1)...(x - a^(n-1)), its leading 1 left out.
  let gen = [1];
  for (let i = 0; i < n; i++) {
    const next = new Array<number>(gen.length + 1).fill(0);
    gen.forEach((g, j) => {
      next[j]! ^= g;
      next[j + 1]! ^= mul(g, EXP[i]!);
    });
    gen = next;
  }
  gen = gen.slice(1);
  const rem = new Array<number>(n).fill(0);
  for (const d of data) {
    const f = d ^ (rem.shift() ?? 0);
    rem.push(0);
    gen.forEach((g, j) => (rem[j]! ^= mul(g, f)));
  }
  return rem;
}

/** The codewords of `bytes` in version `v`, blocks interleaved, error correction after. */
function codewords(bytes: Uint8Array, v: number): number[] {
  const bits: number[] = [];
  const put = (value: number, n: number) => {
    for (let i = n - 1; i >= 0; i--) bits.push((value >>> i) & 1);
  };
  put(0b0100, 4);
  put(bytes.length, v < 10 ? 8 : 16);
  bytes.forEach((b) => put(b, 8));
  const room = dataCodewords(v) * 8;
  put(0, Math.min(4, room - bits.length));
  put(0, (8 - (bits.length % 8)) % 8);
  for (let pad = 0xec; bits.length < room; pad ^= 0xec ^ 0x11) put(pad, 8);
  const data: number[] = [];
  for (let i = 0; i < bits.length; i += 8) data.push(bits.slice(i, i + 8).reduce((a, b) => (a << 1) | b, 0));

  const blocks = blocksOf(v);
  const short = Math.floor(data.length / blocks);
  const longs = data.length % blocks;
  const parts: number[][] = [];
  for (let b = 0, at = 0; b < blocks; b++) {
    const len = short + (b >= blocks - longs ? 1 : 0);
    parts.push(data.slice(at, at + len));
    at += len;
  }
  const ecs = parts.map((p) => reedSolomon(p, ecOf(v)));
  const out: number[] = [];
  for (let i = 0; i <= short; i++) parts.forEach((p) => i < p.length && out.push(p[i]!));
  for (let i = 0; i < ecOf(v); i++) ecs.forEach((e) => out.push(e[i]!));
  return out;
}

const MASKS: ((r: number, c: number) => boolean)[] = [
  (r, c) => (r + c) % 2 === 0,
  (r) => r % 2 === 0,
  (_, c) => c % 3 === 0,
  (r, c) => (r + c) % 3 === 0,
  (r, c) => (Math.floor(r / 2) + Math.floor(c / 3)) % 2 === 0,
  (r, c) => ((r * c) % 2) + ((r * c) % 3) === 0,
  (r, c) => (((r * c) % 2) + ((r * c) % 3)) % 2 === 0,
  (r, c) => (((r * c) % 3) + ((r + c) % 2)) % 2 === 0,
];

/** The 15 format bits of level M and `mask`. */
function formatBits(mask: number): number {
  const data = (0b00 << 3) | mask;
  let rem = data;
  for (let i = 0; i < 10; i++) rem = (rem << 1) ^ ((rem >>> 9) * 0x537);
  return ((data << 10) | rem) ^ 0x5412;
}

/** The 18 version bits (versions 7 and up). */
function versionBits(v: number): number {
  let rem = v;
  for (let i = 0; i < 12; i++) rem = (rem << 1) ^ ((rem >>> 11) * 0x1f25);
  return (v << 12) | rem;
}

class Grid {
  readonly size: number;
  readonly dark: Uint8Array;
  /** Function patterns and format areas: never data, never masked. */
  readonly fixed: Uint8Array;
  constructor(size: number) {
    this.size = size;
    this.dark = new Uint8Array(size * size);
    this.fixed = new Uint8Array(size * size);
  }
  get(r: number, c: number): number {
    return this.dark[r * this.size + c] ?? 0;
  }
  set(r: number, c: number, dark: boolean) {
    this.dark[r * this.size + c] = dark ? 1 : 0;
    this.fixed[r * this.size + c] = 1;
  }
}

/** Finders, separators, timing, alignment, the dark module, and the version and format areas. */
function functionPatterns(v: number): Grid {
  const size = 17 + 4 * v;
  const g = new Grid(size);
  for (const [r0, c0] of [
    [0, 0],
    [0, size - 7],
    [size - 7, 0],
  ] as const) {
    for (let r = -1; r <= 7; r++) {
      for (let c = -1; c <= 7; c++) {
        const [rr, cc] = [r0 + r, c0 + c];
        if (rr < 0 || cc < 0 || rr >= size || cc >= size) continue;
        const ring = Math.max(Math.abs(r - 3), Math.abs(c - 3));
        g.set(rr, cc, ring !== 2 && ring !== 4);
      }
    }
  }
  for (let i = 8; i < size - 8; i++) {
    g.set(6, i, i % 2 === 0);
    g.set(i, 6, i % 2 === 0);
  }
  const at = ALIGN[v - 1]!;
  const last = at[at.length - 1];
  for (const r of at) {
    for (const c of at) {
      // Not over a finder.
      if ((r === 6 && c === 6) || (r === 6 && c === last) || (r === last && c === 6)) continue;
      for (let dr = -2; dr <= 2; dr++) {
        for (let dc = -2; dc <= 2; dc++) g.set(r + dr, c + dc, Math.max(Math.abs(dr), Math.abs(dc)) !== 1);
      }
    }
  }
  if (v >= 7) {
    const bits = versionBits(v);
    for (let i = 0; i < 18; i++) {
      const bit = ((bits >>> i) & 1) === 1;
      const [a, b] = [size - 11 + (i % 3), Math.floor(i / 3)];
      g.set(a, b, bit);
      g.set(b, a, bit);
    }
  }
  writeFormat(g, 0);
  return g;
}

/** The format bits of `mask` in both copies, and the dark module. */
function writeFormat(g: Grid, mask: number) {
  const bits = formatBits(mask);
  const bit = (i: number) => ((bits >>> i) & 1) === 1;
  const n = g.size;
  for (let i = 0; i <= 5; i++) g.set(i, 8, bit(i));
  g.set(7, 8, bit(6));
  g.set(8, 8, bit(7));
  g.set(8, 7, bit(8));
  for (let i = 9; i < 15; i++) g.set(8, 14 - i, bit(i));
  for (let i = 0; i < 8; i++) g.set(8, n - 1 - i, bit(i));
  for (let i = 8; i < 15; i++) g.set(n - 15 + i, 8, bit(i));
  g.set(n - 8, 8, true);
}

/** The codewords' bits in the zigzag of two columns, right to left, skipping the timing column. */
function placeData(g: Grid, words: number[]) {
  const n = g.size;
  let i = 0;
  const total = words.length * 8;
  for (let right = n - 1; right >= 1; right -= 2) {
    if (right === 6) right = 5;
    for (let k = 0; k < n; k++) {
      for (let j = 0; j < 2; j++) {
        const c = right - j;
        const upward = ((right + 1) & 2) === 0;
        const r = upward ? n - 1 - k : k;
        if (g.fixed[r * n + c]) continue;
        // Remainder bits past the codewords stay light.
        g.dark[r * n + c] = i < total && ((words[i >>> 3]! >>> (7 - (i & 7))) & 1) === 1 ? 1 : 0;
        i++;
      }
    }
  }
}

function applyMask(g: Grid, mask: number) {
  const f = MASKS[mask]!;
  for (let r = 0; r < g.size; r++) {
    for (let c = 0; c < g.size; c++) {
      if (!g.fixed[r * g.size + c] && f(r, c)) g.dark[r * g.size + c]! ^= 1;
    }
  }
}

/** The penalty of the grid as it stands (runs, 2x2 blocks, finder-like patterns, balance). */
function penalty(g: { size: number; get: (r: number, c: number) => number }): number {
  const n = g.size;
  let p = 0;
  for (let a = 0; a < n; a++) {
    for (const line of [(b: number) => g.get(a, b), (b: number) => g.get(b, a)]) {
      let run = 0;
      let last = -1;
      let bits = 0;
      for (let b = 0; b < n; b++) {
        const m = line(b);
        if (m === last) run++;
        else {
          if (run >= 5) p += 3 + run - 5;
          last = m;
          run = 1;
        }
        bits = ((bits << 1) & 0x7ff) | m;
        if (b >= 10 && (bits === 0x5d0 || bits === 0x05d)) p += 40;
      }
      if (run >= 5) p += 3 + run - 5;
    }
  }
  let dark = 0;
  for (let r = 0; r < n; r++) {
    for (let c = 0; c < n; c++) {
      dark += g.get(r, c);
      if (r < n - 1 && c < n - 1) {
        const s = g.get(r, c) + g.get(r, c + 1) + g.get(r + 1, c) + g.get(r + 1, c + 1);
        if (s === 0 || s === 4) p += 3;
      }
    }
  }
  return p + Math.abs(Math.ceil((dark * 100) / (n * n) / 5) - 10) * 10;
}

/** A QR code: `modules[row][col]` is true where it is dark (no quiet zone). */
export interface Qr {
  version: number;
  mask: number;
  modules: boolean[][];
}

/**
 * The QR code of `text`, or null when it holds more than [`MAX_BYTES`] bytes as UTF-8. `mask`
 * forces one (0-7); by default the one of the lowest penalty, the first on a tie.
 */
export function encode(text: string, mask?: number): Qr | null {
  const bytes = new TextEncoder().encode(text);
  let v = 1;
  while (v <= 10 && bitsFor(v, bytes.length) > dataCodewords(v) * 8) v++;
  if (v > 10) return null;
  const words = codewords(bytes, v);
  const base = functionPatterns(v);
  placeData(base, words);
  const build = (m: number) => {
    const g = new Grid(base.size);
    g.dark.set(base.dark);
    g.fixed.set(base.fixed);
    applyMask(g, m);
    writeFormat(g, m);
    return g;
  };
  let best = mask ?? 0;
  if (mask === undefined) {
    let low = Infinity;
    for (let m = 0; m < 8; m++) {
      const p = penalty(build(m));
      if (p < low) [low, best] = [p, m];
    }
  }
  const g = build(best);
  const modules = Array.from({ length: g.size }, (_, r) => Array.from({ length: g.size }, (_, c) => g.get(r, c) === 1));
  return { version: v, mask: best, modules };
}

/** The dark modules as one SVG path, a unit square each, offset by `quiet` modules. */
export function svgPath(modules: boolean[][], quiet = 4): string {
  let d = "";
  modules.forEach((row, r) =>
    row.forEach((dark, c) => {
      if (dark) d += `M${c + quiet} ${r + quiet}h1v1h-1z`;
    }),
  );
  return d;
}
