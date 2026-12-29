import { Check, ChevronRight, Circle, CircleDot, Hand, KeyRound, ShieldAlert, TriangleAlert, X } from "lucide-react";
import { type FormEvent, type ReactNode, useState } from "react";
import { useNavigate } from "react-router";
import { useSWRConfig } from "swr";
import type { z } from "zod";

import { useDocs } from "../api/artifacts";
import { send, useChannels } from "../api/channels";
import { api, ApiError, useLive } from "../api/client";
import { MAIN } from "../api/contract";
import {
  ApprovedSchema,
  type Idea,
  IdeaSchema,
  type PendingItem,
  PendingSchema,
  type Row,
  SaidSchema,
  type Task,
  TasksSchema,
} from "../api/schemas";
import { btn, chip, focus, Group, Head, Ring } from "../components/design";
import { Alert, AlertDescription } from "../components/ui/alert";
import { Button } from "../components/ui/button";
import { Dialog } from "../components/ui/dialog";
import { Input } from "../components/ui/input";
import { Label } from "../components/ui/label";
import { toast } from "../components/ui/toast";
import { fill, say, useT } from "../i18n";
import { when } from "../lib/format";
import { aboutOf, onIt, titleOf, waits } from "../lib/tasks";
import { cn } from "../lib/utils";
import { useUi } from "../store/ui";
import { useAct } from "./parts/common";
import { Failed, Loading } from "./state/tabs";

/** An item's rows as the chat's box draws them: the text whole, never cut. */
function Rows({ item, className }: { item: PendingItem; className?: string }) {
  // A secret request is its box above: `what` is the command line's English summary of it.
  if (!item.rows && item.secret) return null;
  if (!item.rows) {
    return (
      <pre
        className={cn(
          "max-h-[32rem] overflow-auto rounded-md border bg-muted/40 p-3 font-mono text-xs leading-relaxed break-words whitespace-pre-wrap",
          className,
        )}
      >
        {item.what}
      </pre>
    );
  }
  return <RowList rows={item.rows} className={className} />;
}

/** The rows of the chat's box: consecutive text rows are one block, so a file reads as the file. */
export function RowList({ rows, className }: { rows: Row[]; className?: string }) {
  const groups: Row[] = [];
  for (const r of rows) {
    const last = groups[groups.length - 1];
    if (r.kind === "text" && last?.kind === "text") last.text += `\n${r.text}`;
    else groups.push({ ...r });
  }
  return (
    <div
      className={cn(
        "flex max-h-[40rem] flex-col gap-1.5 overflow-auto rounded-md border bg-muted/40 p-3 text-sm",
        className,
      )}
    >
      {groups.map((r, n) =>
        r.kind === "text" ? (
          <pre key={n} className="font-mono text-xs leading-relaxed break-words whitespace-pre-wrap">
            {r.text}
          </pre>
        ) : (
          <p
            key={n}
            className={cn(
              "break-words",
              r.kind === "head" && "font-medium",
              r.kind === "label" && "text-muted-foreground",
              r.kind === "warn" && "text-warning",
            )}
          >
            {r.text}
          </p>
        ),
      )}
    </div>
  );
}

type Pending = z.infer<typeof PendingSchema>;

const message = (e: unknown) => (e instanceof Error ? e.message : String(e));

/** What an item is, in one line, for its row and its card in the chat. */
export const headOf = (item: PendingItem) => titleOf(item, say().web.ap);

/** The board with the closed tasks too (Resueltas). */
export const TASKS = "/api/tasks?all=1";

function useRefresh() {
  const { mutate } = useSWRConfig();
  return () => {
    void mutate("/api/pending");
    void mutate("/api/state");
    void mutate(TASKS);
  };
}

/** The person's no: that item is dropped (a secret request, declined). */
function useReject() {
  const t = useT().delicado;
  const refresh = useRefresh();
  return async (id: string) => {
    try {
      const r = await api(`/api/pending/${encodeURIComponent(id)}/reject`, SaidSchema, { method: "POST" });
      toast({ kind: "ok", title: t.rejected, body: r.said });
    } catch (e) {
      toast({ kind: "error", title: t.failed, body: message(e) });
    } finally {
      refresh();
    }
  };
}

