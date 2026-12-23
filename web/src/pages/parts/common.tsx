import { RotateCcw, Trash2 } from "lucide-react";
import { type ReactNode, useState } from "react";
import useSWR, { useSWRConfig } from "swr";

import { api } from "../../api/client";
import { LinesSchema, type PartRecord, SaidSchema } from "../../api/schemas";
import { Badge } from "../../components/ui/badge";
import { Button } from "../../components/ui/button";
import { Card, CardContent } from "../../components/ui/card";
import { Dialog } from "../../components/ui/dialog";
import { Switch } from "../../components/ui/switch";
import { toast } from "../../components/ui/toast";
import { fill, useT } from "../../i18n";
import { cn } from "../../lib/utils";
import { Failed, Loading, StatePage, TabRow } from "../state/tabs";

const tabs = [
  { to: "/parts", key: "mcp" },
  { to: "/parts/skills", key: "skills" },
  { to: "/parts/auto", key: "auto" },
] as const;

/** A Herramientas page: its tabs, its title and what it holds. */
export function PartsPage(props: {
  title: string;
  subtitle: string;
  aside?: ReactNode;
  children: ReactNode;
}) {
  const t = useT();
  const nav = (
    <TabRow
      label={t.web.tabs.parts}
      items={tabs.map(({ to, key }) => ({ to, label: t.piezas.tabs[key] }))}
    />
  );
  return <StatePage nav={nav} {...props} />;
}

/** A part of «Por su cuenta»; `id` is what the addresses of before land on. */
export function Part({
  id,
  title,
  subtitle,
  children,
}: {
  id: string;
  title: string;
  subtitle: string;
  children: ReactNode;
}) {
  return (
    <section id={id} className="flex scroll-mt-12 flex-col gap-4 border-t pt-6">
      <div className="flex flex-col gap-1">
        <h2 className="text-lg font-semibold">{title}</h2>
        <p className="text-sm text-muted-foreground">{subtitle}</p>
      </div>
      {children}
    </section>
  );
}

const message = (e: unknown) => (e instanceof Error ? e.message : String(e));

/**
 * The person's actions: each is a POST that says what it did, told in a notice; the lists in
 * `refresh` are read again whatever it came to. `failed`: what is told of one that fails, in place
 * of the server's words.
 */
export function useAct(failed?: string) {
  const t = useT().piezas;
  const { mutate } = useSWRConfig();
  const [busy, setBusy] = useState<string | null>(null);
  const run = async (
    path: string,
    body: unknown = {},
    refresh: string[] = [],
  ) => {
    setBusy(path);
    try {
      const r = await api(path, SaidSchema, { method: "POST", body });
      toast({ kind: "ok", title: t.done, body: r.said });
      return true;
    } catch (e) {
      toast({ kind: "error", title: t.failed, body: failed ?? message(e) });
      return false;
    } finally {
      setBusy(null);
      for (const k of refresh) void mutate(k);
    }
  };
  return { busy, run };
}

/** The page's own yes before an action: never the terminal's. */
export function Confirm({
  open,
  onClose,
  title,
  description,
  yes,
  destructive,
  busy,
  onYes,
  children,
  className,
}: {
  open: boolean;
  onClose: () => void;
  title: string;
  description?: ReactNode;
  yes: string;
  destructive?: boolean;
  busy?: boolean;
  onYes: () => void;
  children?: ReactNode;
  className?: string;
}) {
  const t = useT().piezas;
  return (
    <Dialog
      open={open}
      onClose={onClose}
      title={title}
      description={description}
      closeLabel={t.close}
      className={className}
      footer={
        <>
          <Button variant="outline" onClick={onClose}>
            {t.cancel}
          </Button>
          <Button
            variant={destructive ? "destructive" : "default"}
            disabled={busy}
            onClick={onYes}
          >
            {yes}
          </Button>
        </>
      }
    >
      {children}
    </Dialog>
  );
}

/** Lines the command line prints, as they are. */
export function Lines({
  lines,
  className,
}: {
  lines: string[];
  className?: string;
}) {
  return (
    <pre
      className={cn(
        "max-h-[28rem] overflow-auto rounded-md border bg-muted/40 p-3 font-mono text-xs leading-relaxed break-words whitespace-pre-wrap",
        className,
      )}
    >
      {lines.join("\n")}
    </pre>
  );
}

