import { ArrowUp, Check, Trash2, X } from "lucide-react";
import { type FormEvent, Fragment, type ReactNode, type RefObject, useEffect, useRef, useState } from "react";

import { type Comment, type Doc, replyTo, sendAgain, settle, settleSuggestion, type Suggestion, uncomment } from "../../api/artifacts";
import { btn, focus, press } from "../../components/design";
import { fill, useT } from "../../i18n";
import { diff, find, nthOf, textOf } from "../../lib/doc";
import { when } from "../../lib/format";
import { markdown } from "../../lib/markdown";
import { cn } from "../../lib/utils";

/** What the person points at: the words, and which of the times the text says them. */
export type At = { quote: string; nth: number };
/** The longest quote the server keeps. */
const MAX_QUOTE = 2000;

/** Drawn in the text and not of it: what a suggestion would put, and what only a screen reader hears. */
const NOT_YET = "ins, .sr-only";
const NOT_ITS = `${NOT_YET}, [hidden], [data-copy]`;
/** The words of a piece cut out of the text. */
const wordsOf = (part: DocumentFragment) => {
  for (const e of part.querySelectorAll(NOT_ITS)) e.remove();
  return part.textContent;
};
const texts = (box: HTMLElement): Text[] => {
  const walk = document.createTreeWalker(box, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT, (n) =>
    n instanceof Text ? NodeFilter.FILTER_ACCEPT : (n as Element).matches(NOT_ITS) ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_SKIP,
  );
  const out: Text[] = [];
  while (walk.nextNode()) out.push(walk.currentNode as Text);
  return out;
};

/** `at` as a range of `box`'s text; null when it no longer says it. */
export function rangeOf(box: HTMLElement, at: At): Range | null {
  const all = texts(box);
  const found = find(all.map((t) => t.data).join(""), at.quote, at.nth);
  if (!found) return null;
  const r = document.createRange();
  let pos = 0;
  for (const t of all) {
    const end = pos + t.length;
    if (found[0] >= pos && found[0] < end) r.setStart(t, found[0] - pos);
    if (found[1] > pos && found[1] <= end) {
      r.setEnd(t, found[1] - pos);
      return r;
    }
    pos = end;
  }
  return null;
}

/** What is selected in `box`, and where it ends on the screen; null: nothing. */
export function pointed(box: HTMLElement): (At & { rect: DOMRect }) | null {
  const s = getSelection();
  if (!s?.rangeCount || s.isCollapsed) return null;
  const r = s.getRangeAt(0).cloneRange();
  if (!r.intersectsNode(box)) return null;
  // The selection says where a line ends, its range does not. One that goes past the text (three
  // clicks take the start of what follows) ends with it.
  const whole = box.contains(r.startContainer) && box.contains(r.endContainer);
  if (!box.contains(r.startContainer)) r.setStart(box, 0);
  if (!box.contains(r.endContainer)) r.setEnd(box, box.childNodes.length);
  const part = r.cloneContents();
  // A suggestion's own words are not the document's yet.
  const inside = r.commonAncestorContainer;
  if ((inside instanceof Element ? inside : inside.parentElement)?.closest(NOT_YET)) return null;
  if ([...part.querySelectorAll(NOT_YET)].some((e) => e.textContent)) return null;
  const quote = (whole ? s.toString() : wordsOf(part)).replace(/\s+/g, " ").trim().slice(0, MAX_QUOTE);
  if (!quote) return null;
  const before = document.createRange();
  before.selectNodeContents(box);
  before.setEnd(r.startContainer, r.startOffset);
  const text = texts(box).map((t) => t.data).join("");
  const rects = r.getClientRects();
  return { quote, nth: nthOf(text, quote, wordsOf(before.cloneContents()).length), rect: rects[rects.length - 1] ?? r.getBoundingClientRect() };
}

/** Colours what is commented on (`all`), what has a suggestion (`changes`) and what is open now
 * (`now`), without touching the text. `drawn`: goes up when the text is drawn again. A browser without
 * it (before 2025) shows the panel all the same. */
