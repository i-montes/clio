import "@react-sigma/core/lib/style.css";

import { SigmaContainer, useRegisterEvents, useSigma } from "@react-sigma/core";
import { useEffect, useMemo, useRef, useState } from "react";
import type Sigma from "sigma";
import type { Settings } from "sigma/settings";
import type { EdgeDisplayData, NodeDisplayData } from "sigma/types";

import type { Graph as GraphData } from "../../api/schemas";
import {
  alpha,
  buildGraph,
  CATEGORY_COLORS,
  groupColor,
  groupName,
  loadPositions,
  type EdgeAttrs,
  type MemoryGraph,
  mix,
  NO_CATEGORY,
  type NodeAttrs,
  positionsOf,
  savePositions,
  toArrays,
} from "./graph";
import type { LayoutIn, WorkerOut } from "./layout.worker";
import { NodeRingProgram } from "./ring-program";
import { type Filters, useMap } from "./store";

export type Group = { id: number; size: number; name: string; color: string };

/** The page's colours as the map needs them (sigma takes `#rrggbb` only). */
export type Palette = { bg: string; fg: string; card: string; muted: string; ring: string };
export const LIGHT: Palette = { bg: "#fafaf9", fg: "#292524", card: "#ffffff", muted: "#78716c", ring: "#1c1917" };
export const DARK: Palette = { bg: "#141211", fg: "#e7e5e4", card: "#262321", muted: "#a8a29e", ring: "#fafaf9" };

const DAY = 86_400;

/** Which memories the filters (and the focus) let through; `null` is all of them. */
function visibleSet(g: MemoryGraph, f: Filters, focus: { node: string; hops: 1 | 2 } | null) {
  const now = Date.now() / 1000;
  const any = f.categories.length || f.actors.length || f.pinnedOnly || f.days !== null || f.sectors.length;
  let out: Set<string> | null = null;
  if (any) {
    out = new Set();
    g.forEachNode((k, a) => {
      const m = a.memory;
      if (f.categories.length && !(m.category && f.categories.includes(m.category))) return;
      if (f.actors.length && !f.actors.includes(m.actor)) return;
      if (f.pinnedOnly && !m.pinned) return;
      if (f.days !== null && m.at < now - f.days * DAY) return;
      if (f.sectors.length && !m.sectors.some((id) => f.sectors.includes(id))) return;
      out!.add(k);
    });
  }
  if (focus && g.hasNode(focus.node)) {
    const near = new Set([focus.node]);
    let edge = [focus.node];
    for (let h = 0; h < focus.hops; h++) {
      const next: string[] = [];
      for (const k of edge)
        g.forEachNeighbor(k, (o) => {
          if (!near.has(o)) {
            near.add(o);
            next.push(o);
          }
        });
      edge = next;
    }
    out = out ? new Set([...near].filter((k) => out!.has(k) || k === focus.node)) : near;
  }
  return out;
}

/** Plain text for comparing: lower case, without accents. */
export const fold = (s: string) =>
  s
    .normalize("NFD")
    .replace(/\p{M}/gu, "")
    .toLowerCase();

type LabelSettings = { labelSize: number; labelFont: string; labelWeight: string; labelColor: { color?: string } };

/**
 * Sigma's labels, but never on top of each other: each frame keeps the boxes already drawn and
 * a label that would cross one is left out (zoomed in, sigma's grid lets many through).
 */
function labelDrawer(placed: [number, number, number, number][]) {
  return (ctx: CanvasRenderingContext2D, data: { x: number; y: number; size: number; label?: string | null }, s: LabelSettings) => {
    if (!data.label) return;
    const size = s.labelSize;
    ctx.font = `${s.labelWeight} ${size}px ${s.labelFont}`;
    const w = ctx.measureText(data.label).width;
    const x = data.x + data.size + 3;
    const y = data.y - size * 0.75;
    const h = size * 1.5;
    for (const [a, b, c, d] of placed) if (x < a + c && a < x + w && y < b + d && b < y + h) return;
    placed.push([x, y, w, h]);
    ctx.fillStyle = s.labelColor.color ?? "#000";
    ctx.fillText(data.label, x, data.y + size / 3);
  };
}

