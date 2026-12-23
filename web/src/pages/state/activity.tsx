import { Globe, Search } from "lucide-react";
import { useMemo, useState } from "react";

import { useLive } from "../../api/client";
import { ActionsSchema, RunsSchema } from "../../api/schemas";
import { Badge } from "../../components/ui/badge";
import { Button } from "../../components/ui/button";
import { Card, CardContent, CardHeader, CardTitle } from "../../components/ui/card";
import { Input } from "../../components/ui/input";
import { Select } from "../../components/ui/select";
import { fill, useT } from "../../i18n";
import { when } from "../../lib/format";
import { Failed, Loading, StatePage, StateTabs } from "./tabs";

const tones: [RegExp, "success" | "warning" | "destructive"][] = [
  [/^(allow|ok|done|ran|approved|granted)/, "success"],
  [/^(deny|denied|fail|error|refused|flagged|withheld|blocked)/, "destructive"],
  [/^(pending|asked|aside|set-aside|requested|draft)/, "warning"],
];
const outcomeTone = (o: string) => tones.find(([re]) => re.test(o))?.[1] ?? "secondary";

const statusTone: Record<string, "success" | "warning" | "destructive" | "secondary"> = {
  applied: "success",
  pending_review: "warning",
  failed: "destructive",
  incomplete: "destructive",
};

/** How many actions show at first, and how many more each «more» adds. */
const PAGE = 50;

const uniq = (xs: string[]) => [...new Set(xs)].sort();

function Actions() {
  const t = useT().estado.activity;
  const { data, error } = useLive("/api/actions", ActionsSchema);
  const [q, setQ] = useState("");
  const [tool, setTool] = useState("");
  const [outcome, setOutcome] = useState("");
  const [limit, setLimit] = useState(PAGE);
  const entries = data?.entries;
  const tools = useMemo(() => uniq(entries?.map((e) => e.tool) ?? []), [entries]);
  const outcomes = useMemo(() => uniq(entries?.map((e) => e.outcome) ?? []), [entries]);
  const shown = useMemo(() => {
    const needle = q.trim().toLowerCase();
    return (entries ?? []).filter(
      (e) =>
        (!tool || e.tool === tool) &&
        (!outcome || e.outcome === outcome) &&
        (!needle || `${e.what} ${e.run}`.toLowerCase().includes(needle)),
    );
  }, [entries, q, tool, outcome]);
  if (error) return <Failed error={error} />;
  if (!data) return <Loading />;
  return (
    <Card>
      <CardHeader>
        <div className="flex flex-col gap-1">
          <CardTitle className="text-base text-foreground">{t.actions}</CardTitle>
          <p className="text-sm text-muted-foreground">
            {fill(t.actionsHelp, { shown: String(data.entries.length), total: String(data.total) })}
          </p>
        </div>
      </CardHeader>
      <CardContent className="flex flex-col gap-4">
        <div className="grid gap-2 sm:grid-cols-[1fr_13rem_13rem]">
          <div className="relative">
            <Search className="pointer-events-none absolute top-1/2 left-3 size-4 -translate-y-1/2 text-muted-foreground" />
            <Input value={q} onChange={(e) => setQ(e.target.value)} placeholder={t.search} aria-label={t.search} className="pl-9" />
          </div>
          <Select value={tool} onChange={(e) => setTool(e.target.value)} aria-label={t.allTools}>
            <option value="">{t.allTools}</option>
            {tools.map((x) => (
              <option key={x}>{x}</option>
            ))}
          </Select>
          <Select value={outcome} onChange={(e) => setOutcome(e.target.value)} aria-label={t.allOutcomes}>
            <option value="">{t.allOutcomes}</option>
            {outcomes.map((x) => (
              <option key={x}>{x}</option>
            ))}
          </Select>
        </div>
        {shown.length === 0 ? (
          <p className="py-4 text-center text-sm text-muted-foreground">{data.total ? t.noMatch : t.noActions}</p>
        ) : (
          <ul className="flex flex-col divide-y">
            {shown.slice(0, limit).map((e, n) => (
              <li key={n} className="flex flex-col gap-1 py-2.5 first:pt-0 last:pb-0">
                <div className="flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-muted-foreground">
                  <span className="tabular-nums">{when(e.at_ms)}</span>
                  <Badge variant="outline" className="font-mono">
                    {e.tool}
                  </Badge>
                  <Badge variant={outcomeTone(e.outcome)}>{e.outcome}</Badge>
                  {e.exit_code !== null && e.exit_code !== 0 && <span>{fill(t.exit, { code: String(e.exit_code) })}</span>}
                  {e.network && (
                    <span className="flex items-center gap-1">
                      <Globe className="size-3" /> {t.network}
                    </span>
                  )}
                  {e.second && <Badge variant="secondary">{e.second}</Badge>}
                  <span className="ml-auto font-mono">{e.run}</span>
                </div>
                <p className="font-mono text-sm break-all">{e.what}</p>
              </li>
            ))}
          </ul>
        )}
        {shown.length > limit && (
          <Button variant="outline" className="self-center" onClick={() => setLimit(limit + PAGE)}>
            {fill(t.more, { n: String(Math.min(PAGE, shown.length - limit)) })}
          </Button>
        )}
      </CardContent>
    </Card>
  );
}

function Runs() {
  const t = useT().estado.activity;
  const { data, error } = useLive("/api/runs", RunsSchema);
  if (error) return <Failed error={error} />;
  if (!data) return <Loading />;
  return (
    <Card>
      <CardHeader>
        <CardTitle className="text-base text-foreground">{t.runs}</CardTitle>
      </CardHeader>
      <CardContent>
        {data.runs.length === 0 ? (
          <p className="text-sm text-muted-foreground">{t.noRuns}</p>
        ) : (
          <ul className="flex flex-col divide-y">
            {data.runs.map((r) => (
              <li key={r.id} className="flex flex-col gap-1 py-2.5 first:pt-0 last:pb-0">
                <div className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
                  <Badge variant={statusTone[r.status] ?? "secondary"}>{r.label}</Badge>
                  {r.created_ms !== null && <span className="tabular-nums">{when(r.created_ms)}</span>}
                  {r.files > 0 && <span>{fill(t.files, { n: String(r.files) })}</span>}
                  <span className="ml-auto font-mono">{r.id}</span>
                </div>
                <p className="line-clamp-2 text-sm break-words">{r.instruction}</p>
              </li>
            ))}
          </ul>
        )}
      </CardContent>
    </Card>
  );
}

/** The action log, with its filters, and the runs. */
export function ActivityPage() {
  const t = useT().estado.activity;
  return (
    <StatePage nav={<StateTabs />} title={t.title} subtitle={t.subtitle}>
      <Actions />
      <Runs />
    </StatePage>
  );
}
