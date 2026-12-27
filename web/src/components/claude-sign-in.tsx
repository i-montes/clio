import { CircleAlert, ExternalLink, LoaderCircle, LogIn } from "lucide-react";
import { type FormEvent, useEffect, useState } from "react";
import useSWR, { useSWRConfig } from "swr";

import { api, ApiError } from "../api/client";
import { LoginStateSchema, SaidSchema } from "../api/schemas";
import { useT } from "../i18n";
import { SecretInput } from "./secret-input";
import { Alert, AlertDescription } from "./ui/alert";
import { Button } from "./ui/button";

const LOGIN = "/api/keys/claude/login";
/** What a sign-in that ended may have changed. */
const AFTER = ["/api/keys", "/api/state", "/api/config"];

/**
 * The sign-in with the person's Claude account: its address opens in a tab, and the code that page
 * gives comes back here. Claude Code signs in on Clio's machine; its token goes to the vault and
 * never to the page. `model`: the one to use (none: the last chosen). `before` runs first.
 */
export function ClaudeSignIn({ model, before, onDone }: { model?: string; before?: () => Promise<void>; onDone?: () => void }) {
  const w = useT().welcome.claude;
  const { mutate } = useSWRConfig();
  const [on, setOn] = useState(false);
  const [busy, setBusy] = useState(false);
  const [code, setCode] = useState("");
  const [sent, setSent] = useState(false);
  const [refused, setRefused] = useState<string | null>(null);
  const { data } = useSWR(on ? LOGIN : null, (p: string) => api(p, LoginStateSchema), {
    refreshInterval: (d) => (d && !d.running ? 0 : 1000),
  });
  // One still open goes on where it was: going to Claude and back may load the page again.
  useEffect(() => {
    api(LOGIN, LoginStateSchema).then(
      (s) => s.running && setOn(true),
      () => undefined,
    );
  }, []);
  const checking = sent || (!!data?.url && !data.waits);
  const done = on && !!data && !data.running && !!data.said;
  const kind = on && data && !data.running ? data.kind : null;
  useEffect(() => {
    if (!done && !kind) return;
    for (const k of AFTER) void mutate(k);
    if (done) onDone?.();
  }, [done, kind, mutate, onDone]);
  const start = async () => {
    setBusy(true);
    setRefused(null);
    setSent(false);
    try {
      await before?.();
      await api(LOGIN, SaidSchema, { method: "POST", body: { model: model ?? "" } });
      // What the last one ended with is not this one's.
      await mutate(LOGIN, undefined, { revalidate: false });
      setOn(true);
    } catch (e) {
      setRefused(e instanceof ApiError ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };
  const send = (e: FormEvent) => {
    e.preventDefault();
    setSent(true);
    setCode("");
    api(`${LOGIN}/address`, SaidSchema, { method: "POST", body: { address: code } }).catch((x: unknown) => {
      setSent(false);
      setRefused(x instanceof ApiError ? x.message : String(x));
    });
  };
  const failed = refused ?? (kind ? (w.errors[kind] ?? w.errors.refused) : null);
  if (done) return <p role="status" className="text-sm">{w.done}</p>;
  return (
    <div className="flex flex-col gap-3 text-sm">
      {failed && (
        <Alert variant="destructive">
          <CircleAlert />
          <AlertDescription>{failed}</AlertDescription>
        </Alert>
      )}
      {!on || kind ? (
        <Button size="lg" onClick={() => void start()} disabled={busy}>
          {busy ? <LoaderCircle className="animate-spin" /> : <LogIn />} {failed ? w.again : w.start}
        </Button>
      ) : !data?.url || checking ? (
        <p role="status" className="flex items-center gap-2 text-muted-foreground">
          <LoaderCircle className="size-4 animate-spin" aria-hidden="true" /> {checking ? w.checking : w.wait}
        </p>
      ) : (
        <>
          <p>{w.one}</p>
          <Button asChild size="lg">
            <a href={data.url} target="_blank" rel="noopener noreferrer">
              <ExternalLink /> {w.open}
            </a>
          </Button>
          <form onSubmit={send} className="flex flex-col gap-3">
            <SecretInput id="claude-code" label={w.code} value={code} onChange={setCode} />
            <Button type="submit" size="lg" disabled={!code.trim()}>
              {w.finish}
            </Button>
          </form>
        </>
      )}
      {on && !kind && data?.url && (
        <Button variant="ghost" onClick={() => void start()} disabled={busy}>
          {w.restart}
        </Button>
      )}
    </div>
  );
}
