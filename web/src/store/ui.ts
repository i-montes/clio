import { create } from "zustand";
import { createJSONStorage, persist } from "zustand/middleware";

export type Theme = "system" | "light" | "dark";
export type Lang = "es" | "en";

type Ui = {
  theme: Theme;
  lang: Lang;
  setTheme: (t: Theme) => void;
  setLang: (l: Lang) => void;
};

const browserLang: Lang = navigator.language.toLowerCase().startsWith("es") ? "es" : "en";

/** What the page remembers in this browser: the theme, and the language Clio last said. */
export const useUi = create<Ui>()(
  persist(
    (set) => ({
      theme: "system",
      lang: browserLang,
      setTheme: (theme) => set({ theme }),
      setLang: (lang) => set({ lang }),
    }),
    { name: "clio-ui", storage: createJSONStorage(() => localStorage) },
  ),
);

type Session = {
  csrf: string | null;
  setCsrf: (csrf: string | null) => void;
};

/**
 * The session's CSRF key, handed out once at the login. It lives in this origin's own storage:
 * a browser sends 127.0.0.1's cookies to every port, but not this.
 */
export const useSession = create<Session>()(
  persist(
    (set) => ({
      csrf: null,
      setCsrf: (csrf) => set({ csrf }),
    }),
    { name: "clio-session", storage: createJSONStorage(() => localStorage) },
  ),
);
