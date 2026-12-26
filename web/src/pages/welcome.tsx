import { ChevronRight, LoaderCircle } from "lucide-react";
import { type FormEvent, type ReactNode, useCallback, useState } from "react";
import { useSWRConfig } from "swr";

import { api, ApiError, useLive } from "../api/client";
import { ConfigSchema, KeySavedSchema, KeysSchema, SaidSchema, type State } from "../api/schemas";
import { ClaudeSignIn } from "../components/claude-sign-in";
import { btn, chip, press } from "../components/design";
import { Logo } from "../components/logo";
import { OwnClaude } from "../components/own-claude";
import { SecretInput } from "../components/secret-input";
import { Button } from "../components/ui/button";
import { fill, useT } from "../i18n";
import { cn } from "../lib/utils";
import { type Lang, useUi } from "../store/ui";

const message = (e: unknown) => (e instanceof ApiError || e instanceof Error ? e.message : String(e));

const Why = ({ children }: { children: ReactNode }) =>
  children ? (
    <p role="alert" className="text-sm text-seal">
      {children}
    </p>
  ) : null;

/** A new vault's passphrase, twice: nobody can recover it. */
function VaultStep({ before }: { before: () => Promise<void> }) {
  const w = useT().welcome;
  const { mutate } = useSWRConfig();
  const [pass, setPass] = useState("");
  const [again, setAgain] = useState("");
  const [busy, setBusy] = useState(false);
  const [why, setWhy] = useState("");
  const save = async (e: FormEvent) => {
    e.preventDefault();
    if (pass !== again) return setWhy(w.vault.differ);
    setBusy(true);
    setWhy("");
    try {
      await before();
      await api("/api/vault/open", SaidSchema, { method: "POST", body: { passphrase: pass } });
      await Promise.all(["/api/state", "/api/keys", "/api/vault"].map((k) => mutate(k)));
    } catch (x) {
      setWhy(message(x));
      setBusy(false);
    }
  };
  return (
    <form onSubmit={(e) => void save(e)} className="flex flex-col gap-4">
      <SecretInput id="welcome-pass" label={w.vault.pass} value={pass} onChange={setPass} fresh />
      <SecretInput id="welcome-again" label={w.vault.again} value={again} onChange={setAgain} fresh />
      <Why>{why}</Why>
      <Button type="submit" size="lg" disabled={busy || !pass || !again}>
        {busy && <LoaderCircle className="animate-spin" />} {w.next}
      </Button>
    </form>
  );
}

/** A connector's key, typed. */
function KeyForm({ name, onDone, before }: { name: string; onDone: () => void; before: () => Promise<void> }) {
  const w = useT().welcome;
  const { data } = useLive("/api/keys", KeysSchema);
  const c = data?.connectors.find((x) => x.name === name);
  const [key, setKey] = useState("");
  const [busy, setBusy] = useState(false);
  const [why, setWhy] = useState("");
  const save = async (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setWhy("");
    try {
      await before();
      const body = { connector: name, model: c?.chosen ?? "", key };
      const r = await api("/api/keys", KeySavedSchema, { method: "POST", body });
      if (r.answered) return onDone();
      setWhy(w.noAnswer);
    } catch (x) {
      setWhy(message(x));
    }
    setKey("");
    setBusy(false);
  };
  return (
    <form onSubmit={(e) => void save(e)} className="flex flex-col gap-3">
      <SecretInput
        id="welcome-key"
        label={w.key}
        value={key}
        onChange={setKey}
        hint={c?.prefix ? fill(w.keyPrefix, { prefix: c.prefix }) : undefined}
      />
      <Why>{why}</Why>
      <Button type="submit" size="lg" disabled={busy || !key || !c}>
        {busy && <LoaderCircle className="animate-spin" />} {busy ? w.trying : w.connect}
      </Button>
    </form>
  );
}

const WAYS = ["claude", "anthropic-api", "opencode"] as const;

