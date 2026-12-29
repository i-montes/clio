import { lexer, type Token, type Tokens } from "marked";
import { createElement as h, isValidElement, type ReactElement, type ReactNode } from "react";

import { imageHref } from "./image.ts";
import { markdown } from "./markdown.ts";

// A document of Clio's (S-99) between its Markdown and the page: its text in blocks, what changed
// between two texts, two texts made from the same one put together, and what the person wrote on the
// page back to Markdown. No DOM here but through `Dom`, so the tests build their own.

/** One block of the text: its Markdown as written (`own`, without what draws nothing after it), and
 * what the page draws. */
export type Block = { raw: string; own: string; node: ReactElement };

type Props = { className?: string; children?: ReactNode };

/** `n` without the chat's classes: a document is dressed by its tags (`.doc`), also what the person
 * adds to it. */
function bare(n: ReactNode): ReactNode {
  if (Array.isArray(n)) return n.map(bare);
  if (!isValidElement<Props>(n)) return n;
  const { children, ...props } = n.props;
  delete props.className;
  const all = Array.isArray(children) ? children : [children];
  return h(n.type, n.key === null ? props : { ...props, key: n.key }, ...all.map(bare));
}

const hidden = (t: Token) => t.type === "space" || t.type === "def";
const depthOf = (t: Token) => (t.type === "heading" ? (t as Tokens.Heading).depth : 9);

/** `text` in blocks: their `raw` one after another is the text (its line ends as `\n`). */
export function blocks(text: string): Block[] {
  const all = lexer(text, { gfm: true, breaks: true });
  const seen = all.filter((t) => !hidden(t));
  // The first level the text uses is the one under the title.
  const top = Math.min(...seen.map(depthOf));
  const drawn = markdown(text).filter((_, n) => !hidden(all[n]!));
  const out = seen.map((t, n): Block => {
    const node = bare(drawn[n]);
    const text = { raw: t.raw, own: t.raw.trim() };
    if (!isValidElement<Props>(node)) return { ...text, node: h("p", { key: n }, node) };
    if (t.type !== "heading") return { ...text, node };
    return { ...text, node: h(`h${Math.min(depthOf(t) - top + 2, 6)}`, { ...node.props, key: n }) };
  });
  // What draws nothing (blank lines, the address of a link) goes with the block before it.
  let at = -1;
  let first = "";
  for (const t of all) {
    if (!hidden(t)) at++;
    else if (at < 0) first += t.raw;
    else out[at]!.raw += t.raw;
  }
  if (out[0]) out[0].raw = first + out[0].raw;
  return out;
}

const raws = (text: string) => blocks(text).map((b) => b.raw.trimEnd());
/** Blocks as one text. */
const stitch = (all: string[]) => all.map((b) => b.trimEnd()).join("\n\n");

export type Change = { kind: "same" | "add" | "del"; raw: string };

/** What changed from `a` to `b`, one by one: what went before what came in its place. */
export function diffOf(a: string[], b: string[]): Change[] {
  // shortcut: a table of a × b, fine for the 128 KB a document takes; Myers' if they grow.
  const w = b.length + 1;
  const t = new Uint32Array((a.length + 1) * w);
  for (let i = a.length - 1; i >= 0; i--)
    for (let j = b.length - 1; j >= 0; j--)
      t[i * w + j] = a[i] === b[j] ? t[(i + 1) * w + j + 1]! + 1 : Math.max(t[(i + 1) * w + j]!, t[i * w + j + 1]!);
  const out: Change[] = [];
  let [i, j] = [0, 0];
  while (i < a.length || j < b.length) {
    if (i < a.length && j < b.length && a[i] === b[j]) {
      out.push({ kind: "same", raw: a[i]! });
      i++;
      j++;
    } else if (i < a.length && (j >= b.length || t[(i + 1) * w + j]! >= t[i * w + j + 1]!)) out.push({ kind: "del", raw: a[i++]! });
    else out.push({ kind: "add", raw: b[j++]! });
  }
  return out;
}

/** The text in pieces: its blocks, and each item of a list apart. */
const pieces = (text: string): string[] =>
  lexer(text, { gfm: true, breaks: true }).flatMap((t) =>
    hidden(t) ? [] : t.type === "list" ? (t as Tokens.List).items.map((i) => i.raw.trimEnd()) : [t.raw.trimEnd()],
  );

