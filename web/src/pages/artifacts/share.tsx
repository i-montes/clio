import { ChevronRight, Copy, Download, FileCode2, Printer, Send } from "lucide-react";
import { type RefObject, useEffect, useState } from "react";

import type { Doc } from "../../api/artifacts";
import { Opt, press } from "../../components/design";
import { sheet } from "../../components/options";
import { Dialog } from "../../components/ui/dialog";
import { toast } from "../../components/ui/toast";
import { useT } from "../../i18n";
import { imageSrc } from "../../lib/image";
import { canSend as canShare, download, nameOf } from "../../lib/save";
import { useUi } from "../../store/ui";
import { cn } from "../../lib/utils";

/** The look of a document out of the page: a file that opens anywhere, with nothing to fetch. */
const LOOK = `body{max-width:42rem;margin:3rem auto;padding:0 1.25rem;color:#1b1d1f;background:#fff;font:17px/1.65 system-ui,-apple-system,"Segoe UI",Roboto,Arial,sans-serif}
h1{font-size:2em;line-height:1.2}h2{margin:1.8em 0 .5em}h3,h4{margin:1.4em 0 .4em}a{color:inherit}
blockquote{margin:1em 0;padding-left:1em;border-left:3px solid #c8cdcf;color:#4a4f53}
img{display:block;max-width:100%;margin:1em auto}
pre{overflow-x:auto;padding:1em;border-radius:8px;background:#f1f2f2}code{font-size:.9em}
table{width:100%;border-collapse:collapse}th,td{padding:.5em .7em;border-bottom:1px solid #dfe3e3;text-align:left;vertical-align:top}
div:has(>table){overflow-x:auto}hr{border:0;border-top:1px solid #dfe3e3;margin:2em 0}`;

const safe = (s: string) => s.replace(/&/g, "&amp;").replace(/</g, "&lt;");

const IMAGES = 'img[src^="/api/image/"]';

/** The document's images by their address, each whole as text: out of the page nobody could ask for them. */
async function imagesOf(box: HTMLElement): Promise<Map<string, string>> {
  const all = new Set([...box.querySelectorAll(IMAGES)].map((i) => i.getAttribute("src")!));
  const one = async (src: string): Promise<[string, string]> => {
    const r = await fetch(src);
    if (!r.ok) throw new Error(src);
    const b = await r.blob();
    return new Promise((ok, no) => {
      const f = new FileReader();
      f.onload = () => ok([src, String(f.result)]);
      f.onerror = no;
      f.readAsDataURL(b);
    });
  };
  // One that cannot be read leaves its words.
  const got = await Promise.allSettled([...all].map(one));
  return new Map(got.flatMap((g) => (g.status === "fulfilled" ? [g.value] : [])));
}

/** What the reader drew, as HTML of its own. */
function htmlOf(box: HTMLElement, images: Map<string, string>): string {
  const c = box.cloneNode(true) as HTMLElement;
  for (const i of c.querySelectorAll(IMAGES)) i.setAttribute("src", images.get(i.getAttribute("src")!) ?? "");
  for (const e of c.querySelectorAll("*"))
    for (const a of [...e.attributes]) if (/^(class|data-|target)/.test(a.name)) e.removeAttribute(a.name);
  return c.innerHTML;
}

const page = (title: string, html: string, lang: string) =>
  `<!doctype html>\n<html lang="${lang}">\n<meta charset="utf-8">\n<meta name="viewport" content="width=device-width">\n<title>${safe(title)}</title>\n<style>${LOOK}</style>\n<h1>${safe(title)}</h1>\n${html}\n</html>\n`;

