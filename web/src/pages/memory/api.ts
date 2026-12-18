import useSWR, { mutate } from "swr";

import { api, closed } from "../../api/client";
import {
  BlocksSchema,
  GraphSchema,
  MemoryDetailSchema,
  MemoryWriteSchema,
  OkSchema,
} from "../../api/schemas";

const once = { revalidateOnFocus: false, shouldRetryOnError: (e: unknown) => !closed(e) };

export const graphKey = (near: boolean) => `/api/memory/graph${near ? "?near=1" : ""}`;

/** The map: read when asked and after each change, not on a timer (it can be big). */
export function useGraph(near: boolean) {
  return useSWR(graphKey(near), (p: string) => api(p, GraphSchema), {
    ...once,
    keepPreviousData: true,
  });
}

export function useMemory(id: string | null) {
  return useSWR(id ? `/api/memory/${id}` : null, (p: string) => api(p, MemoryDetailSchema), once);
}

export function useBlocks() {
  return useSWR("/api/memory/blocks", (p: string) => api(p, BlocksSchema), once);
}

/** Only the map, read again: for when the open memory itself is about to be replaced. */
export const refreshGraph = () =>
  mutate((k) => typeof k === "string" && k.startsWith("/api/memory/graph"), undefined, {
    revalidate: true,
  });

/** After a change: the map and every open memory are read again. */
export const refresh = () =>
  mutate((k) => typeof k === "string" && k.startsWith("/api/memory"), undefined, {
    revalidate: true,
  });

const write = (path: string, method: string, body: unknown) =>
  api(path, MemoryWriteSchema, { method, body });

export const memoryApi = {
  edit: (id: number, body: { text: string; title?: string; category?: string }) =>
    write(`/api/memory/${id}`, "PATCH", body),
  pin: (id: number, pinned: boolean) => write(`/api/memory/${id}/pin`, "POST", { pinned }),
  forget: (id: number) => write(`/api/memory/${id}/forget`, "POST", {}),
  revert: (op: number) => write("/api/memory/revert", "POST", { op }),
  relate: (source: number, target: number, type: string) =>
    write("/api/memory/relations", "POST", { source, target, type }),
  unrelate: (source: number, target: number) =>
    api("/api/memory/relations", OkSchema, { method: "DELETE", body: { source, target } }),
  block: (body: { op: "add" | "replace" | "remove"; block: string; id?: number; text?: string }) =>
    api("/api/memory/blocks", BlocksSchema, { method: "PATCH", body }),
  /** The person's sectors: made with their memories, renamed and recoloured, changed, deleted. */
  sector: {
    create: (body: { name: string; color: string; memories: number[] }) => write("/api/memory/sectors", "POST", body),
    update: (id: number, body: { name: string; color: string }) => write(`/api/memory/sectors/${id}`, "PATCH", body),
    change: (id: number, body: { add?: number[]; remove?: number[] }) =>
      write(`/api/memory/sectors/${id}/memories`, "POST", body),
    remove: (id: number) => write(`/api/memory/sectors/${id}`, "DELETE", {}),
  },
};
