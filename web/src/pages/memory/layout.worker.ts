/// <reference lib="webworker" />
// The map's heavy work, off the page's thread: ForceAtlas2 and the suggested groups (Louvain).
// A file of its own, served from the page's origin: the CSP takes no `blob:` worker, which is
// what the library's own worker would make.

import Graph from "graphology";
import louvain from "graphology-communities-louvain";
import forceAtlas2 from "graphology-layout-forceatlas2";

export type LayoutIn = {
  kind: "layout";
  run: number;
  x: Float32Array;
  y: Float32Array;
  src: Uint32Array;
  dst: Uint32Array;
  w: Float32Array;
  /** Lay it out from nothing: each suggested group gets its own place first. */
  seed: boolean;
  /** How long to run the forces; 0 computes only the groups. */
  ms: number;
};

export type WorkerOut =
  | { kind: "tick"; run: number; x: Float32Array; y: Float32Array; done: boolean }
  | { kind: "groups"; run: number; group: Int32Array; count: number };

const post = (m: WorkerOut, transfer: Transferable[] = []) =>
  (self as unknown as DedicatedWorkerGlobalScope).postMessage(m, transfer);

function graphOf(n: number, src: Uint32Array, dst: Uint32Array, w: Float32Array) {
  const g = new Graph({ type: "undirected", multi: false });
  for (let i = 0; i < n; i++) g.addNode(i);
  for (let j = 0; j < src.length; j++) {
    const s = src[j]!;
    const t = dst[j]!;
    if (s !== t && !g.hasEdge(s, t)) g.addEdge(s, t, { weight: w[j] });
  }
  return g;
}

/** A small fixed generator: the same memory gives the same groups on every visit. */
function rng(seed: number) {
  return () => {
    seed = (seed * 1664525 + 1013904223) >>> 0;
    return seed / 4294967296;
  };
}

/** Louvain, its groups ranked by size (biggest first, so the colours stay with the big ones). */
function groupsOf(g: Graph, n: number) {
  const raw = louvain(g, { rng: rng(7), getEdgeWeight: "weight" });
  const sizes = new Map<number, number>();
  for (const c of Object.values(raw)) sizes.set(c, (sizes.get(c) ?? 0) + 1);
  const order = [...sizes.entries()].sort((a, b) => b[1] - a[1] || a[0] - b[0]);
  const rank = new Map(order.map(([c], i) => [c, i]));
  const group = new Int32Array(n);
  for (const [k, c] of Object.entries(raw)) group[Number(k)] = rank.get(c) ?? -1;
  return { group, sizes: order.map(([, size]) => size) };
}

/**
 * Each group on its own disc, the discs on a spiral, biggest in the middle: the forces then only
 * have to settle what is already roughly right (ForceAtlas2 from a random start needs far more
 * rounds than a few seconds give on thousands of memories).
 */
function seed(g: Graph, group: Int32Array, sizes: number[]) {
  const spread = 4;
  const centers = sizes.map(() => [0, 0] as [number, number]);
  let filled = 0;
  sizes.forEach((size, c) => {
    const angle = c * 2.399963;
    const d = c === 0 ? 0 : spread * 1.6 * Math.sqrt(filled + size / 2);
    centers[c] = [Math.cos(angle) * d, Math.sin(angle) * d];
    filled += size;
  });
  const seen = new Int32Array(sizes.length);
  g.forEachNode((k) => {
    const c = group[Number(k)] ?? 0;
    const i = ++seen[c]!;
    const [cx, cy] = centers[c] ?? [0, 0];
    const angle = i * 2.399963;
    const r = spread * Math.sqrt(i);
    g.mergeNodeAttributes(k, { x: cx + Math.cos(angle) * r, y: cy + Math.sin(angle) * r });
  });
}

let current = 0;

function layout(m: LayoutIn) {
  current = m.run;
  const n = m.x.length;
  const g = graphOf(n, m.src, m.dst, m.w);
  g.forEachNode((k) => {
    const i = Number(k);
    g.mergeNodeAttributes(k, { x: m.x[i], y: m.y[i] });
  });
  const { group, sizes } = groupsOf(g, n);
  post({ kind: "groups", run: m.run, group, count: sizes.length });
  if (m.ms <= 0) return;
  if (m.seed) seed(g, group, sizes);
  // Relations across groups pull little: the groups stand apart, as islands, instead of melting
  // into one disc (measured on 5 000 memories: discs overlap at full weight and stand apart
  // at 1/10). Only the layout sees this, not the map.
  g.forEachEdge((e, a, s, t) => {
    if (group[Number(s)] !== group[Number(t)]) g.setEdgeAttribute(e, "weight", (a.weight as number) * 0.1);
  });
  const settings = {
    ...forceAtlas2.inferSettings(g),
    barnesHutOptimize: n > 400,
    barnesHutTheta: n > 2000 ? 1 : 0.6,
    strongGravityMode: true,
    gravity: 0.05,
    scalingRatio: 4,
    slowDown: 2 + Math.log10(Math.max(10, n)),
    edgeWeightInfluence: 1,
  };
  const start = performance.now();
  const send = (done: boolean) => {
    const x = new Float32Array(n);
    const y = new Float32Array(n);
    g.forEachNode((k, a) => {
      const i = Number(k);
      x[i] = a.x as number;
      y[i] = a.y as number;
    });
    post({ kind: "tick", run: m.run, x, y, done }, [x.buffer, y.buffer]);
  };
  if (m.seed) send(false);
  // Rounds for ~60 ms, then a tick, then a breath: a newer run (or a stop) is seen between them.
  const step = () => {
    if (current !== m.run) return;
    const at = performance.now();
    do forceAtlas2.assign(g, { iterations: 1, settings });
    while (performance.now() - at < 60);
    const done = performance.now() - start > m.ms;
    send(done);
    if (!done) setTimeout(step, 0);
  };
  step();
}

self.onmessage = (e: MessageEvent<LayoutIn | { kind: "stop" }>) => {
  if (e.data.kind === "stop") current = -1;
  else layout(e.data);
};