/** How Clio thinks: the person's Claude account, or a key. */
function ModelStep({ onDone, before }: { onDone: () => void; before: () => Promise<void> }) {
  const w = useT().welcome;
  const [way, setWay] = useState<(typeof WAYS)[number] | null>(null);
  const { data } = useLive("/api/keys", KeysSchema);
  const own = data?.own?.session ? data.own : null;
  return (
    <ul className="flex flex-col gap-2.5">
      {own && (
        <li className="flex flex-col gap-4">
          <OwnClaude own={own} before={before} onDone={onDone} />
          <p className="text-center text-[12.5px] text-muted-foreground">{w.own.other}</p>
        </li>
      )}
      {WAYS.map((name) => {
        const open = way === name;
        return (
          <li key={name} className="rounded-[18px] border bg-card">
            <button
              type="button"
              aria-expanded={open}
              onClick={() => setWay(open ? null : name)}
              className={cn("flex w-full items-center gap-3 rounded-[18px] p-4 text-left", press)}
            >
              <span className="min-w-0 flex-1">
                <b className="block text-[14.5px] font-medium">{w.ways[name].title}</b>
                <span className="block text-[12.5px] text-muted-foreground">{w.ways[name].sub}</span>
              </span>
              <ChevronRight className={cn("size-4 shrink-0 text-muted-foreground transition-transform", open && "rotate-90")} aria-hidden="true" />
            </button>
            {open && (
              <div className="px-4 pb-4">
                {name === "claude" ? (
                  <ClaudeSignIn before={before} onDone={onDone} />
                ) : (
                  <KeyForm name={name} before={before} onDone={onDone} />
                )}
              </div>
            )}
          </li>
        );
      })}
    </ul>
  );
}

/**
 * A new Clio's first screens, while something she cannot answer without is missing (`setup`): her
 * vault's passphrase, when her machine could not make and keep one, and a model. The rest is the
 * first conversation, in the chat. `onDone`: she answers, or the person leaves it for later.
 */
export function Welcome({ state, onDone }: { state: State; onDone: () => void }) {
  const w = useT().welcome;
  const { mutate } = useSWRConfig();
  const lang = useUi((s) => s.lang);
  const setLang = useUi((s) => s.setLang);
  const said = state.language;
  // Clio speaks what the person reads here, from her first message on.
  const before = useCallback(async () => {
    if (lang === said) return;
    const cfg = await api("/api/config", ConfigSchema, { method: "PATCH", body: { ui: { language: lang } } });
    await mutate("/api/config", cfg, { revalidate: false });
    await mutate("/api/state");
  }, [lang, said, mutate]);
  const vault = state.setup === "vault";
  const { data: keys } = useLive("/api/keys", KeysSchema);
  const closed = !!keys?.own_on && !keys.own?.session;
  return (
    <main className="mx-auto flex min-h-svh w-full max-w-md flex-col gap-7 px-5 pt-[max(2.5rem,14svh)] pb-10">
      <div className="flex items-start justify-between">
        <Logo className="size-12" />
        <div role="group" aria-label={w.language} className="flex gap-1.5">
          {(["es", "en"] as Lang[]).map((l) => (
            <button key={l} type="button" lang={l} aria-pressed={lang === l} className={chip(lang === l)} onClick={() => setLang(l)}>
              {l === "es" ? "Español" : "English"}
            </button>
          ))}
        </div>
      </div>
      <header className="flex flex-col gap-2">
        <h1 className="font-display text-[28px] leading-tight font-semibold tracking-tight">{vault ? w.hello : w.model}</h1>
        <p className="text-[14.5px] text-muted-foreground">{vault ? w.vault.sub : closed ? w.own.closed : w.modelSub}</p>
      </header>
      {vault ? <VaultStep before={before} /> : <ModelStep before={before} onDone={onDone} />}
      {!vault && (
        <button type="button" className={cn(btn("g"), "self-center")} onClick={() => void before().then(onDone, onDone)}>
          {w.later}
        </button>
      )}
    </main>
  );
}
