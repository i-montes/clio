import { ArrowDown, ArrowUp, Clock3, FileText, ListTodo, Paperclip, SlidersHorizontal, Square } from "lucide-react";
import { type FormEvent, Fragment, memo, type ReactNode, useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { flushSync } from "react-dom";
import { Link } from "react-router";
import useSWR from "swr";

import { useDocs } from "../api/artifacts";
import { events, readMessages, send, startNew, stop, useChannels } from "../api/channels";
import { ApiError, useClioState, useLive } from "../api/client";
import { MAIN, type Msg } from "../api/contract";
import { PendingSchema, TasksSchema } from "../api/schemas";
import { AttachedRow, SentFiles, useAttached } from "../components/attach";
import { colorClass, colorOf } from "../components/channel-style";
import { focus, press } from "../components/design";
import { OptionsSheet } from "../components/options";
import { Pictures } from "../components/pictures";
import { SignInCard } from "../components/sign-in-card";
import { useDictation } from "../components/voice/dictation";
import { MicButton, MicDialog, MicPanel, MicWave } from "../components/voice/mic";
import { toast } from "../components/ui/toast";
import { fill, useT } from "../i18n";
import { advance, beginsText, type Draft, ended, filesOf, giveBack, idOf, type Item, joined, lastSeq, newest, openDays, type Page, type Reading, reading, retried, settled } from "../lib/chat";
import { commentOf } from "../lib/doc";
import { dayOf, hour } from "../lib/format";
import { markdown, spoken } from "../lib/markdown";
import { onIt } from "../lib/tasks";
import { cn } from "../lib/utils";
import { useDrafts, useUi } from "../store/ui";
import { headOf, PendingBody, TASKS } from "./approvals";
import { Failed } from "./state/tabs";

/** An approval card of the chat: the item whole from `/api/pending`, answered here or anywhere;
 * nothing once it no longer waits. */
function Card({ id }: { id: string }) {
  const t = useT().web;
  const { data } = useLive("/api/pending", PendingSchema);
  const item = data?.items.find((i) => i.id === id);
  if (!data || !item) return null;
  return (
    <div className="mt-1 mb-6 rounded-[18px] border bg-card p-4 shadow-[0_6px_24px_var(--shade)]">
      <p className="mb-2.5 flex items-center gap-2 text-[13px] font-semibold text-seal">
        <span className="size-2 rounded-full bg-seal" aria-hidden="true" />
        {t.waits}
      </p>
      <h3 className="mb-3 text-[15.5px] leading-snug font-semibold break-words">{headOf(item)}</h3>
      <PendingBody item={item} hours={data.window_hours} rowsClass="max-h-64" code={false} />
    </div>
  );
}

/** Under Clio's answer, before the cards: it is not done until the person says yes. Goes with the last
 * of them. */
function YesLeft({ ids }: { ids: string[] }) {
  const t = useT().web;
  const { data } = useLive("/api/pending", PendingSchema);
  if (!data?.items.some((i) => ids.includes(i.id))) return null;
  return <p className="mb-2 px-1 text-[13px] text-muted-foreground">{t.yesLeft}</p>;
}

const CLIO = "mb-4 w-fit max-w-full rounded-[20px_20px_20px_6px] bg-bubble px-4 py-[11px] break-words md:max-w-[90%]";

/** What a bubble says and its hour, beside it where there is room, or under it; with a `foot`, in its
 * row. */
function Said({ children, ms, className, foot }: { children: ReactNode; ms?: number | null; className?: string; foot?: ReactNode }) {
  return (
    <div className="flex flex-wrap items-end gap-x-3">
      <div className={cn("max-w-full min-w-0 [&>:first-child]:mt-0 [&>:last-child]:mb-0", foot && "basis-full")}>{children}</div>
      {foot}
      {!!ms && <time className={cn("-mb-0.5 ml-auto text-[11px] leading-5 whitespace-nowrap", className)}>{hour(ms)}</time>}
    </div>
  );
}

/** On the message's bubble: the emoji Clio reacted with, or a clock while it waits for its turn (not
 * at once: most wait for nothing). On its edge, so nothing moves when it comes or goes. */
function Mark({ emoji }: { emoji?: string | null }) {
  const t = useT().web;
  const label = emoji ? fill(t.reacted, { emoji }) : t.queued;
  return (
    <span
      key={emoji}
      role="img"
      aria-label={label}
      title={label}
      className={cn(
        "absolute -bottom-3 left-2.5 grid h-6 min-w-7 place-items-center rounded-full border bg-card px-1 text-[13px] leading-none text-ink2",
        emoji ? "motion-safe:animate-pop" : "animate-late",
      )}
    >
      {emoji ?? <Clock3 className="size-3.5" strokeWidth={1.9} aria-hidden="true" />}
    </span>
  );
}

/** One line of the conversation. Kept as drawn while it is the same: its Markdown is read once, not
 * at every key the person types. `fresh`: it has just come. */
const Line = memo(function Line({ m, channel, color, fresh }: { m: Item; channel: string; color?: string | null; fresh?: boolean }) {
  const t = useT().web;
  // A session of Clio's own that began, with no words, is nothing of the person's.
  if (m.role === "separator") return m.text ? <p className="mt-0.5 mb-[18px] text-center text-xs text-muted-foreground">{m.text}</p> : null;
  if (m.role === "note")
    return (
      <p
        role={m.failed ? "alert" : undefined}
        className={cn("mb-4 text-center text-xs", m.failed ? "font-medium text-seal" : "text-muted-foreground")}
      >
        {m.text}
      </p>
    );
  if (m.sign_in) return <SignInCard name={m.sign_in} channel={channel} />;
  if (m.role === "card") return m.card ? <Card id={m.card.pending_id} /> : null;
  if (m.role === "person") {
    const { text: whole, files } = filesOf(m.text ?? "");
    const on = commentOf(whole);
    const text = on?.text ?? whole;
    return (
      <div className="mb-4 flex flex-col items-end">
        <span className="sr-only">{t.you}:</span>
        <SentFiles channel={channel} names={files} />
        <div className={cn("relative max-w-[90%]", !text && "px-4 pb-2")}>
          <div
            className={cn(
              text && "ch-bubble rounded-[20px_20px_6px_20px] px-4 py-[11px] break-words whitespace-pre-wrap",
              text && colorClass(color),
              m.failed && "opacity-60",
            )}
          >
            <Said ms={m.ts} className="text-ink2">
              {text}
              {on && (
                <Link to={`/artifacts/${on.id}#c${on.n}`} className={cn("mt-1 block w-fit rounded text-[13px] underline underline-offset-2", focus)}>
                  {t.docs.see}
                </Link>
              )}
            </Said>
          </div>
          {!m.failed && (m.reaction || (m.client_id && m.turn === undefined)) && <Mark emoji={m.reaction} />}
        </div>
        {m.failed && <span className="mt-1 px-1 text-[11px] text-seal">{t.notSent}</span>}
      </div>
    );
  }
  return (
    <div className={CLIO}>
      <span className="sr-only">{t.clio}: </span>
      <div className={cn(fresh && "motion-safe:animate-arrive")}>
        <Said ms={m.ts} className="text-muted-foreground" foot={!!m.apps?.length && <From apps={m.apps} />}>
          {markdown(m.text ?? "")}
        </Said>
        {m.images?.length ? <Pictures all={m.images} /> : null}
        {m.docs?.map((d) => (
          <DocCard key={d.id} d={d} />
        ))}
        {m.tasks?.map((x) => (
          <TaskCard key={x.id} task={x} />
        ))}
      </div>
    </div>
  );
});

/** What Clio's answer left, which opens: its name, and how it goes now. */
function Left({ to, icon: Icon, title, how, busy }: { to: string; icon: typeof FileText; title: string; how: string; busy?: boolean }) {
  return (
    <Link
      to={to}
      className={cn("mt-2.5 mb-1 flex items-center gap-3 rounded-2xl border bg-background px-3.5 py-3 text-foreground", press)}
    >
      <Icon className="size-5 shrink-0 text-ink2" strokeWidth={1.6} aria-hidden="true" />
      <span className="min-w-0 flex-1">
        <b className="block truncate text-[14.5px] font-medium">{title}</b>
        <span role="status" className={cn("block text-xs text-muted-foreground", busy && "motion-safe:animate-pulse")}>
          {how}
        </span>
      </span>
    </Link>
  );
}

/** A document. While its author has not written it, it says so. */
function DocCard({ d }: { d: { id: string; title: string } }) {
  const w = useT().web.docs;
  const now = useDocs().data?.docs.find((x) => x.id === d.id);
  const how = !now?.writing ? w.openIt : now.working ? w.writing : w.unwritten;
  return <Left to={`/artifacts/${d.id}`} icon={FileText} title={now?.title ?? d.title} how={how} busy={now?.writing && now.working} />;
}

/** A task handed over (S-100): its steps as they go. */
function TaskCard({ task }: { task: { id: string; title: string } }) {
  const w = useT().web.ap;
  const now = useLive(TASKS, TasksSchema).data?.tasks.find((x) => x.id === task.id);
  const on = now?.work && now.state !== "cerrada" ? onIt(now.work, w.work) : null;
  return <Left to={`/approvals/${task.id}`} icon={ListTodo} title={now?.title ?? task.title} how={on ?? (now ? w.states[now.state] : w.seeWork)} busy={!!on} />;
}

type AppKey = keyof ReturnType<typeof useT>["web"]["apps"]["names"];

/** `apps` said in one line, as `words` calls each. */
const listed = (apps: string[], words: Record<AppKey, string>, lang: string) =>
  new Intl.ListFormat(lang, { type: "conjunction" }).format(apps.flatMap((a) => words[a as AppKey] ?? []));

/** Under Clio's answer: the person's apps it came from. */
function From({ apps }: { apps: string[] }) {
  const t = useT().web.apps;
  const lang = useUi((s) => s.lang);
  return <p className="mt-1.5 -mb-0.5 text-[11px] leading-5 text-muted-foreground">{fill(t.from, { apps: listed(apps, t.names, lang) })}</p>;
}

/** Clio works: all the page shows of a turn until its answer comes, whole, in this same place. While
 * she looks in the person's apps, which. */
function Working({ apps, first }: Reading) {
  const t = useT().web;
  const lang = useUi((s) => s.lang);
  const things = listed(apps, t.apps.things, lang);
  return (
    <div role="status" className={cn(CLIO, "flex items-center gap-2 leading-relaxed text-ink2")}>
      {things ? fill(first ? t.apps.knowing : t.apps.reading, { things }) : t.thinking}
      <span className="flex gap-1 pt-1" aria-hidden="true">
        {/* A delay in a class would lose to `animate-dot`, whose `animation` sets it to 0. */}
        {[0, 400, 800].map((d) => (
          <i key={d} style={{ animationDelay: `${d}ms` }} className="size-[5px] rounded-full bg-current opacity-50 motion-safe:animate-dot" />
        ))}
      </span>
    </div>
  );
}

/** Whether the error says the channel is not there. */
const gone = (e: unknown) => e instanceof ApiError && e.status === 404;

const EMPTY: Draft = { text: "" };

/** One channel's conversation: its messages, the running turn as it comes, and the composer. */
/** `narrow`: of Clio's own work, in a panel, a sheet or a page of its own: it is no channel of the
 * person's. `closed`: only to be read. */
export function Conversation({ channel, narrow = false, closed = false }: { channel: string; narrow?: boolean; closed?: boolean }) {
  const words = useT();
  const t = words.web;
  const lang = useUi((s) => s.lang);
  // All that is read of the conversation: the newest page (`page`) joins what was there, so nothing
  // drawn goes away when new turns push it out of that page.
  const [known, setKnown] = useState<Page & { page: Page }>();
  const drawn = useRef<Msg[]>([]);
  const read = useCallback(() => newest((before) => readMessages(channel, before), drawn.current), [channel]);
  const { data, error, mutate } = useSWR(["messages", channel], read, { revalidateOnFocus: false });
  if (data && data !== known?.page) setKnown({ ...joined(known, data), page: data });
  useEffect(() => {
    drawn.current = known?.items ?? [];
  }, [known]);
  const [extra, setExtra] = useState<Item[]>([]);
  const [running, setRunning] = useState(false);
  // Clio's messages of the turn that just ended: told to the screen reader, and they come in.
  const [said, setSaid] = useState<Msg[]>([]);
  const draft = useDrafts((s) => s.drafts[channel]) ?? EMPTY;
  const setDraft = useCallback(
    (change: (d: Draft) => Draft) => {
      const s = useDrafts.getState();
      s.setDraft(channel, change(s.drafts[channel] ?? EMPTY));
    },
    [channel],
  );
  const [far, setFar] = useState(false);
  const [now, setNow] = useState<Reading>({ apps: [], first: false });
  const [options, setOptions] = useState(false);
  const color = colorOf(useChannels().data?.channels.find((c) => c.key === channel));
  const { files, setFiles, add, remove } = useAttached(channel);
  const [over, setOver] = useState(false);
  const picker = useRef<HTMLInputElement>(null);
  const writing = useRef<HTMLTextAreaElement>(null);
  const voice = useDictation(writing);
  const names = files.flatMap((f) => f.name ?? []);
  // All of them up: one still going, or refused, holds the message until it ends or is taken out;
  // so does a dictation.
  const whole = names.length === files.length;
  const can = !voice.busy && whole && (!!draft.text.trim() || names.length > 0);
  // Sent while it listened: it goes once its last words are written.
  const sendsAfter = useRef(false);
  const box = useRef<HTMLDivElement>(null);
  const talk = useRef<HTMLDivElement>(null);
  // Whether the conversation follows its end, and where it was scrolled to.
  const stick = useRef(true);
  const top = useRef(0);
  // `took`: the `client_id`s the events name. `sending`: the last message on its way.
  const live = useRef({ after: null as number | null, running: false, sent: 0, took: new Set<string>() });
  const sending = useRef<Promise<unknown>>(Promise.resolve());
  const poke = useRef(() => {});
  const ready = !!known;
  // Her first day opens with her own hello, before any message: the first one answers it.
  const firstDay = !!useClioState().data?.first_day && channel === MAIN;
  const greets = firstDay && ready && !known.before;
  const setChannel = useUi((s) => s.setChannel);

  // Deleted (a notification of it tapped, or it was open here): the main chat.
  useEffect(() => {
    if (gone(error) && channel !== MAIN && !narrow) setChannel(MAIN);
  }, [error, channel, narrow, setChannel]);

  // The words stay when the person leaves the channel (`useDrafts`); the files do not: it says so.
  const leaving = useRef<Parameters<typeof toast>[0] | null>(null);
  useEffect(() => {
    leaving.current = files.length ? { kind: "error", title: t.files.left, body: t.files.leftSub } : null;
  });
  useEffect(
    () => () => {
      if (leaving.current) toast(leaving.current);
    },
    [],
  );

  // The person writes with no click first: the box has the focus as the channel opens (not on a
  // phone, whose keyboard would cover the conversation), and takes it back with the first letter.
  useEffect(() => {
    if (narrow) return;
    const el = writing.current;
    if (el && !window.matchMedia("(pointer: coarse)").matches) {
      el.focus({ preventScroll: true });
      el.setSelectionRange(el.value.length, el.value.length);
    }
    const key = (e: KeyboardEvent) => {
      if (!e.defaultPrevented && beginsText(e, document.activeElement)) writing.current?.focus({ preventScroll: true });
    };
    document.addEventListener("keydown", key);
    return () => document.removeEventListener("keydown", key);
  }, [narrow]);

  // The channel's events: every second while a turn runs or messages wait (or one was just
  // sent), every 5 s if not, and at once back on the page or on the network.
  useEffect(() => {
    if (!ready) return;
    // The tick that counts, the last one asked for: one whose call hangs (a phone that slept) holds
    // no other. It writes nothing until all its reading is done, so the one in its place reads it again.
    let now = 0;
    let timer = 0;
    const tick = async () => {
      const mine = ++now;
      clearTimeout(timer);
      const l = live.current;
      let more = false;
      try {
        const r = await events(channel, l.after ?? 0);
        if (mine !== now) return;
        // The history has what ended. With that not read (a passing error) the turn's lines stay, and
        // the next tick asks for both again.
        const page = ended(r, l.after) ? await read() : undefined;
        if (mine !== now) return;
        const after = l.after;
        l.after = lastSeq(r.events, after ?? 0);
        for (const e of r.events) e.client_ids?.forEach((id) => l.took.add(id));
        const back = useDrafts.getState().drafts[channel];
        const left = back && settled(back, r.events);
        if (left && left !== back) {
          setDraft(() => left);
          // It had gone, files too.
          if (left.text !== back.text || !left.text) {
            setFiles((fs) => fs.filter((f) => !f.name || !back.failed?.files.includes(f.name)));
          }
        }
        more = !!r.more;
        l.running = r.running || more;
        // All in one frame: the answer comes as the turn's own lines go, and nothing is there twice.
        flushSync(() => {
          if (page) {
            const had = new Set(drawn.current.map((m) => m.id));
            const fresh = page.items.filter((m) => m.role === "clio" && !had.has(m.id));
            if (fresh.length) setSaid(fresh);
            void mutate(page, { revalidate: false });
          }
          setExtra((x) => advance(x, r, after));
          setNow((x) => reading(x, r.events));
          setRunning(l.running);
        });
      } catch (e) {
        // The next tick tries again. A channel deleted since: its messages say so.
        if (mine === now && gone(e)) void mutate();
      }
      const wait = more ? 0 : l.running || Date.now() - l.sent < 10_000 ? 1000 : 5000;
      if (mine === now) timer = window.setTimeout(() => void tick(), wait);
    };
    poke.current = () => void tick();
    void tick();
    const back = () => {
      if (!document.hidden) void tick();
    };
    document.addEventListener("visibilitychange", back);
    window.addEventListener("online", back);
    return () => {
      now = -1;
      poke.current = () => {};
      clearTimeout(timer);
      document.removeEventListener("visibilitychange", back);
      window.removeEventListener("online", back);
    };
  }, [channel, ready, read, mutate, setDraft, setFiles]);

  const items: Item[] = [...(known?.items ?? []), ...extra];
  const last = items[items.length - 1];
  const days = openDays(items);
  const cards = running ? [] : items.filter((m) => m.card);

  const onScroll = useCallback(() => {
    const b = box.current;
    if (!b) return;
    const gap = b.scrollHeight - b.scrollTop - b.clientHeight;
    // Up to read (not up because the text got shorter): nothing takes them down but themselves.
    if (gap > 1 && b.scrollTop < top.current) stick.current = false;
    else if (gap < 40) stick.current = true;
    top.current = b.scrollTop;
    setFar(gap > 180);
  }, []);

  // What comes at the end while it follows it: the conversation is there at once, and glides up to
  // its place from where it was, in the compositor alone.
  const tail = `${last?.id} ${running}`;
  const open = useRef(false);
  useLayoutEffect(() => {
    const [b, el] = [box.current, talk.current];
    if (!b || !el || !stick.current) return;
    // Where a glide that has not ended has it now.
    const at = new DOMMatrix(getComputedStyle(el).transform).m42;
    const was = top.current;
    b.scrollTop = b.scrollHeight;
    top.current = b.scrollTop;
    const by = top.current - was + at;
    if (open.current && by && !window.matchMedia("(prefers-reduced-motion: reduce)").matches)
      el.animate([{ transform: `translateY(${by}px)` }, { transform: "none" }], { duration: 280, easing: "cubic-bezier(.2,.8,.2,1)" });
    open.current = ready;
  }, [tail, ready]);

  // At its end it stays there whatever grows: a card that loads late, the room the
  // attached files take.
  const failed = !!error && !known;
  useEffect(() => {
    const b = box.current;
    if (!b) return;
    const o = new ResizeObserver(() => {
      if (stick.current) b.scrollTop = b.scrollHeight;
      onScroll();
    });
    for (const e of [b, ...b.children]) o.observe(e);
    return () => o.disconnect();
  }, [failed, onScroll]);

  const before = known?.before;
  const earlier = async () => {
    if (!before) return;
    try {
      const r = await readMessages(channel, before);
      stick.current = false;
      const b = box.current;
      const below = b ? b.scrollHeight - b.scrollTop : 0;
      flushSync(() =>
        // Asked for twice, or started over meanwhile: this page has no place.
        setKnown((k) => (k?.before === before ? { ...k, items: [...r.items, ...k.items], before: r.before } : k)),
      );
      // It goes in above: what was on the screen stays there.
      if (b) b.scrollTop = b.scrollHeight - below;
    } catch (e) {
      toast({ kind: "error", title: words.error.title, body: e instanceof Error ? e.message : String(e) });
    }
  };

  const submit = async (e?: FormEvent) => {
    e?.preventDefault();
    if (voice.step.is === "on" && whole) {
      sendsAfter.current = true;
      return voice.press();
    }
    if (!can) return;
    const words = draft.text.trim();
    const text = [words, names.map((n) => `[File: /Adjuntos/${n}]`).join("\n")].filter(Boolean).join("\n\n");
    const id = idOf(draft, words, names);
    setDraft(() => EMPTY);
    setFiles([]);
    stick.current = true;
    setExtra((x) => [...x, { id: `local:${id}`, role: "person", text, ts: Date.now(), client_id: id }]);
    live.current.sent = Date.now();
    // After the one before it, which may be going again: they arrive in the order they were written.
    const sent = sending.current.then(() => retried(() => send(channel, words, id, names)));
    sending.current = sent.catch(() => undefined);
    try {
      await sent;
      live.current.sent = Date.now();
      poke.current();
    } catch (err) {
      // It had arrived: the conversation has it, and what came of it.
      if (live.current.took.has(id)) return;
      setExtra((x) => x.filter((m) => m.id !== `local:${id}`));
      setDraft((d) => giveBack(d, { id, text: words, files: names }));
      setFiles((fs) => [...files, ...fs]);
      const why = err instanceof Error ? err.message : String(err);
      // Another channel is open: nowhere to put its files back.
      const left = files.length && !box.current ? `. ${t.files.left}.` : "";
      toast({ kind: "error", title: t.notSent, body: why + left });
    }
  };

  // The last words are in the box, or were lost: then it stays there for the person to look at.
  useEffect(() => {
    if (!sendsAfter.current || voice.busy) return;
    sendsAfter.current = false;
    if (!voice.trouble?.lost) writing.current?.form?.requestSubmit();
  });

  const halt = async () => {
    try {
      const r = await stop(channel);
      if (!r.stopped && !r.dropped) toast({ kind: "note", title: t.stopLate });
      // What waited is dropped: its messages will not go.
      setExtra((x) => x.filter((m) => !(m.role === "person" && m.turn === undefined)));
    } catch (e) {
      toast({ kind: "error", title: words.error.title, body: e instanceof Error ? e.message : String(e) });
    }
    poke.current();
  };

  const begin = async () => {
    try {
      await startNew(channel);
      stick.current = true;
    } catch (e) {
      toast({ kind: "error", title: words.error.title, body: e instanceof Error ? e.message : String(e) });
    }
    poke.current();
  };

  // With something to show, a reading that failed takes nothing away: the next one brings what is new.
  if (failed)
    return (
      <div className="mx-auto max-w-2xl px-[18px] pt-[62px]">
        <Failed error={error} />
      </div>
    );

  return (
    <div
      className="relative h-full"
      onDragOver={(e) => {
        if (!e.dataTransfer.types.includes("Files")) return;
        e.preventDefault();
        setOver(true);
      }}
      onDragLeave={(e) => {
        if (!e.currentTarget.contains(e.relatedTarget as Node | null)) setOver(false);
      }}
      onDrop={(e) => {
        if (!e.dataTransfer.types.includes("Files")) return;
        e.preventDefault();
        setOver(false);
        add(e.dataTransfer.files);
      }}
    >
      <div
        ref={box}
        onScroll={onScroll}
        className={cn("h-full overflow-y-auto [scrollbar-width:none] md:[scrollbar-width:thin]", narrow ? "pt-3" : "fade-top pt-16")}
      >
        {/* It holds the glide in: what is still under the end makes nothing longer. */}
        <div className={cn("overflow-clip px-3.5", files.length ? "pb-[236px] md:pb-[176px]" : "pb-[164px] md:pb-[104px]", narrow && (files.length ? "pb-[164px]" : "pb-[92px] md:pb-[92px]"))}>
          <div ref={talk} className="mx-auto max-w-2xl text-[15px] md:max-w-3xl">
            {before && (
              <div className="mb-4 flex justify-center">
                <button
                  type="button"
                  className={cn("rounded-2xl border px-3 py-1 text-xs text-ink2", press)}
                  onClick={() => void earlier()}
                >
                  {t.older}
                </button>
              </div>
            )}
            {greets && (
              <div className={CLIO}>
                <span className="sr-only">{t.clio}: </span>
                {markdown(t.greeting)}
              </div>
            )}
            {data && !greets && items.length === 0 && <p className="py-10 text-center text-sm text-muted-foreground">{t.empty}</p>}
            {items.map((m) => (
              <Fragment key={m.id}>
                {days.has(m.id) && !!m.ts && (
                  <p className="mx-auto mt-1 mb-4 w-fit rounded-full bg-soft px-3 py-1 text-xs text-ink2">{dayOf(m.ts, t, lang)}</p>
                )}
                {m === cards[0] && <YesLeft ids={cards.flatMap((c) => c.card?.pending_id ?? [])} />}
                <Line m={m} channel={channel} color={color} fresh={said.some((s) => s.id === m.id)} />
              </Fragment>
            ))}
            {running && <Working {...now} first={now.first || firstDay} />}
          </div>
        </div>
      </div>
      {/* Told once whole: the conversation itself changes when it is read again. */}
      <div aria-live="polite" className="sr-only">
        {said.map((m) => (
          <div key={m.id}>
            {t.clio}: {spoken(m.text ?? "")}
          </div>
        ))}
      </div>
      {far && (
        <button
          type="button"
          aria-label={t.jump}
          onClick={() => {
            stick.current = true;
            box.current?.scrollTo({ top: box.current.scrollHeight, behavior: "smooth" });
          }}
          className={cn(
            "absolute right-4 bottom-[150px] z-10 grid size-[38px] place-items-center rounded-full border bg-card shadow-[0_4px_14px_var(--shade)] transition-colors hover:bg-soft md:bottom-[88px]",
            narrow && "bottom-[76px] md:bottom-[76px]",
            focus,
          )}
        >
          <ArrowDown className="size-[18px]" strokeWidth={1.7} />
        </button>
      )}
      <form hidden={closed} onSubmit={(e) => void submit(e)} className={cn("absolute inset-x-2.5 bottom-[82px] z-10 mx-auto max-w-2xl md:bottom-4 md:max-w-3xl", narrow && "bottom-2.5 md:bottom-2.5")}>
        <input
          ref={picker}
          type="file"
          multiple
          hidden
          onChange={(e) => {
            add(e.target.files ?? []);
            // The same file can be chosen again.
            e.target.value = "";
          }}
        />
        <div
          className={cn(
            "rounded-[22px] border bg-background px-2 py-1.5 shadow-[0_8px_28px_var(--shade)] transition-colors focus-within:border-control hover:border-control dark:bg-bubble",
            over && "border-primary",
          )}
        >
          <AttachedRow files={files} onRemove={remove} />
          <MicPanel v={voice} />
          <div className="flex flex-wrap items-end gap-1">
            <button
              type="button"
              aria-label={t.files.add}
              title={t.files.add}
              onClick={() => picker.current?.click()}
              className={cn("grid size-9 shrink-0 place-items-center rounded-full text-ink2", press)}
            >
              <Paperclip className="size-[18px]" strokeWidth={1.7} />
            </button>
            <textarea
              ref={writing}
              aria-label={t.write}
              placeholder={over ? t.files.drop : voice.busy ? t.voice[voice.step.is === "opening" ? "opening" : voice.ready ? "on" : "preparing"] : t.write}
              rows={1}
              value={draft.text}
              onChange={(e) => setDraft((d) => ({ ...d, text: e.target.value }))}
              onPaste={(e) => {
                // A screenshot or copied files; text copied with a picture of it stays text.
                const pasted = e.clipboardData;
                if (!pasted.files.length || pasted.types.includes("text/plain")) return;
                e.preventDefault();
                add(pasted.files);
              }}
              onKeyDown={(e) => {
                if (e.key !== "Enter" || e.shiftKey || e.nativeEvent.isComposing) return;
                // A phone's keyboard has no Shift + Enter: there Enter is the new line, and the button sends.
                if (e.ctrlKey || e.metaKey || !window.matchMedia("(pointer: coarse)").matches) void submit(e);
              }}
              className={cn(
                "block min-w-0 resize-none self-center bg-transparent px-1 py-1.5 outline-none [field-sizing:content] placeholder:text-muted-foreground",
                // While it listens the text has the row for itself.
                voice.busy ? "order-first basis-full" : "flex-1",
                // Clio's words, not the person's: as much of them in view as fits, before they are sent (S-85).
                "max-h-40",
              )}
            />
            {voice.busy ? (
              <MicWave v={voice} />
            ) : narrow ? null : (
              <button
                type="button"
                onClick={() => setOptions(true)}
                aria-label={t.options}
                title={t.options}
                className={cn("ml-auto grid size-9 shrink-0 place-items-center rounded-full text-ink2", press)}
              >
                <SlidersHorizontal className="size-[18px]" strokeWidth={1.7} />
              </button>
            )}
            <MicButton v={voice} />
            {running && !voice.busy ? (
              <button
                type="button"
                aria-label={t.stop}
                onClick={() => void halt()}
                className={cn(
                  "grid size-9 shrink-0 place-items-center rounded-full bg-primary text-primary-foreground transition hover:opacity-85 active:scale-[.92]",
                  focus,
                )}
              >
                <Square className="size-3.5 fill-current" />
              </button>
            ) : null}
            <button
              type="submit"
              aria-label={t.send}
              // Not `disabled`: sending empties the box, and the button would lose the focus.
              aria-disabled={!can && !(voice.step.is === "on" && whole)}
              className={cn(
                "grid size-9 shrink-0 place-items-center rounded-full bg-primary text-primary-foreground transition aria-disabled:opacity-40 not-aria-disabled:hover:opacity-85 not-aria-disabled:active:scale-[.92]",
                focus,
              )}
            >
              <ArrowUp className="size-[19px]" strokeWidth={1.7} />
            </button>
          </div>
        </div>
      </form>
      <OptionsSheet
        open={options}
        onClose={() => setOptions(false)}
        working={running}
        onNew={last && last.role !== "separator" ? begin : undefined}
      />
      <MicDialog v={voice} />
    </div>
  );
}

/** The Chat tab: the channel the person is in. */
export function Chat() {
  const channel = useUi((s) => s.channel);
  return <Conversation key={channel} channel={channel} />;
}
