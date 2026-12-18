import { Play, Settings2 } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { Link } from "react-router";
import useSWR, { useSWRConfig } from "swr";

import { api, ApiError, useConfig } from "../../api/client";
import { ConfigSchema, JobSchema } from "../../api/schemas";
import { Button } from "../../components/ui/button";
import { Card, CardContent } from "../../components/ui/card";
import { Switch } from "../../components/ui/switch";
import { toast } from "../../components/ui/toast";
import { useT } from "../../i18n";
import { Confirm, PartsPage, useAct } from "./common";

const NOW = "/api/parts/round";

/** `round.connectors` through the settings' own API: a change that asks for a yes gets it here. */
function Connectors() {
  const t = useT().piezas;
  const w = t.round;
  const { data } = useConfig();
  const { mutate } = useSWRConfig();
  const [ask, setAsk] = useState<{ on: boolean; why: string[] } | null>(null);
  const [busy, setBusy] = useState(false);
  const field = data?.sections
    .find((s) => s.id === "round")
    ?.fields.find((f) => f.name === "connectors");
  const send = async (on: boolean, confirm: boolean) => {
    setBusy(true);
    try {
      const body = {
        round: { connectors: on },
        ...(confirm ? { confirm: true } : {}),
      };
      const cfg = await api("/api/config", ConfigSchema, {
        method: "PATCH",
        body,
      });
      await mutate("/api/config", cfg, { revalidate: false });
      setAsk(null);
      toast({ kind: "ok", title: t.done });
    } catch (e) {
      const why =
        e instanceof ApiError
          ? (e.data as { confirm?: string[] } | null)?.confirm
          : undefined;
      if (e instanceof ApiError && e.status === 409 && why) setAsk({ on, why });
      else
        toast({
          kind: "error",
          title: t.failed,
          body: e instanceof Error ? e.message : String(e),
        });
    } finally {
      setBusy(false);
    }
  };
  if (!field) return null;
  return (
    <div className="flex items-start justify-between gap-3">
      <div className="flex flex-col gap-0.5">
        <span className="font-medium">{w.connectors}</span>
        <span className="text-sm text-muted-foreground">
          {w.connectorsHelp}
        </span>
      </div>
      <Switch
        checked={field.value === true}
        disabled={busy}
        aria-label={w.connectors}
        onCheckedChange={(on) => void send(on, false)}
      />
      <Confirm
        open={ask !== null}
        onClose={() => setAsk(null)}
        title={w.confirmTitle}
        yes={w.confirmYes}
        busy={busy}
        onYes={() => ask && void send(ask.on, true)}
      >
        <ul className="flex list-disc flex-col gap-1 pl-5 text-sm">
          {ask?.why.map((l) => (
            <li key={l}>{l}</li>
          ))}
        </ul>
      </Confirm>
    </div>
  );
}

export function PartsRoundPage() {
  const t = useT().piezas;
  const w = t.round;
  const { mutate } = useSWRConfig();
  const { busy, run } = useAct();
  const { data } = useSWR(NOW, (p: string) => api(p, JobSchema), {
    refreshInterval: (d) => (d?.running ? 2000 : 0),
  });
  const running = data?.running ?? false;
  // When the round the page started ends, the Estado's list of rounds is read again.
  const was = useRef(false);
  useEffect(() => {
    if (was.current && !running) {
      if (data?.error)
        toast({ kind: "error", title: t.failed, body: data.error });
      else
        toast({ kind: "ok", title: w.finished, body: data?.said ?? undefined });
      void mutate("/api/rounds");
    }
    was.current = running;
  }, [running, data, mutate, w.finished, t.failed]);
  return (
    <PartsPage title={w.title} subtitle={w.subtitle}>
      <Card>
        <CardContent className="flex flex-col gap-4">
          <div className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
            <div className="flex flex-col gap-0.5">
              <span className="font-medium">{w.now}</span>
              <span className="text-sm text-muted-foreground">
                {running ? w.running : w.nowHelp}
              </span>
            </div>
            <Button
              className="self-start sm:self-center"
              disabled={running || busy !== null}
              onClick={() =>
                void run(`${NOW}/now`, {}, [NOW]).then((ok) => {
                  // Said when it ends, even if it ended before the page saw it running.
                  if (ok) was.current = true;
                })
              }
            >
              <Play /> {w.now}
            </Button>
          </div>
          <Connectors />
          <div className="flex flex-wrap gap-2">
            <Button variant="outline" size="sm" asChild>
              <Link to="/state/round">{w.see}</Link>
            </Button>
            <Button variant="outline" size="sm" asChild>
              <Link to="/settings/round">
                <Settings2 /> {w.settings}
              </Link>
            </Button>
          </div>
        </CardContent>
      </Card>
    </PartsPage>
  );
}