export function useMarks(box: RefObject<HTMLElement | null>, drawn: string, all: At[], changes: At[], now: At[]) {
  const key = JSON.stringify([all, changes, now]);
  useEffect(() => {
    if (!("highlights" in CSS) || !box.current) return;
    const [every, to, one] = JSON.parse(key) as [At[], At[], At[]];
    const el = box.current;
    const ranges = (x: At[]) => x.flatMap((a) => (a.quote && rangeOf(el, a)) || []);
    CSS.highlights.set("comment", new Highlight(...ranges(every)));
    CSS.highlights.set("suggest", new Highlight(...ranges(to)));
    const open = new Highlight(...ranges(one));
    open.priority = 1;
    CSS.highlights.set("comment-now", open);
    return () => {
      CSS.highlights.delete("comment");
      CSS.highlights.delete("suggest");
      CSS.highlights.delete("comment-now");
    };
  }, [box, drawn, key]);
}

/** A box to write to Clio in: Ctrl + Enter sends too. */
export function Say({
  label,
  yes,
  start,
  onSend,
  onClose,
}: {
  label: string;
  yes: string;
  /** Opened by the person's hand: it takes the focus. */
  start?: boolean;
  /** Whether it went: then the words go. */
  onSend: (text: string) => Promise<boolean>;
  onClose?: () => void;
}) {
  const t = useT();
  const [text, setText] = useState("");
  const [busy, setBusy] = useState(false);
  const box = useRef<HTMLTextAreaElement>(null);
  useEffect(() => {
    if (start) box.current?.focus({ preventScroll: true });
  }, [start]);
  const go = async (e: { preventDefault: () => void }) => {
    e.preventDefault();
    if (!text.trim() || busy) return;
    setBusy(true);
    if (await onSend(text.trim())) setText("");
    setBusy(false);
  };
  return (
    <form
      onSubmit={(e: FormEvent) => void go(e)}
      className="flex items-end gap-1 rounded-2xl border bg-background p-1 focus-within:border-control dark:bg-bubble"
    >
      <textarea
        ref={box}
        rows={1}
        value={text}
        maxLength={4000}
        aria-label={label}
        placeholder={label}
        onChange={(e) => setText(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Escape" && onClose && !text) onClose();
          if (e.key === "Enter" && (e.ctrlKey || e.metaKey) && !e.nativeEvent.isComposing) void go(e);
        }}
        className="max-h-40 min-w-0 flex-1 resize-none self-center bg-transparent px-2 py-1.5 text-[16px] outline-none [field-sizing:content] placeholder:text-muted-foreground md:text-sm"
      />
      {onClose && (
        <button type="button" aria-label={t.web.cancel} onClick={onClose} className={cn("grid size-8 shrink-0 place-items-center rounded-full text-ink2", press)}>
          <X className="size-4" />
        </button>
      )}
      <button
        type="submit"
        aria-label={yes}
        title={yes}
        disabled={!text.trim() || busy}
        className={cn("grid size-8 shrink-0 place-items-center rounded-full bg-primary text-primary-foreground transition hover:opacity-85 disabled:opacity-40", focus)}
      >
        <ArrowUp className="size-[17px]" strokeWidth={1.8} />
      </button>
    </form>
  );
}

/** One line of a thread. */
function Line({ who, ms, children }: { who: string; ms: number; children: ReactNode }) {
  return (
    <div className="text-sm break-words">
      <p className="mb-0.5 text-[11.5px] text-muted-foreground">
        <b className="font-medium text-foreground">{who}</b> · {when(ms)}
      </p>
      {children}
    </div>
  );
}

const card = (open: boolean) =>
  cn("flex flex-col gap-2.5 rounded-2xl border bg-card p-3.5 transition-colors", open && "border-control shadow-[0_6px_22px_var(--shade)]");

type Act = (what: () => Promise<Doc>) => Promise<boolean>;

