import { create } from "zustand";
import { createJSONStorage, persist } from "zustand/middleware";

import type { Draft } from "../lib/chat";

export type Theme = "system" | "light" | "dark";
export type Lang = "es" | "en";
/** How a document is open: written on, written on as suggestions, or only read. */
export type DocMode = "edit" | "suggest" | "view";

type Ui = {
  theme: Theme;
  lang: Lang;
  /** The channel the chat shows. */
  channel: string;
  setChannel: (c: string) => void;
  /** This browser was offered Clio's notifications, and the person chose. */
  pushAsked: boolean;
  setPushAsked: () => void;
  /** The one the person chose on this device. */
  docMode: DocMode | null;
  setDocMode: (m: DocMode) => void;
  setTheme: (t: Theme) => void;
  setLang: (l: Lang) => void;
};

const browserLang: Lang = navigator.language.toLowerCase().startsWith("es") ? "es" : "en";

/** What the page remembers in this browser: the theme, the language Clio last said and the
 * channel open. */
export const useUi = create<Ui>()(
  persist(
    (set) => ({
      theme: "system",
      lang: browserLang,
      channel: "principal",
      setChannel: (channel) => set({ channel }),
      pushAsked: false,
      setPushAsked: () => set({ pushAsked: true }),
      docMode: null,
      setDocMode: (docMode) => set({ docMode }),
      setTheme: (theme) => set({ theme }),
      setLang: (lang) => set({ lang }),
    }),
    { name: "clio-ui", storage: createJSONStorage(() => localStorage) },
  ),
);

type Drafts = {
  drafts: Record<string, Draft>;
  setDraft: (channel: string, d: Draft) => void;
};

/** What is written and not sent in each channel. Apart from `useUi`, whose every reader would draw
 * again at each key. */
export const useDrafts = create<Drafts>()(
  persist(
    (set) => ({
      drafts: {},
      setDraft: (channel, d) => set((s) => ({ drafts: { ...s.drafts, [channel]: d } })),
    }),
    { name: "clio-drafts", storage: createJSONStorage(() => localStorage) },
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
