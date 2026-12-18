import { Check, ChevronDown, CircleAlert, Hand, KeyRound, ShieldAlert, TriangleAlert, X } from "lucide-react";
import { type FormEvent, useState } from "react";
import { useSWRConfig } from "swr";
import type { z } from "zod";

import { api, ApiError, useLive } from "../api/client";
import { ApprovedSchema, type PendingItem, PendingSchema, type Row, SaidSchema } from "../api/schemas";
import { Alert, AlertDescription, AlertTitle } from "../components/ui/alert";
import { Badge } from "../components/ui/badge";
import { Button } from "../components/ui/button";
import { Card, CardContent } from "../components/ui/card";
import { Dialog } from "../components/ui/dialog";
import { Input } from "../components/ui/input";
import { Label } from "../components/ui/label";
import { toast } from "../components/ui/toast";
import { fill, useT } from "../i18n";
import { when } from "../lib/format";
import { cn } from "../lib/utils";
import { Loading } from "./state/tabs";

/** An item's rows as the chat's box draws them: the text whole, never cut. */
function Rows({ item }: { item: PendingItem }) {
  // A secret request is its box above: `what` is the command line's English summary of it.
  if (!item.rows && item.secret) return null;
  if (!item.rows) {
    return (
      <pre className="max-h-[32rem] overflow-auto rounded-md border bg-muted/40 p-3 font-mono text-xs leading-relaxed break-words whitespace-pre-wrap">
        {item.what}
      </pre>
    );
  }
  return <RowList rows={item.rows} />;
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
      className={cn("flex max-h-[40rem] flex-col gap-1.5 overflow-auto rounded-md border bg-muted/40 p-3 text-sm", className)}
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

/** The person's no: that item is dropped (a secret request, declined). */
function useReject() {
  const t = useT().delicado;
  const { mutate } = useSWRConfig();
  return async (id: string) => {
    try {
      const r = await api(`/api/pending/${encodeURIComponent(id)}/reject`, SaidSchema, { method: "POST" });
      toast({ kind: "ok", title: t.rejected, body: r.said });
    } catch (e) {
      toast({ kind: "error", title: t.failed, body: message(e) });
    } finally {
      void mutate("/api/pending");
      void mutate("/api/state");
    }
  };
}

/**
 * The yes to `items`, each whole as the chat's box shows it: «Yes», «Yes, and N h without
 * asking» (only where a window would open) and «No». The yes sends back what was shown.
 */
function ApproveDialog({ items, data, onClose }: { items: PendingItem[]; data: Pending; onClose: () => void }) {
  const t = useT();
  const w = t.delicado;
  const { mutate } = useSWRConfig();
  const reject = useReject();
  const [busy, setBusy] = useState(false);
  const suspect = items.some((i) => i.suspect);
  const hours = suspect ? null : data.window_hours;
  const yes = async (window: boolean) => {
    setBusy(true);
    try {
      const body = { items: items.map((i) => ({ id: i.id, digest: i.digest })), window };
      const r = await api("/api/pending/approve", ApprovedSchema, { method: "POST", body });
      for (const d of r.done) {
        if (d.error) toast({ kind: "error", title: `${w.failed} · ${d.id}`, body: d.error });
        else toast({ kind: "ok", title: `${w.approved} · ${d.id}`, body: d.said });
      }
      if (r.window) toast({ kind: "ok", title: fill(w.windowOpened, { time: when(r.window.ends_ms) }) });
      onClose();
    } catch (e) {
      const changed = e instanceof ApiError && e.status === 409;
      toast({ kind: "error", title: w.failed, body: changed ? w.changed : message(e) });
      if (changed) onClose();
    } finally {
      setBusy(false);
      void mutate("/api/pending");
      void mutate("/api/state");
    }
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
      title={items.length > 1 ? fill(w.confirmAllTitle, { n: String(items.length) }) : w.confirmTitle}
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
              {items.length > 1 && <span className="text-muted-foreground">{n + 1}/{items.length}</span>}
              <Badge variant="warning">{i.class}</Badge>
              <span className="font-mono text-xs text-muted-foreground">{i.id}</span>
            </p>
            {i.reason && <p className="text-sm text-muted-foreground">{i.reason}</p>}
            {i.suspect && (
              <Alert variant="destructive">
                <ShieldAlert />
                <AlertDescription>{t.estado.approvals.suspect}</AlertDescription>
              </Alert>
            )}
            {i.keeps && <p className="text-sm text-muted-foreground">{fill(t.estado.approvals.keeps, { why: i.keeps })}</p>}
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
  const { mutate } = useSWRConfig();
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
      toast({ kind: "error", title: w.failed, body: e instanceof ApiError && e.status === 409 ? w.changed : message(e) });
    } finally {
      setValue("");
      setBusy(false);
      void mutate("/api/pending");
    }
  };
  const field = `secret-${item.id}`;
  return (
    <form onSubmit={(e) => void send(e)} className="flex flex-col gap-2">
      <Label htmlFor={field}>{w.secretField}</Label>
      <div className="flex flex-col gap-2 sm:flex-row">
        <Input
          id={field}
          type="password"
          autoComplete="off"
          spellCheck={false}
          value={value}
          onChange={(e) => setValue(e.target.value)}
        />
        <div className="flex gap-2">
          <Button type="submit" disabled={busy || !value}>
            <KeyRound /> {w.answer}
          </Button>
          <Button type="button" variant="outline" disabled={busy} onClick={() => void reject(item.id)}>
            {w.decline}
          </Button>
        </div>
      </div>
      <p className="text-xs text-muted-foreground">{fill(w.secretHelp, { dest: item.secret?.dest ?? "" })}</p>
    </form>
  );
}

