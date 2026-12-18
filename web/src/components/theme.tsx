import { Monitor, Moon, Sun } from "lucide-react";
import { useEffect } from "react";

import { useT } from "../i18n";
import { type Theme, useUi } from "../store/ui";
import { Button } from "./ui/button";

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

const next: Record<Theme, Theme> = { system: "light", light: "dark", dark: "system" };
const icon = { system: Monitor, light: Sun, dark: Moon };

export function ThemeToggle() {
  const { theme, setTheme } = useUi();
  const t = useT();
  const Icon = icon[theme];
  return (
    <Button
      variant="ghost"
      size="icon"
      onClick={() => setTheme(next[theme])}
      title={t.theme[theme]}
      aria-label={t.theme[theme]}
    >
      <Icon />
    </Button>
  );
}
