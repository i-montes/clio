import { LoaderCircle, Terminal } from "lucide-react";
import { useState } from "react";
import { useSWRConfig } from "swr";

import { api, ApiError } from "../api/client";
import { KeySavedSchema, type Keys } from "../api/schemas";
import { fill, useT } from "../i18n";
import { Button } from "./ui/button";

/**
 * The person's own Claude Code, the one of their terminal: with one yes Clio uses its session and
 * its skills. `before` runs first.
 */
export function OwnClaude({ own, before, onDone }: { own: NonNullable<Keys["own"]>; before?: () => Promise<void>; onDone?: () => void }) {
  const w = useT().welcome.own;
  const { mutate } = useSWRConfig();
  const [busy, setBusy] = useState(false);
  const [why, setWhy] = useState("");
  const use = async () => {
    setBusy(true);
    setWhy("");
    try {
      await before?.();
      const r = await api("/api/keys/claude/own", KeySavedSchema, { method: "POST", body: {} });
      await Promise.all(["/api/keys", "/api/state", "/api/config"].map((k) => mutate(k)));
      if (r.answered) onDone?.();
      else setWhy(w.noAnswer);
    } catch (e) {
      setWhy(e instanceof ApiError ? e.message : String(e));
    }
    setBusy(false);
  };
  return (
    <div className="flex flex-col gap-3 rounded-[18px] border bg-card p-4">
      <div>
        <b className="block text-[14.5px] font-medium">
          {own.skills === 0 ? w.title : own.skills === 1 ? w.titleOne : fill(w.titleMany, { n: String(own.skills) })}
        </b>
        <span className="block text-[12.5px] text-muted-foreground">{w.sub}</span>
      </div>
      {why && (
        <p role="alert" className="text-sm text-seal">
          {why}
        </p>
      )}
      <Button size="lg" onClick={() => void use()} disabled={busy}>
        {busy ? <LoaderCircle className="animate-spin" /> : <Terminal />} {busy ? w.trying : w.use}
      </Button>
    </div>
  );
}
