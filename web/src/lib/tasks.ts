import type { PendingItem, Task } from "../api/schemas";

/**
 * Whether a task is one more thing that waits for the person, by the server's own rule for the
 * menu's number (`waiting` in `cli/web/api.rs`): ready, not made only for an approval (`aside`),
 * and with none of its items among the ones that wait, since each of those already stands for it.
 */
export const waits = (t: Pick<Task, "aside" | "state" | "pending">, items: string[]) =>
  t.state === "listo_para_ti" && !t.aside && !t.pending.some((id) => items.includes(id));

type Words = { kinds: Record<string, string>; kindOther: string; titles: Record<string, string> };

/** A connection's name as its card says it: `google-drive`, Google Drive. */
const proper = (name: string) => name.replaceAll("-", " ").replace(/\b\w/g, (c) => c.toUpperCase());

const kindOf = (item: Pick<PendingItem, "class">, w: Words) => w.kinds[item.class] ?? w.kindOther;

/**
 * What an item is, in one line of the page's words (`web.ap`): its kind, with the name of what it
 * is about where its first row gives one («…»). The command, the path or the server's own sentence
 * is in the item's body, whole.
 */
export function titleOf(item: Pick<PendingItem, "class" | "tool" | "rows" | "secret">, w: Words): string {
  const head = item.rows?.find((r) => r.kind === "head")?.text ?? "";
  // On, off, removed…: the server says which in the person's language, then its details.
  if (head && item.tool.endsWith("_manage")) return head.replace(/^¿|( \(|\?).*$/gs, "");
  const name = item.secret?.name ?? head.match(/«([^»]+)»/)?.[1];
  const title = w.titles[item.tool] ?? w.titles[item.class];
  if (!title || !name) return kindOf(item, w);
  return title.replace("{name}", () => (item.tool === "mcp_call" || item.class === "mcp" ? proper(name) : name));
}

/**
 * What an item does, in its own words, when its title only says its kind: which one it is, before it
 * is opened. Whole: cut by the row, so a command of several lines never passes for its first one.
 */
export const aboutOf = (item: Pick<PendingItem, "class" | "tool" | "rows" | "secret" | "what">, w: Words) =>
  titleOf(item, w) === kindOf(item, w) ? (item.rows?.find((r) => r.kind === "head")?.text ?? item.what) : null;
