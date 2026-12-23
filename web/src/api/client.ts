import useSWR, { SWRConfig, type SWRConfiguration, type SWRResponse } from "swr";
import type { z } from "zod";

import { say } from "../i18n";
import { ask } from "../lib/ask";
import { outdated } from "../lib/renew";
import { useSession } from "../store/ui";
import { ConfigSchema, StateSchema } from "./schemas";

/**
 * A failed call. `status` is the HTTP one, `0` when no answer of `clio web` came, and `-1` when
 * its answer did not fit the page's schema.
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

/** Whether the error means Clio did not answer: a cut, or `clio web` starting again. */
export const offline = (e: unknown) => e instanceof ApiError && e.status === 0;

/** Each read's next try after a cut. */
const again = new Map<string, number>();

/**
 * What every read of the page does when it fails: after a cut it asks again every 4 s until Clio
 * answers; without a session it does not ask. With the page hidden SWR leaves that to its return,
 * and forgets a return within 5 s of the last one: hence no throttle.
 */
export const reads: SWRConfiguration = {
  focusThrottleInterval: 0,
  shouldRetryOnError: (e) => !(e instanceof ApiError && e.status === 401),
  onErrorRetry: (e, key, config, revalidate, opts) => {
    if (!offline(e)) return SWRConfig.defaultValue.onErrorRetry?.(e, key, config, revalidate, opts);
    clearTimeout(again.get(key));
    again.set(key, window.setTimeout(() => void revalidate(opts), 4000));
  },
};

const silent = () => new ApiError(0, say().error.silent);

function parse(text: string): unknown {
  try {
    return text ? JSON.parse(text) : null;
  } catch {
    return null;
  }
}

/** The one ask for a session in flight, shared by the calls that found none. */
let asking: Promise<boolean> | null = null;

/**
 * A session with no code: on the tailnet the server gives one to the machine's owner (Tailscale
 * says who asks); on 127.0.0.1 it gives none, and an empty ask never counts as a use of the code.
 */
function askSession(): Promise<boolean> {
  const headers = { "Content-Type": "application/json" };
  asking ??= ask("/api/login", { method: "POST", headers, body: "{}" }, true)
    .then((got) => {
      if (!got) throw silent();
      if (!got.res.ok) return false;
      const csrf: unknown = (parse(got.text) as { csrf?: unknown } | null)?.csrf;
      if (typeof csrf !== "string" || !/^[0-9a-f]{64}$/.test(csrf)) return false;
      useSession.getState().setCsrf(csrf);
      return true;
    })
    .finally(() => {
      asking = null;
    });
  return asking;
}

/**
 * One call to the API: the session's cookie goes by itself, its key as `X-Clio-Web`, and what
 * is not a GET goes as JSON. The answer is checked against `schema`. Without a session it asks
 * for one once (`askSession`) and, given one, calls again. `quick`: a write with nothing to wait
 * for, cut as soon as a read (`ask`).
 */
export async function api<S extends z.ZodType>(
  path: string,
  schema: S,
  init: { method?: string; body?: unknown; quick?: boolean } = {},
  retried = false,
): Promise<z.infer<S>> {
  const method = init.method ?? "GET";
  const headers: Record<string, string> = {};
  const csrf = useSession.getState().csrf;
  if (csrf) headers["X-Clio-Web"] = csrf;
  if (method !== "GET") headers["Content-Type"] = "application/json";
  const body = method === "GET" ? undefined : JSON.stringify(init.body ?? {});
  const got = await ask(path, { method, headers, body }, method === "GET" || !!init.quick);
  if (!got) throw silent();
  const { res } = got;
  const data = parse(got.text);
  if (!res.ok) {
    if (res.status === 401) {
      useSession.getState().setCsrf(null);
      if (!retried && (await askSession())) return api(path, schema, init, true);
    }
    const why =
      data && typeof data === "object" && "error" in data ? String(data.error) : res.statusText;
    throw new ApiError(res.status, why, data);
  }
  const parsed = schema.safeParse(data);
  if (!parsed.success) {
    console.error(path, parsed.error.issues);
    outdated();
    throw new ApiError(-1, say().broken.body);
  }
  return parsed.data;
}

/** Clio's state, again every 5 s while the page is visible (SWR stops while it is hidden). */
export function useClioState() {
  return useSWR("/api/state", (p: string) => api(p, StateSchema), { refreshInterval: 5000 });
}

/** What was read stays through a cut (the page says «Reconectando…»): its error is not told. */
function kept<T>({ data, error, mutate }: SWRResponse<T, unknown>) {
  return { data, error: data !== undefined && offline(error) ? undefined : error, mutate };
}

/** `config.json` with its schema. Not refreshed on a timer: a form being edited must not move. */
export function useConfig() {
  return kept(useSWR("/api/config", (p: string) => api(p, ConfigSchema), { revalidateOnFocus: false }));
}

/** A read-only part of the Estado, again every 5 s while the page is visible. */
export function useLive<S extends z.ZodType>(path: string, schema: S) {
  return kept(useSWR(path, (p: string) => api(p, schema), { refreshInterval: 5000 }));
}
