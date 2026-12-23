import { z } from "zod";

import { say } from "../i18n";
import { api, ApiError, useLive } from "./client";
import {
  ChannelsSchema,
  EventsSchema,
  ImageSchema,
  MessagesSchema,
  PieceSchema,
  SentSchema,
  StoppedSchema,
} from "./contract";
import { SaidSchema } from "./schemas";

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

/** What the person changes of a channel: `null` takes the icon, the colour or the group off. */
export type ChannelEdit = {
  name?: string;
  purpose?: string;
  instructions?: string;
  icon?: string | null;
  color?: string | null;
  group?: string | null;
};
export const editChannel = (key: string, body: ChannelEdit) =>
  api(at(key, "edit"), SaidSchema, { method: "POST", body });
/** Archived (or back), marked as not read, or deleted (its sessions go to the trash). */
export const actOn = (key: string, verb: "archive" | "unarchive" | "unread" | "delete") =>
  api(at(key, verb), SaidSchema, { method: "POST", body: verb === "delete" ? { confirm: true } : {} });
export const orderChannels = (keys: string[]) =>
  api(at("principal", "order"), SaidSchema, { method: "POST", body: { keys } });

/** The person sent the message idea `id` of Clio's began as (S-85). Not told: it stays in the list. */
export const ideaSent = (id: number) =>
  void api(`/api/tasks/ideas/${id}/started`, SaidSchema, { method: "POST" }).catch(() => undefined);

/** The person's message; `client_id` keeps a retry from sending it twice. 429: 8 already wait. */
export const send = (key: string, text: string, client_id: string, files: string[] = []) =>
  api(at(key, "send"), SentSchema, { method: "POST", body: { text, client_id, files }, quick: true });

/** Bytes a piece of a file holds: in base64, under the 1 MiB the server takes in a request. */
const PIECE = 600 * 1024;

const base64 = (b: Blob) =>
  new Promise<string>((ok, no) => {
    const r = new FileReader();
    r.onload = () => ok(String(r.result).replace(/^[^,]*,?/, ""));
    r.onerror = () => no(new Error(say().web.files.unreadable));
    r.readAsDataURL(b);
  });

/** Sends `file` in pieces and gives the name it was kept with, for `send`; `on` hears how much of
 * it went (0 to 1). A piece whose answer was lost on the way goes once more. */
export async function upload(key: string, file: Blob, name: string, on: (part: number) => void, signal: AbortSignal) {
  const id = `${Date.now().toString(36)}-${Math.random().toString(36).slice(2)}`;
  for (let offset = 0; ; ) {
    const piece = file.slice(offset, offset + PIECE);
    const body = { upload: id, name, size: file.size, offset, data: piece.size ? await base64(piece) : "" };
    signal.throwIfAborted();
    const go = () => api(at(key, "files"), PieceSchema, { method: "POST", body });
    const r = await go().catch((e: unknown) => {
      if (e instanceof ApiError && e.status === 0 && offset + piece.size < file.size) return go();
      throw e;
    });
    signal.throwIfAborted();
    offset += piece.size;
    on(file.size ? offset / file.size : 1);
    if (r.name !== null) return r.name;
  }
}

export const imageOf = (key: string, name: string) => api(`${at(key, "file")}?name=${encodeURIComponent(name)}`, ImageSchema);

export const events = (key: string, after: number) => api(`${at(key, "events")}?after=${after}`, EventsSchema);

/** Drops what waits and cuts the turn working in the channel. */
export const stop = (key: string) => api(at(key, "stop"), StoppedSchema, { method: "POST" });

/** Leaves the channel's conversation as it is: the next message begins a new one, with nothing of it.
 * 409: Clio is working there. */
export const startNew = (key: string) => api(at(key, "new"), SaidSchema, { method: "POST" });

/** A new channel, by the person's own path, with its icon and colour; 422 says why it does not do. */
export const createChannel = (c: { name: string; purpose: string; icon: string; color: string }) =>
  api(CHANNELS, z.object({ said: z.string(), key: z.string() }), { method: "POST", body: c });
