import { ChevronRight, Power } from "lucide-react";
import type { ReactNode } from "react";
import { Link } from "react-router";
import useSWR from "swr";

import { api, useClioState } from "../api/client";
import { UsageSchema } from "../api/schemas";
import { fill, useT } from "../i18n";
import { usd, when, worth } from "../lib/format";
import { cn } from "../lib/utils";
import { type Theme, useUi } from "../store/ui";
import { Enso, focus, Group, Opt, press } from "./design";
import { PushSwitch } from "./notices";
import { Share } from "./share";
import { Dialog } from "./ui/dialog";

const Box = ({ children }: { children: ReactNode }) => (
  <div className="rounded-[18px] border bg-sidebar px-4 py-1">{children}</div>
);

/** A row that opens one of the pages the design does not draw. */
function Go({
  to,
  title,
  sub,
  onGo,
  aside,
}: {
  to: string;
  title?: string;
  sub?: ReactNode;
  onGo: () => void;
  aside?: ReactNode;
}) {
  return (
    <Link to={to} onClick={onGo} className={cn("-mx-2.5 block rounded-xl px-2.5", press)}>
      <Opt title={title} sub={sub}>
        {aside}
        <ChevronRight className="size-4 text-muted-foreground" />
      </Opt>
    </Link>
  );
}

/**
 * The «Clio» panel: the model and version, how she stands (vault, permissions, today's spend), the
 * page's tailnet address to open it on another device, the settings, the pages of before (state, activity, usage, keys, the doctor), the theme and the
 * page's power.
 */
export function ClioPanel({ open, onClose, onStop }: { open: boolean; onClose: () => void; onStop: () => void }) {
  const t = useT();
  const w = t.web.panel;
  const s = useClioState().data;
  const u = useSWR(open ? "/api/usage" : null, (p: string) => api(p, UsageSchema)).data;
  const { theme, setTheme } = useUi();
  const paid = u?.today?.cost_micro_usd ?? 0;
  const cap = u?.caps.cost_micro_usd;
  const doctor = s?.doctor;
  return (
    <Dialog
      open={open}
      onClose={onClose}
      title={<span className="sr-only">{t.web.clio}</span>}
      closeLabel={t.settings.close}
      className="m-0 h-svh max-h-none w-full max-w-none rounded-none border-0 md:ml-auto md:max-w-md md:border-l"
    >
      <div className="-mt-6 flex flex-col items-center pb-2 text-center">
        <Enso className="mb-2 size-16" />
        <h2 className="font-display text-[26px] font-semibold">Clio</h2>
        {s && (
          <p className="text-[13.5px] text-muted-foreground">
            {[s.mode && t.settings.modes[s.mode], s.model, fill(w.version, { v: s.version })]
              .filter(Boolean)
              .join(" · ")}
          </p>
        )}
      </div>
      {s && (
        <>
          <section>
            <Group>{w.state}</Group>
            <Box>
              <div className="divide-y">
                <Go
                  to="/keys"
                  onGo={onClose}
                  title={w.vault}
                  sub={t.delicado.keys.states[s.vault] + (s.vault_outdated ? ` · ${t.delicado.keys.toRestart}` : "")}
                />
                <Go
                  to="/state/permissions"
                  onGo={onClose}
                  title={w.permissions}
                  sub={
                    s.bypass
                      ? fill(w.bypassSince, { time: when(s.bypass.since_ms) })
                      : s.window
                        ? fill(w.windowUntil, { time: when(s.window.ends_ms) })
                        : w.ask
                  }
                />
                {u && (
                  <Go
                    to="/state/usage"
                    onGo={onClose}
                    title={w.spend}
                    sub={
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
                    }
                  />
                )}
              </div>
            </Box>
          </section>
          <section>
            <Group>{w.share.title}</Group>
            <Box>
              <Share address={s.tailnet} />
            </Box>
          </section>
          <section>
            <Group>{w.settings}</Group>
            <Box>
              <div className="divide-y">
                <Go to="/settings" onGo={onClose} title={w.config[0]} sub={w.config[1]} />
                <Go to="/keys" onGo={onClose} title={w.keys[0]} sub={w.keys[1]} />
              </div>
            </Box>
          </section>
          <section>
            <Group>{w.doctor}</Group>
            <Box>
              <Go
                to="/state/doctor"
                onGo={onClose}
                title={
                  doctor && (doctor.fail || doctor.warn)
                    ? fill(w.doctorSum, { fail: String(doctor.fail), warn: String(doctor.warn) })
                    : w.doctorOk
                }
                sub={doctor?.issues.map((i) => i.msg).join(" · ")}
              />
            </Box>
          </section>
          <section>
            <Group>{w.more}</Group>
            <Box>
              <div className="divide-y">
                <Go to="/state" onGo={onClose} title={w.status[0]} sub={w.status[1]} />
                <Go to="/state/activity" onGo={onClose} title={w.activity[0]} sub={w.activity[1]} />
                <Go to="/state/usage" onGo={onClose} title={w.usage[0]} sub={w.usage[1]} />
              </div>
            </Box>
          </section>
        </>
      )}
      <section>
        <Group>{t.web.push.group}</Group>
        <Box>{open && <PushSwitch />}</Box>
      </section>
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
      <button
        type="button"
        onClick={onStop}
        className={cn(
          "mt-2 mb-4 flex items-center justify-center gap-2 rounded-[11px] border px-4 py-2.5 text-sm text-ink2",
          press,
        )}
      >
        <Power className="size-4" /> {t.stop}
      </button>
    </Dialog>
  );
}
