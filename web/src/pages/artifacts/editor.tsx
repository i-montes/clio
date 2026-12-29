import { Bold, Heading2, Italic, List, ListOrdered } from "lucide-react";
import { Fragment, type RefObject, useCallback, useEffect, useImperativeHandle, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal, flushSync } from "react-dom";

import { type Doc, readDoc, saveDoc, suggestDoc } from "../../api/artifacts";
import { ApiError, offline } from "../../api/client";
import { press } from "../../components/design";
import { toast } from "../../components/ui/toast";
import { fill, say, useT } from "../../i18n";
import { type Block, blocks, diffOf, type Drawn, merge, one, swapped, swaps, written } from "../../lib/doc";
import { cn } from "../../lib/utils";
import type { DocMode } from "../../store/ui";

export type Saving = "saved" | "saving" | { failed: string };
/** `flush`: all that is written, saved; false when it could not be. `drop`: what is not saved is
 * given up. */
export type Writer = { flush: () => Promise<boolean>; drop: () => void };

/** What a page that was left could not save, by document, with the text it was made from and the mode
 * it was written in: it is there again when the document opens, while this tab lives. */
const unsaved = new Map<string, { base: string; text: string; mode: DocMode }>();
export const unsavedMode = (id: string) => unsaved.get(id)?.mode ?? null;
addEventListener("beforeunload", (e) => {
  if (unsaved.size) e.preventDefault();
});

const own = (n: Node) => (n as Element).outerHTML ?? "";
const AFTER = 1200;
const RETRY = 4000;

/** How much of `root`'s text goes before the caret, in it. */
function before(root: Element): number {
  const s = getSelection();
  const r = document.createRange();
  r.selectNodeContents(root);
  if (s?.anchorNode) r.setEnd(s.anchorNode, s.anchorOffset);
  return r.toString().length;
}

/** The caret, `at` letters into `root`, or at its end. */
function put(root: Node, at: number) {
  const walk = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  let last: Node | null = null;
  for (let n = walk.nextNode(), left = at; n; n = walk.nextNode()) {
    const size = n.nodeValue?.length ?? 0;
    if (size && left <= size) return getSelection()?.collapse(n, left);
    if (size) last = n;
    left -= size;
  }
  if (last) getSelection()?.collapse(last, last.nodeValue?.length ?? 0);
}

/**
 * Makes `box` say `next` (`nodes`, drawn), and answers what was drawn. Only the blocks that changed
 * are touched: the one being written on keeps its caret, the word half typed and the browser's undo.
 */
function redraw(box: HTMLElement, nodes: Element[], next: Block[], was: Drawn): Drawn {
  // A paragraph with nothing in it is not in the text: it stays where the person left it.
  const live = [...box.childNodes].map((n) => ({ n, own: one(n, was, own) })).filter((x) => x.own);
  const caret = getSelection()?.anchorNode ?? null;
  let from: number | null = null;
  let last: ChildNode | null = null;
  let [i, j] = [0, 0];
  const place = (n: Element) => {
    if (last) last.after(n);
    else box.prepend(n);
    last = n;
    if (from !== null) put(n, from);
    from = null;
  };
  const take = (n: ChildNode) => {
    if (caret && n.contains(caret)) from = n instanceof Element ? before(n) : (getSelection()?.anchorOffset ?? 0);
    n.remove();
  };
  for (const c of diffOf(live.map((x) => x.own), next.map((b) => b.own))) {
    if (c.kind === "del") take(live[i++]!.n);
    else if (c.kind === "add") place(nodes[j++]!.cloneNode(true) as Element);
    else {
      const [n, fresh] = [live[i++]!.n, nodes[j++]!];
      // The same words drawn another way (a heading under another, a link to another place).
      if (own(n) !== own(fresh) && was.some((b) => b.html === own(n))) {
        take(n);
        place(fresh.cloneNode(true) as Element);
      } else last = n;
    }
  }
  if (from !== null && last) put(last, from);
  // Always somewhere to write under a table or a block of code.
  if (box.lastElementChild?.nodeName !== "P") {
    const p = document.createElement("p");
    p.append(document.createElement("br"));
    box.append(p);
  }
  return nodes.map((n, k) => ({ html: own(n), raw: next[k]!.raw, own: next[k]!.own }));
}

/** The text to write on: the document's, or, as suggestions, with the person's own made in it. */
const shown = (doc: Doc, suggest: boolean) =>
  suggest ? swapped(doc.body, doc.suggestions.filter((s) => s.by === "person" && !s.gone)) : doc.body;

/**
 * The document being written on by the person. It saves by itself, and joins what Clio changes
 * meanwhile. With `suggest` the text stays as it is: what is written goes as suggestions. Its nodes
 * are the browser's to change: React draws them apart (`plate`), and they are copied from there.
 */
