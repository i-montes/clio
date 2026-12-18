import {
  ChevronDown,
  CircleAlert,
  ExternalLink,
  Eye,
  ListChecks,
  LogIn,
  LogOut,
  Plus,
  Trash2,
} from "lucide-react";
import { useEffect, useState } from "react";
import { Link } from "react-router";
import useSWR, { useSWRConfig } from "swr";

import { api, useLive } from "../../api/client";
import {
  LoginStateSchema,
  McpAddSchema,
  McpListSchema,
  type McpServer,
  McpShowSchema,
} from "../../api/schemas";
import { Alert, AlertDescription } from "../../components/ui/alert";
import { Badge } from "../../components/ui/badge";
import { Button } from "../../components/ui/button";
import { Card, CardContent } from "../../components/ui/card";
import { Dialog } from "../../components/ui/dialog";
import { Select } from "../../components/ui/select";
import { Switch } from "../../components/ui/switch";
import { toast } from "../../components/ui/toast";
import { fill, useT } from "../../i18n";
import { RowList } from "../approvals";
import { Failed, Loading } from "../state/tabs";
import { Confirm, Empty, PartsPage, ShowDialog, useAct } from "./common";

const LIST = "/api/parts/mcp";
const at = (name: string) => `${LIST}/${encodeURIComponent(name)}`;

/** The tools to confirm, exactly as the server will check them: the yes sends what was shown. */
function Review({
  name,
  open,
  onClose,
}: {
  name: string;
  open: boolean;
  onClose: () => void;
}) {
  const t = useT().piezas;
  const { data, error } = useSWR(open ? at(name) : null, (p: string) =>
    api(p, McpShowSchema),
  );
  const { busy, run } = useAct();
  return (
    <Confirm
      open={open}
      onClose={onClose}
      title={fill(t.mcp.reviewTitle, { name })}
      description={t.mcp.reviewHelp}
      yes={t.mcp.confirm}
      busy={busy !== null || !data?.confirm}
      className="max-w-3xl"
      onYes={() => {
        if (!data?.confirm) return;
        void run(`${at(name)}/confirm`, { digest: data.confirm.digest }, [
          LIST,
          at(name),
        ]).then((ok) => ok && onClose());
      }}
    >
      {error ? (
        <Failed error={error} />
      ) : !data ? (
        <Loading />
      ) : (
        data.confirm && <RowList rows={data.confirm.rows} />
      )}
    </Confirm>
  );
}

/** A sign-in on Clio's side: the page opens its address in a tab of its own and waits. */
function SignIn({
  name,
  open,
  onClose,
}: {
  name: string;
  open: boolean;
  onClose: () => void;
}) {
  const t = useT().piezas;
  const { mutate } = useSWRConfig();
  const { data } = useSWR(
    open ? `${at(name)}/login` : null,
    (p: string) => api(p, LoginStateSchema),
    {
      refreshInterval: (d) => (d && !d.running ? 0 : 1000),
    },
  );
  const ended = data && !data.running && (data.said || data.error);
  useEffect(() => {
    if (ended) void mutate(LIST);
  }, [ended, mutate]);
  return (
    <Dialog
      open={open}
      onClose={onClose}
      title={fill(t.mcp.signInTitle, { name })}
      closeLabel={t.close}
    >
      <div className="flex flex-col gap-3 text-sm">
        {data?.note && (
          <p className="whitespace-pre-wrap text-muted-foreground">
            {data.note}
          </p>
        )}
        {data?.error ? (
          <Alert variant="destructive">
            <CircleAlert />
            <AlertDescription className="whitespace-pre-wrap">
              {data.error}
            </AlertDescription>
          </Alert>
        ) : data?.said ? (
          <p className="whitespace-pre-wrap">{data.said}</p>
        ) : data?.url ? (
          <>
            <Button asChild>
              <a href={data.url} target="_blank" rel="noopener noreferrer">
                <ExternalLink /> {t.mcp.signInOpen}
              </a>
            </Button>
            <p className="text-muted-foreground">{t.mcp.signInHelp}</p>
          </>
        ) : (
          <p className="text-muted-foreground">{t.mcp.signInWait}</p>
        )}
      </div>
    </Dialog>
  );
}