/** The yes to `items`, sending back what was shown of each; with `window`, it opens the window. Only a failure is said. */
function useApprove() {
  const w = useT().delicado;
  const refresh = useRefresh();
  return async (items: PendingItem[], window: boolean, always = false) => {
    try {
      const body = { items: items.map((i) => ({ id: i.id, digest: i.digest })), window, always };
      const r = await api("/api/pending/approve", ApprovedSchema, { method: "POST", body });
      for (const d of r.done) {
        const item = items.find((i) => i.id === d.id);
        if (d.error) toast({ kind: "error", title: item ? `${w.failed} · ${headOf(item)}` : w.failed, body: d.error });
      }
      return true;
    } catch (e) {
      const changed = e instanceof ApiError && e.status === 409;
      toast({ kind: "error", title: w.failed, body: changed ? w.changed : message(e) });
      return changed;
    } finally {
      refresh();
    }
  };
}

/** The yes to all of `items` at once, each whole as the chat's box shows it. */
function ApproveDialog({ items, data, onClose }: { items: PendingItem[]; data: Pending; onClose: () => void }) {
  const t = useT();
  const w = t.delicado;
  const approve = useApprove();
  const reject = useReject();
  const [busy, setBusy] = useState(false);
  const suspect = items.some((i) => i.suspect);
  const hours = suspect ? null : data.window_hours;
  const yes = async (window: boolean) => {
    setBusy(true);
    if (await approve(items, window)) onClose();
    setBusy(false);
  };
  const no = async () => {
    setBusy(true);
    for (const i of items) await reject(i.id);
    setBusy(false);
    onClose();
  };
  return (
    <Dialog
      open
      onClose={onClose}
      title={fill(w.confirmAllTitle, { n: String(items.length) })}
      description={w.confirmHelp}
      closeLabel={t.settings.close}
      className="max-w-3xl"
      footer={
        <>
          <Button variant="outline" disabled={busy} onClick={() => void no()}>
            <X /> {w.no}
          </Button>
          {hours && (
            <Button variant="secondary" disabled={busy} onClick={() => void yes(true)}>
              {fill(w.yesWindow, { n: String(hours) })}
            </Button>
          )}
          <Button disabled={busy} onClick={() => void yes(false)}>
            <Check /> {w.yes}
          </Button>
        </>
      }
    >
      <p className="text-sm font-medium">{suspect ? data.yes_says.suspect : data.yes_says.clean}</p>
      <div className="flex max-h-[60vh] flex-col gap-4 overflow-auto">
        {items.map((i, n) => (
          <div key={i.id} className="flex min-w-0 flex-col gap-2">
            <p className="flex flex-wrap items-center gap-2 text-sm">
              <span className="text-muted-foreground">
                {n + 1}/{items.length}
              </span>
              <span className="font-medium">{headOf(i)}</span>
            </p>
            {i.suspect && (
              <Alert variant="destructive">
                <ShieldAlert />
                <AlertDescription>{t.estado.approvals.suspect}</AlertDescription>
              </Alert>
            )}
            <Rows item={i} />
          </div>
        ))}
      </div>
    </Dialog>
  );
}

