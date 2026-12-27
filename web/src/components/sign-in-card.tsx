import { KeyRound, LoaderCircle, LogIn } from "lucide-react";
import { useState } from "react";
import { Link, useNavigate } from "react-router";
import useSWR, { useSWRConfig } from "swr";

import { api, useLive } from "../api/client";
import { LoginStateSchema, McpListSchema } from "../api/schemas";
import { fill, useT } from "../i18n";
import { addressOf, begin, loginOf } from "../lib/sign-in";
import { useUi } from "../store/ui";
import { Button } from "./ui/button";

const LIST = "/api/parts/mcp";

/**
 * A connection Clio needs the person to sign in to (or its key), in the chat it came up in. Its
 * button goes straight to the sign-in and comes back to this chat; one that cannot come back by
 * itself goes on in Conexiones. One card for every server the same account turns on. Nothing once
 * it waits no more.
 */
export function SignInCard({ name, channel }: { name: string; channel: string }) {
  const t = useT().piezas;
  const w = t.mcp;
  const lang = useUi((s) => s.lang);
  const navigate = useNavigate();
  const { mutate } = useSWRConfig();
  const { data } = useLive(LIST, McpListSchema);
  const s = data?.servers.find((x) => x.name === name);
  const signs = s?.needs === "sign_in";
  const [going, setGoing] = useState(false);
  // The person is back from it and Clio is finishing: until the list says it no longer waits.
  const [ending, setEnding] = useState(false);
  const { data: login } = useSWR(signs ? loginOf(name) : null, (p: string) => api(p, LoginStateSchema), {
    refreshInterval: (d) => (d?.running ? 1000 : 0),
    onSuccess: (d) => {
      if (d.running) setEnding(!d.waits);
      else if (d.said) void mutate(LIST).finally(() => setEnding(false));
      else setEnding(false);
    },
  });
  if (!s || (!signs && s.needs !== "key")) return null;
  const failed = !going && !login?.running && !!login?.error;
  const google = !!s.account?.startsWith("google/");
  const rest = data?.servers.filter((x) => x.needs === "sign_in" && x.account === s.account) ?? [];
  const names = new Intl.ListFormat(lang, { type: "conjunction" }).format((s.account ? rest : [s]).map((x) => x.title));

  const go = async () => {
    setGoing(true);
    try {
      const url = (await begin(name, channel)) ? null : await addressOf(name);
      if (url) location.assign(url);
      else void navigate("/parts", { state: { open: name } });
    } catch {
      void navigate("/parts", { state: { open: name } });
    }
    // Back with the browser's own arrow, the button is there again.
    setTimeout(() => setGoing(false), 4000);
  };
  const busy = going || ending;
  return (
    <div className="mt-1 mb-6 flex max-w-[34rem] flex-col items-start gap-3 rounded-[18px] border bg-card p-4 shadow-[0_6px_24px_var(--shade)]">
      <div className="flex flex-col gap-1">
        <p className="text-[15px] font-semibold">
          {signs ? (google ? w.connectGoogle : fill(w.signInTitle, { name: s.title })) : fill(w.giveKeyOf, { name: s.title })}
        </p>
        {signs && <p className="text-sm text-muted-foreground">{fill(google ? w.connectGoogleHelp : w.connectHelp, { names })}</p>}
      </div>
      {failed && <p className="text-sm text-destructive">{fill(w.signInErrors[login.kind ?? ""] ?? w.signInAgain, { name: s.title })}</p>}
      {signs ? (
        <Button disabled={busy} onClick={() => void go()}>
          {busy ? <LoaderCircle className="animate-spin" /> : <LogIn />}
          {ending ? w.connecting : google ? w.goGoogle : w.signIn}
        </Button>
      ) : (
        <Button asChild>
          <Link to="/parts" state={{ open: name }}>
            <KeyRound /> {w.giveKey}
          </Link>
        </Button>
      )}
      {google && signs && !ending && <p className="text-xs text-muted-foreground">{w.googleNote}</p>}
    </div>
  );
}
