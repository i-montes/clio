import useSWR from "swr";
import { z } from "zod";

import { api, offline, useLive } from "./client";
import { SaidSchema } from "./schemas";

// The person's documents (`/api/artifacts…`, S-99): what Clio wrote, their versions and comments.

const WhoSchema = z.enum(["clio", "person"]);

export const DocsSchema = z.object({
  docs: z.array(
    z.object({
      id: z.string(),
      title: z.string(),
      at_ms: z.number(),
      version: z.number().int(),
      by: WhoSchema,
      /** The open ones. */
      comments: z.number().int().nonnegative(),
      /** Its author works on it, or a message waits for it. */
      working: z.boolean(),
      /** It has no text yet. */
      writing: z.boolean(),
      /** The key of its author's channel, which no list of channels has. */
      talk: z.string().nullish(),
    }),
  ),
});

export const DocSchema = z.object({
  id: z.string(),
  title: z.string(),
  channel: z.string(),
  /** The key of its author's conversation, while it is alive. */
  talk: z.string().nullable(),
  /** Goes up with every save of the text: a save says which one it was made from. */
  rev: z.number().int(),
  versions: z.array(z.object({ n: z.number().int(), by: WhoSchema, at_ms: z.number() })),
  comments: z.array(
    z.object({
      id: z.number().int(),
      /** The words it is on; empty: the whole document. */
      quote: z.string(),
      /** Which of the times the text says them. */
      nth: z.number().int(),
      text: z.string(),
      at_ms: z.number(),
      replies: z.array(z.object({ by: WhoSchema, text: z.string(), at_ms: z.number() })),
      done: z.boolean(),
    }),
  ),
  /** Changes not made: where the text says `old`, `new`. */
  suggestions: z.array(
    z.object({
      id: z.number().int(),
      by: WhoSchema,
      old: z.string(),
      new: z.string(),
      at_ms: z.number(),
      /** The text no longer says `old` once: it can only be dropped. */
      gone: z.boolean(),
    }),
  ),
  body: z.string(),
  working: z.boolean(),
  /** It has no text yet, nor versions. */
  writing: z.boolean(),
});

export type Doc = z.infer<typeof DocSchema>;
export type Suggestion = Doc["suggestions"][number];
export type Comment = Doc["comments"][number];

export const DOCS = "/api/artifacts";
export const docPath = (id: string) => `${DOCS}/${encodeURIComponent(id)}`;

export const useDocs = () => useLive(DOCS, DocsSchema);

export const readDoc = (id: string) => api(docPath(id), DocSchema);
/** The document, again every 4 s: what Clio changes shows by itself. */
export function useDoc(id: string) {
  const { data, error, mutate } = useSWR(docPath(id), () => readDoc(id), { refreshInterval: 4000 });
  return { data, error: data && offline(error) ? undefined : error, mutate };
}
export const readVersion = (id: string, n: number) => api(`${docPath(id)}/v/${n}`, z.object({ body: z.string() }));

const post = (id: string, verb: string, body: object = {}) =>
  api(`${docPath(id)}/${verb}`, DocSchema, { method: "POST", body });

/** 409: the text is no longer the one of `rev`. */
export const saveDoc = (id: string, body: string, rev: number) => post(id, "save", { body, rev });
/** The person's suggestions, all of them, in place of the ones they had; 409 as in `saveDoc`. */
export const suggestDoc = (id: string, items: { old: string; new: string }[], rev: number) => post(id, "suggest", { items, rev });
/** One, or every one; accepted, it is a version. 409: the text has changed since. */
export const settleSuggestion = (id: string, n: number | "all", how: "accept" | "drop") => post(id, `suggestions/${n}/${how}`);
/** Its author is asked for it again. */
export const writeAgain = (id: string) => post(id, "again");
export const restoreDoc = (id: string, n: number, rev: number) => post(id, "restore", { n, rev });
export const renameDoc = (id: string, title: string) => post(id, "rename", { title });
export const deleteDoc = (id: string) => api(`${docPath(id)}/delete`, SaidSchema, { method: "POST", body: { confirm: true } });

/** Each goes to Clio as a message; 429: she has too many waiting, and nothing is kept. */
export const comment = (id: string, c: { quote: string; nth: number; text: string }) => post(id, "comments", c);
export const replyTo = (id: string, n: number, text: string) => post(id, `comments/${n}/reply`, { text });
export const sendAgain = (id: string, n: number) => post(id, `comments/${n}/send`);
/** These two are the person's own: Clio is told nothing. */
export const settle = (id: string, n: number, done: boolean) => post(id, `comments/${n}/done`, { done });
export const uncomment = (id: string, n: number) => post(id, `comments/${n}/delete`);
