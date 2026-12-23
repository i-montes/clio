import { CircleDollarSign, Footprints } from "lucide-react";

import { useLive } from "../../api/client";
import { type Spent, UsageSchema } from "../../api/schemas";
import { Card, CardContent, CardHeader, CardTitle } from "../../components/ui/card";
import { fill, useT } from "../../i18n";
import { usd, worth } from "../../lib/format";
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

const compact = (n: number) => n.toLocaleString([], { notation: "compact", maximumFractionDigits: 1 });

/** How many messages have no price, when some do not. */
function Unpriced({ n }: { n: number }) {
  const t = useT().estado.usage;
  return n > 0 && <p className="text-xs text-muted-foreground">{n === 1 ? t.unpricedOne : fill(t.unpriced, { n: n.toLocaleString() })}</p>;
}

/** One of the three totals: the value large, its tokens small. */
function Total({ title, spent }: { title: string; spent: Spent }) {
  const t = useT().estado.usage;
  return (
    <Card>
      <CardHeader>
        <CardTitle>{title}</CardTitle>
      </CardHeader>
      <CardContent className="flex flex-col gap-1.5">
        <span className="text-3xl font-semibold tracking-tight tabular-nums">{worth(spent)}</span>
        {spent.paid_micro_usd > 0 && <p className="text-sm font-medium">{fill(t.paid, { a: usd(spent.paid_micro_usd) })}</p>}
        <Unpriced n={spent.unpriced_messages} />
        <p className="text-xs text-muted-foreground">
          {fill(t.tokens, {
            in: compact(spent.input_tokens),
            out: compact(spent.output_tokens),
            read: compact(spent.cache_read_tokens),
            write: compact(spent.cache_write_tokens),
          })}
        </p>
      </CardContent>
    </Card>
  );
}

/** Rows with their name and value in words, and a bar of each against the largest. */
function Bars({ title, help, rows }: { title: string; help?: string; rows: [string, Spent][] }) {
  const max = Math.max(1, ...rows.map(([, s]) => s.value_micro_usd));
  return (
    <Card>
      <CardHeader>
        <div className="flex flex-col gap-1">
          <CardTitle className="text-base text-foreground">{title}</CardTitle>
          {help && <p className="text-sm text-muted-foreground">{help}</p>}
        </div>
      </CardHeader>
      <CardContent>
        <ul className="grid grid-cols-[fit-content(50%)_1fr_auto] gap-x-3 gap-y-2 text-sm">
          {rows.map(([name, s]) => (
            <li key={name} className="col-span-3 grid grid-cols-subgrid items-center">
              <span className="wrap-anywhere">{name}</span>
              <div aria-hidden className="h-2 overflow-hidden rounded-full bg-muted">
                <div className={cn("h-full rounded-full bg-brand", widths[Math.ceil((s.value_micro_usd / max) * 20)])} />
              </div>
              <span className="text-right font-medium tabular-nums">{worth(s)}</span>
              <div className="col-span-3 empty:hidden">
                <Unpriced n={s.unpriced_messages} />
              </div>
            </li>
          ))}
        </ul>
      </CardContent>
    </Card>
  );
}

const dearest = (of: Record<string, Spent>) => Object.entries(of).sort(([, a], [, b]) => b.value_micro_usd - a.value_micro_usd);

/** What Clio spent: the three totals, each day, and this month by source and by model. */
function Spending({ spend }: { spend: ReturnType<typeof UsageSchema.parse>["spend"] }) {
  const t = useT().estado.usage;
  const totals = [spend.today, spend.last_7_days, spend.month];
  const days = Object.entries(spend.days).sort(([a], [b]) => b.localeCompare(a));
  if (days.length === 0) return <p className="text-sm text-muted-foreground">{t.none}</p>;
  const day = (d: string) => new Date(`${d}T00:00`).toLocaleDateString([], { day: "numeric", month: "short" });
  return (
    <>
      <div className="grid gap-4 @xl:grid-cols-3">
        <Total title={t.today} spent={spend.today} />
        <Total title={t.week} spent={spend.last_7_days} />
        <Total title={t.month} spent={spend.month} />
      </div>
      {totals.some((s) => s.value_micro_usd > 0) && totals.every((s) => s.paid_micro_usd === 0) && (
        <p className="text-sm text-muted-foreground">{t.covered}</p>
      )}
      <div className="grid items-start gap-4 @3xl:grid-cols-2">
        <Bars title={t.byDay} help={t.byDayHelp} rows={days.map(([d, s]) => [day(d), s])} />
        {spend.month.messages > 0 && (
          <div className="flex flex-col gap-4">
            <Bars title={t.bySource} rows={dearest(spend.by_source).map(([k, s]) => [t.sources[k as keyof typeof t.sources] ?? k, s])} />
            <Bars title={t.byModel} rows={dearest(spend.by_model)} />
          </div>
        )}
      </div>
    </>
  );
}

/** What Clio spent, and what today has paid against the day's caps, with the caps of one run. */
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
          <Spending spend={data.spend} />
          <div className="flex flex-col gap-1">
            <h2 className="text-lg font-semibold tracking-tight">{t.caps}</h2>
            <p className="text-sm text-muted-foreground">{t.capsHelp}</p>
          </div>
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
