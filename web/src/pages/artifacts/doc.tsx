import { ArrowLeft, ChevronDown, Eye, FileText, MessageSquare, MessageSquarePlus, PenLine, Share, SquarePen, X } from "lucide-react";
import { Fragment, type RefObject, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Link, useLocation, useNavigate, useParams } from "react-router";

import { comment, deleteDoc, type Doc, renameDoc, restoreDoc, useDoc, writeAgain } from "../../api/artifacts";
import { ApiError } from "../../api/client";
import { Menu } from "../../components/channel-menu";
import { btn, chip, Empty, focus, press } from "../../components/design";
import { sheet } from "../../components/options";
import { Dialog } from "../../components/ui/dialog";
import { toast } from "../../components/ui/toast";
import { fill, useT } from "../../i18n";
import { blocks, diff, spotsOf, swapped } from "../../lib/doc";
import { when } from "../../lib/format";
import { useKeyboard, useMedia } from "../../lib/media";
import { cn } from "../../lib/utils";
import { type DocMode, useUi } from "../../store/ui";
import { Conversation } from "../chat";
import { Failed } from "../state/tabs";
import { type At, pointed, rangeOf, Say, Threads, useMarks } from "./comments";
import { Editor, type Saving, unsavedMode, type Writer } from "./editor";
import { ShareSheet } from "./share";
import { Changes, Version, Versions } from "./versions";

const tool = cn("relative grid size-9 shrink-0 place-items-center rounded-lg text-ink2", press);

/** The title: tapped, it is written over. */
function Title({ title, onSave }: { title: string; onSave: (t: string) => Promise<boolean> }) {
  const w = useT().web.docs;
  const [text, setText] = useState<string | null>(null);
  const cut = useRef(false);
  const look = "font-display text-[28px] leading-tight font-semibold tracking-tight md:text-[32px]";
  if (text === null)
    return (
      <h1 className={cn("mb-1.5", look)}>
        <button type="button" title={w.rename} onClick={() => setText(title)} className={cn("-mx-2 rounded-lg px-2 text-left break-words", press)}>
          {title}
        </button>
      </h1>
    );
  const done = async () => {
    const now = text.trim();
    if (cut.current || !now || now === title || (await onSave(now))) setText(null);
    cut.current = false;
  };
  return (
    <input
      autoFocus
      value={text}
      maxLength={120}
      aria-label={w.rename}
      onChange={(e) => setText(e.target.value)}
      onBlur={() => void done()}
      onKeyDown={(e) => {
        if (e.key === "Escape") cut.current = true;
        if ((e.key === "Enter" && !e.nativeEvent.isComposing) || e.key === "Escape") e.currentTarget.blur();
      }}
      className={cn("-mx-2 mb-1.5 w-full rounded-lg bg-hover px-2", look, focus)}
    />
  );
}

/** The text as it is read. `copy`: another drawing of it is on the screen; this is the one on paper,
 * and the one that is shared. */
function Reader({ body, copy, ref }: { body: string; copy: boolean; ref: RefObject<HTMLDivElement | null> }) {
  const all = useMemo(() => blocks(body), [body]);
  return (
    <div ref={ref} data-copy={copy || undefined} className={cn("doc", copy && "hidden print:block")}>
      {all.map((b, n) => (
        <Fragment key={n}>{b.node}</Fragment>
      ))}
    </div>
  );
}

const headsOf = (box: HTMLElement | null) =>
  [...(box?.querySelectorAll<HTMLElement>("h1, h2, h3, h4") ?? [])].filter((h) => h.textContent.trim() && !h.closest("[hidden], [data-copy], del"));

/** The document's sections at its left, a tick each: near them, their names. From two on, and where
 * there is room beside the text. */