/** What changed from the text `a` to `b`, what goes together in one piece. */
export function diff(a: string, b: string): Change[] {
  const out: Change[] = [];
  const item = (s: string) => /^([-*+]|\d+[.)])\s/.test(s);
  let was = "";
  for (const c of diffOf(pieces(a), pieces(b))) {
    const last = out.at(-1);
    if (last?.kind === c.kind) last.raw += (item(was) && item(c.raw) ? "\n" : "\n\n") + c.raw;
    else out.push(c);
    was = c.raw;
  }
  return out;
}

/** A stretch `[from, to)` of the base's blocks and what stands in its place. */
type Hunk = { from: number; to: number; now: string[] };

function hunks(base: string[], x: string[]): Hunk[] {
  const out: Hunk[] = [];
  let at = 0;
  let open: Hunk | null = null;
  for (const c of diffOf(base, x)) {
    if (c.kind === "same") {
      at++;
      open = null;
      continue;
    }
    if (!open) out.push((open = { from: at, to: at, now: [] }));
    if (c.kind === "del") open.to = ++at;
    else open.now.push(c.raw);
  }
  return out;
}

/**
 * `mine` and `theirs`, both made from `base`, as one text: each block as the one who changed it left
 * it. Where both changed the same, `mine` stays and `clash` says so.
 */
export function merge(base: string, mine: string, theirs: string): { text: string; clash: boolean } {
  if (mine === base || mine === theirs) return { text: theirs, clash: false };
  if (theirs === base) return { text: mine, clash: false };
  const b = raws(base);
  const [m, t] = [hunks(b, raws(mine)), hunks(b, raws(theirs))];
  const out: string[] = [];
  let clash = false;
  let at = 0;
  // What is put between two blocks touches neither: only another put in the same place.
  const puts = (k: Hunk) => k.to === k.from;
  while (m.length || t.length) {
    const from = Math.min(m[0]?.from ?? Infinity, t[0]?.from ?? Infinity);
    const put = [m[0], t[0]].some((k) => k?.from === from && puts(k));
    out.push(...b.slice(at, from));
    let to = from;
    const [ours, its]: [Hunk[], Hunk[]] = [[], []];
    // All that touches this stretch, from either.
    for (let grew = true; grew; ) {
      grew = false;
      for (const [all, taken] of [[m, ours], [t, its]] as const) {
        const next = all[0];
        if (!next || !(put ? next.from === from && puts(next) : next.from < to || next.from === from)) continue;
        taken.push(all.shift()!);
        to = Math.max(to, next.to);
        grew = true;
      }
    }
    const as = (taken: Hunk[]) => {
      const x: string[] = [];
      let p = from;
      for (const k of taken) {
        x.push(...b.slice(p, k.from), ...k.now);
        p = k.to;
      }
      return [...x, ...b.slice(p, to)];
    };
    const [x, y] = [as(ours), as(its)];
    if (ours.length && its.length && stitch(x) !== stitch(y)) clash = true;
    out.push(...(ours.length ? x : y));
    at = to;
  }
  return { text: stitch([...out, ...b.slice(at)]) + "\n", clash };
}

// ── Suggestions ────────────────────────────────────────────────────────────────────────────────

/** A change not made: where the text says `old`, `new`. */
export type Swap = { old: string; new: string };

const ITEMS = /^( *([-*+]|\d+[.)]) .*(\n|$))+$/;
/** Of a list, only the lines that change: what is changed in the others does not touch it. */
function lean(body: string, s: Swap): Swap {
  if (!ITEMS.test(s.old) || !ITEMS.test(s.new)) return s;
  const [was, now] = [s.old.split("\n"), s.new.split("\n")];
  const less = (cut: (l: string[]) => string[], at: number) => {
    while (was.length > 1 && now.length > 1 && was.at(at) === now.at(at) && once(body, cut(was).join("\n"))) {
      was.splice(at, 1);
      now.splice(at, 1);
    }
  };
  less((l) => l.slice(1), 0);
  less((l) => l.slice(0, -1), -1);
  return { old: was.join("\n"), new: now.join("\n") };
}

const once = (text: string, s: string) => !!s && text.indexOf(s) >= 0 && text.indexOf(s) === text.lastIndexOf(s);