function Thread({ doc, c, here, open, act, onOpen }: { doc: Doc; c: Comment; here: boolean; open: boolean; act: Act; onOpen: () => void }) {
  const t = useT().web;
  const w = t.docs;
  const ref = useRef<HTMLElement>(null);
  const [sure, setSure] = useState(false);
  const last = c.replies.at(-1);
  const waits = !c.done && last?.by !== "clio";
  useEffect(() => {
    if (open) ref.current?.scrollIntoView({ block: "nearest" });
  }, [open]);
  return (
    <article
      ref={ref}
      aria-label={fill(w.thread, { n: String(c.id) })}
      className={card(open)}
    >
      <button type="button" onClick={onOpen} className={cn("-m-1 rounded-lg p-1 text-left text-[13px] text-ink2", press)}>
        {c.quote ? (
          <span className="line-clamp-3 border-l-2 border-warning pl-2.5">{c.quote}</span>
        ) : (
          <span className="font-medium">{w.whole}</span>
        )}
        {c.quote && !here && <span className="mt-1 block text-xs text-muted-foreground">{w.moved}</span>}
      </button>
      <Line who={t.you} ms={c.at_ms}>
        <p className="whitespace-pre-wrap">{c.text}</p>
      </Line>
      {c.replies.map((r, n) => (
        <Line key={n} who={r.by === "clio" ? t.clio : t.you} ms={r.at_ms}>
          {r.by === "clio" ? <div className="[&>:last-child]:mb-0">{markdown(r.text)}</div> : <p className="whitespace-pre-wrap">{r.text}</p>}
        </Line>
      ))}
      <div role="status" className="empty:hidden">
        {waits &&
          (doc.working ? (
            <p className="text-[13px] text-ink2 motion-safe:animate-pulse">{w.looking}</p>
          ) : (
            <p className="text-[13px] text-muted-foreground">
              {w.silent}{" "}
              <button type="button" className={cn("rounded underline underline-offset-2", focus)} onClick={() => void act(() => sendAgain(doc.id, c.id))}>
                {w.again}
              </button>
            </p>
          ))}
      </div>
      {(open || last?.by === "clio") && !c.done && (
        <Say label={w.reply} yes={w.send} onSend={(text) => act(() => replyTo(doc.id, c.id, text))} />
      )}
      <div className="-mb-1 flex items-center gap-1">
        {sure ? (
          <>
            <button type="button" className={cn(btn("d"), "px-3 py-1.5 text-[13px]")} onClick={() => void act(() => uncomment(doc.id, c.id))}>
              {w.remove}
            </button>
            <button type="button" className={cn(btn("g"), "px-3 py-1.5 text-[13px]")} onClick={() => setSure(false)}>
              {t.cancel}
            </button>
          </>
        ) : (
          <>
            <button type="button" className={cn(btn("g"), "gap-1.5 py-1 text-[13px]")} onClick={() => void act(() => settle(doc.id, c.id, !c.done))}>
              <Check className="size-4" aria-hidden="true" />
              {c.done ? w.reopen : w.settle}
            </button>
            <button type="button" aria-label={w.remove} title={w.remove} onClick={() => setSure(true)} className={cn("ml-auto grid size-8 place-items-center rounded-lg text-muted-foreground", press)}>
              <Trash2 className="size-4" strokeWidth={1.7} />
            </button>
          </>
        )}
      </div>
    </article>
  );
}