function Sections({ scroller, text, doc }: { scroller: RefObject<HTMLElement | null>; text: RefObject<HTMLElement | null>; doc: unknown }) {
  const w = useT().web.docs;
  const [all, setAll] = useState<{ name: string; deep: boolean }[]>([]);
  const [here, setHere] = useState(0);
  useEffect(() => {
    const box = scroller.current;
    if (!box) return;
    const look = () => {
      const heads = headsOf(text.current);
      const end = box.scrollTop > 0 && box.scrollTop + box.clientHeight >= box.scrollHeight - 2;
      const line = box.getBoundingClientRect().top + 90;
      setHere(end ? heads.length - 1 : Math.max(0, heads.findLastIndex((h) => h.getBoundingClientRect().top <= line)));
    };
    queueMicrotask(() => {
      const heads = headsOf(text.current);
      const top = heads.map((h) => h.nodeName).sort()[0];
      setAll(heads.map((h) => ({ name: h.textContent.trim(), deep: h.nodeName !== top })));
      look();
    });
    box.addEventListener("scroll", look, { passive: true });
    return () => box.removeEventListener("scroll", look);
  }, [scroller, text, doc]);
  if (all.length < 2) return null;
  return (
    <nav aria-label={w.sections} className="group absolute top-1/2 left-2 z-10 hidden -translate-y-1/2 @min-[840px]:block print:hidden">
      <ul className="max-h-[70svh] overflow-y-auto rounded-2xl border border-transparent p-1.5 [scrollbar-width:none] group-hover:border-border group-hover:bg-card group-hover:shadow-[0_8px_28px_var(--shade)] group-has-[:focus-visible]:border-border group-has-[:focus-visible]:bg-card">
        {all.map((s, n) => (
          <li key={n}>
            <button
              type="button"
              aria-label={s.name}
              aria-current={n === here ? "location" : undefined}
              onClick={() =>
                headsOf(text.current)[n]?.scrollIntoView({
                  block: "start",
                  behavior: window.matchMedia("(prefers-reduced-motion: reduce)").matches ? "auto" : "smooth",
                })
              }
              className={cn("flex w-full items-center gap-2.5 rounded-lg px-1.5 py-[5px] text-left", press)}
            >
              <span className="flex w-6 shrink-0" aria-hidden="true">
                <i className={cn("h-0.5 rounded-full", s.deep ? "w-2.5" : "w-4", n === here ? "w-6 bg-foreground" : "bg-muted-foreground/60")} />
              </span>
              <span
                className={cn(
                  "hidden max-w-56 truncate text-[13px] leading-4 group-hover:block group-has-[:focus-visible]:block",
                  s.deep && "pl-3",
                  n === here ? "font-medium" : "text-ink2",
                )}
              >
                {s.name}
              </span>
            </button>
          </li>
        ))}
      </ul>
    </nav>
  );
}

const MODES: DocMode[] = ["edit", "suggest", "view"];
const LOOKS = { edit: PenLine, suggest: SquarePen, view: Eye };

