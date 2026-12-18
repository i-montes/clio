import { OctagonX } from "lucide-react";
import { useState } from "react";

import { useLive } from "../../api/client";
import { AwaySchema } from "../../api/schemas";
import { Button } from "../../components/ui/button";
import { Card, CardContent } from "../../components/ui/card";
import { Switch } from "../../components/ui/switch";
import { useT } from "../../i18n";
import { Failed, Loading } from "../state/tabs";
import { Confirm, Lines, PartsPage, useAct } from "./common";

const LIST = "/api/parts/away";

export function AwayPage() {
  const w = useT().piezas.away;
  const { data, error } = useLive(LIST, AwaySchema);
  const { busy, run } = useAct();
  const [stop, setStop] = useState(false);
  return (
    <PartsPage title={w.title} subtitle={w.subtitle}>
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
          <section className="flex flex-col gap-2">
            <h2 className="text-lg font-semibold">{w.runs}</h2>
            <Lines lines={data.lines} />
          </section>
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
    </PartsPage>
  );
}
