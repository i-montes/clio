import { z } from "zod";

// The chat's API (`/api/channels/…`), as the plan «Canales 6» writes its contract. The server side
// (6a) is written against the same words; until it is in, `npm run dev:mock` answers it
// (`mock.ts`). Only this file and `channels.ts` know its shape.

export const ChannelSchema = z.object({
  key: z.string(),
  name: z.string(),
  purpose: z.string(),
  icon: z.string().nullish(),
  archived: z.boolean(),
  unread: z.number().int().nonnegative(),
  last_ms: z.number().nullish(),
  /** Open in the terminal: a message from here waits for its turn there to end. */
  open_elsewhere: z.boolean(),
});

export const ChannelsSchema = z.object({ channels: z.array(ChannelSchema) });

/** An approval card: its pending item, read whole from `/api/pending`. */
const CardSchema = z.object({ pending_id: z.string() });

export const MsgSchema = z.object({
  id: z.string(),
  role: z.enum(["person", "clio", "note", "card", "separator"]),
  /** Clio's is Markdown: drawn by `lib/markdown`, never as HTML. */
  text: z.string().nullish(),
  ts: z.number(),
  card: CardSchema.nullish(),
  artifact: z.object({ id: z.string(), title: z.string(), kind: z.string(), version: z.number().int() }).nullish(),
});

export const MessagesSchema = z.object({
  items: z.array(MsgSchema),
  /** The cursor of the page before this one; none at the conversation's start. */
  before: z.string().nullish(),
});

export const SentSchema = z.object({ turn: z.string(), seq: z.number().int() });

export const EventSchema = z.object({
  seq: z.number().int(),
  kind: z.enum(["text_delta", "tool", "note", "card", "turn_end", "error"]),
  text: z.string().nullish(),
  card: CardSchema.nullish(),
});

export const EventsSchema = z.object({ events: z.array(EventSchema), running: z.boolean() });

export type Channel = z.infer<typeof ChannelSchema>;
export type Msg = z.infer<typeof MsgSchema>;
export type ChatEvent = z.infer<typeof EventSchema>;

/** The main conversation's key: the one channel that is always there. */
export const MAIN = "principal";