/** A label box beside the node, in the page's colours, and a ring round the node. */
function hoverDrawer(p: Palette) {
  type Hovered = { x: number; y: number; size: number; label?: string | null };
  return (ctx: CanvasRenderingContext2D, data: Hovered, s: { labelSize: number; labelFont: string }) => {
    const size = s.labelSize;
    ctx.font = `600 ${size}px ${s.labelFont}`;
    const label = data.label ?? "";
    const w = ctx.measureText(label).width;
    const x = data.x + data.size + 6;
    ctx.beginPath();
    ctx.arc(data.x, data.y, data.size + 2.5, 0, Math.PI * 2);
    ctx.lineWidth = 2;
    ctx.strokeStyle = p.fg;
    ctx.stroke();
    if (!label) return;
    ctx.shadowColor = "rgba(0,0,0,0.18)";
    ctx.shadowBlur = 10;
    ctx.fillStyle = p.card;
    ctx.beginPath();
    ctx.roundRect(x - 6, data.y - size / 2 - 6, w + 12, size + 12, 7);
    ctx.fill();
    ctx.shadowBlur = 0;
    ctx.fillStyle = p.fg;
    ctx.fillText(label, x, data.y + size / 3);
  };
}

/** The convex hull of `pts` (monotone chain), for the suggested groups' soft outlines. */
function hull(pts: [number, number][]) {
  if (pts.length < 3) return pts;
  pts.sort((a, b) => a[0] - b[0] || a[1] - b[1]);
  const cross = (o: number[], a: number[], b: number[]) =>
    (a[0]! - o[0]!) * (b[1]! - o[1]!) - (a[1]! - o[1]!) * (b[0]! - o[0]!);
  const lower: [number, number][] = [];
  for (const p of pts) {
    while (lower.length >= 2 && cross(lower[lower.length - 2]!, lower[lower.length - 1]!, p) <= 0) lower.pop();
    lower.push(p);
  }
  const upper: [number, number][] = [];
  for (let i = pts.length - 1; i >= 0; i--) {
    const p = pts[i]!;
    while (upper.length >= 2 && cross(upper[upper.length - 2]!, upper[upper.length - 1]!, p) <= 0) upper.pop();
    upper.push(p);
  }
  return lower.slice(0, -1).concat(upper.slice(0, -1));
}

type Props = {
  data: GraphData;
  near: boolean;
  palette: Palette;
  relayout: number;
  onGroups: (g: Group[]) => void;
  onLaying: (on: boolean) => void;
  onShown: (n: number) => void;
  query: string;
  children?: React.ReactNode;
};

/** The map: sigma on WebGL, laid out in a worker, drawn from the store's choices. */
export function MemoryMap(props: Props) {
  const colors = useMemo(() => new Map(props.data.sectors.map((s) => [s.id, s.color])), [props.data.sectors]);
  // One graph for the page's life: new data is loaded into it, so the camera stays put.
  const [graph] = useState<MemoryGraph>(() => buildGraph({ ...props.data, nodes: [], edges: [] }, false, {}).graph);
  const settings = useMemo<Partial<Settings<NodeAttrs, EdgeAttrs>>>(
    () => ({
      defaultNodeType: "ring",
      nodeProgramClasses: { ring: NodeRingProgram<NodeAttrs, EdgeAttrs> },
      // Few labels, never on top of each other: one per cell at most, a cell about as wide as a
      // title; the memory under the cursor and the held one's neighbours always show theirs.
      labelRenderedSizeThreshold: 7,
      labelDensity: 0.35,
      labelGridCellSize: 200,
      labelSize: 12,
      labelFont: "ui-sans-serif, system-ui, -apple-system, 'Segoe UI', Roboto, sans-serif",
      labelWeight: "500",
      zIndex: true,
      minCameraRatio: 0.01,
      maxCameraRatio: 3,
      stagePadding: 40,
      enableEdgeEvents: false,
      itemSizesReference: "positions",
      zoomToSizeRatioFunction: (r: number) => Math.sqrt(r),
    }),
    [],
  );
  return (
    <SigmaContainer<NodeAttrs, EdgeAttrs> graph={graph} settings={settings} className="memory-map">
      <Loader {...props} />
      <Draw palette={props.palette} query={props.query} onShown={props.onShown} colors={colors} />
      <Events />
      <Hulls palette={props.palette} colors={colors} />
      <Camera />
      {props.children}
    </SigmaContainer>
  );
}