/**
 * What the person wrote (`text`) over `body`, as changes: `body` says each `old` once, and made one
 * after another they give `text`. A stretch it says twice takes its neighbours.
 */
export function swaps(body: string, text: string): Swap[] {
  const all = blocks(body);
  const b = all.map((x) => x.raw.trimEnd());
  const from: number[] = [];
  all.reduce((at, x) => (from.push(at), at + x.raw.length), 0);
  const end = (n: number) => from[n]! + b[n]!.length;
  const cut = (k: Hunk): Swap => {
    const now = stitch(k.now);
    if (now) return { old: body.slice(from[k.from], end(k.to - 1)), new: now };
    // What goes takes the blank lines after it, or before it at the end.
    if (k.to < b.length) return { old: body.slice(from[k.from], from[k.to]), new: "" };
    return { old: body.slice(k.from ? end(k.from - 1) : 0, end(k.to - 1)), new: "" };
  };
  const mine = raws(text);
  const hs = hunks(b, mine);
  if (!b.length || !hs.length) return [];
  const join = (n: number) => {
    const [x, y] = [hs[n]!, hs[n + 1]!];
    hs.splice(n, 2, { from: x.from, to: y.to, now: [...x.now, ...b.slice(x.to, y.from), ...y.now] });
  };
  for (let n = 0; n < hs.length; ) {
    const k = hs[n]!;
    if (k.to > k.from && once(body, cut(k).old)) {
      n++;
    } else if (k.from > (hs[n - 1]?.to ?? 0)) {
      k.now.unshift(b[--k.from]!);
    } else if (k.to < (hs[n + 1]?.from ?? b.length)) {
      k.now.push(b[k.to++]!);
    } else if (hs[n + 1]) {
      join(n);
    } else if (n) {
      join(--n);
    } else n++;
  }
  const out = hs.map(cut);
  const want = stitch(mine);
  for (const all of [out.map((s) => lean(body, s)), out]) {
    const right = all.reduce<string | null>((t, s) => (t !== null && once(t, s.old) ? t.replace(s.old, () => s.new) : null), body);
    if (right !== null && (right.replace(/\n{3,}/g, "\n\n").trim() === want || stitch(raws(right)) === want)) return all;
  }
  // One that says again what another looks for: all of it is one change.
  while (hs.length > 1) join(0);
  return hs.map(cut);
}

/** `body` with the changes `all` made, and where each is in it: not those whose `old` it does not say
 * once, nor one over another. */
function made<S extends Swap>(body: string, all: S[]): { text: string; at: Map<S, number> } {
  let [text, end] = ["", 0];
  const at = new Map<S, number>();
  const places = all.filter((s) => once(body, s.old)).map((s) => ({ s, i: body.indexOf(s.old) }));
  for (const { s, i } of places.sort((x, y) => x.i - y.i)) {
    if (i < end) continue;
    text += body.slice(end, i);
    at.set(s, text.length);
    text += s.new;
    end = i + s.old.length;
  }
  return { text: text + body.slice(end), at };
}
export const swapped = (body: string, all: Swap[]) => made(body, all).text;

const words = (n: ReactNode): string =>
  Array.isArray(n) ? n.map(words).join("") : isValidElement<{ children?: ReactNode }>(n) ? words(n.props.children) : typeof n === "string" ? n : "";
/** The words of a Markdown text, as they are drawn. */
export const textOf = (md: string) => blocks(md).map((b) => words(b.node)).join("\n");

/**
 * Where the changes `all` are in the words drawn of `body` with those of `done` made: what each put,
 * or, not made, what it would take away.
 */
export function spotsOf<S extends Swap>(body: string, all: S[], done: (s: S) => boolean): { s: S; quote: string; nth: number }[] {
  if (!all.length) return [];
  const { text, at } = made(body, all.filter(done));
  const whole = textOf(text);
  return all.flatMap((s) => {
    const put = at.get(s);
    const [side, from] = put === undefined ? [s.old, once(text, s.old) ? text.indexOf(s.old) : -1] : [s.new, put];
    if (from < 0) return [];
    const parts = diff(s.old, s.new).flatMap((c) => (c.kind === (put === undefined ? "del" : "add") ? c.raw : []));
    // It only puts something in: beside this.
    if (!parts.length && put === undefined) parts.push(s.old);
    return parts.flatMap((p) => {
      const quote = textOf(p);
      if (!find(whole, quote, 0)) return [];
      const twice = find(whole, quote, 1)?.[0] !== find(whole, quote, 0)?.[0];
      return { s, quote, nth: twice ? nthOf(whole, quote, textOf(text.slice(0, from + Math.max(0, side.indexOf(p)))).length) : 0 };
    });
  });
}

