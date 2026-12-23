import { Bell, CalendarClock, Hand, Timer, User } from "lucide-react";

import { useState } from "react";

import { useLive } from "../../api/client";
import { RoundsSchema } from "../../api/schemas";
import { Badge } from "../../components/ui/badge";
import { Button } from "../../components/ui/button";
import { Card, CardContent } from "../../components/ui/card";
import { fill, useT } from "../../i18n";
import { took, when } from "../../lib/format";
import { Failed, Loading } from "./tabs";

/** How rounds are set and the last ones, newest first, with what each told. */
export function Rounds() {
  const e = useT().estado;
  const t = e.round;
  const { data, error } = useLive("/api/rounds", RoundsSchema);
  const [limit, setLimit] = useState(10);
  return (
    <section className="flex flex-col gap-3">
      <h2 className="text-lg font-semibold">{t.title}</h2>
      {error ? (
        <Failed error={error} />
      ) : !data ? (
        <Loading />
      ) : (
        <>
          <Card>
            <CardContent className="flex flex-col gap-1.5 text-sm">
              {data.setting.map((l, n) => (
                <p key={n} className={n === 0 ? "font-medium" : "text-warning"}>
                  {l}
                </p>
              ))}
              {data.next_ms !== null && (
                <p className="flex items-center gap-2 text-muted-foreground">
                  <CalendarClock className="size-4" /> {fill(t.next, { time: when(data.next_ms) })}
                </p>
              )}
            </CardContent>
          </Card>
          {data.rounds.length === 0 ? (
            <p className="text-sm text-muted-foreground">{t.none}</p>
          ) : (
            <ol className="flex flex-col gap-3">
              {data.rounds.slice(0, limit).map((r) => (
                <li key={r.start_ms}>
                  <Card className="gap-3">
                    <CardContent className="flex flex-col gap-2.5">
                      <div className="flex flex-wrap items-center gap-2 text-sm">
                        <span className="font-medium tabular-nums">{when(r.start_ms)}</span>
                        <span className="text-muted-foreground">· {took(r.ms)}</span>
                        <Badge variant="secondary">
                          {r.by === "person" ? <User /> : <Timer />}
                          {r.by === "person" ? t.byPerson : t.byTimer}
                        </Badge>
                        {r.aside > 0 && (
                          <Badge variant="warning">
                            <Hand /> {fill(t.aside, { n: String(r.aside) })}
                          </Badge>
                        )}
                        {r.run && <span className="ml-auto font-mono text-xs text-muted-foreground">{r.run}</span>}
                      </div>
                      <p className="text-sm text-muted-foreground">{r.outcome}</p>
                      {r.notices.length === 0 && !r.raw ? (
                        <p className="text-sm text-muted-foreground">{t.nothing}</p>
                      ) : (
                        <ul className="flex flex-col gap-1.5">
                          {r.notices.map((n, i) => (
                            <li key={i} className="flex items-start gap-2 text-sm">
                              <Bell className="mt-0.5 size-4 shrink-0 text-brand" />
                              <span className="break-words whitespace-pre-wrap">{n}</span>
                            </li>
                          ))}
                        </ul>
                      )}
                      {r.raw && (
                        <details>
                          <summary className="cursor-pointer text-sm text-muted-foreground">{t.raw}</summary>
                          <pre className="mt-2 max-h-80 overflow-auto rounded-md border bg-muted/40 p-3 font-mono text-xs break-words whitespace-pre-wrap">
                            {r.raw}
                          </pre>
                        </details>
                      )}
                    </CardContent>
                  </Card>
                </li>
              ))}
            </ol>
          )}
          {data.rounds.length > limit && (
            <Button variant="outline" className="self-center" onClick={() => setLimit(limit + 10)}>
              {fill(e.activity.more, { n: String(Math.min(10, data.rounds.length - limit)) })}
            </Button>
          )}
        </>
      )}
    </section>
  );
}
