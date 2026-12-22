import { z } from "zod";

import { api, useLive } from "./client";
import { ChannelsSchema, EventsSchema, MessagesSchema, SentSchema, StoppedSchema } from "./contract";

// The chat's calls (plan «Canales 6», contract of 6a). The page knows the API only through here.

export const CHANNELS = "/api/channels";

const at = (key: string, verb: string) => `${CHANNELS}/${encodeURIComponent(key)}/${verb}`;

/** Every channel, `principal` first, again every 5 s. */
export const useChannels = () => useLive(CHANNELS, ChannelsSchema);

const messagesPath = (key: string, before?: string | null) =>
  at(key, "messages") + (before ? `?before=${encodeURIComponent(before)}` : "");

/**
 * The newest page of a channel's messages (it marks the channel read); with `before`, the one
 * before that cursor. A page can come empty with a cursor (a turn Clio began on her own, without
 * the person's words): then the one before it is read.
 */
export async function readMessages(key: string, before?: string | null) {
  let r = await api(messagesPath(key, before), MessagesSchema);
  // shortcut: at most 10 empty pages in a row, then the page offers «Ver anteriores» instead.
  for (let n = 0; !r.items.length && r.before && n < 10; n++) {
    r = await api(messagesPath(key, r.before), MessagesSchema);
  }
  return r;
}

/** The person's message; `client_id` keeps a retry from sending it twice. 429: 8 already wait. */
export const send = (key: string, text: string, client_id: string) =>
  api(at(key, "send"), SentSchema, { method: "POST", body: { text, client_id } });

export const events = (key: string, after: number) => api(`${at(key, "events")}?after=${after}`, EventsSchema);

/** Drops what waits and cuts the turn working in the channel. */
export const stop = (key: string) => api(at(key, "stop"), StoppedSchema, { method: "POST" });

/** A new channel, by the person's own path, with its icon and colour; 422 says why it does not do. */
export const createChannel = (c: { name: string; purpose: string; icon: string; color: string }) =>
  api(CHANNELS, z.object({ said: z.string(), key: z.string() }), { method: "POST", body: c });