/** Loads new data into the graph, lays out what has no place, and finds the groups. */
function Loader({ data, near, relayout, onGroups, onLaying }: Props) {
  const sigma = useSigma<NodeAttrs, EdgeAttrs>();
  const worker = useRef<Worker | null>(null);
  const run = useRef(0);
  const lastRelayout = useRef(relayout);
  const laying = useRef(false);
  // A seeded layout that was replaced before its first tick (new data, a remount) seeds again.
  const unseeded = useRef(false);

  useEffect(() => {
    const w = new Worker(new URL("./layout.worker.ts", import.meta.url), { type: "module" });
    worker.current = w;
    return () => w.terminate();
  }, []);

  useEffect(() => {
    const g = sigma.getGraph();
    const w = worker.current;
    if (!w) return;
    const fresh = relayout !== lastRelayout.current;
    lastRelayout.current = relayout;
    // Where the memories are now wins over where they were saved (a layout cut short is only
    // saved once it ends); the saved places keep a corrected memory where the old one was.
    const here = fresh ? {} : { ...loadPositions(), ...positionsOf(g) };
    const { graph: built, placed } = buildGraph(data, near, here);
    g.clear();
    g.import(built.export());
    const { keys, x, y, src, dst, w: weights } = toArrays(g);
    const index = new Map(keys.map((k, i) => [k, i]));
    // Laid out again only when it was never finished or most memories are new: otherwise the map
    // stays as the person knows it.
    const seed = placed === 0 || unseeded.current;
    const lay = keys.length > 1 && (seed || laying.current || placed < keys.length * 0.9);
    const mine = ++run.current;
    w.onmessage = (e: MessageEvent<WorkerOut>) => {
      const m = e.data;
      if (m.run !== mine) return;
      if (m.kind === "tick") {
        unseeded.current = false;
        g.updateEachNodeAttributes(
          (k, a) => {
            const i = index.get(k);
            if (i === undefined) return a;
            a.x = m.x[i]!;
            a.y = m.y[i]!;
            return a;
          },
          { attributes: ["x", "y"] },
        );
        if (m.done) {
          laying.current = false;
          savePositions(g);
          onLaying(false);
        }
      } else {
        const sizes = new Map<number, string[]>();
        g.updateEachNodeAttributes(
          (k, a) => {
            const gid = m.group[index.get(k) ?? -1] ?? -1;
            a.group = gid;
            const list = sizes.get(gid) ?? [];
            list.push(a.label);
            sizes.set(gid, list);
            return a;
          },
          { attributes: ["group"] },
        );
        onGroups(
          [...sizes.entries()]
            .filter(([gid, l]) => gid >= 0 && l.length > 1)
            .sort((a, b) => a[0] - b[0])
            .map(([gid, l]) => ({ id: gid, size: l.length, name: groupName(l), color: groupColor(gid) })),
        );
      }
    };
    laying.current = lay;
    unseeded.current = lay && seed;
    onLaying(lay);
    // A first layout in under 3 s; the person's «lay out again» may take a little longer.
    const job: LayoutIn = { kind: "layout", run: mine, x, y, src, dst, w: weights, seed, ms: lay ? (fresh ? 4000 : 2200) : 0 };
    w.postMessage(job, [x.buffer, y.buffer, src.buffer, dst.buffer, weights.buffer]);
  }, [data, near, relayout, sigma, onGroups, onLaying]);
  return null;
}

