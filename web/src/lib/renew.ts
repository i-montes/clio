import { ask } from "./ask";

/**
 * Makes the next load bring the page as the server has it now: Clio may have been updated with it
 * open, and the service worker still gives the copy of before. With no server it fails.
 */
export async function renew() {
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

/** The version of the page that loaded itself again for an answer it did not understand. */
const TRIED = "clio-outdated";

/**
 * Clio answered what this page does not understand: a copy of before an update, as a phone keeps
 * one. It brings today's by itself (what was being written stays); each version tries once, so a
 * page that is up to date never goes round.
 */
export function outdated() {
  if (sessionStorage.getItem(TRIED) === import.meta.url) return;
  sessionStorage.setItem(TRIED, import.meta.url);
  void renew().then(
    () => location.reload(),
    () => sessionStorage.removeItem(TRIED),
  );
}
