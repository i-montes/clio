import { create } from "zustand";
import { createJSONStorage, persist } from "zustand/middleware";

import type { Actor, Category } from "../../api/schemas";

export type ColorBy = "category" | "group";

export type Filters = {
  categories: Category[];
  actors: Actor[];
  /** The project in focus: memories of other projects are dimmed, never hidden. */
  project: string | null;
  pinnedOnly: boolean;
  /** Days back from now; `null` is any time. */
  days: number | null;
};

export const noFilters: Filters = {
  categories: [],
  actors: [],
  project: null,
  pinnedOnly: false,
  days: null,
};

/** A short note at the bottom of the map, with an action (undo) when there is one. */
export type Toast = { id: number; text: string; tone?: "error"; action?: { label: string; run: () => void } };

type MapState = {
  selected: string | null;
  hovered: string | null;
  /** Focus mode: only the selected memory and its neighbours up to `hops`. */
  focus: { node: string; hops: 1 | 2 } | null;
  /** The memory a new relation starts from, while the person picks the other end. */
  relateFrom: string | null;
  /** Both ends chosen: the dialog asks how they stand. */
  relating: { from: string; to: string } | null;
  /** A memory to fly the camera to (`t` makes asking twice move twice). */
  center: { key: string; t: number } | null;
  colorBy: ColorBy;
  near: boolean;
  filters: Filters;
  /** A suggested group picked in the legend: its memories stand out. */
  group: number | null;
  toasts: Toast[];
  select: (id: string | null) => void;
  hover: (id: string | null) => void;
  setFocus: (f: MapState["focus"]) => void;
  setRelateFrom: (id: string | null) => void;
  setRelating: (r: MapState["relating"]) => void;
  /** Selects a memory and flies to it. */
  centerOn: (key: string) => void;
  setColorBy: (c: ColorBy) => void;
  setNear: (n: boolean) => void;
  setFilters: (f: Partial<Filters>) => void;
  setGroup: (g: number | null) => void;
  toast: (t: Omit<Toast, "id">) => void;
  dismiss: (id: number) => void;
  /** Esc: lets go of whatever is held, one thing at a time. */
  escape: () => void;
};

let toastId = 0;

/** The map's state. The view choices (colour, near, filters) are remembered in this browser. */
export const useMap = create<MapState>()(
  persist(
    (set, get) => ({
      selected: null,
      hovered: null,
      focus: null,
      relateFrom: null,
      relating: null,
      center: null,
      colorBy: "category",
      near: false,
      filters: noFilters,
      group: null,
      toasts: [],
      select: (selected) => set({ selected, relateFrom: null }),
      hover: (hovered) => set({ hovered }),
      setFocus: (focus) => set({ focus }),
      setRelateFrom: (relateFrom) => set({ relateFrom }),
      setRelating: (relating) => set({ relating, relateFrom: null }),
      centerOn: (key) => {
        const from = get().relateFrom;
        if (from && from !== key) set({ relating: { from, to: key }, relateFrom: null });
        else set({ selected: key, relateFrom: null, center: { key, t: Date.now() } });
      },
      setColorBy: (colorBy) => set({ colorBy }),
      setNear: (near) => set({ near }),
      setFilters: (f) => set({ filters: { ...get().filters, ...f } }),
      setGroup: (group) => set({ group }),
      toast: (t) => {
        const id = ++toastId;
        set({ toasts: [...get().toasts.slice(-2), { ...t, id }] });
        setTimeout(() => get().dismiss(id), t.action ? 8000 : 4000);
      },
      dismiss: (id) => set({ toasts: get().toasts.filter((t) => t.id !== id) }),
      escape: () => {
        const s = get();
        if (s.relating) set({ relating: null });
        else if (s.relateFrom) set({ relateFrom: null });
        else if (s.focus) set({ focus: null });
        else if (s.group !== null) set({ group: null });
        else set({ selected: null });
      },
    }),
    {
      name: "clio-memory-map",
      storage: createJSONStorage(() => localStorage),
      partialize: (s) => ({ colorBy: s.colorBy, near: s.near, filters: s.filters }),
    },
  ),
);