/** One document: written on, read, pointed at, talked about, shared. */
function Document({ doc, onDoc }: { doc: Doc; onDoc: (d: Doc) => void }) {
  const t = useT();
  const w = t.web.docs;
  const navigate = useNavigate();
  const hash = useLocation().hash;
  const wide = useMedia("(min-width: 1280px)");
  const touch = useMedia("(pointer: coarse)");
  const covered = useKeyboard();
  const chosen = useUi((s) => s.docMode);
  const setChosen = useUi((s) => s.setDocMode);
  /** The mode of what could not be saved the last time, until another is chosen. */
  const [left, setLeft] = useState(() => unsavedMode(doc.id));
  // On a touch screen a tap to read would bring the keyboard up.
  const mode = left ?? chosen ?? (touch ? "view" : "edit");
  const [saving, setSaving] = useState<Saving | null>(null);
  const [panel, setPanel] = useState<"versions" | "share" | "delete" | null>(null);
  /** Beside the text: the talk with its author, or its comments and suggestions. */
  const [side, setSide] = useState(false);
  const [tab, setTab] = useState<"chat" | "threads">("chat");
  const [version, setVersion] = useState<number | null>(null);
  /** It could not be saved, and they were leaving: what they do then. */
  const [stuck, setStuck] = useState<{ go: () => void } | null>(null);
  /** The comment (`c3`) or the suggestion (`s2`) that is open. */
  const [now, setNow] = useState<string | null>(null);
  /** What is selected; `say`: a comment on it is being written. */
  const [sel, setSel] = useState<(At & { top: number; left: number; say?: boolean }) | null>(null);
  /** Goes up when the editor draws its text again. */
  const [drawn, setDrawn] = useState(0);
  const redrawn = useCallback(() => setDrawn((n) => n + 1), []);
  const reader = useRef<HTMLDivElement>(null);
  const scroller = useRef<HTMLDivElement>(null);
  const column = useRef<HTMLDivElement>(null);
  /** The text on the screen, however it is drawn. */
  const surface = useRef<HTMLDivElement>(null);
  const writer = useRef<Writer>(null);
  const [bar, setBar] = useState<HTMLElement | null>(null);
  const live = version === null && !doc.writing;
  const editing = live && mode !== "view";

  const act = useCallback(
    async (what: () => Promise<Doc>) => {
      try {
        onDoc(await what());
        return true;
      } catch (e) {
        toast({ kind: "error", title: t.error.title, body: e instanceof Error ? e.message : String(e) });
        return false;
      }
    },
    [onDoc, t],
  );
  /** The same, with what is written saved first: Clio reads the document as it is on the screen. */
  const after = useCallback(
    async (what: () => Promise<Doc>) => {
      if (!writer.current || (await writer.current.flush())) return act(what);
      toast({ kind: "error", title: w.stuck });
      return false;
    },
    [act, w],
  );
  /** Out of the editor, once all is saved; when it cannot be, they choose. */
  const leave = async (go: () => void) => {
    if (!writer.current || (await writer.current.flush())) go();
    else setStuck({ go });
  };
  const turn = (m: DocMode) =>
    void leave(() => {
      setLeft(null);
      setChosen(m);
      setVersion(null);
      setSaving(null);
      setSel(null);
    });

  // What a PDF of it is called.
  useEffect(() => {
    const was = document.title;
    document.title = doc.title;
    return () => {
      document.title = was;
    };
  }, [doc.title]);

  const open = useMemo(() => doc.comments.filter((c) => !c.done), [doc.comments]);
  /** The suggestions read in their place. */
  const changes = useMemo(() => {
    const all = doc.suggestions.filter((s) => !s.gone);
    return mode === "view" && all.length ? diff(doc.body, swapped(doc.body, all)) : null;
  }, [doc.body, doc.suggestions, mode]);
  /** Where each comment and each suggestion is in the text. */
  const spots = useMemo(
    () => [
      ...spotsOf(doc.body, doc.suggestions.filter((s) => !s.gone), (s) => mode === "suggest" && s.by === "person").map(({ s, quote, nth }) => ({
        key: `s${s.id}`,
        quote,
        nth,
      })),
      ...doc.comments.flatMap((c) => (c.quote ? { key: `c${c.id}`, quote: c.quote, nth: c.nth, done: c.done } : [])),
    ],
    [doc.body, doc.suggestions, doc.comments, mode],
  );
  const marks = live ? spots.filter((s) => !("done" in s && s.done)) : [];
  useMarks(
    surface,
    `${drawn} ${mode} ${version} ${doc.rev}`,
    marks.filter((s) => s.key.startsWith("c")),
    // Read, they are drawn in their place.
    changes ? [] : marks.filter((s) => s.key.startsWith("s")),
    !live ? [] : sel?.say ? [sel] : spots.filter((s) => s.key === now),
  );
  const [gone, setGone] = useState<number[]>([]);
  useEffect(() => {
    const el = surface.current;
    if (el && live) setGone(doc.comments.flatMap((c) => (c.quote && !rangeOf(el, c) ? c.id : [])));
  }, [doc.body, doc.comments, live, drawn, mode]);

  const beside = useCallback((which: "chat" | "threads") => {
    setTab(which);
    setSide(true);
  }, []);
  /** Takes the text to where a comment or a suggestion is. */
  const reveal = useCallback(
    (key: string) => {
      const s = spots.find((x) => x.key === key);
      const r = s && surface.current && rangeOf(surface.current, s);
      if (r) r.startContainer.parentElement?.scrollIntoView({ block: "center" });
    },
    [spots],
  );

  // Opened from the comment's message in the chat (`#c3`).
  const arrived = useRef(false);
  useEffect(() => {
    const key = hash.slice(1);
    if (arrived.current || !doc.comments.some((c) => `c${c.id}` === key)) return;
    arrived.current = true;
    queueMicrotask(() => {
      setNow(key);
      beside("threads");
      reveal(key);
    });
  }, [hash, doc.comments, beside, reveal]);

  // What is selected in the text, once the hand rests.
  useEffect(() => {
    if (!live) return;
    const look = () => {
      const [box, at] = [column.current?.getBoundingClientRect(), surface.current && pointed(surface.current)];
      setSel((s) => {
        // While the comment is being written the selection is in its box.
        if (s?.say) return s;
        if (!at || !box) return null;
        return { quote: at.quote, nth: at.nth, top: at.rect.bottom - box.top + 8, left: Math.min(Math.max(at.rect.right - box.left - 60, 0), box.width - 130) };
      });
    };
    document.addEventListener("selectionchange", look);
    return () => document.removeEventListener("selectionchange", look);
  }, [live]);

  const point = async (text: string, at: At) => {
    const last = doc.comments.at(-1)?.id ?? 0;
    const ok = await after(async () => {
      const d = await comment(doc.id, { quote: at.quote, nth: at.nth, text });
      const made = d.comments.findLast((c) => c.id > last);
      if (made) setNow(`c${made.id}`);
      return d;
    });
    if (ok && at.quote) {
      setSel(null);
      getSelection()?.removeAllRanges();
      if (wide) beside("threads");
      else toast({ kind: "ok", title: w.sent });
    }
    return ok;
  };

  const failed = typeof saving === "object" && saving ? saving.failed : null;
  const status = failed
    ? fill(w.notSaved, { why: failed })
    : saving === "saving"
      ? w.saving
      : doc.working && !doc.writing
        ? w.working
        : editing && saving
          ? w.saved
          : "";
  const phone = touch || !wide;
  const waits = open.length + doc.suggestions.length;
  const Mode = LOOKS[mode];
  const v = doc.versions.at(-1);

  // An old one has no conversation any more; one with no text, nothing to comment on.
  const its = !doc.talk ? "threads" : doc.writing ? "chat" : tab;
  const talks = !!doc.talk && !doc.writing;
  const inside = (
    <>
      <div className="flex shrink-0 items-center gap-1.5 px-3.5 pb-2.5 empty:hidden xl:h-[52px] xl:pb-0">
        {talks &&
          (["chat", "threads"] as const).map((k) => (
            <button key={k} type="button" aria-pressed={its === k} className={chip(its === k)} onClick={() => setTab(k)}>
              {w[k]}
              {k === "threads" && waits > 0 && ` · ${waits}`}
            </button>
          ))}
        {wide && (
          <>
            {!talks && <b className="text-sm font-medium">{w[its]}</b>}
            <button type="button" aria-label={w.close} title={w.close} onClick={() => setSide(false)} className={cn(tool, "ml-auto size-8")}>
              <X className="size-4" />
            </button>
          </>
        )}
      </div>
      {its === "chat" && doc.talk ? (
        <div className="min-h-0 flex-1">
          <Conversation key={doc.talk} channel={doc.talk} narrow />
        </div>
      ) : (
        <div className="min-h-0 flex-1 overflow-y-auto px-3.5 pb-4 [scrollbar-width:thin]">
          <Threads
            doc={doc}
            gone={gone}
            now={now}
            act={after}
            onOpen={(key) => {
              setNow(key);
              // The sheet covers the text.
              if (!wide) setSide(false);
              reveal(key);
            }}
            onWhole={(text) => point(text, { quote: "", nth: 0 })}
          />
        </div>
      )}
    </>
  );

  const pill = live && sel && (
    <div
      className={cn("pointer-events-auto z-20 print:hidden", phone ? "w-full" : "absolute")}
      style={phone ? undefined : { top: sel.top, left: sel.say ? 0 : sel.left, right: sel.say ? 0 : undefined }}
    >
      {sel.say ? (
        <div className="mx-auto flex max-w-xl flex-col gap-2 rounded-[20px] border bg-card p-3 shadow-[0_8px_28px_var(--shade)]">
          <p className="line-clamp-2 border-l-2 border-warning pl-2.5 text-[13px] text-ink2">{sel.quote}</p>
          <Say label={w.write} yes={w.send} start onSend={(text) => point(text, sel)} onClose={() => setSel(null)} />
        </div>
      ) : (
        <button
          type="button"
          // The selection stays while it is pressed.
          onPointerDown={(e) => e.preventDefault()}
          onClick={() => setSel({ ...sel, say: true })}
          className={cn(btn("p"), "mx-auto flex shadow-[0_6px_22px_var(--shade)]", phone ? "py-3" : "px-3 py-2")}
        >
          <MessageSquarePlus className="size-4" aria-hidden="true" />
          {w.comment}
        </button>
      )}
    </div>
  );

  return (
    <div className="flex h-full flex-col print:block print:h-auto">
      <div className="z-10 flex h-[62px] shrink-0 items-center gap-0.5 pr-2 pl-[62px] md:h-[52px] md:pr-3 md:pl-4 print:hidden">
        <Link
          to="/artifacts"
          aria-label={w.all}
          title={w.all}
          className={tool}
          onClick={(e) => {
            if (!editing || e.metaKey || e.ctrlKey) return;
            e.preventDefault();
            void leave(() => navigate("/artifacts"));
          }}
        >
          <ArrowLeft className="size-[19px]" strokeWidth={1.7} />
        </Link>
        <span className="flex min-w-0 items-center gap-1.5 text-sm max-md:hidden">
          <FileText className="size-4 shrink-0 text-ink2" strokeWidth={1.7} aria-hidden="true" />
          <span className="truncate font-medium">{doc.title}</span>
        </span>
        <Menu
          label={w.more}
          items={[
            ...(doc.versions.length ? [{ label: w.versions, go: () => setPanel("versions") }] : []),
            { label: w.delete, danger: true, go: () => setPanel("delete") },
          ]}
          className="md:size-9"
        />
        <span role="status" className={cn("min-w-0 flex-1 truncate px-1 text-[12.5px] text-muted-foreground", failed && "text-seal")}>
          {status}
        </span>
        {!doc.writing && (
          <Menu
            label={`${w.mode}: ${w.modes[mode]}`}
            items={MODES.map((m) => ({ label: w.modes[m], on: m === mode, go: () => turn(m) }))}
            className="flex h-9 w-auto items-center gap-1.5 px-2 text-[13.5px] md:h-9 md:w-auto"
          >
            <Mode className="size-[17px]" strokeWidth={1.7} aria-hidden="true" />
            <span className="max-md:hidden">{w.modes[mode]}</span>
            <ChevronDown className="size-3.5 text-muted-foreground max-md:hidden" strokeWidth={1.7} aria-hidden="true" />
          </Menu>
        )}
        {(doc.talk || !doc.writing) && (
          <button
            type="button"
            aria-label={waits ? `${w.talk}, ${fill(w.waiting, { n: String(waits) })}` : w.talk}
            title={w.talk}
            aria-expanded={side}
            onClick={() => setSide((s) => !s)}
            className={cn(tool, side && wide && "bg-chosen text-foreground")}
          >
            <MessageSquare className="size-[18px]" strokeWidth={1.7} />
            {waits > 0 && (
              <span className="absolute top-0.5 right-0.5 grid h-4 min-w-4 place-items-center rounded-full bg-primary px-1 text-[10px] font-semibold text-primary-foreground" aria-hidden="true">
                {waits}
              </span>
            )}
          </button>
        )}
        {live && (
          <button
            type="button"
            aria-label={w.share.title}
            title={w.share.title}
            onClick={() => void leave(() => setPanel("share"))}
            className={cn("flex h-9 shrink-0 items-center gap-1.5 rounded-lg px-2 text-[13.5px] md:ml-1 md:border md:px-3", press)}
          >
            <Share className="size-[17px]" strokeWidth={1.7} aria-hidden="true" />
            <span className="max-md:hidden">{w.share.title}</span>
          </button>
        )}
      </div>
      <div className="flex min-h-0 flex-1 print:block">
        <div className="@container relative min-w-0 flex-1 print:static">
          <div ref={scroller} className="h-full overflow-y-auto px-[18px] pt-4 pb-[150px] [scrollbar-width:thin] md:pt-8 md:pb-24 print:h-auto print:overflow-visible print:p-0">
            <div ref={column} className="relative mx-auto w-full max-w-[680px]">
              <Title key={doc.title} title={doc.title} onSave={(x) => act(() => renameDoc(doc.id, x))} />
              {v && version === null && (
                <p className="mb-6 text-[13px] text-muted-foreground print:invisible">{fill(v.by === "clio" ? w.byClio : w.byYou, { when: when(v.at_ms) })}</p>
              )}
              {doc.writing && (
                <div role="status" className="mt-6 rounded-2xl border bg-card p-5 text-sm">
                  <p className={cn("font-medium", doc.working && "motion-safe:animate-pulse")}>{doc.working ? w.writing : w.unwritten}</p>
                  {doc.working ? (
                    <p className="mt-1 text-muted-foreground">{w.writingSub}</p>
                  ) : (
                    <button type="button" className={cn(btn(), "mt-3")} onClick={() => void act(() => writeAgain(doc.id))}>
                      {w.retry}
                    </button>
                  )}
                </div>
              )}
              {/* Its words tapped open their thread; with the keyboard, the threads themselves do. */}
              <div
                ref={surface}
                onClick={(e) => {
                  const el = surface.current;
                  if (!live || !el || getSelection()?.isCollapsed === false || (e.target as Element).closest("a")) return;
                  const s = marks.find((x) =>
                    [...(rangeOf(el, x)?.getClientRects() ?? [])].some(
                      (r) => e.clientX >= r.left && e.clientX <= r.right && e.clientY >= r.top && e.clientY <= r.bottom,
                    ),
                  );
                  if (!s) return;
                  setNow(s.key);
                  setTab("threads");
                  // Who writes is not taken out of the text.
                  if (!editing) setSide(true);
                }}
              >
                {editing && (
                  <Editor key={mode} doc={doc} suggest={mode === "suggest"} bar={bar} onDrawn={redrawn} onDoc={onDoc} onSaving={setSaving} ref={writer} />
                )}
                {live && changes && (
                  <div className="doc suggested print:hidden">
                    <Changes all={changes} />
                  </div>
                )}
                {version !== null && (
                  <Version
                    doc={doc}
                    n={version}
                    onClose={() => setVersion(null)}
                    onBack={async () => {
                      if (await act(() => restoreDoc(doc.id, version, doc.rev))) setVersion(null);
                    }}
                  />
                )}
                <div hidden={!live}>
                  <Reader body={doc.body} copy={editing || !!changes} ref={reader} />
                </div>
              </div>
              {!phone && pill}
            </div>
          </div>
          <Sections scroller={scroller} text={surface} doc={`${doc.rev} ${drawn} ${mode} ${version}`} />
          <div
            className="pointer-events-none absolute inset-x-3 bottom-[84px] z-10 flex flex-col items-center gap-2 md:bottom-4 print:hidden"
            style={covered ? { bottom: covered + 8 } : undefined}
          >
            {phone && pill}
            <div ref={setBar} hidden={phone && sel?.say} />
          </div>
        </div>
        {wide && side && (
          <aside aria-label={w.talk} className="flex w-[352px] shrink-0 flex-col border-l print:hidden">
            {inside}
          </aside>
        )}
      </div>
      {!wide && (
        <Dialog open={side} onClose={() => setSide(false)} title={w[its]} closeLabel={t.settings.close} className={sheet}>
          <div className="-mx-3.5 -mb-2 flex h-[68svh] flex-col">{inside}</div>
        </Dialog>
      )}
      {panel === "versions" && (
        <Versions
          doc={doc}
          onClose={() => setPanel(null)}
          onPick={(n) => {
            setPanel(null);
            void leave(() => {
              setSel(null);
              setSaving(null);
              setVersion(n);
            });
          }}
        />
      )}
      {panel === "share" && <ShareSheet doc={doc} drawn={reader} onClose={() => setPanel(null)} />}
      <Dialog
        open={stuck !== null}
        onClose={() => setStuck(null)}
        title={w.stuck}
        description={failed ?? ""}
        closeLabel={t.settings.close}
        className={sheet}
        footer={
          <>
            <button
              type="button"
              className={btn("d")}
              onClick={() => {
                writer.current?.drop();
                setSaving(null);
                setStuck(null);
                stuck?.go();
              }}
            >
              {w.drop}
            </button>
            <button type="button" className={btn("p")} onClick={() => setStuck(null)}>
              {w.stay}
            </button>
          </>
        }
      />
      <Dialog
        open={panel === "delete"}
        onClose={() => setPanel(null)}
        title={fill(w.deleteAsk, { title: doc.title })}
        description={w.deleteSub}
        closeLabel={t.settings.close}
        className={sheet}
        footer={
          <>
            <button type="button" className={btn()} onClick={() => setPanel(null)}>
              {t.web.cancel}
            </button>
            <button
              type="button"
              className={btn("d")}
              onClick={() =>
                void deleteDoc(doc.id).then(
                  () => navigate("/artifacts", { replace: true }),
                  (e: unknown) => toast({ kind: "error", title: t.error.title, body: e instanceof Error ? e.message : String(e) }),
                )
              }
            >
              {w.delete}
            </button>
          </>
        }
      />
    </div>
  );
}

export function ArtifactPage() {
  const { id = "" } = useParams();
  const w = useT().web.docs;
  const { data, error, mutate } = useDoc(id);
  const onDoc = useCallback((d: Doc) => void mutate(d, { revalidate: false }), [mutate]);
  if (data && !(error instanceof ApiError && error.status === 404)) return <Document key={id} doc={data} onDoc={onDoc} />;
  if (!error) return null;
  return (
    <div className="mx-auto max-w-2xl px-[18px] pt-[62px]">
      {error instanceof ApiError && error.status === 404 ? (
        <Empty title={w.gone}>
          <Link to="/artifacts" className={btn()}>
            {w.all}
          </Link>
        </Empty>
      ) : (
        <Failed error={error} />
      )}
    </div>
  );
}
