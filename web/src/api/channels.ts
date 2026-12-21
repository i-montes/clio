import { z } from "zod";

import { api, useLive } from "./client";
import { ChannelsSchema, EventsSchema, MessagesSchema, SentSchema } from "./contract";

// The chat's calls (plan «Canales 6», contract of 6a). The page knows the API only through here.

export const CHANNELS = "/api/channels";

const at = (key: string, verb: string) => `${CHANNELS}/${encodeURIComponent(key)}/${verb}`;

/** Every channel, `principal` first, again every 5 s. */
export const useChannels = () => useLive(CHANNELS, ChannelsSchema);

/** The last page of a channel's messages; with `before`, the page before that cursor. */
export const messagesPath = (key: string, before?: string) =>
  `${at(key, "messages")}?limit=40${before ? `&before=${encodeURIComponent(before)}` : ""}`;

export const readMessages = (path: string) => api(path, MessagesSchema);

/** The person's message; `client_id` keeps a retry from sending it twice. */
export const send = (key: string, text: string, client_id: string) =>
  api(at(key, "send"), SentSchema, { method: "POST", body: { text, client_id } });

export const events = (key: string, after: number) => api(`${at(key, "events")}?after=${after}`, EventsSchema);

export const stop = (key: string) => api(at(key, "stop"), z.unknown(), { method: "POST" });

/** A new channel, by the person's own path; the server may say its key. */
export const createChannel = (name: string, purpose: string) =>
  api(CHANNELS, z.object({ key: z.string().nullish() }), { method: "POST", body: { name, purpose } });