/** The reducers: colour, size and what stands out, from the store's state. */
function Draw({
  palette,
  query,
  onShown,
  colors,
}: {
  palette: Palette;
  query: string;
  onShown: (n: number) => void;
  colors: Map<number, string>;
}) {
  const sigma = useSigma<NodeAttrs, EdgeAttrs>();
  const g = sigma.getGraph();
  const { hovered, selected, focus, filters, colorBy, group, sector, picked, relateFrom } = useMap();
  // Bumped when the data is loaded again or the groups arrive: what is visible may change.
  const [version, setVersion] = useState(0);
  useEffect(() => {
    const bump = () => setVersion((v) => v + 1);
    // Positions move many times a second while the layout runs: only the groups count here.
    const groups = (e: { hints?: { attributes?: string[] } }) => {
      if (e.hints?.attributes?.includes("group")) bump();
    };
    g.on("cleared", bump);
    g.on("eachNodeAttributesUpdated", groups);
    return () => {
      g.off("cleared", bump);
      g.off("eachNodeAttributesUpdated", groups);
    };
  }, [g]);
  const visible = useMemo(() => {
    void version;
    return visibleSet(g, filters, focus);
  }, [g, filters, focus, version]);
  const matches = useMemo(() => {
    void version;
    const q = fold(query.trim());
    if (q.length < 2) return null;
    const out = new Set<string>();
    g.forEachNode((k, a) => {
      if (fold(`${a.label} ${a.memory.text}`).includes(q)) out.add(k);
    });
    return out;
  }, [g, query, version]);
  useEffect(() => onShown(visible ? visible.size : g.order), [visible, g, onShown]);
  useEffect(() => {
    const placed: [number, number, number, number][] = [];
    const reset = () => void (placed.length = 0);
    sigma.on("beforeRender", reset);
    sigma.setSetting("defaultDrawNodeLabel", labelDrawer(placed));
    return () => void sigma.off("beforeRender", reset);
  }, [sigma]);
  // What the search finds is framed once the typing pauses (a memory held keeps the camera).
  useEffect(() => {
    if (!matches?.size || useMap.getState().selected) return;
    const keys = [...matches].filter((k) => !visible || visible.has(k));
    if (!keys.length) return;
    const id = setTimeout(() => fitTo(sigma, keys), 350);
    return () => clearTimeout(id);
  }, [matches, visible, sigma]);

  useEffect(() => {
    const centre = hovered ?? relateFrom ?? selected;
    const lit = new Set<string>();
    if (centre && g.hasNode(centre)) {
      lit.add(centre);
      g.forEachNeighbor(centre, (o) => lit.add(o));
    }
    let members: Set<string> | null = null;
    if (group !== null || sector !== null) {
      members = new Set();
      g.forEachNode((k, a) => {
        if (group !== null ? a.group === group : a.memory.sectors.includes(sector!)) members!.add(k);
      });
    }
    const pickedSet = new Set(picked);
    const spot = centre ? lit : (members ?? matches);
    const fewNeighbours = lit.size <= 12;
    const dimOther = (a: NodeAttrs) =>
      filters.project !== null && a.memory.place === "project" && a.memory.project !== filters.project;
    // A memory in several sectors takes the colour of the first; its other envelopes show the rest.
    const base = (a: NodeAttrs) =>
      colorBy === "group"
        ? groupColor(a.group)
        : colorBy === "sector"
          ? (colors.get(a.memory.sectors[0] ?? -1) ?? NO_CATEGORY)
          : a.memory.category
          ? CATEGORY_COLORS[a.memory.category]
          : NO_CATEGORY;

    sigma.setSetting("labelColor", { color: palette.fg });
    sigma.setSetting("defaultDrawNodeHover", hoverDrawer(palette));
    sigma.setSetting("nodeReducer", (k, a) => {
      const out: Partial<NodeDisplayData> & { ring?: string; ringWidth?: number } = { ...a };
      if (visible && !visible.has(k)) return { ...out, hidden: true };
      const c = base(a);
      let fade = 0;
      if (dimOther(a)) fade = 0.72;
      if (spot && !spot.has(k)) fade = Math.max(fade, 0.86);
      const actor = a.memory.actor;
      let fill = c;
      let ring = c;
      let ringWidth = 0;
      if (actor === "persona") {
        ring = palette.ring;
        ringWidth = 0.3;
      } else if (actor === "externo") {
        fill = palette.bg;
        ringWidth = 0.42;
      }
      if (fade) {
        fill = mix(fill, palette.bg, fade);
        ring = mix(ring, palette.bg, fade);
        out.label = "";
        out.zIndex = 0;
      } else {
        out.zIndex = 1;
      }
      out.color = fill;
      out.ring = ring;
      out.ringWidth = ringWidth;
      if (k === selected || k === relateFrom || pickedSet.has(k)) {
        out.highlighted = true;
        out.forceLabel = true;
        out.zIndex = 3;
      } else if (centre && lit.has(k) && fewNeighbours) {
        out.forceLabel = true;
        out.zIndex = 2;
      } else if ((members && members.size <= 30 && members.has(k)) || (!centre && matches && matches.size <= 8 && matches.has(k))) {
        out.forceLabel = true;
      }
      return out as NodeDisplayData;
    });
    const quiet = g.size > 8000 ? 0.12 : g.size > 2000 ? 0.18 : 0.3;
    sigma.setSetting("edgeReducer", (e, a) => {
      const out: Partial<EdgeDisplayData> = { ...a };
      // Faded by mixing into the background, not by alpha: sigma's WebGL blends as if colours
      // were premultiplied, and a thin translucent line glows over a dark page.
      const fade = (c: string, k: number) => mix(c, palette.bg, 1 - k);
      const [s, t] = g.extremities(e);
      if (visible && (!visible.has(s) || !visible.has(t))) return { ...out, hidden: true } as EdgeDisplayData;
      const touches = centre !== null && (s === centre || t === centre);
      if (touches) {
        out.color = fade(a.color, 0.95);
        out.size = a.size * 1.6;
        out.zIndex = 2;
      } else if (spot) {
        const both = spot.has(s) && spot.has(t);
        out.color = fade(a.color, both && !centre ? 0.5 : 0.04);
        out.zIndex = 0;
      } else {
        // At a glance only a conflict keeps its colour; the rest are quiet threads, fainter the
        // more there are. A memory's own relations show their colours when it is held.
        out.color =
          a.kind === "conflicts_with" && !a.near ? fade(a.color, Math.min(0.5, quiet * 2.5)) : fade(palette.muted, a.near ? 0.5 * quiet : quiet);
        out.zIndex = 1;
      }
      return out as EdgeDisplayData;
    });
  }, [sigma, g, palette, hovered, selected, relateFrom, colorBy, group, sector, picked, colors, filters, visible, matches]);
  return null;
}

