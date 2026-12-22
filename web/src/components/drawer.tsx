import { Plus, SlidersHorizontal } from "lucide-react";
import { type FormEvent, type ReactNode, useEffect, useRef, useState, useSyncExternalStore } from "react";
import { Link, useLocation, useNavigate } from "react-router";
import { useSWRConfig } from "swr";

import { CHANNELS, createChannel, useChannels } from "../api/channels";
import { type Channel, MAIN } from "../api/contract";
import { fill, useT } from "../i18n";
import { cn } from "../lib/utils";
import { useUi } from "../store/ui";
import { type ChannelColor, ChannelIcon, COLORS, colorClass, ICONS } from "./channel-style";
import { btn, Enso, focus, press } from "./design";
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
          className={cn("self-center rounded-[22px] transition-opacity hover:opacity-85", focus)}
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
                    icon === k ? cn("ch-tile", colorClass(color)) : "text-ink2 transition-colors hover:bg-hover",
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
                  "ch-dot size-9 rounded-full transition-transform hover:scale-110",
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

/** A row of the bar: compact on a wide screen, a finger's height on a phone. */
const row = "flex w-full items-center gap-3 rounded-xl px-2.5 py-2.5 text-left md:gap-2.5 md:rounded-lg md:py-1.5";
/** Its icon: on its tile on a phone, alone in its colour on a wide screen. */
const mark = "md:size-6 md:bg-transparent";

/** One of the bar's own pages (Aprobaciones, Crear…), as the shell lists them. */
export const barRow = (on: boolean) =>
  cn(row, "text-[14.5px] text-ink2", press, on && "bg-chosen font-medium text-foreground hover:bg-chosen");

function Row({ c, on, pick }: { c: Channel; on: boolean; pick: (k: string) => void }) {
  const main = useT().web.main;
  return (
    <button
      type="button"
      aria-current={on ? "page" : undefined}
      onClick={() => pick(c.key)}
      title={c.purpose || undefined}
      className={cn(row, press, on && "bg-chosen hover:bg-chosen")}
    >
      <ChannelIcon icon={c.icon ?? (c.main ? "chat" : undefined)} color={c.color} className={mark} />
      <span className="min-w-0 flex-1">
        <b className="block truncate text-[14.5px] font-medium">{c.name}</b>
        {(c.purpose || c.main) && (
          <span className="block truncate text-xs text-muted-foreground md:hidden">{c.purpose || main}</span>
        )}
      </span>
      <Mark c={c} />
    </button>
  );
}

/** «Canales»: the main chat, the channels with their purpose, a new one and the settings. On a wide
 * screen it stays at the left, with the shell's own pages (`children`) over the channels. */
export function Drawer({ open, onClose, children }: { open: boolean; onClose: () => void; children?: ReactNode }) {
  const t = useT();
  const w = t.web;
  const isWide = useWide();
  const navigate = useNavigate();
  const chatting = useLocation().pathname === "/";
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
      running: false,
      queued: 0,
    },
  ];
  const listed = all.filter((c) => !c.archived).sort((a, b) => Number(b.main) - Number(a.main));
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
          "fixed inset-y-0 left-0 z-40 flex w-[310px] max-w-[85vw] flex-col border-r bg-sidebar transition-transform duration-300 ease-out",
          "md:static md:z-auto md:w-[272px] md:translate-x-0",
          open ? "translate-x-0" : "-translate-x-[102%]",
        )}
      >
        <div className="flex items-center gap-2.5 px-5 pt-5 pb-3 md:pt-4">
          <Enso className="size-[26px]" />
          <b className="font-display text-xl font-semibold">Clio</b>
        </div>
        <div className="min-h-0 flex-1 overflow-y-auto px-2.5 pb-3 [scrollbar-width:thin]">
          {children && <nav className="mb-4 hidden flex-col gap-0.5 md:flex">{children}</nav>}
          <div className="mb-1 flex h-9 items-center justify-between pr-1 pl-2.5">
            <h2 className="text-[13px] text-muted-foreground">{w.channels}</h2>
            {!error && data && (
              <button
                type="button"
                aria-label={w.newChannel}
                title={w.newChannel}
                onClick={() => setMaking(true)}
                className={cn("grid size-9 place-items-center rounded-lg text-ink2 md:size-7", press)}
              >
                <Plus className="size-[18px]" strokeWidth={1.7} />
              </button>
            )}
          </div>
          <div className="flex flex-col gap-0.5">
            {listed.map((c) => (
              <Row key={c.key} c={c} on={chatting && channel === c.key} pick={pick} />
            ))}
          </div>
          {archived.length > 0 && (
            <details className="mt-2">
              <summary className={cn("rounded-lg px-2.5 py-2 text-xs text-muted-foreground", press)}>
                {fill(w.archived, { n: String(archived.length) })}
              </summary>
              {archived.map((c) => (
                <Row key={c.key} c={c} on={chatting && channel === c.key} pick={pick} />
              ))}
            </details>
          )}
          <p className="px-2.5 pt-3 text-xs text-muted-foreground md:hidden">{w.channelsHelp}</p>
        </div>
        <div className="border-t p-2.5">
          <Link to="/settings" onClick={onClose} className={barRow(false)}>
            <SlidersHorizontal className="mx-[3px] size-[18px]" strokeWidth={1.7} aria-hidden="true" />
            {w.settings}
          </Link>
        </div>
      </aside>
      <NewChannel open={making} onClose={() => setMaking(false)} onMade={pick} />
    </>
  );
}
