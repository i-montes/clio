import Graph from "graphology";

import type { Category, Graph as GraphData, MemoryEdge, MemoryNode } from "../../api/schemas";

/** What each node of the map carries: the memory, and how it is drawn. */
export type NodeAttrs = {
  x: number;
  y: number;
  size: number;
  label: string;
  color: string;
  /** The ring's colour: the person's memories have one of their own (`ring-program.ts`). */
  ring: string;
  /** How much of the radius the ring takes (0 none, 1 a hollow ring). */
  ringWidth: number;
  type: "ring";
  memory: MemoryNode;
  group: number;
  degree: number;
};

export type EdgeAttrs = {
  size: number;
  color: string;
  kind: string;
  near: boolean;
  weight: number;
};

export type MemoryGraph = Graph<NodeAttrs, EdgeAttrs>;

/** The categories' colours: distinct in both themes, and none too pale on white. */
export const CATEGORY_COLORS: Record<Category, string> = {
  decision: "#3b82f6",
  architecture: "#8b5cf6",
  bugfix: "#ef4444",
  pattern: "#10b981",
  config: "#eab308",
  discovery: "#06b6d4",
  preference: "#f97316",
  learning: "#d946ef",
  profile: "#ec4899",
};
export const NO_CATEGORY = "#a8a29e";

/** The colours of the twelve biggest suggested groups; the rest are small and grey. */
export const GROUP_COLORS = [
  "#2563eb",
  "#16a34a",
  "#dc2626",
  "#9333ea",
  "#ea580c",
  "#0891b2",
  "#ca8a04",
  "#db2777",
  "#4f46e5",
  "#65a30d",
  "#0d9488",
  "#c026d3",
];
export const groupColor = (g: number) => GROUP_COLORS[g] ?? NO_CATEGORY;

export const RELATION_COLORS: Record<string, string> = {
  related: "#78716c",
  compatible: "#10b981",
  scoped: "#3b82f6",
  conflicts_with: "#ef4444",
  near: "#a8a29e",
};

/** `a` mixed with `b` by `t` (0 is `a`), both `#rrggbb`. */
export function mix(a: string, b: string, t: number): string {
  const p = (c: string, i: number) => parseInt(c.slice(1 + i * 2, 3 + i * 2), 16);
  const out = [0, 1, 2].map((i) => Math.round(p(a, i) * (1 - t) + p(b, i) * t));
  return `#${out.map((v) => v.toString(16).padStart(2, "0")).join("")}`;
}

/** `#rrggbb` with an alpha. */
export const alpha = (c: string, a: number) =>
  `${c}${Math.round(a * 255)
    .toString(16)
    .padStart(2, "0")}`;

export const nodeKey = (id: number) => String(id);

/** A memory's name on the map: its title, else the start of its text. */
export const titleOf = (m: { title: string | null; text: string }) =>
  m.title ?? (m.text.length > 60 ? `${m.text.slice(0, 59)}…` : m.text);

export type Positions = Record<string, [number, number]>;

const LAYOUT_KEY = "clio-memory-layout";

/** Where each memory was the last time: the map does not shuffle itself on every visit. */
export function loadPositions(): Positions {
  try {
    const raw = localStorage.getItem(LAYOUT_KEY);
    const v = raw ? (JSON.parse(raw) as unknown) : null;
    return v && typeof v === "object" ? (v as Positions) : {};
  } catch {
    return {};
  }
}

/** Where each memory is on the map now. */
export function positionsOf(g: MemoryGraph): Positions {
  const out: Positions = {};
  g.forEachNode((k, a) => {
    out[k] = [Math.round(a.x * 10) / 10, Math.round(a.y * 10) / 10];
  });
  return out;
}

export function savePositions(g: MemoryGraph) {
  try {
    localStorage.setItem(LAYOUT_KEY, JSON.stringify(positionsOf(g)));
  } catch {
    // A full storage only means the map is laid out again next time.
  }
}

/** A corrected memory has a new id: it keeps the old one's place. */
export function movePosition(from: number, to: number) {
  const p = loadPositions();
  const at = p[nodeKey(from)];
  if (!at) return;
  p[nodeKey(to)] = at;
  try {
    localStorage.setItem(LAYOUT_KEY, JSON.stringify(p));
  } catch {
    // As above.
  }
}

/** How big a memory is drawn: pinned, recalled often and well connected ones stand out. */
function sizeOf(m: MemoryNode, degree: number) {
  return Math.min(
    16,
    3 + Math.sqrt(degree) * 1.1 + Math.log2(1 + m.uses) * 1.3 + (m.pinned ? 3 : 0) + (m.block ? 2 : 0),
  );
}

