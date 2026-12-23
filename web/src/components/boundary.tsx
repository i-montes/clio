import { CircleAlert, LoaderCircle } from "lucide-react";
import { Component, type ReactNode } from "react";

import { useT } from "../i18n";
import { ask } from "../lib/ask";
import { Button } from "./ui/button";

/** When this tab last reloaded by itself: again only after a while, so it never goes round. */
const LAST = "clio-reloaded";
const WHILE = 10 * 60_000;

/**
 * Makes the next load bring the page as the server has it now: Clio may have been updated with it
 * open, and the service worker still gives the copy of before. With no server it fails.
 */
async function renew() {
  if (!(await ask("/api/ping", {}, true))) throw new Error("no answer");
  const reg = await navigator.serviceWorker?.getRegistration();
  await reg?.update();
  const next = reg?.installing ?? reg?.waiting;
  if (next) {
    await new Promise((ok) => {
      next.addEventListener("statechange", () => /activated|redundant/.test(next.state) && ok(null));
      setTimeout(ok, 15_000);
    });
  }
}

/**
 * What of the page broke, or could not be loaded, instead of a blank page: it loads itself again
 * once, and if that is not enough it says so.
 */
export class Boundary extends Component<{ children: ReactNode }, { broken: boolean; told: boolean }> {
  state = { broken: false, told: false };

  static getDerivedStateFromError = () => ({ broken: true });

  componentDidCatch() {
    this.again().catch(() => this.setState({ told: true }));
  }

  private async again() {
    if (Date.now() - Number(sessionStorage.getItem(LAST)) < WHILE) throw new Error("already reloaded");
    await renew();
    sessionStorage.setItem(LAST, String(Date.now()));
    location.reload();
  }

  render() {
    return this.state.broken ? <Broken told={this.state.told} /> : this.props.children;
  }
}

function Broken({ told }: { told: boolean }) {
  const t = useT().broken;
  // To the start: a page that always breaks would break again.
  const reload = () => void renew().catch(() => undefined).then(() => location.assign("/"));
  return (
    <div className="flex h-full min-h-[60svh] flex-col items-center justify-center gap-4 p-6 text-center">
      {told ? (
        <>
          <CircleAlert className="size-6 text-destructive" aria-hidden="true" />
          <div role="alert" className="flex max-w-sm flex-col gap-1.5">
            <p className="font-medium">{t.title}</p>
            <p className="text-sm text-muted-foreground">{t.body}</p>
          </div>
          <Button variant="outline" onClick={reload}>
            {t.reload}
          </Button>
        </>
      ) : (
        <LoaderCircle className="size-5 animate-spin text-muted-foreground" aria-hidden="true" />
      )}
    </div>
  );
}
