import { ChevronDown, CircleAlert, Hand, KeyRound, ShieldAlert, TriangleAlert } from "lucide-react";

import { useLive } from "../api/client";
import { type PendingItem, PendingSchema, type Row } from "../api/schemas";
import { Alert, AlertDescription, AlertTitle } from "../components/ui/alert";
import { Badge } from "../components/ui/badge";
import { Card, CardContent } from "../components/ui/card";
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

function Item({ item }: { item: PendingItem }) {
  const t = useT().estado.approvals;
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
        <p className="font-mono text-xs text-muted-foreground">{fill(t.how, { id: item.id })}</p>
      </CardContent>
    </Card>
  );
}

/** What waits for the person, each with its whole detail. Read only until phase 5. */
export function Approvals() {
  const t = useT();
  const w = t.estado.approvals;
  const { data, error } = useLive("/api/pending", PendingSchema);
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
              {data.items.map((i) => (
                <Item key={i.id} item={i} />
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
        </>
      )}
    </div>
  );
}
