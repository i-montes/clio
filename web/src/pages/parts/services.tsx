import { Eye, Play, Timer } from "lucide-react";
import { useState } from "react";
import type { z } from "zod";

import { useLive } from "../../api/client";
import { type JobSchema, type PartRecord, ServicesSchema } from "../../api/schemas";
import { Button } from "../../components/ui/button";
import { Card, CardContent } from "../../components/ui/card";
import { useT } from "../../i18n";
import { cn } from "../../lib/utils";
import { Failed, Loading } from "../state/tabs";
import {
  Empty,
  Log,
  Part,
  RecordCard,
  ShowDialog,
  useAct,
} from "./common";

const LIST = "/api/parts/services";

function Service({
  r,
}: {
  r: PartRecord & { run: z.infer<typeof JobSchema> };
}) {
  const w = useT().piezas.services;
  const t = useT().piezas;
  const { busy, run } = useAct();
  const [show, setShow] = useState(false);
  const path = `${LIST}/${encodeURIComponent(r.name)}`;
  return (
    <RecordCard r={r} base={LIST} list={LIST} removeHelp={w.removeHelp}>
      <Button variant="outline" size="sm" onClick={() => setShow(true)}>
        <Eye /> {t.show}
      </Button>
      <Button
        variant="outline"
        size="sm"
        disabled={busy !== null || !r.enabled || r.run.running}
        onClick={() => void run(`${path}/run`, {}, [LIST])}
      >
        <Play /> {r.run.running ? w.running : w.run}
      </Button>
      {(r.run.said || r.run.error) && (
        <p
          className={cn(
            "basis-full text-xs whitespace-pre-wrap",
            r.run.error ? "text-destructive" : "text-muted-foreground",
          )}
        >
          {r.run.error ?? r.run.said}
        </p>
      )}
      <ShowDialog
        open={show}
        onClose={() => setShow(false)}
        title={r.name}
        path={path}
      />
    </RecordCard>
  );
}

/** The switch of all of «Por su cuenta»: the timer starts the services, the rounds and the wakes. */
export function StartsAlone() {
  const w = useT().piezas.services;
  const { data, error } = useLive(LIST, ServicesSchema);
  const { busy, run } = useAct();
  if (error) return <Failed error={error} />;
  if (!data) return <Loading />;
  return (
    <Card>
      <CardContent className="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
        <div className="flex items-start gap-3">
          <Timer className="mt-0.5 size-5 shrink-0 text-muted-foreground" />
          <div className="flex flex-col gap-0.5">
            <span className="font-medium">{w.timer}</span>
            <span className="text-sm text-muted-foreground">
              {data.timer ? w.timerOn : w.timerOff}
            </span>
          </div>
        </div>
        <Button
          variant={data.timer ? "outline" : "default"}
          size="sm"
          className="self-start sm:self-center"
          disabled={busy !== null}
          onClick={() =>
            void run(`${LIST}/timer`, { on: !data.timer }, [LIST])
          }
        >
          {data.timer ? w.disable : w.enable}
        </Button>
      </CardContent>
    </Card>
  );
}

/** What runs on a schedule. */
export function Services() {
  const w = useT().piezas.services;
  const { data, error } = useLive(LIST, ServicesSchema);
  return (
    <Part id="services" title={w.title} subtitle={w.subtitle}>
      {error ? (
        <Failed error={error} />
      ) : !data ? (
        <Loading />
      ) : data.services.length === 0 ? (
        <Empty>{w.none}</Empty>
      ) : (
        <>
          <div className="flex flex-col gap-4">
            {data.services.map((r) => (
              <Service key={r.name} r={r} />
            ))}
          </div>
          <Log lines={data.lines} />
        </>
      )}
    </Part>
  );
}
