import useSWR from "swr";
import type { z } from "zod";

import { useSession } from "../store/ui";
import { ConfigSchema, StateSchema } from "./schemas";

/**
 * A failed call. `status` is the HTTP one, `0` when `clio web` is not running, and `-1` when its
 * answer did not fit the page's schema.
 */
export class ApiError extends Error {
  readonly status: number;
  /** The answer's JSON, when it had one (a refused setting names its field and range). */
  readonly data: unknown;
  constructor(status: number, message: string, data: unknown = null) {
    super(message);
    this.status = status;
    this.data = data;
  }
}

/** Whether the error means the page cannot talk to Clio: no server, or no session. */
export const closed = (e: unknown) => e instanceof ApiError && (e.status === 0 || e.status === 401);

/**
 * One call to the API: the session's cookie goes by itself, its key as `X-Clio-Web`, and what
 * is not a GET goes as JSON. The answer is checked against `schema`.
 */
export async function api<S extends z.ZodType>(
  path: string,
  schema: S,
  init: { method?: string; body?: unknown } = {},
): Promise<z.infer<S>> {
  const method = init.method ?? "GET";
  const headers: Record<string, string> = {};
  const csrf = useSession.getState().csrf;
  if (csrf) headers["X-Clio-Web"] = csrf;
  if (method !== "GET") headers["Content-Type"] = "application/json";
  let res: Response;
  try {
    res = await fetch(path, {
      method,
      headers,
      credentials: "same-origin",
      cache: "no-store",
      body: method === "GET" ? undefined : JSON.stringify(init.body ?? {}),
    });
  } catch {
    throw new ApiError(0, "clio web is not running");
  }
  const text = await res.text();
  let data: unknown;
  try {
    data = text ? JSON.parse(text) : null;
  } catch {
    data = null;
  }
  if (!res.ok) {
    if (res.status === 401) useSession.getState().setCsrf(null);
    const why =
      data && typeof data === "object" && "error" in data ? String(data.error) : res.statusText;
    throw new ApiError(res.status, why, data);
  }
  const parsed = schema.safeParse(data);
  if (!parsed.success) {
    throw new ApiError(-1, `${path}: ${parsed.error.issues.map((i) => i.message).join("; ")}`);
  }
  return parsed.data;
}

/** Clio's state, again every 5 s while the page is visible (SWR stops while it is hidden). */
export function useClioState() {
  return useSWR("/api/state", (p: string) => api(p, StateSchema), {
    refreshInterval: 5000,
    shouldRetryOnError: (e) => !closed(e),
  });
}

/** `config.json` with its schema. Not refreshed on a timer: a form being edited must not move. */
export function useConfig() {
  return useSWR("/api/config", (p: string) => api(p, ConfigSchema), {
    revalidateOnFocus: false,
    shouldRetryOnError: (e) => !closed(e),
  });
}

/** A read-only part of the Estado, again every 5 s while the page is visible. */
export function useLive<S extends z.ZodType>(path: string, schema: S) {
  return useSWR(path, (p: string) => api(p, schema), {
    refreshInterval: 5000,
    shouldRetryOnError: (e) => !closed(e),
  });
}
