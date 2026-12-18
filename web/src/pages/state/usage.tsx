import { CircleDollarSign, Footprints } from "lucide-react";

import { useLive } from "../../api/client";
import { UsageSchema } from "../../api/schemas";
import { Card, CardContent, CardHeader, CardTitle } from "../../components/ui/card";
import { fill, useT } from "../../i18n";
import { usd } from "../../lib/format";
import { cn } from "../../lib/utils";
import { Failed, Loading, StatePage } from "./tabs";

/** A day's count against its cap (0 or none: no cap), as a bar. */
function Meter({ title, icon: Icon, used, cap, show }: { title: string; icon: typeof Footprints; used: number; cap: number | null; show: (n: number) => string }) {
  const t = useT().estado.usage;
  const capped = cap !== null && cap > 0;
  const part = capped ? Math.min(1, used / cap) : 0;
  const tone = part >= 1 ? "bg-destructive" : part >= 0.8 ? "bg-warning" : "bg-brand";
  return (
    <Card>
      <CardHeader>
        <CardTitle>{title}</CardTitle>
        <Icon className="size-4 text-muted-foreground" />
      </CardHeader>
      <CardContent className="flex flex-col gap-3">
        <div className="flex items-baseline gap-2">
          <span className="text-2xl font-semibold tracking-tight tabular-nums">{show(used)}</span>
          <span className="text-sm text-muted-foreground">{capped ? fill(t.cap, { cap: show(cap) }) : t.noCap}</span>
        </div>
        {capped && (
          <div
            role="meter"
            aria-valuemin={0}
            aria-valuemax={cap}
            aria-valuenow={used}
            aria-label={title}
            className="h-2 overflow-hidden rounded-full bg-muted"
          >
            {/* Tailwind's fixed steps: the CSP allows no inline style. */}
            <div className={cn("h-full rounded-full transition-all", tone, widths[Math.round(part * 20)])} />
          </div>
        )}
      </CardContent>
    </Card>
  );
}

const widths = [
  "w-0", "w-[5%]", "w-[10%]", "w-[15%]", "w-[20%]", "w-[25%]", "w-[30%]", "w-[35%]", "w-[40%]", "w-[45%]", "w-[50%]",
  "w-[55%]", "w-[60%]", "w-[65%]", "w-[70%]", "w-[75%]", "w-[80%]", "w-[85%]", "w-[90%]", "w-[95%]", "w-full",
];

/** What today has spent against the day's caps, and the caps of one run. */
export function UsagePage() {
  const t = useT().estado.usage;
  const { data, error } = useLive("/api/usage", UsageSchema);
  const steps = (n: number) => n.toLocaleString();
  return (
    <StatePage title={t.title} subtitle={t.subtitle}>
      {error ? (
        <Failed error={error} />
      ) : !data ? (
        <Loading />
      ) : (
        <>
          {!data.host && <p className="text-sm text-muted-foreground">{t.copy}</p>}
          {data.today === null ? (
            <p className="text-sm text-warning">{t.unread}</p>
          ) : (
            <div className="grid gap-4 sm:grid-cols-2">
              <Meter title={t.cost} icon={CircleDollarSign} used={data.today.cost_micro_usd} cap={data.host ? data.caps.cost_micro_usd : null} show={usd} />
              <Meter title={t.steps} icon={Footprints} used={data.today.steps} cap={data.host ? data.caps.steps : null} show={steps} />
            </div>
          )}
          <Card>
            <CardHeader>
              <div className="flex flex-col gap-1">
                <CardTitle className="text-base text-foreground">{t.perRun}</CardTitle>
                <p className="text-sm text-muted-foreground">{t.perRunHelp}</p>
              </div>
            </CardHeader>
            <CardContent className="grid gap-2 text-sm sm:grid-cols-2">
              <p>
                <span className="text-muted-foreground">{t.runCost}: </span>
                <span className="font-medium tabular-nums">{data.run.cost_micro_usd ? usd(data.run.cost_micro_usd) : t.noCap}</span>
              </p>
              <p>
                <span className="text-muted-foreground">{t.runSteps}: </span>
                <span className="font-medium tabular-nums">{data.run.steps ? steps(data.run.steps) : t.noCap}</span>
              </p>
              <p className="text-xs text-muted-foreground sm:col-span-2">{t.setIn}</p>
            </CardContent>
          </Card>
        </>
      )}
    </StatePage>
  );
}