/** The same lines, folded under «Registro»: what the page says in its own words is over it. */
export function Log({ lines }: { lines: string[] }) {
  return (
    <details>
      <summary className="w-fit text-sm text-muted-foreground">{useT().piezas.logs}</summary>
      <Lines lines={lines} className="mt-2" />
    </details>
  );
}

/** `show` and `logs` of a server or a service, read when opened. */
export function ShowDialog({
  open,
  onClose,
  title,
  path,
}: {
  open: boolean;
  onClose: () => void;
  title: string;
  path: string;
}) {
  const t = useT().piezas;
  const { data, error } = useSWR(open ? path : null, (p: string) =>
    api(p, LinesSchema),
  );
  return (
    <Dialog
      open={open}
      onClose={onClose}
      title={title}
      closeLabel={t.close}
      className="max-w-3xl"
    >
      {error ? (
        <Failed error={error} />
      ) : !data ? (
        <Loading />
      ) : (
        <div className="flex min-w-0 flex-col gap-3">
          <Lines lines={data.lines} />
          <h3 className="text-sm font-medium">{t.logs}</h3>
          {data.logs.length ? (
            <Lines lines={data.logs} />
          ) : (
            <p className="text-sm text-muted-foreground">{t.noLogs}</p>
          )}
        </div>
      )}
    </Dialog>
  );
}

/** A dashed card that says the list is empty. */
export const Empty = ({ children }: { children: ReactNode }) => (
  <Card className="border-dashed">
    <CardContent className="py-6 text-center text-sm text-muted-foreground">
      {children}
    </CardContent>
  </Card>
);

/**
 * A skill or a service: on and off, back a version and its removal, as `clio skills` and
 * `clio services` do them. `base` is its address under `/api/parts`.
 */
export function RecordCard({
  r,
  base,
  list,
  removeHelp,
  children,
}: {
  r: PartRecord;
  base: string;
  list: string;
  removeHelp: string;
  children?: ReactNode;
}) {
  const t = useT().piezas;
  const { busy, run } = useAct();
  const [ask, setAsk] = useState<"remove" | "undo" | null>(null);
  const path = `${base}/${encodeURIComponent(r.name)}`;
  return (
    <Card className="gap-3">
      <CardContent className="flex flex-col gap-3">
        <div className="flex items-start justify-between gap-3">
          <div className="flex min-w-0 flex-col gap-1">
            <div className="flex flex-wrap items-center gap-2">
              <span className="font-medium break-all">{r.name}</span>
              <Badge variant={r.enabled ? "success" : "secondary"}>
                {r.enabled ? t.on : t.off}
              </Badge>
              <span className="text-xs text-muted-foreground">
                {fill(t.version, {
                  n: String(r.version),
                  all: String(r.versions),
                })}
              </span>
              {r.failures > 0 && (
                <Badge variant="warning">
                  {fill(t.failures, { n: String(r.failures) })}
                </Badge>
              )}
            </div>
            {r.description && (
              <p className="text-sm text-muted-foreground">{r.description}</p>
            )}
            {!r.enabled && r.off && (
              <p className="text-xs text-muted-foreground">{r.off}</p>
            )}
          </div>
          <Switch
            checked={r.enabled}
            disabled={busy !== null}
            aria-label={r.name}
            onCheckedChange={(on) =>
              void run(`${path}/${on ? "on" : "off"}`, {}, [list])
            }
          />
        </div>
        <div className="flex flex-wrap gap-2">
          {children}
          {r.versions > 1 && (
            <Button variant="outline" size="sm" onClick={() => setAsk("undo")}>
              <RotateCcw /> {t.undo}
            </Button>
          )}
          <Button
            variant="outline"
            size="sm"
            className="text-destructive"
            onClick={() => setAsk("remove")}
          >
            <Trash2 /> {t.remove}
          </Button>
        </div>
      </CardContent>
      <Confirm
        open={ask !== null}
        onClose={() => setAsk(null)}
        title={fill(ask === "undo" ? t.undoTitle : t.removeTitle, {
          name: r.name,
        })}
        description={ask === "undo" ? t.undoHelp : removeHelp}
        yes={ask === "undo" ? t.undo : t.remove}
        destructive={ask === "remove"}
        busy={busy !== null}
        onYes={() => {
          const verb = ask;
          setAsk(null);
          void run(`${path}/${verb}`, {}, [list]);
        }}
      />
    </Card>
  );
}
