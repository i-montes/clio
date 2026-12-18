import { DoorClosed, DoorOpen, Power, ShieldAlert } from "lucide-react";
import { type ReactNode, useState } from "react";

import { useLive } from "../../api/client";
import { BypassSchema, GrantSchema } from "../../api/schemas";
import { Badge } from "../../components/ui/badge";
import { Button } from "../../components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "../../components/ui/card";
import { fill, useT } from "../../i18n";
import { Confirm, useAct } from "../parts/common";
import { when } from "../../lib/format";
import { Failed, Loading, StatePage } from "./tabs";

type History = { head: string; acts: string[] }[];

/** Each window (or bypass): its line, and what was approved under it on opening it. */
function HistoryList({ title, list }: { title: string; list: History }) {
  const t = useT().estado.permissions;
  return (
    <div className="flex flex-col gap-2">
      <h3 className="text-sm font-medium">{title}</h3>
      {list.length === 0 ? (
        <p className="text-sm text-muted-foreground">{t.noneYet}</p>
      ) : (
        <ul className="flex flex-col divide-y rounded-md border">
          {list.map((h, n) => (
            <li key={n}>
              <details>
                <summary className="flex cursor-pointer list-none items-start gap-2 px-3 py-2.5 text-sm">
                  <span className="flex-1 break-words">{h.head}</span>
                  <Badge variant="secondary">{fill(t.acts, { n: String(h.acts.length) })}</Badge>
                </summary>
                <div className="px-3 pb-3">
                  {h.acts.length === 0 ? (
                    <p className="text-sm text-muted-foreground">{t.nothing}</p>
                  ) : (
                    <ul className="flex flex-col gap-1">
                      {h.acts.map((a, i) => (
                        <li key={i} className="font-mono text-xs break-all">
                          {a}
                        </li>
                      ))}
                    </ul>
                  )}
                </div>
              </details>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

function Part({ title, icon: Icon, children }: { title: string; icon: typeof DoorOpen; children: ReactNode }) {
  return (
    <Card>
      <CardHeader>
        <CardTitle className="text-base text-foreground">{title}</CardTitle>
        <Icon className="size-4 text-muted-foreground" />
      </CardHeader>
      <CardContent className="flex flex-col gap-4">{children}</CardContent>
    </Card>
  );
}

/** The permission window and bypass: whether they are open, and what each one approved. */
export function PermissionsPage() {
  const t = useT().estado.permissions;
  const grant = useLive("/api/grant", GrantSchema);
  const bypass = useLive("/api/bypass", BypassSchema);
  const g = grant.data;
  const b = bypass.data;
  const w = useT().delicado;
  const { busy, run } = useAct();
  const [asking, setAsking] = useState(false);
  const refresh = ["/api/grant", "/api/bypass", "/api/state"];
  return (
    <StatePage title={t.title} subtitle={t.subtitle}>
      {grant.error || bypass.error ? (
        <Failed error={grant.error ?? bypass.error} />
      ) : !g || !b ? (
        <Loading />
      ) : (
        <div className="grid gap-4 lg:grid-cols-2 lg:items-start">
          <Part title={t.window} icon={DoorOpen}>
            <div className="flex flex-wrap gap-2">
              <Badge variant={g.open ? "warning" : "secondary"}>
                {g.open ? fill(t.open, { time: when(g.open.ends_ms) }) : t.closed}
              </Badge>
              <Badge variant="outline">{g.hours > 0 ? fill(t.hours, { n: String(g.hours) }) : t.noHours}</Badge>
              {!g.judge && <Badge variant="destructive">{t.judgeOff}</Badge>}
            </div>
            <p className="text-sm text-muted-foreground">{g.line}</p>
            {g.open && (
              <Button
                variant="outline"
                className="w-fit"
                disabled={busy !== null}
                onClick={() => void run("/api/grant/off", {}, refresh)}
              >
                <DoorClosed /> {w.windowClose}
              </Button>
            )}
            <HistoryList title={t.windows} list={g.windows} />
          </Part>
          <Part title={t.bypass} icon={ShieldAlert}>
            <Badge variant={b.on ? "destructive" : "success"}>
              {b.on ? fill(t.on, { time: when(b.on.since_ms) }) : t.off}
            </Badge>
            <p className="text-sm text-muted-foreground">{b.line}</p>
            {b.on ? (
              <Button
                variant="outline"
                className="w-fit"
                disabled={busy !== null}
                onClick={() => void run("/api/bypass", { on: false }, refresh)}
              >
                <Power /> {w.bypassOff}
              </Button>
            ) : b.judge ? (
              <Button variant="destructive" className="w-fit" onClick={() => setAsking(true)}>
                <ShieldAlert /> {w.bypassOn}
              </Button>
            ) : (
              <p className="text-sm text-muted-foreground">{w.bypassJudge}</p>
            )}
            <Confirm
              open={asking}
              onClose={() => setAsking(false)}
              title={w.bypassTitle}
              yes={w.bypassYes}
              destructive
              busy={busy !== null}
              className="max-w-2xl"
              onYes={() => {
                void run("/api/bypass", { on: true }, refresh).then(() => setAsking(false));
              }}
            >
              <p className="text-sm break-words">{b.box}</p>
              <p className="text-sm break-words text-muted-foreground">{b.keeps}</p>
            </Confirm>
            <HistoryList title={t.bypasses} list={b.history} />
          </Part>
        </div>
      )}
    </StatePage>
  );
}