/** Clicks, double clicks, hover and drag: a plain drag moves a memory, Shift + drag relates two. */
function Events() {
  const sigma = useSigma<NodeAttrs, EdgeAttrs>();
  const register = useRegisterEvents<NodeAttrs, EdgeAttrs>();
  const [line, setLine] = useState<{ from: string; x: number; y: number } | null>(null);
  const drag = useRef<{ node: string; relate: boolean; moved: boolean } | null>(null);

  useEffect(() => {
    const g = sigma.getGraph();
    const store = useMap.getState;
    const stop = () => {
      const d = drag.current;
      drag.current = null;
      setLine(null);
      if (d?.moved && !d.relate) savePositions(g);
      sigma.setCustomBBox(null);
      sigma.getCamera().enable();
    };
    register({
      enterNode: (e) => {
        store().hover(e.node);
        sigma.getContainer().style.cursor = "pointer";
      },
      leaveNode: () => {
        store().hover(null);
        sigma.getContainer().style.cursor = "";
      },
      clickNode: (e) => {
        // Shift + click picks memories for a sector (Shift + drag relates two).
        if (e.event.original.shiftKey) return store().togglePick(e.node);
        const from = store().relateFrom;
        if (from && from !== e.node) store().setRelating({ from, to: e.node });
        else store().select(e.node);
      },
      doubleClickNode: (e) => {
        e.preventSigmaDefault();
        store().select(e.node);
        store().setFocus({ node: e.node, hops: 1 });
      },
      clickStage: () => {
        if (!drag.current) store().select(null);
      },
      downNode: (e) => {
        const relate = e.event.original.shiftKey;
        drag.current = { node: e.node, relate, moved: false };
        if (!sigma.getCustomBBox()) sigma.setCustomBBox(sigma.getBBox());
        sigma.getCamera().disable();
      },
      moveBody: ({ event }) => {
        const d = drag.current;
        if (!d) return;
        d.moved = true;
        if (d.relate) {
          setLine({ from: d.node, x: event.x, y: event.y });
        } else {
          const p = sigma.viewportToGraph(event);
          g.mergeNodeAttributes(d.node, { x: p.x, y: p.y });
        }
        event.preventSigmaDefault();
        event.original.preventDefault();
        event.original.stopPropagation();
      },
      upNode: (e) => {
        const d = drag.current;
        if (d?.relate && d.moved && e.node !== d.node) store().setRelating({ from: d.node, to: e.node });
        stop();
      },
      upStage: stop,
    });
  }, [register, sigma]);

  if (!line) return null;
  const from = sigma.getNodeDisplayData(line.from);
  if (!from) return null;
  const p = sigma.framedGraphToViewport(from);
  return (
    <svg className="pointer-events-none absolute inset-0 z-10 size-full" aria-hidden>
      <line x1={p.x} y1={p.y} x2={line.x} y2={line.y} className="stroke-brand" strokeWidth={2.5} strokeDasharray="6 5" />
      <circle cx={line.x} cy={line.y} r={5} className="fill-brand" />
    </svg>
  );
}

