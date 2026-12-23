import {
  CircleAlert,
  CircleCheck,
  Cpu,
  Hand,
  Info,
  Lock,
  type LucideIcon,
  Server,
  ShieldAlert,
  Stethoscope,
  Tag,
  TriangleAlert,
} from "lucide-react";
import type { ReactNode } from "react";
import { Link } from "react-router";

import { useClioState } from "../api/client";
import type { Doctor, State } from "../api/schemas";
import { Alert, AlertDescription, AlertTitle } from "../components/ui/alert";
import { Badge } from "../components/ui/badge";
import { Card, CardContent, CardHeader, CardTitle } from "../components/ui/card";
import { Separator } from "../components/ui/separator";
import { Skeleton } from "../components/ui/skeleton";
import { fill, useT } from "../i18n";
import { StateTabs } from "./state/tabs";

const clock = (ms: number) =>
  new Date(ms).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });

function Tile({
  title,
  icon: Icon,
  children,
}: {
  title: string;
  icon: LucideIcon;
  children: ReactNode;
}) {
  return (
    <Card>
      <CardHeader>
        <CardTitle>{title}</CardTitle>
        <Icon className="size-4 text-muted-foreground" />
      </CardHeader>
      <CardContent className="flex flex-col gap-1.5">{children}</CardContent>
    </Card>
  );
}

const Big = ({ children }: { children: ReactNode }) => (
  <div className="truncate text-xl font-semibold tracking-tight">{children}</div>
);
const Help = ({ children }: { children: ReactNode }) => (
  <p className="text-sm text-muted-foreground">{children}</p>
);

function Tiles({ s }: { s: State }) {
  const t = useT().state;
  const vaultVariant = { open: "success", locked: "warning", stopped: "warning", missing: "secondary" } as const;
  return (
    <div className="grid gap-4 @md:grid-cols-2 @2xl:grid-cols-3">
      <Tile title={t.model} icon={Cpu}>
        <Big>{s.model ?? t.noModel}</Big>
        {s.provider && (
          <Badge variant="secondary" className="font-mono">
            {s.provider}
          </Badge>
        )}
      </Tile>
      <Tile title={t.mode} icon={Server}>
        <Big>{s.mode === "copy" ? t.copy : t.host}</Big>
        <Help>{s.mode === "copy" ? t.copyHelp : t.hostHelp}</Help>
      </Tile>
      <Tile title={t.vault} icon={Lock}>
        <Badge variant={vaultVariant[s.vault]} className="text-sm">
          {t.vaultStates[s.vault]}
        </Badge>
        <Help>{t.vaultHelp[s.vault]}</Help>
      </Tile>
      <Tile title={t.permissions} icon={ShieldAlert}>
        {s.bypass ? (
          <>
            <Badge variant="destructive" className="text-sm">
              {t.bypassOn}
            </Badge>
            <Help>{fill(t.bypassSince, { time: clock(s.bypass.since_ms) })}</Help>
          </>
        ) : s.window ? (
          <>
            <Badge variant="warning" className="text-sm">
              {t.windowOpen}
            </Badge>
            <Help>{fill(t.windowUntil, { time: clock(s.window.ends_ms) })}</Help>
          </>
        ) : (
          <>
            <Badge variant="success" className="text-sm">
              {t.asks}
            </Badge>
            <Help>{t.asksHelp}</Help>
          </>
        )}
      </Tile>
      <Tile title={t.waiting} icon={Hand}>
        <Big>
          <span className={s.waiting > 0 ? "text-brand" : undefined}>{s.waiting}</span>
        </Big>
        <Help>
          {s.waiting > 0 ? (
            <Link to="/approvals" className="underline-offset-4 hover:text-foreground hover:underline">
              {t.waitingSome}
            </Link>
          ) : (
            t.waitingNone
          )}
        </Help>
      </Tile>
      <Tile title={t.version} icon={Tag}>
        <Big>
          <span className="font-mono">{s.version}</span>
        </Big>
      </Tile>
    </div>
  );
}

function DoctorCard({ d }: { d: Doctor | null }) {
  const t = useT().state;
  return (
    <Card>
      <CardHeader>
        <div className="flex flex-col gap-1">
          <CardTitle className="text-base text-foreground">{t.doctor}</CardTitle>
          <Help>{t.doctorHelp}</Help>
        </div>
        <Stethoscope className="size-4 text-muted-foreground" />
      </CardHeader>
      <CardContent className="flex flex-col gap-4">
        {d === null ? (
          <div className="flex flex-col gap-2">
            <Skeleton className="h-6 w-56" />
            <Skeleton className="h-4 w-full max-w-md" />
            <span className="text-sm text-muted-foreground">{t.checking}</span>
          </div>
        ) : (
          <>
            <div className="flex flex-wrap gap-2">
              <Badge variant="success">
                <CircleCheck /> {d.ok} {t.ok}
              </Badge>
              <Badge variant={d.warn ? "warning" : "secondary"}>
                <TriangleAlert /> {d.warn} {t.warn}
              </Badge>
              <Badge variant={d.fail ? "destructive" : "secondary"}>
                <CircleAlert /> {d.fail} {t.fail}
              </Badge>
            </div>
            {d.issues.length === 0 ? (
              <Help>{t.allGood}</Help>
            ) : (
              <ul className="flex flex-col">
                {d.issues.map((i, n) => (
                  <li key={n} className="flex flex-col">
                    {n > 0 && <Separator className="my-3" />}
                    <div className="flex gap-3">
                      {i.level === "fail" ? (
                        <CircleAlert className="mt-0.5 size-4 shrink-0 text-destructive" />
                      ) : (
                        <TriangleAlert className="mt-0.5 size-4 shrink-0 text-warning" />
                      )}
                      <div className="flex min-w-0 flex-col gap-1">
                        <p className="text-sm break-words">{i.msg}</p>
                        {i.hint && (
                          <p className="text-sm break-words text-muted-foreground">{i.hint}</p>
                        )}
                      </div>
                    </div>
                  </li>
                ))}
              </ul>
            )}
          </>
        )}
      </CardContent>
    </Card>
  );
}

/** How Clio stands: her model, mode, vault, permissions, what waits, and the doctor's summary. */
export function Status() {
  const t = useT().state;
  const { data } = useClioState();
  return (
    <div className="flex flex-col gap-6">
      <StateTabs />
      <div className="flex flex-col gap-1">
        <h1 className="text-2xl font-semibold tracking-tight">{t.title}</h1>
        <p className="text-sm text-muted-foreground">{t.subtitle}</p>
      </div>
      {data?.config_error && (
        <Alert variant="destructive">
          <Info />
          <AlertTitle>{t.configError}</AlertTitle>
          <AlertDescription className="break-all">{data.config_error}</AlertDescription>
        </Alert>
      )}
      {data ? (
        <>
          <Tiles s={data} />
          <DoctorCard d={data.doctor} />
        </>
      ) : (
        <div className="grid gap-4 @md:grid-cols-2 @2xl:grid-cols-3">
          {Array.from({ length: 6 }, (_, i) => (
            <Skeleton key={i} className="h-32 rounded-xl" />
          ))}
        </div>
      )}
    </div>
  );
}
