import { Check, ChevronDown, ChevronUp, Plus, SlidersHorizontal } from "lucide-react";
import { type ReactNode, useEffect, useRef, useState, useSyncExternalStore } from "react";
import { Link, useLocation, useNavigate } from "react-router";
import { useSWRConfig } from "swr";

import { CHANNELS, editChannel, orderChannels, useChannels } from "../api/channels";
import { type Channel, MAIN } from "../api/contract";
import { fill, useT } from "../i18n";
import { cn } from "../lib/utils";
import { useUi } from "../store/ui";
import { ChannelMenu, ChannelSheet, Menu, useChannelAct } from "./channel-menu";
import { ChannelIcon, colorOf } from "./channel-style";
import { Enso, press } from "./design";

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

function Row({
  c,
  on,
  pick,
  onReorder,
  move,
}: {
  c: Channel;
  on: boolean;
  pick: (k: string) => void;
  onReorder?: () => void;
  /** While they are ordered: the channel one place up or down, where it can go. */
  move?: { up?: () => void; down?: () => void };
}) {
  const w = useT().web;
  const menu = useRef<HTMLDivElement>(null);
  return (
    <div
      className="group relative"
      onContextMenu={(e) => {
        const m = menu.current;
        if (move || !m) return;
        e.preventDefault();
        // Opened with the button still down, its release would count as a click outside.
        if (e.buttons) addEventListener("pointerup", () => setTimeout(() => m.showPopover()), { once: true });
        else m.showPopover();
      }}
    >
      <button
        type="button"
        aria-current={on ? "page" : undefined}
        onClick={() => pick(c.key)}
        title={c.purpose || undefined}
        className={cn(row, "pr-12", move ? "md:pr-16" : "md:pr-2.5", press, on && "bg-chosen hover:bg-chosen")}
      >
        <ChannelIcon icon={c.icon ?? (c.main ? "chat" : undefined)} color={colorOf(c)} className={mark} />
        <span className="min-w-0 flex-1">
          <b className="block truncate text-[14.5px] font-medium">{c.name}</b>
          {(c.purpose || c.main) && (
            <span className="block truncate text-xs text-muted-foreground md:hidden">{c.purpose || w.main}</span>
          )}
        </span>
        {/* On a wide screen «⋯» takes its place under the pointer. */}
        <span className="md:group-focus-within:invisible md:group-hover:invisible">
          <Mark c={c} />
        </span>
      </button>
      <div className="absolute inset-y-0 right-1.5 flex items-center">
        {move ? (
          ([
            [move.up, ChevronUp, w.menu.up],
            [move.down, ChevronDown, w.menu.down],
          ] as const).map(([go, Icon, label]) => (
            <button
              key={label}
              type="button"
              disabled={!go}
              aria-label={fill(label, { name: c.name })}
              onClick={go}
              className={cn("grid size-9 place-items-center rounded-lg text-ink2 disabled:opacity-30 md:size-7", press)}
            >
              <Icon className="size-[18px]" strokeWidth={1.7} />
            </button>
          ))
        ) : (
          <ChannelMenu
            c={c}
            menu={menu}
            onReorder={onReorder}
            className="md:opacity-0 md:group-hover:opacity-100 md:focus-visible:opacity-100 md:aria-expanded:opacity-100"
          />
        )}
      </div>
    </div>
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
  const [ordering, setOrdering] = useState(false);
  const { mutate } = useSWRConfig();
  const { busy, run } = useChannelAct();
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
  // As the server orders them: `principal`, then the person's order.
  const listed = all.filter((c) => !c.archived);
  const groups = [...new Set(listed.map((c) => c.group ?? null))].sort((a, b) => Number(!!a) - Number(!!b));
  const archived = all.filter((c) => c.archived);
  const pick = (k: string) => {
    setChannel(k);
    void navigate("/");
    onClose();
  };
  /** `c` changes places with `to`, the one next to it in its group. */
  const swap = (c: Channel, to?: Channel) =>
    to &&
    !to.main &&
    (() => {
      const next = all.map((x) => (x.key === c.key ? to : x.key === to.key ? c : x));
      void mutate(CHANNELS, { channels: next }, { revalidate: false });
      void run(() => orderChannels(next.filter((x) => !x.main).map((x) => x.key)));
    });
  /** The group goes, its channels stay: they are listed without one, the archived too. */
  const ungroup = (g: string) =>
    void run(async () => {
      for (const c of all) if (c.group === g) await editChannel(c.key, { group: null });
    });
  const rows = (of: Channel[]) =>
    of.map((c, n) => (
      <Row
        key={c.key}
        c={c}
        on={chatting && channel === c.key}
        pick={pick}
        onReorder={() => setOrdering(true)}
        move={
          ordering && !c.main && !c.archived
            ? { up: swap(c, of[n - 1]) || undefined, down: swap(c, of[n + 1]) || undefined }
            : undefined
        }
      />
    ));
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
            {ordering ? (
              <button
                type="button"
                onClick={() => setOrdering(false)}
                className={cn("flex h-9 items-center gap-1 rounded-lg px-2 text-[13px] font-medium md:h-7", press)}
              >
                <Check className="size-4" strokeWidth={2} aria-hidden="true" />
                {w.parts.done}
              </button>
            ) : (
              !error &&
              data && (
                <button
                  type="button"
                  aria-label={w.newChannel}
                  title={w.newChannel}
                  onClick={() => setMaking(true)}
                  className={cn("grid size-9 place-items-center rounded-lg text-ink2 md:size-7", press)}
                >
                  <Plus className="size-[18px]" strokeWidth={1.7} />
                </button>
              )
            )}
          </div>
          {groups.map((g) => {
            const of = listed.filter((c) => (c.group ?? null) === g);
            if (g === null) return <div key="" className="flex flex-col gap-0.5">{rows(of)}</div>;
            return (
              <div key={g} className="relative mt-3">
                <details open>
                  <summary
                    className={cn(
                      "mb-0.5 truncate rounded-lg py-2 pr-12 pl-2.5 text-[13px] text-muted-foreground md:py-1.5",
                      press,
                    )}
                  >
                    {g}
                  </summary>
                  <div className="flex flex-col gap-0.5">{rows(of)}</div>
                </details>
                <div className="absolute top-0 right-1.5">
                  <Menu
                    label={fill(w.menu.of, { name: g })}
                    items={[{ label: w.menu.ungroup, go: () => ungroup(g) }]}
                    disabled={busy}
                  />
                </div>
              </div>
            );
          })}
          {archived.length > 0 && (
            <details className="mt-2">
              <summary className={cn("rounded-lg px-2.5 py-2 text-xs text-muted-foreground", press)}>
                {fill(w.archived, { n: String(archived.length) })}
              </summary>
              {rows(archived)}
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
      {making && <ChannelSheet onClose={() => setMaking(false)} onMade={pick} />}
    </>
  );
}
