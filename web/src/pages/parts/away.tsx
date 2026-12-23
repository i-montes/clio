import { OctagonX } from "lucide-react";
import { useState } from "react";

import { useLive } from "../../api/client";
import { AwaySchema } from "../../api/schemas";
import { Button } from "../../components/ui/button";
import { Card, CardContent } from "../../components/ui/card";
import { Switch } from "../../components/ui/switch";
import { useT } from "../../i18n";
import { told } from "../../lib/away";
import { Failed, Loading } from "../state/tabs";
import { Confirm, Log, Part, useAct } from "./common";

const LIST = "/api/parts/away";

/** Whether Clio goes on without the person, and what she last did so. */
export function Away() {
  const t = useT().piezas;
  const w = t.away;
  const { data, error } = useLive(LIST, AwaySchema);
  const { busy, run } = useAct();
  const [stop, setStop] = useState(false);
  return (
    <Part id="away" title={w.title} subtitle={w.subtitle}>
      {error ? (
        <Failed error={error} />
      ) : !data ? (
        <Loading />
      ) : (
        <>
          <Card>
            <CardContent className="flex flex-col gap-4">
              <div className="flex items-start justify-between gap-3">
                <div className="flex flex-col gap-0.5">
                  <span className="font-medium">{w.goesOn}</span>
                  <span className="text-sm text-muted-foreground">
                    {w.goesOnHelp}
                  </span>
                </div>
                <Switch
                  checked={!data.off}
                  disabled={busy !== null}
                  aria-label={w.goesOn}
                  onCheckedChange={(on) =>
                    void run(`${LIST}/${on ? "on" : "off"}`, {}, [LIST])
                  }
                />
              </div>
              <Button
                variant="outline"
                size="sm"
                className="w-fit text-destructive"
                onClick={() => setStop(true)}
              >
                <OctagonX /> {w.stop}
              </Button>
            </CardContent>
          </Card>
          <h3 className="font-medium">{w.runs}</h3>
          <Card>
            <CardContent className="flex flex-col gap-3">
              <ul className="flex flex-col gap-1.5 text-sm">
                {told(data.lines, w.quiet).map((l, n) => (
                  <li key={n} className="break-words">
                    {l}
                  </li>
                ))}
              </ul>
              <Log lines={data.lines} />
            </CardContent>
          </Card>
        </>
      )}
      <Confirm
        open={stop}
        onClose={() => setStop(false)}
        title={w.stopTitle}
        description={w.stopHelp}
        yes={w.stop}
        destructive
        busy={busy !== null}
        onYes={() => {
          setStop(false);
          void run(`${LIST}/stop`, {}, [LIST]);
        }}
      />
    </Part>
  );
}