/**
 * The map's graph: one node per memory, one edge per relation (and per «near» pair when asked),
 * placed where it was last time. `placed` says how many had a place; the rest start next to a
 * neighbour that has one, else on a circle.
 */
export function buildGraph(data: GraphData, near: boolean, saved: Positions) {
  const g: MemoryGraph = new Graph<NodeAttrs, EdgeAttrs>({ type: "undirected", multi: false });
  for (const m of data.nodes) {
    const key = nodeKey(m.id);
    const at = saved[key];
    g.addNode(key, {
      x: at?.[0] ?? NaN,
      y: at?.[1] ?? NaN,
      size: 3,
      label: titleOf(m),
      color: NO_CATEGORY,
      ring: NO_CATEGORY,
      ringWidth: 0,
      type: "ring",
      memory: m,
      group: -1,
      degree: 0,
    });
  }
  const add = (e: MemoryEdge, isNear: boolean) => {
    const s = nodeKey(e.source);
    const t = nodeKey(e.target);
    if (s === t || !g.hasNode(s) || !g.hasNode(t) || g.hasEdge(s, t)) return;
    g.addEdge(s, t, {
      size: isNear ? 0.5 + e.weight : e.type === "conflicts_with" ? 1.4 : 0.9,
      color: RELATION_COLORS[e.type] ?? RELATION_COLORS.related!,
      kind: e.type,
      near: isNear,
      weight: isNear ? Math.max(0.05, e.weight) : 1,
    });
  };
  for (const e of data.edges) add(e, false);
  if (near) for (const e of data.near) add(e, true);
  let placed = 0;
  const n = g.order;
  const radius = Math.max(10, Math.sqrt(n) * 6);
  let i = 0;
  // Thousands of memories are drawn smaller, so the map stays a map and not a blot.
  const scale = Math.min(1, 3 / Math.log10(n + 10));
  g.forEachNode((k, a) => {
    a.degree = g.degree(k);
    a.size = sizeOf(a.memory, a.degree) * scale;
    if (Number.isFinite(a.x)) {
      placed++;
      return;
    }
    const anchor = g.neighbors(k).map((o) => g.getNodeAttributes(o)).find((o) => Number.isFinite(o.x));
    const angle = i++ * 2.399963; // the golden angle: a sunflower, not a pile
    if (anchor) {
      a.x = anchor.x + Math.cos(angle) * 3;
      a.y = anchor.y + Math.sin(angle) * 3;
    } else {
      const r = radius * Math.sqrt(i / Math.max(1, n));
      a.x = Math.cos(angle) * r;
      a.y = Math.sin(angle) * r;
    }
  });
  return { graph: g, placed };
}

/** The graph's shape as arrays, for the worker. */
export function toArrays(g: MemoryGraph) {
  const keys = g.nodes();
  const index = new Map(keys.map((k, i) => [k, i]));
  const x = new Float32Array(keys.length);
  const y = new Float32Array(keys.length);
  keys.forEach((k, i) => {
    const a = g.getNodeAttributes(k);
    x[i] = a.x;
    y[i] = a.y;
  });
  const src = new Uint32Array(g.size);
  const dst = new Uint32Array(g.size);
  const w = new Float32Array(g.size);
  let j = 0;
  g.forEachEdge((_, a, s, t) => {
    src[j] = index.get(s) ?? 0;
    dst[j] = index.get(t) ?? 0;
    w[j] = a.weight;
    j++;
  });
  return { keys, x, y, src, dst, w };
}

/** Frequent words of a group's titles: what it seems to be about. */
const STOP = new Set(
  "de la el en y a los las del que con por para un una es se lo al su sus como no o más the of and to in for on is with qué por dónde aprendido".split(
    " ",
  ),
);
export function groupName(titles: string[]): string {
  const count = new Map<string, number>();
  for (const t of titles) {
    const seen = new Set<string>();
    for (const w of t.toLowerCase().split(/[^\p{L}\p{N}_-]+/u)) {
      if (w.length < 3 || STOP.has(w) || /^\d+$/.test(w) || seen.has(w)) continue;
      seen.add(w);
      count.set(w, (count.get(w) ?? 0) + 1);
    }
  }
  return [...count.entries()]
    .sort((a, b) => b[1] - a[1])
    .slice(0, 2)
    .map(([w]) => w)
    .join(" · ");
}
