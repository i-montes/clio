import { CircleAlert, CircleCheck, type LucideIcon, ShieldCheck, TriangleAlert } from "lucide-react";

import { useLive } from "../../api/client";
import { type DoctorReport, DoctorReportSchema } from "../../api/schemas";
import { Badge } from "../../components/ui/badge";
import { Card, CardContent, CardHeader, CardTitle } from "../../components/ui/card";
import { Separator } from "../../components/ui/separator";
import { fill, useT } from "../../i18n";
import { when } from "../../lib/format";
import { cn } from "../../lib/utils";
import { Failed, Loading, StatePage, StateTabs } from "./tabs";

type Check = NonNullable<DoctorReport["report"]>["checks"][number];

const looks: Record<Check["level"], { icon: LucideIcon; tone: string }> = {
  fail: { icon: CircleAlert, tone: "text-destructive" },
  warn: { icon: TriangleAlert, tone: "text-warning" },
  pass: { icon: CircleCheck, tone: "text-success" },
};

function Group({ level, title, checks, open }: { level: Check["level"]; title: string; checks: Check[]; open: boolean }) {
  const { icon: Icon, tone } = looks[level];
  return (
    <Card className="gap-0 py-0">
      <details open={open} className="group">
        <summary className="flex cursor-pointer list-none items-center gap-2 px-5 py-4 font-medium">
          <Icon className={cn("size-4", tone)} />
          <span className="flex-1">{title}</span>
          <Badge variant="secondary">{checks.length}</Badge>
        </summary>
        {checks.length > 0 && (
          <ul className="flex flex-col px-5 pb-4">
            {checks.map((c, n) => (
              <li key={n} className="flex flex-col">
                {n > 0 && <Separator className="my-3" />}
                <p className="text-sm break-words">{c.message}</p>
                {c.hint && <p className="mt-1 font-mono text-xs break-words text-muted-foreground">{c.hint}</p>}
              </li>
            ))}
          </ul>
        )}
      </details>
    </Card>
  );
}

/** The doctor's whole report, grouped by level, failures first. */
export function DoctorPage() {
  const t = useT().estado;
  const w = t.doctor;
  const { data, error } = useLive("/api/doctor", DoctorReportSchema);
  const r = data?.report;
  return (
    <StatePage
      nav={<StateTabs />}
      title={w.title}
      subtitle={w.subtitle}
      aside={data?.made_ms ? <span className="text-xs text-muted-foreground">{fill(t.updated, { time: when(data.made_ms) })}</span> : undefined}
    >
      {error ? (
        <Failed error={error} />
      ) : !data ? (
        <Loading />
      ) : !r ? (
        <p className="text-sm text-muted-foreground">{w.making}</p>
      ) : (
        <div className="flex flex-col gap-4">
          {(["fail", "warn", "pass"] as const).map((level) => {
            const checks = r.checks.filter((c) => c.level === level);
            if (level !== "pass" && checks.length === 0) return null;
            return <Group key={level} level={level} title={w[level]} checks={checks} open={level !== "pass"} />;
          })}
          {r.jail && (
            <Card>
              <CardHeader>
                <CardTitle className="text-base text-foreground">{w.jail}</CardTitle>
                <ShieldCheck className="size-4 text-muted-foreground" />
              </CardHeader>
              <CardContent className="flex flex-col gap-3 text-sm">
                <Badge variant={r.jail.available ? "success" : "warning"}>{r.jail.available ? w.jailOn : w.jailOff}</Badge>
                {r.jail.reason && <p className="text-muted-foreground">{r.jail.reason}</p>}
                {r.jail.launcher && (
                  <p>
                    <span className="text-muted-foreground">{w.launcher}: </span>
                    <span className="font-mono break-all">{r.jail.launcher}</span>
                  </p>
                )}
                {r.jail.checks.length > 0 && (
                  <ul className="flex flex-col gap-1.5">
                    {r.jail.checks.map((c) => (
                      <li key={c.name} className="flex items-start gap-2">
                        {c.passed ? (
                          <CircleCheck className="mt-0.5 size-4 shrink-0 text-success" />
                        ) : (
                          <CircleAlert className="mt-0.5 size-4 shrink-0 text-destructive" />
                        )}
                        <span className="break-words">
                          <span className="font-mono">{c.name}</span>
                          {c.detail && <span className="text-muted-foreground"> · {c.detail}</span>}
                        </span>
                      </li>
                    ))}
                  </ul>
                )}
              </CardContent>
            </Card>
          )}
          {r.host_script && (
            <p className="text-xs text-muted-foreground">
              {w.script}: <span className="font-mono break-all">{r.host_script}</span>
            </p>
          )}
        </div>
      )}
    </StatePage>
  );
}
