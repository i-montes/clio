import { LoaderCircle } from "lucide-react";
import { useEffect, useState } from "react";
import { useNavigate } from "react-router";

import { api, ApiError } from "../api/client";
import { LoginSchema } from "../api/schemas";
import { useT } from "../i18n";
import { useSession } from "../store/ui";

// The code is good once: a second POST would set off its alarm (the code made void, the code's
// sessions closed). One try per page load, whatever React does with effects.
let tried = false;

/**
 * `/login#<code>`: the address `clio web` opens. The code leaves the address bar at once (it
 * never reaches a log or a `Referer`), goes to `/api/login`, and the session's key stays here.
 */
export function Login() {
  const t = useT();
  const navigate = useNavigate();
  const [refused, setRefused] = useState(false);
  useEffect(() => {
    const code = location.hash.slice(1);
    history.replaceState(null, "", "/login");
    if (tried || !code) {
      navigate("/", { replace: true });
      return;
    }
    tried = true;
    api("/api/login", LoginSchema, { method: "POST", body: { code } })
      .then(({ csrf }) => {
        useSession.getState().setCsrf(csrf);
        navigate("/", { replace: true });
      })
      .catch((e: unknown) => {
        if (e instanceof ApiError && e.status === 0) navigate("/", { replace: true });
        else setRefused(true);
      });
  }, [navigate]);
  if (refused) {
    return (
      <main className="flex min-h-svh items-center justify-center p-6">
        <p className="max-w-sm text-center text-sm text-muted-foreground">{t.login.refused}</p>
      </main>
    );
  }
  return (
    <main className="flex min-h-svh items-center justify-center gap-2 text-sm text-muted-foreground">
      <LoaderCircle className="size-4 animate-spin" />
      {t.login.entering}
    </main>
  );
}