function Server({ s }: { s: McpServer }) {
  const t = useT().piezas;
  const w = t.mcp;
  const { busy, run } = useAct();
  const [open, setOpen] = useState<
    "show" | "review" | "remove" | "signin" | "signout" | null
  >(null);
  const close = () => setOpen(null);
  const flagged = s.tools.some((x) => x.flagged);
  return (
    <Card className="gap-3">
      <CardContent className="flex flex-col gap-3">
        <div className="flex items-start justify-between gap-3">
          <div className="flex min-w-0 flex-col gap-1">
            <div className="flex flex-wrap items-center gap-2">
              <span className="font-medium break-all">{s.name}</span>
              <Badge
                variant={
                  s.on ? "success" : s.confirmed ? "secondary" : "warning"
                }
              >
                {s.state}
              </Badge>
            </div>
            {s.description && (
              <p className="text-sm text-muted-foreground">{s.description}</p>
            )}
            <p className="font-mono text-xs break-all text-muted-foreground">
              {s.source}
            </p>
            {s.hosts && (
              <p className="text-xs break-all text-muted-foreground">
                {w.hosts}: {s.hosts}
              </p>
            )}
          </div>
          <Switch
            checked={s.on}
            disabled={busy !== null || !s.confirmed}
            aria-label={s.name}
            onCheckedChange={(on) =>
              void run(`${at(s.name)}/${on ? "on" : "off"}`, {}, [LIST])
            }
          />
        </div>
        {s.last_error && (
          <Alert variant="destructive">
            <CircleAlert />
            <AlertDescription className="break-words">
              {w.lastError}: {s.last_error}
            </AlertDescription>
          </Alert>
        )}
        {s.tools.length > 0 && (
          <details className="group">
            <summary className="flex w-fit cursor-pointer list-none items-center gap-1.5 text-sm font-medium text-brand hover:underline">
              <ChevronDown className="size-4 transition-transform group-open:rotate-180" />
              {fill(w.tools, { n: String(s.tools.length) })}
            </summary>
            <ul className="mt-3 flex flex-col divide-y rounded-md border">
              {s.tools.map((x) => (
                <li
                  key={x.name}
                  className="flex flex-col gap-2 p-3 sm:flex-row sm:items-center sm:justify-between"
                >
                  <div className="flex min-w-0 flex-col gap-1">
                    <div className="flex flex-wrap items-center gap-2">
                      <span className="font-mono text-sm break-all">
                        {x.name}
                      </span>
                      {x.read_only && (
                        <Badge variant="outline">{w.readOnly}</Badge>
                      )}
                      {x.flagged && (
                        <Badge variant="warning">{w.flagged}</Badge>
                      )}
                    </div>
                    <p className="line-clamp-2 text-xs text-muted-foreground">
                      {x.description}
                    </p>
                  </div>
                  <Select
                    className="w-full shrink-0 sm:w-48"
                    aria-label={x.name}
                    value={x.free ? "allow" : "ask"}
                    disabled={busy !== null}
                    onChange={(e) =>
                      void run(
                        `${at(s.name)}/mode`,
                        { tool: x.name, mode: e.target.value },
                        [LIST],
                      )
                    }
                  >
                    <option value="ask">{w.ask}</option>
                    <option value="allow">{w.allow}</option>
                  </Select>
                </li>
              ))}
            </ul>
          </details>
        )}
        <div className="flex flex-wrap gap-2">
          <Button variant="outline" size="sm" onClick={() => setOpen("show")}>
            <Eye /> {t.show}
          </Button>
          {(!s.confirmed || flagged) && (
            <Button size="sm" onClick={() => setOpen("review")}>
              <ListChecks /> {w.review}
            </Button>
          )}
          {s.signs_in && (
            <>
              <Button
                variant="outline"
                size="sm"
                disabled={busy !== null}
                onClick={() =>
                  void run(`${at(s.name)}/login`).then(
                    (ok) => ok && setOpen("signin"),
                  )
                }
              >
                <LogIn /> {w.signIn}
              </Button>
              <Button
                variant="outline"
                size="sm"
                onClick={() => setOpen("signout")}
              >
                <LogOut /> {w.signOut}
              </Button>
            </>
          )}
          <Button
            variant="outline"
            size="sm"
            className="text-destructive"
            onClick={() => setOpen("remove")}
          >
            <Trash2 /> {t.remove}
          </Button>
        </div>
      </CardContent>
      <ShowDialog
        open={open === "show"}
        onClose={close}
        title={s.name}
        path={at(s.name)}
      />
      <Review name={s.name} open={open === "review"} onClose={close} />
      <SignIn name={s.name} open={open === "signin"} onClose={close} />
      <Confirm
        open={open === "signout"}
        onClose={close}
        title={fill(w.signOutTitle, { name: s.name })}
        description={w.signOutHelp}
        yes={w.signOut}
        destructive
        busy={busy !== null}
        onYes={() => {
          close();
          void run(`${at(s.name)}/logout`, {}, [LIST]);
        }}
      />
      <Confirm
        open={open === "remove"}
        onClose={close}
        title={fill(t.removeTitle, { name: s.name })}
        description={w.removeHelp}
        yes={t.remove}
        destructive
        busy={busy !== null}
        onYes={() => {
          close();
          void run(`${at(s.name)}/remove`, {}, [LIST]);
        }}
      />
    </Card>
  );
}

