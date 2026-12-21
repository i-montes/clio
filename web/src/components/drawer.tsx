import {
  FileText,
  Hash,
  type LucideIcon,
  MessageCircle,
  Moon,
  Newspaper,
  Plus,
  Radar,
  SlidersHorizontal,
  Wallet,
} from "lucide-react";
import { type FormEvent, useEffect, useRef, useState, useSyncExternalStore } from "react";
import { Link, useNavigate } from "react-router";
import { useSWRConfig } from "swr";

import { CHANNELS, createChannel, useChannels } from "../api/channels";
import { type Channel, MAIN } from "../api/contract";
import { fill, useT } from "../i18n";
import { cn } from "../lib/utils";
import { useUi } from "../store/ui";
import { btn, Enso, focus } from "./design";
import { sheet } from "./options";
import { Dialog } from "./ui/dialog";
import { Input } from "./ui/input";
import { Label } from "./ui/label";
import { toast } from "./ui/toast";

const icons: Record<string, LucideIcon> = {
  chat: MessageCircle,
  file: FileText,
  moon: Moon,
  news: Newspaper,
  radar: Radar,
  wallet: Wallet,
};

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

/** «Nuevo canal»: its name and what it is for, made as the person makes it in the terminal. */
function NewChannel({ open, onClose, onMade }: { open: boolean; onClose: () => void; onMade: (key: string) => void }) {
  const t = useT();
  const w = t.web;
  const { mutate } = useSWRConfig();
  const [name, setName] = useState("");
  const [purpose, setPurpose] = useState("");
  const [busy, setBusy] = useState(false);
  const make = async (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    try {
      const r = await createChannel(name.trim(), purpose.trim());
      const list = (await mutate(CHANNELS)) as { channels: Channel[] } | undefined;
      const key = r.key ?? list?.channels.find((c) => c.name === name.trim())?.key;
      toast({ kind: "ok", title: w.created, body: name.trim() });
      setName("");
      setPurpose("");
      onClose();
      if (key) onMade(key);
    } catch (err) {
      toast({ kind: "error", title: t.delicado.failed, body: err instanceof Error ? err.message : String(err) });
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog open={open} onClose={onClose} title={w.newChannel} closeLabel={t.settings.close} className={sheet}>
      <form onSubmit={(e) => void make(e)} className="flex flex-col gap-3">
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="channel-name">{w.newName}</Label>
          <Input id="channel-name" value={name} onChange={(e) => setName(e.target.value)} autoComplete="off" required />
        </div>
        <div className="flex flex-col gap-1.5">
          <Label htmlFor="channel-purpose">{w.newPurpose}</Label>
          <Input id="channel-purpose" value={purpose} onChange={(e) => setPurpose(e.target.value)} autoComplete="off" />
        </div>
        <button type="submit" className={btn("p")} disabled={busy || !name.trim()}>
          {w.create}
        </button>
      </form>
    </Dialog>
  );
}

function Row({ c, on, pick }: { c: Channel; on: boolean; pick: (k: string) => void }) {
  const Icon = icons[c.icon ?? ""] ?? Hash;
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
      <span className="grid size-[34px] shrink-0 place-items-center rounded-[10px] bg-soft text-ink2">
        <Icon className="size-[17px]" strokeWidth={1.7} />
      </span>
      <span className="min-w-0 flex-1">
        <b className="block text-[14.5px] font-medium">{c.name}</b>
        {c.purpose && <span className="block truncate text-xs text-muted-foreground">{c.purpose}</span>}
      </span>
      {c.unread > 0 && (
        <span className="grid h-[18px] min-w-[18px] place-items-center rounded-full bg-seal px-[5px] text-[11px] font-semibold text-background">
          {c.unread}
        </span>
      )}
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
    { key: MAIN, name: "Principal", purpose: w.main, archived: false, unread: 0, open_elsewhere: false },
  ];
  const main = all.find((c) => c.key === MAIN);
  const rest = all.filter((c) => c.key !== MAIN && !c.archived);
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
            aria-current={channel === MAIN ? "page" : undefined}
            onClick={() => pick(MAIN)}
            className={cn(
              "mb-1.5 flex w-full items-center gap-3 rounded-2xl border px-3.5 py-[13px] text-left",
              channel === MAIN ? "bg-background" : "border-transparent",
              focus,
            )}
          >
            <span className="grid size-[34px] shrink-0 place-items-center rounded-[10px] bg-soft">
              <MessageCircle className="size-[18px]" strokeWidth={1.7} />
            </span>
            <span>
              <b className="block font-semibold">{main.name}</b>
              <span className="text-xs text-muted-foreground">{w.main}</span>
            </span>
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