/** Soft outlines behind the suggested groups or the sectors (all of them when colouring by
 * them, else the one picked in the legend). */
function Hulls({ palette, colors }: { palette: Palette; colors: Map<number, string> }) {
  const sigma = useSigma<NodeAttrs, EdgeAttrs>();
  const { colorBy, group, sector, filters, focus } = useMap();
  useEffect(() => {
    const create = sigma.createCanvasContext as (
      this: Sigma<NodeAttrs, EdgeAttrs>,
      id: string,
      o: object,
    ) => Sigma<NodeAttrs, EdgeAttrs>;
    create.call(sigma, "hulls", { beforeLayer: "edges" });
    // A new layer is sized only by a forced resize.
    sigma.resize(true);
    const ctx = sigma.getCanvases().hulls?.getContext("2d");
    const g = sigma.getGraph();
    const draw = () => {
      if (!ctx) return;
      const { width, height } = sigma.getDimensions();
      ctx.clearRect(0, 0, width, height);
      const { colorBy, group, sector } = useMap.getState();
      const groups = group !== null || (sector === null && colorBy === "group");
      const sectors = sector !== null || (group === null && colorBy === "sector");
      if (!groups && !sectors) return;
      const picked = groups ? group : sector;
      const pts = new Map<number, [number, number][]>();
      const add = (id: number, x: number, y: number) => {
        const list = pts.get(id) ?? [];
        list.push([x, y]);
        pts.set(id, list);
      };
      g.forEachNode((k, a) => {
        const d = sigma.getNodeDisplayData(k);
        if (!d || d.hidden) return;
        const v = sigma.framedGraphToViewport(d);
        if (groups) {
          if (a.group >= 0 && a.group < 12 && (group === null || a.group === group)) add(a.group, v.x, v.y);
        } else for (const s of a.memory.sectors) if (sector === null || s === sector) add(s, v.x, v.y);
      });
      ctx.lineJoin = "round";
      ctx.lineCap = "round";
      for (const [gid, list] of pts) {
        // A sector of one or two memories still gets its envelope: a dot or a capsule.
        if (list.length < (groups ? 3 : 1)) continue;
        if (list.length === 1) list.push([list[0]![0] + 0.01, list[0]![1]]);
        // The group's body, without the few that hang far out on a thread of their own.
        const cx = list.reduce((t, p) => t + p[0], 0) / list.length;
        const cy = list.reduce((t, p) => t + p[1], 0) / list.length;
        const far = list.map((p) => Math.hypot(p[0] - cx, p[1] - cy)).sort((a, b) => a - b);
        const cut = far[Math.floor(far.length * 0.9)] ?? Infinity;
        const h = hull(list.length > 10 ? list.filter((p) => Math.hypot(p[0] - cx, p[1] - cy) <= cut) : list);
        const color = groups ? groupColor(gid) : (colors.get(gid) ?? NO_CATEGORY);
        ctx.beginPath();
        h.forEach(([x, y], i) => (i ? ctx.lineTo(x, y) : ctx.moveTo(x, y)));
        ctx.closePath();
        const strong = picked === gid;
        ctx.fillStyle = alpha(color, strong ? 0.14 : 0.06);
        ctx.strokeStyle = alpha(color, strong ? 0.22 : 0.08);
        ctx.lineWidth = 28;
        ctx.stroke();
        ctx.fill();
      }
    };
    sigma.on("afterRender", draw);
    sigma.refresh();
    return () => {
      sigma.off("afterRender", draw);
      // Gone already when sigma itself was killed first (the page left the map).
      if (sigma.getCanvases().hulls) sigma.killLayer("hulls");
    };
  }, [sigma, palette, colors]);
  useEffect(() => {
    sigma.refresh({ skipIndexation: true });
  }, [sigma, colorBy, group, sector, filters, focus]);
  return null;
}

/**
 * A memory's place in the camera's frame, from the graph itself: the display data can be
 * between a reducer change and the next render, in the graph's own units.
 */
function framed(sigma: Sigma<NodeAttrs, EdgeAttrs>, key: string) {
  const a = sigma.getGraph().getNodeAttributes(key);
  return sigma.viewportToFramedGraph(sigma.graphToViewport({ x: a.x, y: a.y }));
}

