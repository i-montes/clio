import { Plus, SlidersHorizontal } from "lucide-react";
import { type FormEvent, useEffect, useRef, useState, useSyncExternalStore } from "react";
import { Link, useNavigate } from "react-router";
import { useSWRConfig } from "swr";

import { CHANNELS, createChannel, useChannels } from "../api/channels";
import { type Channel, MAIN } from "../api/contract";
import { fill, useT } from "../i18n";
import { cn } from "../lib/utils";
import { useUi } from "../store/ui";
import { type ChannelColor, ChannelIcon, COLORS, colorClass, ICONS } from "./channel-style";
import { btn, Enso, focus } from "./design";
import { sheet } from "./options";
import { Dialog } from "./ui/dialog";
import { Input } from "./ui/input";
import { Label } from "./ui/label";
import { Textarea } from "./ui/textarea";
import { toast } from "./ui/toast";

const wide = window.matchMedia("(min-width: 768px)");
/** Whether the drawer is fixed at the left (a wide screen) or slides over the page. */
const useWide = () =>
  useSyncExternalStore(
    (f) => {
      wide.addEventListener("change", f);
      return () => wide.removeEventListener("change", f);
    },
    () => wide.matches,
  );

/**
 * «Nuevo canal»: its icon (tapped, «Elegir un ícono»), its name, what it is for and its colour,
 * made as the person makes it in the terminal. The server keeps the name as written and gives it
 * a key of its own.
 */
