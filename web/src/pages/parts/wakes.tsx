import { AlarmClockOff } from "lucide-react";
import { useState } from "react";

import { useLive } from "../../api/client";
import { WakesSchema } from "../../api/schemas";
import { Badge } from "../../components/ui/badge";
import { Button } from "../../components/ui/button";
import { Card, CardContent } from "../../components/ui/card";
import { useT } from "../../i18n";
import { Failed, Loading } from "../state/tabs";
import { Confirm, Empty, Part, useAct } from "./common";

const LIST = "/api/parts/wakes";

/** When Clio said she would come back to a conversation. */
export function Wakes() {
  const w = useT().piezas.wakes;
  const { data, error } = useLive(LIST, WakesSchema);
  const { busy, run } = useAct();
  const [cancel, setCancel] = useState<string | null>(null);
  return (
    <Part id="wakes" title={w.title} subtitle={w.subtitle}>
      {error ? (
        <Failed error={error} />
      ) : !data ? (
        <Loading />
      ) : data.wakes.length === 0 ? (
        <Empty>{w.none}</Empty>
      ) : (
        <div className="flex flex-col gap-4">
          {data.wakes.map((k) => (
            <Card key={k.id} className="gap-3">
              <CardContent className="flex flex-col gap-3">
                <div className="flex flex-wrap items-center gap-2">
                  <Badge variant={k.waiting ? "warning" : "secondary"}>
                    {k.waiting ? w.waiting : w.settled}
                  </Badge>
                  {/* Without its code, which the line starts with. */}
                  <span className="text-sm break-words">{k.line.replace(`${k.id} · `, "")}</span>
                </div>
                {k.note && (
                  <p className="text-sm whitespace-pre-wrap text-muted-foreground">
                    {k.note}
                  </p>
                )}
                {k.waiting && (
                  <Button
                    variant="outline"
                    size="sm"
                    className="w-fit text-destructive"
                    onClick={() => setCancel(k.id)}
                  >
                    <AlarmClockOff /> {w.cancel}
                  </Button>
                )}
              </CardContent>
            </Card>
          ))}
        </div>
      )}
      <Confirm
        open={cancel !== null}
        onClose={() => setCancel(null)}
        title={w.cancelTitle}
        description={w.cancelHelp}
        yes={w.cancel}
        destructive
        busy={busy !== null}
        onYes={() => {
          const id = cancel;
          setCancel(null);
          if (id)
            void run(`${LIST}/${encodeURIComponent(id)}/cancel`, {}, [LIST]);
        }}
      />
    </Part>
  );
}
