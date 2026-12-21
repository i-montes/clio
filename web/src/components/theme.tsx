import { useEffect } from "react";

import { useUi } from "../store/ui";

const dark = window.matchMedia("(prefers-color-scheme: dark)");

/** Puts the chosen theme on the page, following the system's when that is the choice, and its
 * language on the document. */
export function useApplyTheme() {
  const theme = useUi((s) => s.theme);
  const lang = useUi((s) => s.lang);
  useEffect(() => {
    document.documentElement.lang = lang;
  }, [lang]);
  useEffect(() => {
    const apply = () =>
      document.documentElement.classList.toggle(
        "dark",
        theme === "dark" || (theme === "system" && dark.matches),
      );
    apply();
    dark.addEventListener("change", apply);
    return () => dark.removeEventListener("change", apply);
  }, [theme]);
}
