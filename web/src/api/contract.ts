import { z } from "zod";

// The chat's API (`/api/channels/…`), as `clio web` serves it (plan «Canales 6», «El contrato tal
// como quedó en 6a»). Only this file and `channels.ts` know its shape; `mock.ts` answers the same
// for `npm run dev:mock` and the tests.

export const ChannelSchema = z.object({
  key: z.string(),
  name: z.string(),
  /** Empty for the main chat: the page says «Tu chat principal». */
  purpose: z.string(),
  /** One of the server's icons (`chat` for the main chat); none: `#`. */
  icon: z.string().nullish(),
  /** One of the server's colours; none: the ink. */
  color: z.string().nullish(),
  /** How Clio works in it, in the person's words. */
  instructions: z.string().nullish(),
  /** Clio wrote the instructions, and the person has not saved them yet. */
  drafted: z.boolean().nullish(),
  /** The group it is listed under. */
  group: z.string().nullish(),
  main: z.boolean(),
  archived: z.boolean(),
  /** Something new since the page last read its newest messages. */
  unread: z.boolean(),
  last_ms: z.number().nullable(),
  running: z.boolean(),
  queued: z.number().int().nonnegative(),
});

export const ChannelsSchema = z.object({ channels: z.array(ChannelSchema) });

export const MsgSchema = z.object({
  id: z.string(),
  /** `note`: a line of Clio's own code (a turn that did not finish, what ran out of time). */
  role: z.enum(["person", "clio", "separator", "card", "note"]),
  /** Clio's is Markdown: drawn by `lib/markdown`, never as HTML. One a turn, the last she wrote. */
  text: z.string().nullish(),
  ts: z.number().nullish(),
  /** The person's: the emoji Clio reacted to it with. */
  reaction: z.string().nullish(),
  /** Clio's: the person's apps that answered her in that turn, where what she says came from. */
  apps: z.array(z.string()).nullish(),
  /** Clio's: the documents she wrote or changed in that turn. */
  docs: z.array(z.object({ id: z.string(), title: z.string() })).nullish(),
  /** Clio's: the images she showed in it (`/api/image/<id>`), each with its caption. */
  images: z.array(z.object({ id: z.string(), title: z.string() })).nullish(),
  /** Clio's: the tasks she handed over in it. */
  tasks: z.array(z.object({ id: z.string(), title: z.string() })).nullish(),
  /** An approval card: its item, whole and with its digest, comes from `/api/pending`. */
  card: z.object({ pending_id: z.string() }).nullish(),
  /** A card too: the connection the person signs in to with its button. */
  sign_in: z.string().nullish(),
});

export const MessagesSchema = z.object({
  items: z.array(MsgSchema),
  /** The opaque cursor of the page before this one; `null` at the conversation's start. */
  before: z.string().nullable(),
});

export const SentSchema = z.object({
  turn: z.number().int(),
  seq: z.number().int(),
  running: z.boolean(),
});

/** A piece of a file taken: with the last one, the name it was kept with. */
export const PieceSchema = z.object({ name: z.string().nullable() });

/** An image sent before, to draw it: its bytes in base64. */
export const ImageSchema = z.object({ mime: z.string().regex(/^image\/(png|jpeg|gif|webp)$/), data: z.string() });

export const EventSchema = z.object({
  seq: z.number().int(),
  at_ms: z.number().nullish(),
  /** `text_delta` and `tool` are the terminal's to draw: the page shows a turn's answer whole. */
  kind: z.enum(["turn_start", "text_delta", "tool", "reaction", "card", "note", "turn_end", "error"]),
  text: z.string().nullish(),
  turn: z.number().int().nullish(),
  client_ids: z.array(z.string()).nullish(),
  name: z.string().nullish(),
  state: z.enum(["start", "end"]).nullish(),
  /** A tool's that begins: the app of the person's it looks in, if it is one the page names. */
  app: z.string().nullish(),
  /** A tool that ended with an error. */
  error: z.boolean().nullish(),
  pending_id: z.string().nullish(),
  /** A card's, in the place of `pending_id`: a connection that waits for the person's sign-in. */
  sign_in: z.string().nullish(),
  /** `left`: done, and something waits for the person's yes. */
  outcome: z.enum(["done", "left", "stopped", "yielded", "not_run", "waiting"]).nullish(),
});

export const EventsSchema = z.object({
  events: z.array(EventSchema),
  /** Old events were cut: the messages are read again. */
  gap: z.boolean(),
  /** There are others behind these. */
  more: z.boolean().nullish(),
  /** A turn runs (here or in the terminal), or messages wait for one. */
  running: z.boolean(),
  queued: z.number().int().nonnegative(),
  /** The person's messages no turn has taken: in no event yet, nor in the messages. */
  waiting: z.array(z.object({ client_id: z.string(), text: z.string(), at_ms: z.number() })).nullish(),
});

export const StoppedSchema = z.object({ stopped: z.boolean(), dropped: z.number().int().nonnegative() });

export type Channel = z.infer<typeof ChannelSchema>;
export type Msg = z.infer<typeof MsgSchema>;
export type ChatEvent = z.infer<typeof EventSchema>;
export type Events = z.infer<typeof EventsSchema>;

/** The main chat's key: always there, first in the list. */
export const MAIN = "principal";
