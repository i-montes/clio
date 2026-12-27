import { api } from "../api/client";
import { LoginStateSchema, McpLoginSchema } from "../api/schemas";

/** The page is open on another device than Clio's, where a sign-in cannot come back to her. */
export const AWAY = !["127.0.0.1", "localhost", "[::1]"].includes(location.hostname);

export const loginOf = (name: string) => `/api/parts/mcp/${encodeURIComponent(name)}/login`;

/**
 * Where Clio's redirect page (clio.imontes.dev) sends the browser on after a sign-in of `name`
 * (`SignInBack`): to the chat it began in, or to the connections. Always this same page.
 */
const backTo = (name: string, channel?: string) =>
  `${location.origin}/parts/back/${[name, ...(channel ? [channel] : [])].map(encodeURIComponent).join("/")}`;

/** Starts the sign-in of `name`; the id of the box to answer first, when it takes a key. */
export async function begin(name: string, channel?: string) {
  const body = { pasted: AWAY, back: backTo(name, channel) };
  return (await api(loginOf(name), McpLoginSchema, { method: "POST", body })).id;
}

/** The sign-in at `url` comes back here by itself, so it opens in this same tab: no other to come
 * back from, nothing to copy. Another's (a redirect of `http:`) stops at a page that does not load. */
export const returns = (url: string) => !url.includes("redirect_uri=http%3A");

const STEP_MS = 400;
const TRIES = 50;

/** The address of the sign-in of `name` that just began, once Clio has it, when it comes back by
 * itself; `null`: it does not, or it ended before. */
export async function addressOf(name: string) {
  for (let i = 0; i < TRIES; i++) {
    const s = await api(loginOf(name), LoginStateSchema);
    if (s.url) return returns(s.url) ? s.url : null;
    if (!s.running) return null;
    await new Promise((ok) => setTimeout(ok, STEP_MS));
  }
  return null;
}
