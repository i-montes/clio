import { KeyRound, LogIn } from "lucide-react";
import { Link } from "react-router";

import { useLive } from "../api/client";
import { McpListSchema } from "../api/schemas";
import { fill, useT } from "../i18n";
import { Button } from "./ui/button";

/** A connection Clio needs the person to sign in to (or its key), in the chat it came up in: its
 * button opens that connection's own dialog in Conexiones. Nothing once it waits no more. */
export function SignInCard({ name }: { name: string }) {
  const w = useT().piezas.mcp;
  const { data } = useLive("/api/parts/mcp", McpListSchema);
  const s = data?.servers.find((x) => x.name === name);
  if (s?.needs !== "sign_in" && s?.needs !== "key") return null;
  const key = s.needs === "key";
  return (
    <div className="mt-1 mb-6 flex flex-col items-start gap-3 rounded-[18px] border bg-card p-4 shadow-[0_6px_24px_var(--shade)]">
      <p className="flex items-center gap-2 text-[13px] font-semibold text-seal">
        <span className="size-2 rounded-full bg-seal" aria-hidden="true" />
        {key ? w.needsKey : w.needsSignIn}
      </p>
      <Button asChild className="h-auto min-h-9 max-w-full whitespace-normal">
        <Link to="/parts" state={{ open: name }}>
          {key ? <KeyRound /> : <LogIn />} {fill(key ? w.giveKeyOf : w.signInTitle, { name: s.title })}
        </Link>
      </Button>
    </div>
  );
}