// ── What the person pointed at ─────────────────────────────────────────────────────────────────

/** `text` without its blanks, and where each letter was: a selection says its line ends in its own way. */
function letters(text: string): { s: string; at: number[] } {
  const at: number[] = [];
  let s = "";
  for (let i = 0; i < text.length; i++)
    if (!/\s/.test(text[i]!)) {
      s += text[i];
      at.push(i);
    }
  return { s, at };
}

/** Where `quote` is in `text`, the time `nth` it is said (or the last, with fewer left); null: gone. */
export function find(text: string, quote: string, nth: number): [number, number] | null {
  const { s, at } = letters(text);
  const q = letters(quote).s;
  if (!q) return null;
  let i = s.indexOf(q);
  for (let n = 0; n < nth && i >= 0; n++) {
    const next = s.indexOf(q, i + 1);
    if (next < 0) break;
    i = next;
  }
  return i < 0 ? null : [at[i]!, at[i + q.length - 1]! + 1];
}

/** How many times `text` says `quote` before `start`: its `nth`. */
export function nthOf(text: string, quote: string, start: number): number {
  const { s, at } = letters(text);
  const q = letters(quote).s;
  let n = 0;
  for (let i = s.indexOf(q); q && i >= 0 && at[i]! < start; i = s.indexOf(q, i + 1)) n++;
  return n;
}