/** A secret request: a field that only goes in, to `answer_secret` for this id alone. */
function SecretForm({ item }: { item: PendingItem }) {
  const w = useT().delicado;
  const refresh = useRefresh();
  const reject = useReject();
  const [value, setValue] = useState("");
  const [busy, setBusy] = useState(false);
  const send = async (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    try {
      const r = await api(`/api/pending/${encodeURIComponent(item.id)}/secret`, SaidSchema, {
        method: "POST",
        body: { digest: item.digest, value },
      });
      toast({ kind: "ok", title: w.secretSaved, body: r.said });
    } catch (e) {
      toast({
        kind: "error",
        title: w.failed,
        body: e instanceof ApiError && e.status === 409 ? w.changed : message(e),
      });
    } finally {
      setValue("");
      setBusy(false);
      refresh();
    }
  };
  const field = `secret-${item.id}`;
  return (
    <form onSubmit={(e) => void send(e)} className="flex flex-col gap-2">
      <Label htmlFor={field}>{w.secretField}</Label>
      <Input
        id={field}
        type="password"
        autoComplete="off"
        spellCheck={false}
        value={value}
        onChange={(e) => setValue(e.target.value)}
        className="rounded-xl bg-soft"
      />
      <p className="text-xs text-muted-foreground">{fill(w.secretHelp, { dest: item.secret?.dest ?? "" })}</p>
      <div className="flex flex-wrap gap-2">
        <button type="submit" className={btn("p")} disabled={busy || !value}>
          <KeyRound className="size-4" /> {w.answer}
        </button>
        <button type="button" className={btn("g")} disabled={busy} onClick={() => void reject(item.id)}>
          {w.decline}
        </button>
      </div>
    </form>
  );
}

/**
 * An item whole, as the chat's box shows it, and its answers: Aprobar, «Sí, y N h» (where a window
 * would open), «Sí, y no preguntes más por…» (where its yes teaches, S-95) and Rechazar. A yes sends
 * back the digest of what is shown here (S-36). `code`: its id, for `clio approve <id>`; the chat
 * shows none.
 */
export function PendingBody({
  item,
  hours,
  rowsClass,
  code = true,
}: {
  item: PendingItem;
  hours: number | null;
  rowsClass?: string;
  code?: boolean;
}) {
  const t = useT();
  const w = t.web.ap;
  const a = t.estado.approvals;
  const approve = useApprove();
  const reject = useReject();
  const [busy, setBusy] = useState(false);
  const act = async (f: () => Promise<unknown>) => {
    setBusy(true);
    await f();
    setBusy(false);
  };
  const window = item.suspect ? null : hours;
  return (
    <div className="flex min-w-0 flex-col gap-3">
      {item.reason && <p className="text-[13.5px] text-ink2">{item.reason}</p>}
      {item.suspect && (
        <Alert variant="destructive">
          <ShieldAlert />
          <AlertDescription>{a.suspect}</AlertDescription>
        </Alert>
      )}
      {item.keeps && (
        <p className="flex items-start gap-2 text-sm text-muted-foreground">
          <Hand className="mt-0.5 size-4 shrink-0" />
          {fill(a.keeps, { why: item.keeps })}
        </p>
      )}
      {item.secret ? (
        <>
          <dl className="grid grid-cols-[5.5rem_1fr] gap-x-3 gap-y-0.5 text-[13px]">
            <dt className="text-muted-foreground">{a.secretName}</dt>
            <dd className="font-mono break-all">{item.secret.name}</dd>
            <dt className="text-muted-foreground">{a.secretDest}</dt>
            <dd className="font-mono break-all">{item.secret.dest}</dd>
            <dt className="text-muted-foreground">{a.secretWhy}</dt>
            <dd className="break-words">{item.secret.why}</dd>
          </dl>
          <SecretForm item={item} />
        </>
      ) : (
        <>
          <Rows item={item} className={rowsClass} />
          <p className="text-xs text-muted-foreground">
            {t.web.exact} · {code && `${item.id} · `}
            {fill(a.expires, { time: when(item.expires_ms) })}
          </p>
          <div className="flex flex-wrap items-center gap-2">
            <button
              type="button"
              className={btn("p")}
              disabled={busy}
              onClick={() => void act(() => approve([item], false))}
            >
              {w.approve}
            </button>
            {window && (
              <button
                type="button"
                className={btn()}
                disabled={busy}
                onClick={() => void act(() => approve([item], true))}
              >
                {fill(w.yesWindow, { n: String(window) })}
              </button>
            )}
            {item.always && (
              <button
                type="button"
                className={`${btn()} max-w-full text-left wrap-anywhere`}
                disabled={busy}
                onClick={() => void act(() => approve([item], false, true))}
              >
                {fill(w.yesAlways, { what: item.always })}
              </button>
            )}
            <button type="button" className={btn("g")} disabled={busy} onClick={() => void act(() => reject(item.id))}>
              {w.reject}
            </button>
          </div>
        </>
      )}
    </div>
  );
}

