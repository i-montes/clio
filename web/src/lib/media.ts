import { useSyncExternalStore } from "react";

/** Whether the browser fits `query` now. */
export const useMedia = (query: string) =>
  useSyncExternalStore(
    (f) => {
      const m = window.matchMedia(query);
      m.addEventListener("change", f);
      return () => m.removeEventListener("change", f);
    },
    () => window.matchMedia(query).matches,
  );

const view = globalThis.visualViewport;
/** How much of the page's foot the screen's keyboard covers, in px. */
export const useKeyboard = () =>
  useSyncExternalStore(
    (f) => {
      view?.addEventListener("resize", f);
      view?.addEventListener("scroll", f);
      return () => {
        view?.removeEventListener("resize", f);
        view?.removeEventListener("scroll", f);
      };
    },
    // Zoomed in with the fingers it is smaller too, and that is no keyboard.
    () => (view && view.scale === 1 ? Math.max(0, Math.round(window.innerHeight - view.height - view.offsetTop)) : 0),
  );