/** A message that is a comment on a document (`[doc:id#n]` at its end): its words, and the comment. */
export function commentOf(text: string): { text: string; id: string; n: string } | null {
  const m = /^([\s\S]*?)\s*\[doc:([a-z0-9-]+)#(\d+)\]$/.exec(text);
  return m && { text: m[1]!, id: m[2]!, n: m[3]! };
}

// ── What the person wrote, back to Markdown ────────────────────────────────────────────────────

/** What is read of a DOM node. */
export type Dom = {
  nodeType: number;
  nodeName: string;
  nodeValue: string | null;
  childNodes: ArrayLike<Dom>;
  getAttribute?: (name: string) => string | null;
};

const kids = (n: Dom): Dom[] => Array.from(n.childNodes);
const isText = (n: Dom) => n.nodeType === 3;
const isBlock = (n: Dom) => /^(P|DIV|H[1-6]|UL|OL|LI|PRE|BLOCKQUOTE|TABLE|HR)$/.test(n.nodeName);
const wordsOf = (n: Dom): string =>
  isText(n) ? (n.nodeValue ?? "") : n.nodeName === "BR" ? "\n" : kids(n).map(wordsOf).join("");

/** Text as Markdown says it as it is. The browser writes some blanks as `\u00a0`. */
function plain(text: string): string {
  const all = text.replace(/\u00a0/g, " ");
  // An address is read whole, with its marks: it stays as it is.
  return all.split(/((?:https?:\/\/|www\.)[^\s<]+)/i).map((s, n) => (n % 2 ? s : escaped(s, all))).join("");
}

function escaped(s: string, all: string): string {
  return s
    .replace(/\\(?=[!-/:-@[-`{-~]|$)/g, "\\\\")
    .replace(/`/g, "\\`")
    .replace(/(?<![\s])\*|\*(?!\s)|^\*/gm, "\\*")
    .replace(/(?<![\p{L}\p{N}_])_|_(?![\p{L}\p{N}_])/gu, "\\_")
    .replace(/\[(?=[^\]]*\]\()/g, "\\[")
    .replace(/<(?=[a-z/!?])/gi, "\\<")
    .replace(/~/g, (all.match(/~/g)?.length ?? 0) > 1 ? "\\~" : "~");
}

/** What would begin a heading, a list, a quote or a table at the start of a line, as text. */
const starts = (line: string) =>
  line
    .replace(/^(#{1,6}(?=\s|$)|[-+](?=\s|$)|>|\||=+$|:?-{2,}(?=[\s|:]|$))/, "\\$1")
    .replace(/^(\d+)([.)])(?=\s|$)/, "$1\\$2");

const MARKS: Record<string, string> = { STRONG: "**", B: "**", EM: "*", I: "*", DEL: "~~", S: "~~", STRIKE: "~~" };

function code(text: string): string {
  const run = Math.max(0, ...(text.match(/`+/g) ?? []).map((r) => r.length));
  const fence = "`".repeat(run + 1);
  const pad = /^`|`$/.test(text) ? " " : "";
  return text && fence + pad + text.replace(/\n/g, " ") + pad + fence;
}

function inline(nodes: Dom[]): string {
  // Two of the same mark side by side are one.
  const parts: { mark: string; s: string }[] = [];
  for (let i = 0; i < nodes.length; i++) {
    const n = nodes[i]!;
    const mark = MARKS[n.nodeName] ?? "";
    // Texts side by side are read as one: what a mark is depends on its neighbours.
    let words = n.nodeValue ?? "";
    while (isText(n) && nodes[i + 1] && isText(nodes[i + 1]!)) words += nodes[++i]!.nodeValue ?? "";
    const s = isText(n) ? plain(words) : of(n);
    const last = parts.at(-1);
    if (last && last.mark === mark) last.s += s;
    else parts.push({ mark, s });
  }
  return parts
    .map(({ mark, s }) => {
      if (!mark) return s;
      // A mark holds to its words: the blanks at its ends go out of it.
      const [, a = "", x = "", z = ""] = /^(\s*)([\s\S]*?)(\s*)$/.exec(s) ?? [];
      return x ? a + mark + x + mark + z : s;
    })
    .join("");

  function of(n: Dom): string {
    if (n.nodeName === "BR") return "\n";
    if (n.nodeName === "CODE") return code(wordsOf(n));
    if (n.nodeName === "IMG") {
      const to = imageHref(n.getAttribute?.("src") ?? "");
      return to ? `![${(n.getAttribute?.("alt") ?? "").replace(/[[\]]/g, "")}](${to})` : "";
    }
    const s = inline(kids(n));
    const href = n.nodeName === "A" ? n.getAttribute?.("href") : null;
    if (!href || !s.trim()) return s;
    if (wordsOf(n) === href) return href;
    return `[${s}](${/[\s()]/.test(href) ? `<${href}>` : href})`;
  }
}

/** Lines of text as a paragraph. */
const paragraph = (nodes: Dom[]) =>
  inline(nodes)
    .split("\n")
    .map((l) => starts(l.trim()))
    .join("\n")
    .trim();

/** `nodes` as blocks: what is loose between them is a paragraph. */
function flow(nodes: Dom[]): string[] {
  const out: string[] = [];
  let loose: Dom[] = [];
  const close = () => {
    const p = paragraph(loose);
    if (p) out.push(p);
    loose = [];
  };
  let was = "";
  let other = false;
  for (const n of nodes) {
    if (!isBlock(n)) {
      if (!isText(n) || n.nodeValue?.trim() || loose.length) loose.push(n);
      continue;
    }
    close();
    // Two lists one after another stay two: the second has another mark.
    other = was === n.nodeName && !other;
    was = n.nodeName;
    out.push(...block(n, other).filter((b) => b.trim()));
  }
  close();
  return out;
}

const indent = (text: string, by: string) => text.replace(/\n(?=[^\n])/g, `\n${by}`);

function list(n: Dom, other: boolean): string {
  const ordered = n.nodeName === "OL";
  let at = Number(n.getAttribute?.("start") ?? 1);
  const items: string[] = [];
  let loose = false;
  for (const li of kids(n)) {
    if (li.nodeName === "UL" || li.nodeName === "OL") {
      // The browser puts a deeper list beside its item, not in it.
      const under = " ".repeat(ordered ? 3 : 2);
      items.push((items.pop() ?? "-") + `\n${under}${indent(list(li, false), under)}`);
      continue;
    }
    if (li.nodeName !== "LI") continue;
    const ps = kids(li).some((c) => c.nodeName === "P");
    loose ||= ps;
    const mark = ordered ? `${at++}${other ? ")" : "."} ` : other ? "* " : "- ";
    const body = flow(kids(li)).join(ps ? "\n\n" : "\n");
    items.push((mark + indent(body, " ".repeat(mark.length))).trimEnd().replace(/^(\S+ )([☑☐])\s?/, (_, m: string, b: string) => `${m}[${b === "☑" ? "x" : " "}] `));
  }
  return items.join(loose ? "\n\n" : "\n");
}

function table(n: Dom): string {
  const rows = (x: Dom): Dom[] => kids(x).flatMap((c) => (c.nodeName === "TR" ? [c] : rows(c)));
  const all = rows(n).map((r) => kids(r).filter((c) => c.nodeName === "TH" || c.nodeName === "TD"));
  const cell = (c: Dom) => {
    const lines = kids(c).some(isBlock) ? flow(kids(c)).join("\n") : inline(kids(c));
    return lines.trim().replace(/\\?\|/g, "\\|").replace(/\s*\n\s*/g, "<br>");
  };
  const row = (cells: string[]) => `| ${cells.join(" | ")} |`;
  const [head, ...rest] = all;
  if (!head) return "";
  const line = head.map((c) => {
    const to = /text-align:\s*(center|right)/.exec(c.getAttribute?.("style") ?? "")?.[1];
    return to === "center" ? ":---:" : to === "right" ? "---:" : "---";
  });
  return [row(head.map(cell)), row(line), ...rest.map((r) => row(r.map(cell)))].join("\n");
}

function block(n: Dom, other = false): string[] {
  const heading = /^H([1-6])$/.exec(n.nodeName);
  if (heading) {
    const s = inline(kids(n)).replace(/\s*\n\s*/g, " ").trim();
    return s ? [`${"#".repeat(Number(n.getAttribute?.("data-depth") ?? heading[1]))} ${s}`] : [];
  }
  switch (n.nodeName) {
    case "PRE": {
      const s = wordsOf(n).replace(/\n$/, "");
      const run = Math.max(2, ...(s.match(/`+/g) ?? []).map((r) => r.length));
      const fence = "`".repeat(run + 1);
      return [`${fence}${n.getAttribute?.("data-lang") ?? ""}\n${s}\n${fence}`];
    }
    case "BLOCKQUOTE":
      return [flow(kids(n)).join("\n\n").replace(/^/gm, "> ").replace(/ +$/gm, "")];
    case "UL":
    case "OL":
      return [list(n, other)];
    case "TABLE":
      return [table(n)];
    case "HR":
      return ["---"];
    default:
      return flow(kids(n));
  }
}

/** The blocks as they were drawn when the person began to write: what each was, and its Markdown. */
export type Drawn = { html: string; raw: string; own: string }[];

/** One node of the page as Markdown: as it was, if it is as it was drawn. */
export const one = <N extends Dom>(n: N, was: Drawn, html: (n: N) => string): string =>
  (isBlock(n) && was.find((b) => b.html === html(n))?.own) || flow([n]).join("\n\n");

/** The addresses that `[words][ref]` name in a text: they draw nothing. */
const refs = (text: string) => (text.includes("]:") ? lexer(text).filter((t) => t.type === "def").map((t) => t.raw.trim()) : []);

/**
 * What is written now as Markdown. A block that is as it was drawn keeps its Markdown to the letter;
 * the rest is written again. `html`: a node as `Drawn` says it.
 */
export function written<N extends Dom>(nodes: N[], was: Drawn, html: (n: N) => string): string {
  const places = new Map<string, number[]>();
  was.forEach((b, n) => places.set(b.html, [...(places.get(b.html) ?? []), n]));
  let out = "";
  let last = -2;
  let loose: Dom[] = [];
  const kept = new Set<number>();
  const add = (text: string, at: number) => {
    if (!text.trim()) return;
    if (out && at !== last + 1) out = `${out.trimEnd()}\n\n`;
    out += text;
    last = at;
  };
  const close = () => {
    flow(loose).forEach((b) => add(b, -2));
    loose = [];
  };
  for (const n of nodes) {
    const all = isBlock(n) ? places.get(html(n)) : undefined;
    const at = all && (all.length > 1 ? all.shift() : all[0]);
    if (at === undefined) {
      loose.push(n);
      continue;
    }
    close();
    kept.add(at);
    add(was[at]!.raw, at);
  }
  close();
  // The ones that went with a block written again are still named by others.
  const left = was.flatMap((b, n) => (kept.has(n) ? [] : refs(b.raw)));
  if (out && left.length) add(left.join("\n") + "\n", -2);
  return out;
}
