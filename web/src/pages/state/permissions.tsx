import { DoorOpen, ShieldAlert } from "lucide-react";
import { type ReactNode, useState } from "react";

import { useClioState, useLive } from "../../api/client";
import { BypassSchema, GrantSchema } from "../../api/schemas";
import { Opt, press } from "../../components/design";
import { Badge } from "../../components/ui/badge";
import { Card, CardContent, CardHeader, CardTitle } from "../../components/ui/card";
import { Switch } from "../../components/ui/switch";
import { fill, useT } from "../../i18n";
import { when } from "../../lib/format";
import { cn } from "../../lib/utils";
import { Confirm, useAct } from "../parts/common";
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

/** Bypass and the permission window, as `/bypass` and the window's yes leave them. */
function Controls() {
  const t = useT();
  const w = t.web.ap;
  const s = useClioState().data;
  const b = useLive("/api/bypass", BypassSchema).data;
  const { busy, run } = useAct();
  const [asking, setAsking] = useState(false);
  const refresh = ["/api/bypass", "/api/state", "/api/grant"];
  if (!s) return null;
  return (
    <>
      <div className="divide-y border-y">
        <Opt title={w.bypass} sub={s.bypass ? w.bypassOn : b && !b.judge ? t.delicado.bypassJudge : w.bypassOff}>
          <Switch
            aria-label={w.bypass}
            checked={!!s.bypass}
            disabled={busy !== null || (!s.bypass && !b?.judge)}
            onCheckedChange={(on) => (on ? setAsking(true) : void run("/api/bypass", { on: false }, refresh))}
          />
        </Opt>
        <Opt title={w.window} sub={s.window ? fill(w.windowOpen, { time: when(s.window.ends_ms) }) : w.windowClosed}>
          {s.window && (
            <button
              type="button"
              className={cn("rounded-[10px] border px-3.5 py-1.5 text-[13px] font-medium text-ink2", press)}
              disabled={busy !== null}
              onClick={() => void run("/api/grant/off", {}, refresh)}
            >
              {w.close}
            </button>
          )}
        </Opt>
      </div>
      <Confirm
        open={asking && !!b}
        onClose={() => setAsking(false)}
        title={t.delicado.bypassTitle}
        yes={t.delicado.bypassYes}
        destructive
        busy={busy !== null}
        className="max-w-2xl"
        onYes={() => void run("/api/bypass", { on: true }, refresh).then(() => setAsking(false))}
      >
        <p className="text-sm break-words">{b?.box}</p>
        <p className="text-sm break-words text-muted-foreground">{b?.keeps}</p>
      </Confirm>
    </>
  );
}

/** The permission window and bypass: their controls, and what each one approved. */
export function PermissionsPage() {
  const t = useT().estado.permissions;
  const grant = useLive("/api/grant", GrantSchema);
  const bypass = useLive("/api/bypass", BypassSchema);
  const g = grant.data;
  const b = bypass.data;
  return (
    <StatePage title={t.title} subtitle={t.subtitle}>
      <Controls />
      {grant.error || bypass.error ? (
        <Failed error={grant.error ?? bypass.error} />
      ) : !g || !b ? (
        <Loading />
      ) : (
        <div className="grid gap-4 @2xl:grid-cols-2 @2xl:items-start">
          <Part title={t.window} icon={DoorOpen}>
            <div className="flex flex-wrap gap-2">
              <Badge variant={g.open ? "warning" : "secondary"}>
                {g.open ? fill(t.open, { time: when(g.open.ends_ms) }) : t.closed}
              </Badge>
              <Badge variant="outline">{g.hours > 0 ? fill(t.hours, { n: String(g.hours) }) : t.noHours}</Badge>
              {!g.judge && <Badge variant="destructive">{t.judgeOff}</Badge>}
            </div>
            <p className="text-sm text-muted-foreground">{g.line}</p>
            <HistoryList title={t.windows} list={g.windows} />
          </Part>
          <Part title={t.bypass} icon={ShieldAlert}>
            <Badge variant={b.on ? "destructive" : "success"}>
              {b.on ? fill(t.on, { time: when(b.on.since_ms) }) : t.off}
            </Badge>
            <p className="text-sm text-muted-foreground">{b.line}</p>
            <HistoryList title={t.bypasses} list={b.history} />
          </Part>
        </div>
      )}
    </StatePage>
  );
}