/** A row that opens to show what it holds. */
function Fold({
  ring,
  title,
  sub,
  children,
}: {
  ring: Parameters<typeof Ring>[0]["kind"];
  title: string;
  sub: string;
  children: ReactNode;
}) {
  return (
    <details className="group border-b">
      <summary className="-mx-2.5 flex cursor-pointer list-none items-center gap-3.5 rounded-xl px-2.5 py-3.5 transition-colors outline-none hover:bg-hover focus-visible:ring-[3px] focus-visible:ring-ring/60 [&::-webkit-details-marker]:hidden">
        <Ring kind={ring} />
        <span className="min-w-0 flex-1">
          <b className="block text-[15px] leading-snug font-medium break-words">{title}</b>
          <span className="block truncate text-[12.5px] text-muted-foreground">{sub}</span>
        </span>
        <ChevronRight className="size-4 text-muted-foreground transition-transform group-open:rotate-90" />
      </summary>
      <div className="pb-4 pl-[34px]">{children}</div>
    </details>
  );
}

const ringOf: Record<Task["state"], Parameters<typeof Ring>[0]["kind"]> = {
  listo_para_ti: "wait",
  trabajando: "run",
  siguiente: "run",
  detenida: "off",
  resuelta: "ok",
  cerrada: "ok",
};