export function Editor({
  doc,
  suggest,
  bar,
  onDrawn,
  onDoc,
  onSaving,
  ref,
}: {
  doc: Doc;
  suggest: boolean;
  /** Where the format goes. */
  bar: HTMLElement | null;
  /** The text was drawn again: what was marked in it has to be marked anew. */
  onDrawn: () => void;
  /** The document as the server has it now. */
  onDoc: (d: Doc) => void;
  onSaving: (s: Saving) => void;
  ref: RefObject<Writer | null>;
}) {
  const w = useT().web.docs;
  const box = useRef<HTMLDivElement>(null);
  const plate = useRef<HTMLDivElement>(null);
  /** The text drawn to write on: the document's, and each time Clio's changes come in, the joined one. */
  const [text, setText] = useState(() => {
    const u = unsaved.get(doc.id);
    return { body: u ? merge(u.base, u.text, doc.body).text : shown(doc, suggest) };
  });
  /** The document's text the server has; what was written, as last sent, and as the server shows it
   * (`shown`); what was drawn; the save on its way; and what was written when the page left. */
  const [first] = useState(() => shown(doc, suggest));
  const st = useRef({ body: doc.body, rev: doc.rev, kept: first, shown: first, was: [] as Drawn, left: first, timer: 0, busy: false, dropped: false, going: Promise.resolve(true) });
  const again = useRef<() => Promise<boolean>>(async () => true);
  const [on, setOn] = useState({ b: false, i: false, h: false, ul: false, ol: false });
  const drawn = useMemo(() => blocks(text.body), [text]);

  const read = useCallback(
    () => (box.current ? written([...box.current.childNodes], st.current.was, own) : st.current.left),
    [],
  );

  useLayoutEffect(() => {
    const [b, from] = [box.current, plate.current];
    if (!b || !from) return;
    st.current.was = redraw(b, [...from.children], drawn, st.current.was);
    onDrawn();
  }, [drawn, onDrawn]);

  useLayoutEffect(() => {
    // The browser's own way to begin a paragraph is a <div>.
    document.execCommand("defaultParagraphSeparator", false, "p");
    document.execCommand("styleWithCSS", false, "false");
  }, []);

  /** Puts what is written, up to its last letter, together with `now`, the text Clio left. */
  const join = useCallback(
    (now: Doc) => {
      const s = st.current;
      const r = merge(s.body, read(), now.body);
      s.rev = now.rev;
      s.body = now.body;
      s.kept = s.shown = shown(now, suggest);
      s.left = r.text;
      // At once: no key is pressed between the reading and the drawing.
      flushSync(() => setText({ body: r.text }));
      if (r.clash) toast({ kind: "note", title: say().web.docs.clash, body: say().web.docs.clashSub });
    },
    [read, suggest],
  );

  const save = useCallback(async (): Promise<boolean> => {
    const s = st.current;
    clearTimeout(s.timer);
    s.busy = true;
    try {
      for (let tries = 0; ; tries++) {
        const mine = read();
        if (mine === s.kept || s.dropped) break;
        onSaving("saving");
        try {
          const d = await (suggest ? suggestDoc(doc.id, swaps(s.body, mine), s.rev) : saveDoc(doc.id, mine, s.rev));
          s.rev = d.rev;
          s.body = suggest ? d.body : mine;
          s.kept = mine;
          s.shown = shown(d, suggest);
          onDoc(d);
          break;
        } catch (e) {
          if (!(e instanceof ApiError && e.status === 409) || tries > 3) throw e;
          join(await readDoc(doc.id));
        }
      }
      unsaved.delete(doc.id);
      onSaving("saved");
      return true;
    } catch (e) {
      const why = e instanceof Error ? e.message : String(e);
      onSaving({ failed: why });
      // The page was left: what was written waits for the document to be opened again.
      if (!box.current) {
        if (!unsaved.has(doc.id)) toast({ kind: "error", title: fill(say().web.docs.unsaved, { title: doc.title }), body: why });
        unsaved.set(doc.id, { base: s.body, text: s.left, mode: suggest ? "suggest" : "edit" });
      }
      // A cut: it goes again by itself until Clio answers.
      if (offline(e)) s.timer = window.setTimeout(() => void again.current(), RETRY);
      return false;
    } finally {
      s.busy = false;
    }
  }, [doc.id, doc.title, suggest, read, join, onDoc, onSaving]);

  /** One save after another, never two at once. */
  const flush = useCallback(() => {
    const s = st.current;
    s.going = s.going.then(save);
    return s.going;
  }, [save]);
  useLayoutEffect(() => {
    again.current = flush;
  }, [flush]);
  const drop = useCallback(() => {
    st.current.dropped = true;
    clearTimeout(st.current.timer);
    unsaved.delete(doc.id);
  }, [doc.id]);
  useImperativeHandle(ref, () => ({ flush, drop }), [flush, drop]);

  // Another page opens: what is not saved yet goes on its way, read while it is still here.
  useLayoutEffect(
    () => () => {
      const s = st.current;
      s.left = read();
      if (s.left !== s.kept && !s.dropped) void flush();
    },
    [read, flush],
  );
  // What another visit could not save is tried again.
  useEffect(() => {
    if (unsaved.has(doc.id)) void flush();
  }, [doc.id, flush]);

  // Clio changed it. While a save is on its way it is the save that joins it.
  useEffect(() => {
    const s = st.current;
    const look = () => {
      if (s.busy) return;
      if (doc.rev > s.rev) {
        join(doc);
        void flush();
      } else if (suggest && doc.rev === s.rev && read() === s.kept) {
        // One of the person's suggestions was dropped: its words go.
        const now = shown(doc, suggest);
        if (now === s.shown) return;
        s.kept = s.shown = s.left = now;
        setText({ body: now });
      }
    };
    queueMicrotask(look);
  }, [doc, suggest, read, join, flush]);

  const changed = () => {
    onSaving("saving");
    clearTimeout(st.current.timer);
    st.current.timer = window.setTimeout(() => void flush(), AFTER);
  };

  // Leaving with something unsaved: it is saved on the way, and closing the tab asks first.
  useEffect(() => {
    const dirty = () => read() !== st.current.kept;
    const leave = (e: BeforeUnloadEvent) => {
      if (dirty()) e.preventDefault();
    };
    const hide = () => {
      if (document.hidden && dirty()) void flush();
    };
    const marks = () => {
      if (!box.current?.contains(getSelection()?.anchorNode ?? null)) return;
      const q = (c: string) => document.queryCommandState(c);
      const h = /^h/i.test(document.queryCommandValue("formatBlock"));
      setOn({ b: q("bold") && !h, i: q("italic"), h, ul: q("insertUnorderedList"), ol: q("insertOrderedList") });
    };
    addEventListener("beforeunload", leave);
    document.addEventListener("visibilitychange", hide);
    document.addEventListener("selectionchange", marks);
    return () => {
      removeEventListener("beforeunload", leave);
      document.removeEventListener("visibilitychange", hide);
      document.removeEventListener("selectionchange", marks);
    };
  }, [read, flush]);

  const run = (command: string, value?: string) => {
    const el = box.current;
    if (!el) return;
    el.focus({ preventScroll: true });
    const s = getSelection();
    // Chromium takes the caret of a new list to its start: it goes back to its word.
    const at = s?.isCollapsed && s.anchorNode?.nodeType === Node.TEXT_NODE && s.anchorOffset ? before(el) : null;
    document.execCommand(command, false, value);
    if (at !== null) put(el, at);
    changed();
  };

  const tools = [
    { label: w.bold, icon: Bold, on: on.b, does: "bold" },
    { label: w.italic, icon: Italic, on: on.i, does: "italic" },
    { label: w.heading, icon: Heading2, on: on.h, does: "formatBlock", as: on.h ? "p" : "h2" },
    { label: w.list, icon: List, on: on.ul, does: "insertUnorderedList" },
    { label: w.numbers, icon: ListOrdered, on: on.ol, does: "insertOrderedList" },
  ];

  return (
    <>
      {bar && createPortal(
      <div role="toolbar" aria-label={w.format} className="glass pointer-events-auto flex w-fit gap-0.5 rounded-full p-1">
        {tools.map(({ label, icon: Icon, on, does, as }) => (
          <button
            key={label}
            type="button"
            aria-label={label}
            title={label}
            aria-pressed={on}
            // The text keeps its selection.
            onMouseDown={(e) => e.preventDefault()}
            onClick={() => run(does, as)}
            className={cn("grid size-9 place-items-center rounded-full text-ink2", press, on && "bg-chosen text-foreground")}
          >
            <Icon className="size-[18px]" strokeWidth={1.8} />
          </button>
        ))}
      </div>, bar)}
      <div ref={plate} hidden>
        {drawn.map((b, n) => (
          <Fragment key={n}>{b.node}</Fragment>
        ))}
      </div>
      <div
        ref={box}
        contentEditable
        suppressContentEditableWarning
        role="textbox"
        aria-multiline="true"
        aria-label={w.text}
        className="doc min-h-[40svh] outline-none print:hidden"
        onInput={changed}
        onPaste={(e) => {
          e.preventDefault();
          document.execCommand("insertText", false, e.clipboardData.getData("text/plain"));
        }}
        onDrop={(e) => e.preventDefault()}
        onClick={(e) => {
          if ((e.target as Element).closest("a")) e.preventDefault();
        }}
        onKeyDown={(e) => {
          const at = getSelection()?.anchorNode;
          const el = at instanceof Element ? at : at?.parentElement;
          if (e.key === "Enter" && !e.nativeEvent.isComposing && el?.closest("pre")) {
            e.preventDefault();
            document.execCommand("insertLineBreak");
          }
          if (e.key === "Tab" && el?.closest("li")) {
            e.preventDefault();
            run(e.shiftKey ? "outdent" : "indent");
          }
        }}
      />
    </>
  );
}