function Item({ item, onApprove }: { item: PendingItem; onApprove: () => void }) {
  const t = useT().estado.approvals;
  const w = useT().delicado;
  const reject = useReject();
  // The chat box's own first line, in Clio's language; a command is itself.
  const head = item.rows?.find((r) => r.kind === "head")?.text;
  return (
    <Card className="gap-3">
      <CardContent className="flex flex-col gap-3">
        <div className="flex flex-wrap items-center gap-2">
          <Badge variant="warning">{item.class}</Badge>
          <span className="font-mono text-xs text-muted-foreground">{item.id}</span>
          <span className="text-xs text-muted-foreground">
            · {fill(t.since, { time: when(item.created_ms) })} · {fill(t.expires, { time: when(item.expires_ms) })}
          </span>
        </div>
        {!item.secret &&
          (head ? (
            <p className="line-clamp-3 text-sm font-medium break-words">{head}</p>
          ) : (
            <p className="line-clamp-3 font-mono text-sm break-all">{item.what}</p>
          ))}
        {item.reason && <p className="text-sm text-muted-foreground">{item.reason}</p>}
        {item.suspect && (
          <Alert variant="destructive">
            <ShieldAlert />
            <AlertDescription>{t.suspect}</AlertDescription>
          </Alert>
        )}
        {item.keeps && (
          <p className="flex items-start gap-2 text-sm text-muted-foreground">
            <Hand className="mt-0.5 size-4 shrink-0" />
            {fill(t.keeps, { why: item.keeps })}
          </p>
        )}
        {item.secret && (
          <div className="grid gap-1 rounded-md border p-3 text-sm sm:grid-cols-[8rem_1fr]">
            <span className="flex items-center gap-1.5 font-medium sm:col-span-2">
              <KeyRound className="size-4" /> {t.secret}
            </span>
            <span className="text-muted-foreground">{t.secretName}</span>
            <span className="font-mono break-all">{item.secret.name}</span>
            <span className="text-muted-foreground">{t.secretDest}</span>
            <span className="font-mono break-all">{item.secret.dest}</span>
            <span className="text-muted-foreground">{t.secretWhy}</span>
            <span className="break-words">{item.secret.why}</span>
          </div>
        )}
        <details className="group">
          <summary className="flex w-fit cursor-pointer list-none items-center gap-1.5 text-sm font-medium text-brand hover:underline">
            <ChevronDown className="size-4 transition-transform group-open:rotate-180" />
            <span className="group-open:hidden">{t.details}</span>
            <span className="hidden group-open:inline">{t.hide}</span>
          </summary>
          <div className="mt-3 flex flex-col gap-2">
            <Rows item={item} />
            <p className="text-xs text-muted-foreground">
              {t.run}: <span className="font-mono">{item.run}</span> · {item.tool}
            </p>
          </div>
        </details>
        {item.secret ? (
          <SecretForm item={item} />
        ) : (
          <div className="flex flex-col-reverse gap-2 sm:flex-row sm:justify-end">
            <Button variant="outline" onClick={() => void reject(item.id)}>
              <X /> {w.reject}
            </Button>
            <Button onClick={onApprove}>
              <Check /> {w.approve}
            </Button>
          </div>
        )}
        <p className="font-mono text-xs text-muted-foreground">{fill(t.how, { id: item.id })}</p>
      </CardContent>
    </Card>
  );
}

/** What waits for the person, each with its whole detail, to approve or reject. */
export function Approvals() {
  const t = useT();
  const w = t.estado.approvals;
  const { data, error } = useLive("/api/pending", PendingSchema);
  // What the open question shows, as it was when it opened: the list refreshing underneath never
  // changes what a yes answers (one that changed since is refused by Clio).
  const [asking, setAsking] = useState<PendingItem[] | null>(null);
  const askable = data?.items.filter((i) => !i.secret) ?? [];
  return (
    <div className="flex flex-col gap-6">
      <div className="flex flex-col gap-1">
        <h1 className="text-2xl font-semibold tracking-tight">{w.title}</h1>
        <p className="text-sm text-muted-foreground">{w.subtitle}</p>
      </div>
      {error ? (
        <Alert variant="destructive">
          <CircleAlert />
          <AlertTitle>{t.error.title}</AlertTitle>
          <AlertDescription className="break-all">{error instanceof Error ? error.message : String(error)}</AlertDescription>
        </Alert>
      ) : !data ? (
        <Loading />
      ) : (
        <>
          {data.items.length === 0 ? (
            <Card className="border-dashed">
              <CardContent className="py-6 text-center text-sm text-muted-foreground">{w.none}</CardContent>
            </Card>
          ) : (
            <div className="flex flex-col gap-4">
              {askable.length > 1 && (
                <div className="flex justify-end">
                  <Button onClick={() => setAsking(askable)}>
                    <Check /> {fill(t.delicado.approveAll, { n: String(askable.length) })}
                  </Button>
                </div>
              )}
              {data.items.map((i) => (
                <Item key={i.id} item={i} onApprove={() => setAsking([i])} />
              ))}
            </div>
          )}
          {data.interrupted.length > 0 && (
            <div className="flex flex-col gap-2">
              <h2 className="flex items-center gap-2 font-medium">
                <TriangleAlert className="size-4 text-warning" /> {w.interrupted}
              </h2>
              <p className="text-sm text-muted-foreground">{w.interruptedHelp}</p>
              <ul className="flex flex-col gap-1">
                {data.interrupted.map((i) => (
                  <li key={i.id} className="font-mono text-xs break-all">
                    {i.line}
                  </li>
                ))}
              </ul>
            </div>
          )}
          {asking && <ApproveDialog items={asking} data={data} onClose={() => setAsking(null)} />}
        </>
      )}
    </div>
  );
}