/** What a task asks, and a button per option: it goes to the task's channel as the person's message. */
function Question({ task, ask }: { task: Task; ask: NonNullable<Task["ask"]> }) {
  const t = useT().web;
  // This question, and its answer's `client_id`: however often it is tapped, it goes once.
  const id = `ask-${task.id}-${task.updated_ms}`;
  const [sent, setSent] = useState("");
  const answer = async (o: string, n: number) => {
    setSent(id);
    try {
      await send(task.channel, `${task.title}: ${o}`, `${id}-${n}`);
      toast({ kind: "ok", title: t.ap.answered, body: o });
    } catch (e) {
      setSent("");
      toast({ kind: "error", title: t.notSent, body: message(e) });
    }
  };
  return (
    <div className="flex flex-col gap-2">
      <p className="font-medium">{ask.question}</p>
      {/* What waits for the person's yes is answered on its item alone, shown whole (S-36). */}
      {!task.pending.length && (
        <div className="flex flex-wrap gap-2">
          {ask.options.map((o, n) => (
            <button
              key={o}
              type="button"
              className={btn(o === ask.recommended ? "p" : undefined)}
              disabled={sent === id}
              onClick={() => void answer(o, n)}
            >
              {o}
              {o === ask.recommended && <span className="font-normal opacity-75">· {t.ap.recommended}</span>}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}

/** The steps of a task that is done apart, and what the look at its result said. */
function Work({ work }: { work: NonNullable<Task["work"]> }) {
  const w = useT().web.ap;
  const Mark = { done: Check, now: CircleDot, next: Circle };
  const said = (title: string, lines: string[]) =>
    lines.length > 0 && (
      <div className="text-[13px]">
        <b className="font-medium">{title}</b>
        <ul className="ml-4 list-disc text-ink2">
          {lines.map((l, n) => (
            <li key={n} className="break-words">
              {l}
            </li>
          ))}
        </ul>
      </div>
    );
  return (
    <>
      {work.steps.length > 0 && (
        <ul className="flex flex-col gap-1">
          {work.steps.map((s, n) => {
            const I = Mark[s.state];
            return (
              <li key={n} className={cn("flex items-start gap-2", s.state !== "now" && "text-muted-foreground")}>
                <I className={cn("mt-[3px] size-3.5 shrink-0", s.state === "now" && "text-seal")} aria-hidden="true" />
                <span className="min-w-0 break-words">
                  {s.text}
                  <span className="sr-only">, {w.stepIs[s.state]}</span>
                </span>
              </li>
            );
          })}
        </ul>
      )}
      {said(w.checked, work.checked)}
      {said(w.unchecked, work.unchecked)}
    </>
  );
}

function TaskRow({ task, name }: { task: Task; name: (k: string) => string }) {
  const w = useT().web.ap;
  const { busy, run } = useAct();
  const navigate = useNavigate();
  const setChannel = useUi((s) => s.setChannel);
  const docs = useDocs().data?.docs;
  const refresh = [TASKS];
  const open = task.state !== "cerrada";
  const at = (verb: string) => `/api/tasks/${encodeURIComponent(task.id)}/${verb}`;
  const on = open && task.work && onIt(task.work, w.work);
  const is = on || (task.due_ms ? fill(w.due, { time: when(task.due_ms) }) : w.states[task.state]);
  const sub = [is, task.channel && name(task.channel)]
    .filter(Boolean)
    .join(" · ");
  return (
    <Fold ring={ringOf[task.state]} title={task.title} sub={sub}>
      <div className="flex flex-col gap-3 text-[13.5px]">
        {task.note && <p className="break-words whitespace-pre-wrap text-ink2">{task.note}</p>}
        {task.ask && <Question task={task} ask={task.ask} />}
        {task.work && <Work work={task.work} />}
        <ul className="flex flex-col gap-0.5 text-[13px] empty:hidden">
          {(task.work ? [] : task.log.slice(-3)).map((e, n) => (
            <li key={n} className="flex gap-3">
              <span className="w-[58px] shrink-0 text-muted-foreground">{when(e.at_ms)}</span>
              <span className="break-words">{e.text}</span>
            </li>
          ))}
        </ul>
        <div className="flex flex-wrap gap-2">
          {task.work && (
            <button type="button" className={btn()} onClick={() => void navigate(`/approvals/${encodeURIComponent(task.id)}`)}>
              {w.seeWork}
            </button>
          )}
          {task.channel && (
            <button
              type="button"
              className={btn()}
              onClick={() => {
                const doc = docs?.find((x) => x.talk === task.channel);
                if (doc) return void navigate(`/artifacts/${encodeURIComponent(doc.id)}`);
                setChannel(task.channel);
                void navigate("/");
              }}
            >
              {w.goChannel}
            </button>
          )}
          {open && (
            <button
              type="button"
              className={btn(task.state === "resuelta" ? "p" : undefined)}
              disabled={busy !== null}
              onClick={() => void run(at("done"), {}, refresh)}
            >
              {task.state === "resuelta" ? w.closeTask : w.done}
            </button>
          )}
          {open && task.state !== "resuelta" && (
            <button
              type="button"
              className={btn("g")}
              disabled={busy !== null}
              onClick={() => void run(at("cancel"), {}, refresh)}
            >
              {w.cancel}
            </button>
          )}
        </div>
      </div>
    </Fold>
  );
}

/** An idea of Clio's (S-85): what she would do is there to read, and «Empezar» has her begin by
 * herself. What she sends or deletes still waits for the person's yes. */
function IdeaRow({ idea }: { idea: Idea }) {
  const t = useT();
  const w = t.web.ideas;
  const { busy, run } = useAct(w.gone);
  const { mutate } = useSWRConfig();
  const channels = useChannels().data?.channels;
  const [starting, setStarting] = useState(false);
  const at = `/api/tasks/ideas/${idea.id}`;
  const start = async () => {
    setStarting(true);
    try {
      const { channel } = await api(`${at}/start`, IdeaSchema, { method: "POST" });
      const name = channel === MAIN ? null : channels?.find((c) => c.key === channel)?.name;
      toast({ kind: "note", title: w.begun, body: name ? fill(w.begunIn, { name }) : w.begunSub });
    } catch (e) {
      toast({ kind: "error", title: t.piezas.failed, body: e instanceof ApiError && e.status === 422 ? e.message : w.gone });
    }
    await mutate(TASKS);
    setStarting(false);
  };
  return (
    <div className="border-b pb-3.5">
      <div className="pt-3.5 pb-2">
        <b className="block text-[15px] leading-snug font-medium break-words">{idea.title}</b>
        <span className="text-[12.5px] break-words text-muted-foreground">{idea.why}</span>
      </div>
      <details className="group/idea mb-3">
        <summary
          className={cn(
            "flex w-fit cursor-pointer list-none items-center gap-1 rounded-lg text-[12.5px] text-ink2 [&::-webkit-details-marker]:hidden",
            focus,
          )}
        >
          {w.more}
          <ChevronRight className="size-3.5 transition-transform group-open/idea:rotate-90" />
        </summary>
        <p className="mt-1.5 text-[13.5px] break-words whitespace-pre-wrap">{idea.prompt}</p>
      </details>
      {idea.on ? (
        <p role="status" className="flex items-center gap-2 text-[13px] text-ink2">
          <Ring kind={idea.on === "working" ? "run" : "off"} />
          {idea.on === "working" ? w.working : w.next}
        </p>
      ) : (
        <div className="flex flex-wrap gap-2">
          <button type="button" className={btn("p")} disabled={starting || busy !== null} onClick={() => void start()}>
            {w.start}
          </button>
          <button type="button" className={btn("g")} disabled={starting || busy !== null} onClick={() => void run(`${at}/hide`, {}, [TASKS])}>
            {w.hide}
          </button>
        </div>
      )}
    </div>
  );
}

/** What Clio no longer asks before (S-95), each with its way back. */
function Learned({ kinds }: { kinds: Pending["learned"] }) {
  const w = useT().web.ap;
  const { busy, run } = useAct();
  return kinds.map((k) => (
    <div key={k.id} className="flex items-center justify-between gap-3 border-b py-2.5">
      <span className="min-w-0 text-[13.5px] break-words">{k.what}</span>
      <button
        type="button"
        className={btn("g")}
        aria-label={`${w.forget}: ${k.what}`}
        disabled={busy !== null}
        onClick={() => void run("/api/learned/forget", { id: k.id }, ["/api/pending"])}
      >
        {w.forget}
      </button>
    </div>
  ));
}

/** A section with nothing: one quiet line. */
const Quiet = ({ children }: { children: string }) => (
  <p className="py-2 text-[13.5px] text-muted-foreground">{children}</p>
);

/**
 * The Tareas tab: what waits for the person (items and tasks), and the tasks by state, filtered by
 * channel. Each section is always there, but Clio's ideas only when she left some; the task made for an
 * approval on screen is not listed.
 */
export function Approvals() {
  const t = useT();
  const w = t.web.ap;
  const pending = useLive("/api/pending", PendingSchema);
  const board = useLive(TASKS, TasksSchema);
  const channels = useChannels().data?.channels;
  const docs = useDocs().data?.docs;
  const [only, setOnly] = useState<string | null>(null);
  const [asking, setAsking] = useState<PendingItem[] | null>(null);
  const error = pending.error ?? board.error;
  const p = pending.data;
  // Without the ones made only for an approval: the item is what the person answers.
  const tasks = board.data?.tasks.filter((x) => !x.aside);
  if (error || !p || !tasks)
    return (
      <>
        <Head title={t.web.tabs.approvals} />
        {error ? <Failed error={error} /> : <Loading />}
      </>
    );

  const name = (k: string) => channels?.find((c) => c.key === k)?.name ?? docs?.find((x) => x.talk === k)?.title ?? k;
  // What a task done apart waits on goes with the channel that asked for it.
  const from = (i: PendingItem) => tasks.find((x) => x.work?.key === i.channel)?.channel ?? i.channel;
  const items = p.items.filter((i) => !only || from(i) === only);
  const shown = tasks.filter((x) => !only || x.channel === only);
  const of = (...s: Task["state"][]) => shown.filter((x) => s.includes(x.state));
  const ready = shown.filter(waits);
  // A task that waits for the yes to something of its own goes with the work in hand, in its place.
  const running = of("trabajando", "siguiente", "listo_para_ti").filter((x) => !waits(x));
  const askable = items.filter((i) => !i.secret);
  const waiting = items.length + ready.length;
  // An idea is of no channel until it is started: they show with every channel's.
  const ideas = only ? [] : (board.data?.suggestions ?? []);
  const used = [...new Set([...p.items.map(from), ...tasks.map((x) => x.channel)])].filter(
    (k): k is string => !!k,
  );
  // shortcut: the last 10 closed tasks only; a page of its own if people want the whole history.
  const resolved = of("resuelta", "cerrada")
    .sort((a, b) => b.updated_ms - a.updated_ms)
    .slice(0, 10);
  const rows = (ts: Task[]) => ts.map((x) => <TaskRow key={x.id} task={x} name={name} />);
  const label = (title: string, n: number) => <Group>{n ? `${title} · ${n}` : title}</Group>;
  const list = (title: string, ts: Task[], none: string) => (
    <>
      {label(title, ts.length)}
      {ts.length ? rows(ts) : <Quiet>{none}</Quiet>}
    </>
  );

  return (
    <>
      <Head title={t.web.tabs.approvals} sub={waiting ? fill(w.sub, { n: String(waiting) }) : w.upToDate} />
      {used.length > 1 && (
        <div
          className="-mx-[18px] mb-1 flex gap-1.5 overflow-x-auto px-[18px] [scrollbar-width:none]"
          role="group"
          aria-label={t.web.channels}
        >
          {[null, ...used].map((k) => (
            <button
              key={k ?? "all"}
              type="button"
              aria-pressed={only === k}
              className={chip(only === k)}
              onClick={() => setOnly(k)}
            >
              {k ? name(k) : w.all}
            </button>
          ))}
        </div>
      )}
      {label(w.waits, waiting)}
      {waiting === 0 && <Quiet>{w.none.waits}</Quiet>}
      {askable.length > 1 && (
        <button type="button" className={cn(btn(), "mt-0.5 mb-1.5 w-full")} onClick={() => setAsking(askable)}>
          {fill(w.approveAll, { n: String(askable.length) })}
        </button>
      )}
      {items.map((i) => (
        <Fold key={i.id} ring="wait" title={headOf(i)} sub={aboutOf(i, w) ?? t.web.waits}>
          <PendingBody item={i} hours={p.window_hours} />
        </Fold>
      ))}
      {rows(ready)}
      {list(w.running, running, w.none.running)}
      {ideas.length > 0 && label(t.web.ideas.title, ideas.length)}
      {ideas.map((x) => (
        <IdeaRow key={x.id} idea={x} />
      ))}
      {list(w.scheduled, of("detenida"), w.none.scheduled)}
      {p.learned.length > 0 && label(w.learned, p.learned.length)}
      <Learned kinds={p.learned} />
      {p.interrupted.length > 0 && (
        <>
          <Group>
            {w.interrupted} · {p.interrupted.length}
          </Group>
          <p className="flex items-start gap-2 py-2 text-[13px] text-muted-foreground">
            <TriangleAlert className="mt-0.5 size-4 shrink-0" /> {t.estado.approvals.interruptedHelp}
          </p>
          {p.interrupted.map((i) => (
            <Fold key={i.id} ring="off" title={w.cut} sub={w.cutSub}>
              <p className="font-mono text-xs break-words">{i.line}</p>
            </Fold>
          ))}
        </>
      )}
      {resolved.length ? (
        <details className="group/done">
          <summary
            className={cn(
              "flex cursor-pointer list-none items-end justify-between rounded-lg [&::-webkit-details-marker]:hidden",
              focus,
            )}
          >
            {label(w.resolved, resolved.length)}
            <ChevronRight className="mb-1.5 size-4 text-muted-foreground transition-transform group-open/done:rotate-90" />
          </summary>
          {rows(resolved)}
        </details>
      ) : (
        list(w.resolved, [], w.none.resolved)
      )}
      {asking && <ApproveDialog items={asking} data={p} onClose={() => setAsking(null)} />}
    </>
  );
}
