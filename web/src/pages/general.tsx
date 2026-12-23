import { ChevronRight, Power } from "lucide-react";
import type { ReactNode } from "react";
import { Link } from "react-router";
import useSWR from "swr";

import { api, offline, useClioState } from "../api/client";
import { UsageSchema } from "../api/schemas";
import { btn, focus, Group, Opt, press } from "../components/design";
import { PushSwitch } from "../components/notices";
import { Share } from "../components/share";
import { fill, useT } from "../i18n";
import { usd, worth } from "../lib/format";
import { cn } from "../lib/utils";
import { type Theme, useUi } from "../store/ui";
import { Failed, StatePage } from "./state/tabs";

const Box = ({ children }: { children: ReactNode }) => (
  <div className="divide-y rounded-[18px] border bg-sidebar px-4 py-1">{children}</div>
);

/** A row that opens another page. */
function Go({ to, title, sub }: { to: string; title: string; sub: ReactNode }) {
  return (
    <Link to={to} className={cn("-mx-2.5 block rounded-xl px-2.5", press)}>
      <Opt title={title} sub={sub}>
        <ChevronRight className="size-4 text-muted-foreground" />
      </Opt>
    </Link>
  );
}

/**
 * Ajustes' first page: the model, the mode and the version, the vault, today's spend, and what is of
 * the page itself: the theme, this device's notifications, its tailnet address to open it on another
 * one, and its power.
 */
export function General({ onStop }: { onStop: () => void }) {
  const t = useT();
  const w = t.general;
  const { data: s, error } = useClioState();
  const u = useSWR("/api/usage", (p: string) => api(p, UsageSchema)).data;
  const { theme, setTheme } = useUi();
  const paid = u?.today?.cost_micro_usd ?? 0;
  const cap = u?.caps.cost_micro_usd;
  return (
    <StatePage
      title={t.settings.menu.general}
      subtitle={
        s
          ? [s.model, s.mode && t.settings.modes[s.mode], fill(w.version, { v: s.version })].filter(Boolean).join(" · ")
          : t.estado.loading
      }
    >
      {error && !offline(error) ? <Failed error={error} /> : null}
      <div>
        <Box>
          {s && (
            <Go
              to="/settings/keys"
              title={w.vault}
              sub={t.delicado.keys.states[s.vault] + (s.vault_outdated ? ` · ${t.delicado.keys.toRestart}` : "")}
            />
          )}
          <Go
            to="/usage"
            title={w.spend}
            sub={
              u && (
                <>
                  {worth(u.spend.today)}
                  {u.spend.today.value_micro_usd > 0 && u.spend.today.paid_micro_usd === 0 && ` ${w.covered}`}
                  {cap ? <span className="block">{fill(w.of, { a: usd(paid), b: usd(cap) })}</span> : null}
                  {cap ? (
                    <meter
                      min={0}
                      max={cap}
                      value={paid}
                      aria-label={fill(w.of, { a: usd(paid), b: usd(cap) })}
                      className="mt-1.5 block h-1.5 w-full appearance-none overflow-hidden rounded-[3px] [&::-moz-meter-bar]:bg-foreground [&::-webkit-meter-bar]:rounded-[3px] [&::-webkit-meter-bar]:border-0 [&::-webkit-meter-bar]:bg-border [&::-webkit-meter-bar]:bg-none [&::-webkit-meter-optimum-value]:bg-none [&::-webkit-meter-optimum-value]:bg-foreground"
                    />
                  ) : null}
                </>
              )
            }
          />
        </Box>
        <section>
          <Group>{w.theme}</Group>
          <div className="flex rounded-[10px] bg-soft p-[3px]" role="group" aria-label={w.theme}>
            {(["system", "light", "dark"] as Theme[]).map((k) => (
              <button
                key={k}
                type="button"
                aria-pressed={theme === k}
                onClick={() => setTheme(k)}
                className={cn(
                  "flex-1 rounded-lg py-[5px] text-[13px] text-muted-foreground transition-colors hover:text-foreground",
                  focus,
                  theme === k && "bg-background font-medium text-foreground shadow-sm",
                )}
              >
                {w.themes[k]}
              </button>
            ))}
          </div>
        </section>
        <section>
          <Group>{t.web.push.group}</Group>
          <Box>
            <PushSwitch />
          </Box>
        </section>
        {s && (
          <section>
            <Group>{w.share.title}</Group>
            <Box>
              <Share address={s.tailnet} />
            </Box>
          </section>
        )}
        <button type="button" onClick={onStop} className={cn(btn(), "mt-6")}>
          <Power className="size-4" /> {t.stop}
        </button>
      </div>
    </StatePage>
  );
}