/** Frames a set of memories. */
function fitTo(sigma: Sigma<NodeAttrs, EdgeAttrs>, keys: Iterable<string>) {
  let pts = [...keys].map((k) => framed(sigma, k));
  // Its body: past ten, the farthest tenth from the middle (strays on other islands) is left out.
  if (pts.length > 10) {
    const cx = pts.reduce((t, p) => t + p.x, 0) / pts.length;
    const cy = pts.reduce((t, p) => t + p.y, 0) / pts.length;
    const far = (p: { x: number; y: number }) => Math.hypot(p.x - cx, p.y - cy);
    pts = pts.sort((a, b) => far(a) - far(b)).slice(0, Math.ceil(pts.length * 0.9));
  }
  let [x0, y0, x1, y1] = [Infinity, Infinity, -Infinity, -Infinity];
  for (const d of pts) {
    x0 = Math.min(x0, d.x);
    y0 = Math.min(y0, d.y);
    x1 = Math.max(x1, d.x);
    y1 = Math.max(y1, d.y);
  }
  if (!Number.isFinite(x0)) return;
  const ratio = Math.min(1.2, Math.max(0.05, Math.max(x1 - x0, y1 - y0) * 1.4));
  void sigma.getCamera().animate({ x: (x0 + x1) / 2, y: (y0 + y1) / 2, ratio }, { duration: 600, easing: "cubicInOut" });
}

/** Flies to a memory, leaving room for the panel it opens. */
function flyTo(sigma: Sigma<NodeAttrs, EdgeAttrs>, key: string) {
  const d = framed(sigma, key);
  const cam = sigma.getCamera();
  // Closer in a big memory; a small one is only panned (its memories are big already).
  const n = sigma.getGraph().order;
  const ratio = Math.min(cam.ratio, n > 1000 ? 0.35 : n > 200 ? 0.6 : 1);
  // The memory opens a panel: it lands in the middle of what the panel leaves (the right card
  // takes ~400 px; on a phone the sheet takes the lower 62 %).
  const { width, height } = sigma.getDimensions();
  const wide = window.matchMedia("(min-width: 768px)").matches;
  const shift = wide ? { x: 200, y: 0 } : { x: 0, y: height * 0.31 };
  const at = { ...d, ratio, angle: 0 };
  const a = sigma.viewportToFramedGraph({ x: width / 2, y: height / 2 }, { cameraState: at });
  const b = sigma.viewportToFramedGraph({ x: width / 2 + shift.x, y: height / 2 + shift.y }, { cameraState: at });
  void cam.animate({ x: d.x + b.x - a.x, y: d.y + b.y - a.y, ratio }, { duration: 550, easing: "cubicInOut" });
}

/** Flies the camera: to a memory asked for, and around a group picked in the legend. */
function Camera() {
  const sigma = useSigma<NodeAttrs, EdgeAttrs>();
  const center = useMap((s) => s.center);
  const group = useMap((s) => s.group);
  const sector = useMap((s) => s.sector);
  const focus = useMap((s) => s.focus);
  useEffect(() => {
    const g = sigma.getGraph();
    if (!center) return;
    const fly = () => {
      if (g.hasNode(center.key)) flyTo(sigma, center.key);
    };
    if (g.hasNode(center.key)) return fly();
    // A memory the map does not have yet (a correction's new number): once the map is loaded again.
    const later = () => queueMicrotask(fly);
    g.once("cleared", later);
    return () => void g.off("cleared", later);
  }, [center, sigma]);
  useEffect(() => {
    const g = sigma.getGraph();
    const keys = () => {
      if (group !== null) return g.filterNodes((_, a) => a.group === group);
      if (sector !== null) return g.filterNodes((_, a) => a.memory.sectors.includes(sector));
      if (focus && g.hasNode(focus.node)) return [focus.node, ...g.neighbors(focus.node)];
      return [];
    };
    let id = 0;
    const fit = () => {
      const k = keys();
      if (k.length) id = requestAnimationFrame(() => fitTo(sigma, k));
    };
    const later = () => queueMicrotask(fit);
    if (keys().length) fit();
    // A sector just made has its memories once the map is read again.
    else if (sector !== null) g.once("cleared", later);
    return () => {
      cancelAnimationFrame(id);
      g.off("cleared", later);
    };
  }, [group, sector, focus, sigma]);
  return null;
}

export type { Sigma };
