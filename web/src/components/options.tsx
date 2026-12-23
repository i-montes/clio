import { ChevronRight, ShieldAlert, SquarePen } from "lucide-react";
import { type ReactNode, useState } from "react";
import { Link } from "react-router";
import { useSWRConfig } from "swr";

import { api, ApiError, useClioState, useConfig } from "../api/client";
import { ConfigSchema } from "../api/schemas";
import { fill, useT } from "../i18n";
import { cn } from "../lib/utils";
import { btn, focus, Opt, press } from "./design";
import { Alert, AlertDescription } from "./ui/alert";
import { Dialog } from "./ui/dialog";
import { Switch } from "./ui/switch";
import { toast } from "./ui/toast";

/** A sheet from the bottom on a phone, a card in the middle on a wider screen. */
export const sheet =
  "mt-auto mb-0 w-full max-w-none rounded-t-[26px] rounded-b-none sm:m-auto sm:max-w-lg sm:rounded-[26px]";

type Change = { section: string; name: string; value: unknown };

/**
 * The chat's options, straight to `config.json` as the settings page saves them: the language,
 * the memory before each message and the judge; the subagents and the rest live in Ajustes. A
 * delicate one asks first. The mouse is the terminal's: the page does not show it. `onNew` begins a
 * new conversation of the channel (none: there is nothing to leave), which waits while Clio is
 * `working`.
 */
export function OptionsSheet({
  open,
  onClose,
  working,
  onNew,
}: {
  open: boolean;
  onClose: () => void;
  working: boolean;
  onNew?: () => Promise<void>;
}) {
  const t = useT();
  const w = t.web.opts;
  const { data, mutate } = useConfig();
  const lang = useClioState().data?.language;
  const global = useSWRConfig().mutate;
  const [asking, setAsking] = useState<Change | null>(null);
  const [fresh, setFresh] = useState(false);
  const [busy, setBusy] = useState(false);
  const close = () => {
    setFresh(false);
    onClose();
  };
  const begin = async () => {
    setBusy(true);
    await onNew?.();
    setBusy(false);
    close();
  };
  const field = (section: string, name: string) =>
    data?.sections.find((s) => s.id === section)?.fields.find((f) => f.name === name);

  const save = async (c: Change, confirm = false) => {
    if (!confirm && field(c.section, c.name)?.sensitive) return setAsking(c);
    setBusy(true);
    try {
      const body = { [c.section]: { [c.name]: c.value }, ...(confirm ? { confirm: true } : {}) };
      const cfg = await api("/api/config", ConfigSchema, { method: "PATCH", body });
      await mutate(cfg, { revalidate: false });
      void global("/api/state");
      setAsking(null);
    } catch (e) {
      if (e instanceof ApiError && e.status === 409) setAsking(c);
      else toast({ kind: "error", title: t.settings.notSaved, body: e instanceof Error ? e.message : String(e) });
    } finally {
      setBusy(false);
    }
  };

  const toggle = (section: string, name: string, [title, sub]: string[]) => {
    const f = field(section, name);
    return (
      f && (
        <Opt title={title} sub={sub}>
          <Switch
            aria-label={title}
            checked={f.value === true}
            disabled={busy}
            onCheckedChange={(v) => void save({ section, name, value: v })}
          />
        </Opt>
      )
    );
  };
  const parallel = field("subagent", "max_parallel")?.value;

  const ask = (body: ReactNode, yes: string, back: () => void, go: () => void) => (
    <div className="flex flex-col gap-3">
      {body}
      <div className="flex gap-2">
        <button type="button" className={cn(btn(), "flex-1")} onClick={back}>
          {t.settings.confirm.cancel}
        </button>
        <button type="button" className={cn(btn("p"), "flex-[2]")} disabled={busy} onClick={go}>
          {yes}
        </button>
      </div>
    </div>
  );

  return (
    <Dialog open={open} onClose={close} title={fresh ? w.fresh[0] : w.title} closeLabel={t.settings.close} className={sheet}>
      {fresh ? (
        ask(<p className="text-sm">{w.freshAsk}</p>, w.freshYes, () => setFresh(false), () => void begin())
      ) : asking ? (
        ask(
          <Alert variant="destructive">
            <ShieldAlert />
            <AlertDescription>
              {t.settings.confirm.risks[`${asking.section}.${asking.name}`] ?? t.settings.confirm.title}
            </AlertDescription>
          </Alert>,
          w.confirm,
          () => setAsking(null),
          () => void save(asking, true),
        )
      ) : (
        <div className="flex flex-col divide-y">
          {onNew && (
            <button
              type="button"
              // Not `disabled`: why it waits is read out too.
              aria-disabled={working}
              onClick={() => !working && setFresh(true)}
              className={cn("-mx-2.5 rounded-xl px-2.5 text-left aria-disabled:opacity-60", press)}
            >
              <Opt title={w.fresh[0]} sub={working ? w.freshWaits : w.fresh[1]}>
                <SquarePen className="size-4 text-muted-foreground" />
              </Opt>
            </button>
          )}
          <Opt title={w.lang[0]} sub={w.lang[1]}>
            <div className="flex rounded-[10px] bg-soft p-[3px]" role="group" aria-label={w.lang[0]}>
              {(["es", "en"] as const).map((l) => (
                <button
                  key={l}
                  type="button"
                  aria-pressed={lang === l}
                  disabled={busy}
                  onClick={() => void save({ section: "ui", name: "language", value: l })}
                  className={cn(
                    "rounded-lg px-3 py-[5px] text-[13px] text-muted-foreground uppercase transition-colors hover:text-foreground",
                    focus,
                    lang === l && "bg-background font-medium text-foreground shadow-sm",
                  )}
                >
                  {l}
                </button>
              ))}
            </div>
          </Opt>
          {toggle("jev", "memory", w.memory)}
          {typeof parallel === "number" && (
            <Link to="/settings/subagent" onClick={onClose} className={cn("-mx-2.5 rounded-xl px-2.5", press)}>
              <Opt title={w.subagents[0]} sub={fill(w.subagents[1] ?? "", { n: String(parallel) })}>
                <ChevronRight className="size-4 text-muted-foreground" />
              </Opt>
            </Link>
          )}
          {toggle("jev", "enabled", w.judge)}
          <Link to="/settings/ui" onClick={onClose} className={cn("-mx-2.5 rounded-xl px-2.5", press)}>
            <Opt title={w.all[0]} sub={w.all[1]}>
              <ChevronRight className="size-4 text-muted-foreground" />
            </Opt>
          </Link>
        </div>
      )}
    </Dialog>
  );
}