function NewChannel({ open, onClose, onMade }: { open: boolean; onClose: () => void; onMade: (key: string) => void }) {
  const t = useT();
  const w = t.web;
  const { mutate } = useSWRConfig();
  const [name, setName] = useState("");
  const [purpose, setPurpose] = useState("");
  const [icon, setIcon] = useState("hash");
  const [color, setColor] = useState<ChannelColor>(COLORS[0]);
  const [picking, setPicking] = useState(false);
  const [busy, setBusy] = useState(false);
  const close = () => {
    setName("");
    setPurpose("");
    setIcon("hash");
    setColor(COLORS[0]);
    setPicking(false);
    onClose();
  };
  const make = async (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    try {
      // The purpose is one line on the server.
      const r = await createChannel({ name: name.trim(), purpose: purpose.replace(/\s+/g, " ").trim(), icon, color });
      await mutate(CHANNELS);
      toast({ kind: "ok", title: w.created, body: r.said });
      close();
      onMade(r.key);
    } catch (err) {
      toast({ kind: "error", title: t.delicado.failed, body: err instanceof Error ? err.message : String(err) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog
      open={open}
      onClose={close}
      title={w.newChannel}
      description={w.newChannelSub}
      closeLabel={t.settings.close}
      className={sheet}
    >
      <form onSubmit={(e) => void make(e)} className="flex flex-col gap-4">
        <button
          type="button"
          aria-label={w.pickIcon}
          aria-expanded={picking}
          onClick={() => setPicking((p) => !p)}
          className={cn("self-center rounded-[22px]", focus)}
        >
          <ChannelIcon icon={icon} color={color} className="size-[76px] rounded-[22px]" size="size-9" />
        </button>
        {picking && (
          <fieldset>
            <legend className="mb-2 text-sm font-medium">{w.pickIcon}</legend>
            <div className="grid grid-cols-7 gap-1.5">
              {Object.entries(ICONS).map(([k, Icon]) => (
                <button
                  key={k}
                  type="button"
                  aria-label={w.icons[k] ?? k}
                  aria-pressed={icon === k}
                  onClick={() => {
                    setIcon(k);
                    setPicking(false);
                  }}
                  className={cn(
                    "grid aspect-square place-items-center rounded-[10px]",
                    icon === k ? cn("ch-tile", colorClass(color)) : "text-ink2 hover:bg-soft",
                    focus,
                  )}
                >
                  <Icon className="size-5" strokeWidth={1.7} />
                </button>
              ))}
            </div>
          </fieldset>
        )}
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="channel-name">{w.newName}</Label>
          <Input
            id="channel-name"
            value={name}
            onChange={(e) => setName(e.target.value)}
            placeholder={w.newNameExample}
            maxLength={60}
            autoComplete="off"
            required
          />
        </div>
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="channel-purpose">{w.newPurpose}</Label>
          <Textarea
            id="channel-purpose"
            value={purpose}
            onChange={(e) => setPurpose(e.target.value)}
            placeholder={w.newPurposeExample}
            maxLength={300}
            rows={3}
            className="font-sans"
          />
        </div>
        <fieldset>
          <legend className="mb-2 text-sm font-medium">{w.color}</legend>
          <div className="grid w-fit grid-cols-5 gap-3">
            {COLORS.map((k) => (
              <button
                key={k}
                type="button"
                aria-label={w.colors[k] ?? k}
                aria-pressed={color === k}
                onClick={() => setColor(k)}
                className={cn(
                  "ch-dot size-9 rounded-full",
                  colorClass(k),
                  color === k && "ring-2 ring-[var(--ch)] ring-offset-2 ring-offset-card",
                  focus,
                )}
              />
            ))}
          </div>
        </fieldset>
        <div className="flex flex-col-reverse gap-2 sm:flex-row sm:justify-end">
          <button type="button" className={btn()} onClick={close}>
            {w.cancel}
          </button>
          <button type="submit" className={btn("p")} disabled={busy || !name.trim()}>
            {w.create}
          </button>
        </div>
      </form>
    </Dialog>
  );
}

/** Whether something new waits in the channel, or Clio works in it now. */
function Mark({ c }: { c: Channel }) {
  const w = useT().web;
  if (c.unread) return <span className="size-2 shrink-0 rounded-full bg-seal" role="img" aria-label={w.unread} />;
  if (c.running || c.queued > 0)
    return <span className="size-2 shrink-0 animate-pulse rounded-full bg-muted-foreground" role="img" aria-label={w.working} />;
  return null;
}

function Row({ c, on, pick }: { c: Channel; on: boolean; pick: (k: string) => void }) {
  return (
    <button
      type="button"
      aria-current={on ? "page" : undefined}
      onClick={() => pick(c.key)}
      className={cn(
        "relative flex w-full items-center gap-3 rounded-xl border border-transparent py-2.5 pr-2.5 pl-3.5 text-left",
        "before:absolute before:-top-2.5 before:bottom-1/2 before:-left-px before:w-3 before:rounded-bl-lg before:border-b-[1.5px] before:border-l-[1.5px] before:border-border",
        on && "border-border bg-background",
        focus,
      )}
    >
      <ChannelIcon icon={c.icon} color={c.color} />
      <span className="min-w-0 flex-1">
        <b className="block truncate text-[14.5px] font-medium">{c.name}</b>
        {c.purpose && <span className="block truncate text-xs text-muted-foreground">{c.purpose}</span>}
      </span>
      <Mark c={c} />
    </button>
  );
}

/** «Canales»: the main chat, the channels with their purpose, a new one and the settings. */
export function Drawer({ open, onClose }: { open: boolean; onClose: () => void }) {
  const t = useT();
  const w = t.web;
  const isWide = useWide();
  const navigate = useNavigate();
  const { channel, setChannel } = useUi();
  const { data, error } = useChannels();
  const [making, setMaking] = useState(false);
  const ref = useRef<HTMLElement>(null);
  // Before the server has channels (or without them) the main chat is still there.
  const all: Channel[] = data?.channels ?? [
    {
      key: MAIN,
      name: "Principal",
      purpose: "",
      main: true,
      archived: false,
      unread: false,
      last_ms: null,
      open_elsewhere: false,
      running: false,
      queued: 0,
    },
  ];
  const main = all.find((c) => c.main);
  const rest = all.filter((c) => !c.main && !c.archived);
  const archived = all.filter((c) => c.archived);
  const pick = (k: string) => {
    setChannel(k);
    void navigate("/");
    onClose();
  };
  useEffect(() => {
    if (open && !isWide) ref.current?.querySelector("button")?.focus();
  }, [open, isWide]);
  return (
    <>
      {open && <div className="fixed inset-0 z-30 bg-black/40 md:hidden" aria-hidden="true" onClick={onClose} />}
      <aside
        ref={ref}
        aria-label={w.channels}
        inert={!open && !isWide}
        onKeyDown={(e) => e.key === "Escape" && onClose()}
        className={cn(
          "fixed inset-y-0 left-0 z-40 flex w-[310px] max-w-[85vw] flex-col overflow-y-auto border-r bg-sidebar px-3.5 py-[18px] transition-transform duration-300 ease-out",
          "md:static md:z-auto md:w-[290px] md:translate-x-0",
          open ? "translate-x-0" : "-translate-x-[102%]",
        )}
      >
        <div className="flex items-center gap-2.5 px-2 pt-1 pb-4">
          <Enso className="size-[26px]" />
          <b className="font-display text-xl font-semibold">Clio</b>
        </div>
        {main && (
          <button
            type="button"
            aria-current={channel === main.key ? "page" : undefined}
            onClick={() => pick(main.key)}
            className={cn(
              "mb-1.5 flex w-full items-center gap-3 rounded-2xl border px-3.5 py-[13px] text-left",
              channel === main.key ? "bg-background" : "border-transparent",
              focus,
            )}
          >
            <ChannelIcon icon={main.icon ?? "chat"} className="text-foreground" size="size-[18px]" />
            <span className="flex-1">
              <b className="block font-semibold">{main.name}</b>
              <span className="text-xs text-muted-foreground">{main.purpose || w.main}</span>
            </span>
            <Mark c={main} />
          </button>
        )}
        <div className="ml-5 flex flex-col">
          {rest.map((c) => (
            <Row key={c.key} c={c} on={channel === c.key} pick={pick} />
          ))}
        </div>
        {!error && data && (
          <button
            type="button"
            onClick={() => setMaking(true)}
            className={cn("mt-1.5 ml-5 flex items-center gap-3 rounded-xl py-2.5 pr-2.5 pl-3.5 text-left", focus)}
          >
            <span className="grid size-[34px] place-items-center rounded-[10px] border border-dashed">
              <Plus className="size-[17px]" strokeWidth={1.7} />
            </span>
            <b className="text-[14.5px] font-medium text-muted-foreground">{w.newChannel}</b>
          </button>
        )}
        {archived.length > 0 && (
          <details className="mt-2 ml-5">
            <summary className={cn("cursor-pointer rounded-md px-3.5 py-2 text-xs text-muted-foreground", focus)}>
              {fill(w.archived, { n: String(archived.length) })}
            </summary>
            {archived.map((c) => (
              <Row key={c.key} c={c} on={channel === c.key} pick={pick} />
            ))}
          </details>
        )}
        <div className="flex-1" />
        <Link
          to="/settings"
          onClick={onClose}
          className={cn("flex items-center gap-3 rounded-xl px-3.5 py-2.5", focus)}
        >
          <span className="grid size-[34px] place-items-center rounded-[10px] bg-soft text-ink2">
            <SlidersHorizontal className="size-[17px]" strokeWidth={1.7} />
          </span>
          <b className="text-[14.5px] font-medium">{w.settings}</b>
        </Link>
        <p className="px-2 pt-3 pb-1 text-xs text-muted-foreground">{w.channelsHelp}</p>
      </aside>
      <NewChannel open={making} onClose={() => setMaking(false)} onMade={pick} />
    </>
  );
}
