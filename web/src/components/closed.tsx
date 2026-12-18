import { RotateCw, SquareTerminal } from "lucide-react";

import { useT } from "../i18n";
import { Logo } from "./logo";
import { Button } from "./ui/button";

/**
 * Without `clio web` (or without a session) the page can do nothing: it says how to open it. An
 * installed page shows this from its service worker's copy when the server is not running.
 */
export function Closed({
  why,
  onRetry,
}: {
  why: "offline" | "session" | "stopped";
  onRetry?: () => void;
}) {
  const t = useT();
  return (
    <main className="flex min-h-svh items-center justify-center p-6">
      <div className="flex w-full max-w-md flex-col items-center gap-6 text-center">
        <Logo className="size-14" />
        <div className="flex flex-col gap-3">
          <h1 className="text-2xl font-semibold tracking-tight">{t.closed.title}</h1>
          <p className="text-sm font-medium">{t.closed[why]}</p>
          <p className="text-sm text-muted-foreground">{t.closed.body}</p>
        </div>
        <code className="flex items-center gap-2 rounded-lg border bg-card px-4 py-2.5 font-mono text-sm shadow-xs">
          <SquareTerminal className="size-4 text-muted-foreground" />
          clio web
        </code>
        {onRetry && (
          <Button variant="outline" onClick={onRetry}>
            <RotateCw />
            {t.closed.retry}
          </Button>
        )}
      </div>
    </main>
  );
}