/** A server of Clio's catalog: adding it sets it aside for the person's yes in Approvals. */
function CatalogEntry({
  name,
  lines,
  installed,
}: {
  name: string;
  lines: string[];
  installed: boolean;
}) {
  const t = useT().piezas;
  const w = t.mcp;
  const { mutate } = useSWRConfig();
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const add = async () => {
    setBusy(true);
    try {
      const r = await api(`${LIST}/add`, McpAddSchema, {
        method: "POST",
        body: { name },
      });
      toast({ kind: "ok", title: t.done, body: r.said });
      void mutate("/api/pending");
      void mutate("/api/state");
    } catch (e) {
      toast({
        kind: "error",
        title: t.failed,
        body: e instanceof Error ? e.message : String(e),
      });
    } finally {
      setBusy(false);
      setOpen(false);
    }
  };
  return (
    <li className="flex flex-col gap-2 p-3 sm:flex-row sm:items-center sm:justify-between">
      <div className="flex min-w-0 flex-col gap-0.5">
        <span className="font-medium">{name}</span>
        {[(lines[0] ?? "").slice(name.length).trim(), ...lines.slice(1)].map(
          (l, n) => (
            <span key={n} className="text-xs break-words text-muted-foreground">
              {l}
            </span>
          ),
        )}
      </div>
      {installed ? (
        <Badge variant="secondary">{w.installed}</Badge>
      ) : (
        <Button
          variant="outline"
          size="sm"
          className="self-start sm:self-center"
          onClick={() => setOpen(true)}
        >
          <Plus /> {w.add}
        </Button>
      )}
      <Confirm
        open={open}
        onClose={() => setOpen(false)}
        title={fill(w.addTitle, { name })}
        description={w.catalogHelp}
        yes={w.add}
        busy={busy}
        onYes={() => void add()}
      >
        <p className="text-sm break-words text-muted-foreground">
          {lines.join(" · ")}
        </p>
      </Confirm>
    </li>
  );
}

export function McpPage() {
  const t = useT().piezas;
  const w = t.mcp;
  const { data, error } = useLive(LIST, McpListSchema);
  return (
    <PartsPage title={w.title} subtitle={w.subtitle}>
      {error ? (
        <Failed error={error} />
      ) : !data ? (
        <Loading />
      ) : (
        <>
          {data.servers.length === 0 ? (
            <Empty>{w.none}</Empty>
          ) : (
            <div className="flex flex-col gap-4">
              {data.servers.map((s) => (
                <Server key={s.name} s={s} />
              ))}
            </div>
          )}
          {data.catalog.length > 0 && (
            <section className="flex flex-col gap-3">
              <div className="flex flex-wrap items-end justify-between gap-2">
                <div className="flex flex-col gap-1">
                  <h2 className="text-lg font-semibold">{w.catalog}</h2>
                  <p className="text-sm text-muted-foreground">
                    {w.catalogHelp}
                  </p>
                </div>
                <Button variant="ghost" size="sm" asChild>
                  <Link to="/approvals">{w.goApprovals}</Link>
                </Button>
              </div>
              <Card className="py-0">
                <ul className="flex flex-col divide-y">
                  {data.catalog.map((c) => (
                    <CatalogEntry key={c.name} {...c} />
                  ))}
                </ul>
              </Card>
            </section>
          )}
        </>
      )}
    </PartsPage>
  );
}
