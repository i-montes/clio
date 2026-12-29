import { lexer, type MarkedToken, type Token, type Tokens } from "marked";
import { createElement as h, Fragment, isValidElement, type ReactNode } from "react";

import { imageSrc } from "./image.ts";

// Clio's Markdown: `marked` reads it (GFM: tables, nested lists, tasks) and this draws its tokens as
// React nodes, never with marked's own HTML, so the model's text is always text: no HTML of it
// reaches the page, and no image is fetched but the ones Clio keeps (`image:<id>`, S-101).

/** Only `https:` links are links; anything else stays its words. */
function safeUrl(url: string): string | null {
  try {
    return new URL(url).protocol === "https:" ? url : null;
  } catch {
    return null;
  }
}

const nodes = (ts: Token[] | undefined, key: string): ReactNode[] => (ts ?? []).map((t, n) => node(t, `${key}.${n}`));

function link(t: Tokens.Link | Tokens.Image, key: string): ReactNode {
  const href = safeUrl(t.href);
  const label = t.text || t.href;
  if (href)
    return h(
      "a",
      { key, href, target: "_blank", rel: "noopener noreferrer", className: "underline underline-offset-2" },
      ...(t.type === "link" ? nodes(t.tokens, key) : [label]),
    );
  // An address written bare (`www.x.com`) is its own label.
  return t.raw.startsWith("[") || t.raw.startsWith("!") ? `${label} (${t.href})` : label;
}

function table(t: Tokens.Table, key: string): ReactNode {
  const row = (tag: "th" | "td", cells: Tokens.TableCell[], k: string) =>
    h(
      "tr",
      { key: k, className: "border-b border-border last:border-0" },
      ...cells.map((c, n) =>
        h(
          tag,
          {
            key: `${k}.${n}`,
            className: `px-3 py-2 align-top first:pl-0 last:pr-0 ${tag === "th" ? "font-semibold whitespace-nowrap" : ""}`,
            style: { textAlign: c.align ?? "left" },
          },
          ...nodes(c.tokens, `${k}.${n}`),
        ),
      ),
    );
  // A wide one scrolls by itself; the page does not.
  return h(
    "div",
    { key, className: "my-3 overflow-x-auto" },
    h(
      "table",
      { className: "w-full border-collapse text-[14px] leading-relaxed break-normal" },
      h("thead", { className: "border-b border-border" }, row("th", t.header, `${key}.h`)),
      h("tbody", null, ...t.rows.map((r, n) => row("td", r, `${key}.${n}`))),
    ),
  );
}

function node(token: Token, key: string): ReactNode {
  const t = token as MarkedToken;
  switch (t.type) {
    case "space":
    case "def":
      return null;
    case "paragraph":
      return h("p", { key, className: "mb-3 leading-relaxed last:mb-0" }, ...nodes(t.tokens, key));
    case "heading":
      return h(
        t.depth === 1 ? "h3" : "h4",
        // Its own level: a document the person edits goes back to Markdown as it was.
        { key, "data-depth": t.depth, className: "mt-4 mb-2 font-display text-[17px] font-semibold" },
        ...nodes(t.tokens, key),
      );
    case "code":
      return h(
        "pre",
        { key, "data-lang": t.lang || undefined, className: "my-3 overflow-x-auto rounded-xl bg-hover p-3 font-mono text-[13px] leading-relaxed" },
        h("code", null, t.text),
      );
    case "blockquote":
      return h(
        "blockquote",
        { key, className: "my-3 border-l-2 border-foreground pl-3.5 text-ink2" },
        ...nodes(t.tokens, key),
      );
    case "list":
      return h(
        t.ordered ? "ol" : "ul",
        {
          key,
          start: t.ordered && t.start !== 1 ? Number(t.start) : undefined,
          className: `my-3 flex flex-col gap-1.5 pl-5 ${t.ordered ? "list-decimal" : "list-disc"}`,
        },
        ...t.items.map((it: Tokens.ListItem, n: number) =>
          h("li", { key: `${key}.${n}` }, ...nodes(it.tokens, `${key}.${n}`)),
        ),
      );
    case "checkbox":
      return t.checked ? "☑ " : "☐ ";
    case "table":
      return table(t, key);
    case "hr":
      return h("hr", { key, className: "my-4 border-border" });
    case "br":
      return h("br", { key });
    case "strong":
      return h("strong", { key, className: "font-semibold" }, ...nodes(t.tokens, key));
    case "em":
      return h("em", { key }, ...nodes(t.tokens, key));
    case "del":
      return h("del", { key }, ...nodes(t.tokens, key));
    case "codespan":
      return h("code", { key, className: "rounded bg-hover px-1 py-0.5 font-mono text-[0.9em]" }, t.text);
    case "image": {
      const src = imageSrc(t.href);
      if (src) return h("img", { key, src, alt: t.text, className: "my-3 max-h-[70svh] max-w-full rounded-xl border" });
      return link(t, key);
    }
    case "link":
      return link(t, key);
    case "text":
      return "tokens" in t && t.tokens ? h(Fragment, { key }, ...nodes(t.tokens, key)) : t.text;
    case "html":
      // The one tag models use in a table's cell; any other is its own text.
      return /^<br\s*\/?>$/i.test(t.raw.trim()) ? h("br", { key }) : t.raw;
    case "escape":
      return t.text;
    default:
      return token.raw;
  }
}

/** `text` as React blocks. */
export const markdown = (text: string): ReactNode[] => nodes(lexer(text, { gfm: true, breaks: true }), "b");

const words = (n: ReactNode): string => {
  if (Array.isArray(n)) return n.map(words).join("");
  if (!isValidElement<{ children?: ReactNode }>(n)) return typeof n === "string" ? n : "";
  return words(n.props.children) + (/^(p|h\d|li|th|td|pre|br)$/.test(String(n.type)) ? "\n" : "");
};

/** The words of `text` as a screen reader is to say them: no marks, no links to stop at. */
export const spoken = (text: string): string => words(markdown(text)).trim();