/** With its format where it is pasted with one (a mail, Google Docs), and Markdown anywhere else. */
async function copy(html: string, text: string) {
  if (navigator.clipboard?.write && typeof ClipboardItem === "function") {
    const of = (type: string, s: string) => new Blob([s], { type });
    return navigator.clipboard.write([new ClipboardItem({ "text/html": of("text/html", html), "text/plain": of("text/plain", text) })]);
  }
  // A page that is not on https (Clio's own network) has no clipboard but this one.
  const put = (e: ClipboardEvent) => {
    e.preventDefault();
    e.stopImmediatePropagation();
    e.clipboardData?.setData("text/html", html);
    e.clipboardData?.setData("text/plain", text);
  };
  document.addEventListener("copy", put, true);
  const ok = document.execCommand("copy");
  document.removeEventListener("copy", put, true);
  if (!ok) throw new Error();
}

/** «Compartir»: the document sent, copied, downloaded or printed. The page itself opens only for its
 * owner, so what goes out is always a copy. */
export function ShareSheet({ doc, drawn, onClose }: { doc: Doc; drawn: RefObject<HTMLElement | null>; onClose: () => void }) {
  const t = useT();
  const w = t.web.docs.share;
  const lang = useUi((s) => s.lang);
  const name = nameOf(doc.title);
  // Read before a button is pressed: a phone opens its sheet only in the tap itself.
  const [images, setImages] = useState<Map<string, string> | null>(null);
  useEffect(() => {
    let on = true;
    void imagesOf(drawn.current ?? document.createElement("div")).then((all) => on && setImages(all));
    return () => {
      on = false;
    };
  }, [drawn]);
  const html = () => (drawn.current ? htmlOf(drawn.current, images ?? new Map()) : "");
  const file = () => new File([page(doc.title, html(), lang)], `${name}.html`, { type: "text/html" });
  /** Its Markdown; each image, as `as` says it. */
  const md = (as: (alt: string, src: string) => string) =>
    `# ${doc.title}\n\n${doc.body.replace(/!\[([^\]]*)\]\((image:[0-9a-f]{32})\)/g, (_, alt: string, to: string) => as(alt, imageSrc(to) ?? ""))}`;
  const failed = () => toast({ kind: "error", title: w.failed });
  const canSend = canShare(new File(["x"], "x.html", { type: "text/html" }));

  const rows = [
    canSend && {
      icon: Send,
      text: w.send,
      go: () =>
        void navigator.share({ files: [file()], title: doc.title }).catch((e: unknown) => {
          // Closed by the person: nothing failed.
          if (!(e instanceof DOMException && e.name === "AbortError")) failed();
        }),
    },
    {
      icon: Copy,
      text: w.copy,
      go: () => void copy(`<h1>${safe(doc.title)}</h1>${html()}`, md((alt) => alt)).then(() => toast({ kind: "ok", title: w.copied }), failed),
    },
    // Once the sheet is out of the way: the page as it is goes to paper.
    { icon: Printer, text: w.print, go: () => setTimeout(() => window.print(), 100) },
    { icon: Download, text: w.html, go: () => download(file()) },
    { icon: FileCode2, text: w.md, go: () => download(new File([md((alt, src) => `![${alt}](${images?.get(src) ?? ""})`)], `${name}.md`, { type: "text/markdown" })) },
  ].filter((r) => !!r);

  return (
    <Dialog open onClose={onClose} title={w.title} description={w.sub} closeLabel={t.settings.close} className={cn(sheet, "print:hidden")}>
      <div className="flex flex-col divide-y">
        {rows.map(({ icon: Icon, text: [title, sub], go }) => (
          <button
            key={title}
            type="button"
            disabled={!images}
            onClick={() => {
              go();
              onClose();
            }}
            className={cn("-mx-2.5 flex items-center gap-3 rounded-xl px-2.5 text-left", press)}
          >
            <Icon className="size-[18px] shrink-0 text-ink2" strokeWidth={1.7} aria-hidden="true" />
            <Opt title={title} sub={sub} className="flex-1">
              <ChevronRight className="size-4 text-muted-foreground" />
            </Opt>
          </button>
        ))}
      </div>
    </Dialog>
  );
}
