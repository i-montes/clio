import { Download, Unplug } from "lucide-react";
import { useState } from "react";
import { z } from "zod";

import { api, useLive } from "../../api/client";
import { BrowsersSchema } from "../../api/schemas";
import { Badge } from "../../components/ui/badge";
import { Button } from "../../components/ui/button";
import { Card } from "../../components/ui/card";
import { toast } from "../../components/ui/toast";
import { fill, useT } from "../../i18n";
import { download } from "../../lib/save";
import { useSession } from "../../store/ui";
import { Confirm, useAct } from "./common";

const LIST = "/api/browsers";

/** The person's browsers (S-102): the extension to download, how it is put in, and the ones connected. */
export function Browsers() {
  const t = useT().piezas;
  const w = t.browser;
  const { data } = useLive(LIST, BrowsersSchema);
  const { busy, run } = useAct();
  const [getting, setGetting] = useState(false);
  const [how, setHow] = useState(false);
  const [off, setOff] = useState<{ id: string; name: string } | null>(null);

  const get = async () => {
    setGetting(true);
    try {
      // Asks to come in again when the session ended: the file itself is no JSON.
      await api("/api/session", z.object({ ok: z.boolean() }));
      const res = await fetch("/api/browser/extension", {
        headers: { "X-Clio-Web": useSession.getState().csrf ?? "" },
      });
      if (!res.ok) throw new Error(res.statusText);
      download(new File([await res.blob()], "clio-navegador.zip", { type: "application/zip" }));
      setHow(true);
    } catch {
      toast({ kind: "error", title: t.failed, body: w.failed });
    } finally {
      setGetting(false);
    }
  };

  if (!data) return null;
  const { browsers } = data;
  const steps = how || browsers.length === 0;
  return (
    <section id="browser" className="flex scroll-mt-12 flex-col gap-3">
      <div className="flex flex-col gap-1">
        <h2 className="text-lg font-semibold">{w.title}</h2>
        <p className="text-sm text-muted-foreground">{w.subtitle}</p>
      </div>
      <Card className="flex flex-col gap-4 p-4">
        {browsers.length > 0 && (
          <ul className="flex flex-col divide-y">
            {browsers.map((b) => (
              <li key={b.id} className="flex flex-wrap items-center gap-x-3 gap-y-1 py-2 first:pt-0 last:pb-0">
                <span className="min-w-0 flex-1 font-medium break-words">{b.name}</span>
                <Badge variant={b.on && !b.paused ? "success" : "secondary"}>
                  {b.on ? (b.paused ? w.paused : w.on) : w.off}
                </Badge>
                <Button variant="ghost" size="sm" onClick={() => setOff(b)}>
                  <Unplug /> {w.forget}
                </Button>
                {b.old && <p className="basis-full text-sm text-warning">{w.old}</p>}
              </li>
            ))}
          </ul>
        )}
        {steps && (
          <ol className="flex list-decimal flex-col gap-2 pl-5 text-sm">
            {w.steps.map((s, n) => (
              <li key={n}>
                {s}
                {n === 1 && <code className="mt-1 block font-mono text-xs select-all">chrome://extensions</code>}
              </li>
            ))}
          </ol>
        )}
        <Button
          className="self-start"
          variant={browsers.length > 0 ? "outline" : "default"}
          disabled={getting}
          onClick={() => void get()}
        >
          <Download /> {browsers.length > 0 ? w.again : w.download}
        </Button>
      </Card>
      <Confirm
        open={!!off}
        onClose={() => setOff(null)}
        title={fill(w.forgetTitle, { name: off?.name ?? "" })}
        description={w.forgetHelp}
        yes={w.forget}
        destructive
        busy={!!busy}
        onYes={() => void run(`${LIST}/forget`, { id: off?.id }, [LIST]).then(() => setOff(null))}
      />
    </section>
  );
}
