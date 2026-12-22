import { createElement as h, type ReactNode } from "react";

// Clio's Markdown, small: paragraphs, headings, lists, quotes, code, bold, italic and links. It
// builds React nodes, so the model's text is always text: no HTML of it reaches the page.

const INLINE =
  /`([^`]+)`|\*\*(.+?)\*\*|\[([^\]]+)\]\(([^)\s]+)\)|\*([^*\s](?:[^*]*?[^*\s])?)\*|(?<!\w)_([^_\s](?:[^_]*?[^_\s])?)_(?!\w)/g;

/** Only `https:` links are links; anything else stays its words. */
function safeUrl(url: string): string | null {
  try {
    return new URL(url).protocol === "https:" ? url : null;
  } catch {
    return null;
  }
}

function inline(text: string, key = "i"): ReactNode[] {
  const out: ReactNode[] = [];
  let at = 0;
  let n = 0;
  for (const m of text.matchAll(INLINE)) {
    if (m.index > at) out.push(text.slice(at, m.index));
    const k = `${key}.${n++}`;
    const [, code, bold, label, url, em, em2] = m;
    if (code !== undefined)
      out.push(h("code", { key: k, className: "rounded bg-soft px-1 py-0.5 font-mono text-[0.9em]" }, code));
    else if (bold !== undefined) out.push(h("strong", { key: k, className: "font-semibold" }, ...inline(bold, k)));
    else if (label !== undefined) {
      const href = safeUrl(url ?? "");
      out.push(
        href
          ? h(
              "a",
              { key: k, href, target: "_blank", rel: "noopener noreferrer", className: "underline underline-offset-2" },
              ...inline(label, k),
            )
          : `${label} (${url})`,
      );
    } else out.push(h("em", { key: k }, ...inline(em ?? em2 ?? "", k)));
    at = m.index + m[0].length;
  }
  if (at < text.length) out.push(text.slice(at));
  return out;
}

/** Lines joined with a break between them. */
const lines = (ls: string[], key: string) =>
  ls.flatMap((l, n) =>
    n ? [h("br", { key: `${key}.br${n}` }), ...inline(l, `${key}.${n}`)] : inline(l, `${key}.${n}`),
  );

const BULLET = /^\s*[-*+]\s+/;
const NUMBER = /^\s*\d+[.)]\s+/;

/** `text` as React blocks. */
export function markdown(text: string): ReactNode[] {
  const src = text.replace(/\r\n?/g, "\n").split("\n");
  const out: ReactNode[] = [];
  let i = 0;
  while (i < src.length) {
    const line = src[i] ?? "";
    const key = `b${i}`;
    if (!line.trim()) {
      i++;
    } else if (line.trimStart().startsWith("```")) {
      const body: string[] = [];
      i++;
      while (i < src.length && !(src[i] ?? "").trimStart().startsWith("```")) body.push(src[i++] ?? "");
      i++;
      out.push(
        h(
          "pre",
          { key, className: "my-3 overflow-x-auto rounded-xl bg-soft p-3 font-mono text-[13px] leading-relaxed" },
          h("code", null, body.join("\n")),
        ),
      );
    } else if (/^#{1,6}\s/.test(line)) {
      const level = Math.min(line.match(/^#+/)?.[0].length ?? 1, 3);
      out.push(
        h(
          level === 1 ? "h3" : "h4",
          { key, className: "mt-4 mb-2 font-display text-[17px] font-semibold" },
          ...inline(line.replace(/^#+\s+/, ""), key),
        ),
      );
      i++;
    } else if (BULLET.test(line) || NUMBER.test(line)) {
      const ordered = NUMBER.test(line);
      const mark = ordered ? NUMBER : BULLET;
      const items: string[][] = [];
      while (i < src.length) {
        const l = src[i] ?? "";
        if (mark.test(l)) items.push([l.replace(mark, "")]);
        else if (l.trim() && /^\s+/.test(l) && items.length) items[items.length - 1]?.push(l.trim());
        else break;
        i++;
      }
      out.push(
        h(
          ordered ? "ol" : "ul",
          { key, className: `my-3 flex flex-col gap-1.5 pl-5 ${ordered ? "list-decimal" : "list-disc"}` },
          items.map((it, n) => h("li", { key: `${key}.${n}` }, ...lines(it, `${key}.${n}`))),
        ),
      );
    } else if (line.startsWith(">")) {
      const body: string[] = [];
      while (i < src.length && (src[i] ?? "").startsWith(">")) body.push((src[i++] ?? "").replace(/^>\s?/, ""));
      out.push(
        h("blockquote", { key, className: "my-3 border-l-2 border-foreground pl-3.5 text-ink2" }, ...lines(body, key)),
      );
    } else {
      const body: string[] = [];
      while (i < src.length) {
        const l = src[i] ?? "";
        if (
          !l.trim() ||
          l.trimStart().startsWith("```") ||
          /^#{1,6}\s/.test(l) ||
          BULLET.test(l) ||
          NUMBER.test(l) ||
          l.startsWith(">")
        )
          break;
        body.push(l);
        i++;
      }
      out.push(h("p", { key, className: "mb-3 leading-relaxed last:mb-0" }, ...lines(body, key)));
    }
  }
  return out;
}