/** A change someone proposed: what it takes and what it puts, for the person to say. */
function Suggested({ doc, s, open, act, onOpen }: { doc: Doc; s: Suggestion; open: boolean; act: Act; onOpen: () => void }) {
  const t = useT().web;
  const w = t.docs;
  const ref = useRef<HTMLElement>(null);
  useEffect(() => {
    if (open) ref.current?.scrollIntoView({ block: "nearest" });
  }, [open]);
  const parts = diff(s.old, s.new).filter((c) => c.kind !== "same");
  // Only its look changes (bold, a heading): the marks say how.
  const same = textOf(s.old) === textOf(s.new);
  return (
    <article ref={ref} aria-label={fill(w.suggestion, { n: String(s.id) })} className={card(open)}>
      <Line who={s.by === "clio" ? t.clio : t.you} ms={s.at_ms}>
        <button type="button" onClick={onOpen} className={cn("-m-1 block w-full rounded-lg p-1 text-left whitespace-pre-line", press)}>
          {parts.map((c, n) => {
            const Tag = c.kind === "add" ? "ins" : "del";
            return (
              <Fragment key={n}>
                <span className="sr-only">{c.kind === "add" ? w.added : w.taken}: </span>
                <Tag
                  className={cn(
                    "line-clamp-6 border-l-2 pl-2.5 not-last:mb-1.5",
                    c.kind === "add" ? "border-success decoration-success underline-offset-2" : "border-seal text-muted-foreground",
                  )}
                >
                  {same ? c.raw : textOf(c.raw)}
                </Tag>
              </Fragment>
            );
          })}
        </button>
      </Line>
      {s.gone && <p className="text-xs text-muted-foreground">{w.moved}</p>}
      <div className="-mb-1 flex items-center gap-1.5">
        {!s.gone && (
          <button type="button" className={cn(btn(), "px-3 py-1.5 text-[13px]")} onClick={() => void act(() => settleSuggestion(doc.id, s.id, "accept"))}>
            {w.accept}
          </button>
        )}
        <button type="button" className={cn(btn("g"), "px-3 py-1.5 text-[13px]")} onClick={() => void act(() => settleSuggestion(doc.id, s.id, "drop"))}>
          {w.dismiss}
        </button>
      </div>
    </article>
  );
}

/** What waits on the document: the suggestions, a line for Clio on all of it, the open threads, and the
 * settled, folded. `gone`: the threads whose words the text no longer says. `now`: the one open (`c3`, `s2`). */
export function Threads({
  doc,
  gone,
  now,
  act,
  onOpen,
  onWhole,
}: {
  doc: Doc;
  gone: number[];
  now: string | null;
  act: Act;
  onOpen: (key: string) => void;
  onWhole: (text: string) => Promise<boolean>;
}) {
  const w = useT().web.docs;
  const settled = doc.comments.filter((c) => c.done);
  const one = (c: Comment) => (
    <Thread key={c.id} doc={doc} c={c} here={!gone.includes(c.id)} open={now === `c${c.id}`} act={act} onOpen={() => onOpen(`c${c.id}`)} />
  );
  return (
    <div className="flex flex-col gap-3">
      <Say label={w.wholeAsk} yes={w.send} onSend={onWhole} />
      {doc.suggestions.length > 0 && (
        <section aria-label={fill(w.suggestions, { n: String(doc.suggestions.length) })} className="flex flex-col gap-3">
          <h3 className="px-1 text-[13px] text-muted-foreground">{fill(w.suggestions, { n: String(doc.suggestions.length) })}</h3>
          {doc.suggestions.map((s) => (
            <Suggested key={s.id} doc={doc} s={s} open={now === `s${s.id}`} act={act} onOpen={() => onOpen(`s${s.id}`)} />
          ))}
          {doc.suggestions.length > 1 && (
            <div className="flex flex-wrap gap-1.5">
              {doc.suggestions.some((s) => !s.gone) && (
                <button type="button" className={cn(btn(), "px-3 py-1.5 text-[13px]")} onClick={() => void act(() => settleSuggestion(doc.id, "all", "accept"))}>
                  {w.acceptAll}
                </button>
              )}
              <button type="button" className={cn(btn("g"), "px-3 py-1.5 text-[13px]")} onClick={() => void act(() => settleSuggestion(doc.id, "all", "drop"))}>
                {w.dismissAll}
              </button>
            </div>
          )}
        </section>
      )}
      {!doc.comments.length && !doc.suggestions.length && <p className="px-1 text-[13px] text-muted-foreground">{w.how}</p>}
      {doc.comments.filter((c) => !c.done).map(one)}
      {settled.length > 0 && (
        <details open={settled.some((c) => now === `c${c.id}`) || undefined}>
          <summary className={cn("mb-2 rounded-lg px-1 py-1.5 text-[13px] text-muted-foreground", press)}>
            {fill(w.settled, { n: String(settled.length) })}
          </summary>
          <div className="flex flex-col gap-3">{settled.map(one)}</div>
        </details>
      )}
    </div>
  );
}
