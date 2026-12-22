import { ChevronDown, LayoutGrid, ListChecks, type LucideIcon, MessageCircle, Network, Pencil } from "lucide-react";
import { type ReactNode, useState } from "react";
import { NavLink, Outlet, useLocation } from "react-router";

import { useChannels } from "../api/channels";
import { useClioState } from "../api/client";
import { useT } from "../i18n";
import { cn } from "../lib/utils";
import { useUi } from "../store/ui";
import { ChannelIcon } from "./channel-style";
import { ClioPanel } from "./clio-panel";
import { Enso, focus } from "./design";
import { Drawer } from "./drawer";
import { Pieces } from "./pieces";

const tabs: { to: string; key: "chat" | "approvals" | "create" | "memory"; icon: LucideIcon }[] = [
  { to: "/", key: "chat", icon: MessageCircle },
  { to: "/approvals", key: "approvals", icon: ListChecks },
  { to: "/create", key: "create", icon: Pencil },
  { to: "/memory", key: "memory", icon: Network },
];

const round = cn("glass pointer-events-auto relative grid size-[42px] place-items-center rounded-full", focus);

/** A tab's scrolling page, under the top bar and above the tab bar. */
export const Page = ({ children }: { children: ReactNode }) => (
  <div className="fade-top h-full overflow-y-auto px-[18px] pt-[62px] pb-[110px] [scrollbar-width:none]">
    <div className="mx-auto max-w-2xl">{children}</div>
  </div>
);

/**
 * The design's frame: the top bar (channels, the title, Piezas and Clio), the tab page, the
 * floating tab bar, the drawer of channels (fixed at the left on a wide screen) and the sheets.
 */
export function Frame({ onStop }: { onStop: () => void }) {
  const t = useT().web;
  const path = useLocation().pathname;
  const [drawer, setDrawer] = useState(false);
  const [open, setOpen] = useState<"parts" | "clio" | null>(null);
  const channel = useUi((s) => s.channel);
  const channels = useChannels().data?.channels;
  const waiting = useClioState().data?.waiting ?? 0;
  const tab = tabs.find((x) => x.to !== "/" && path.startsWith(x.to))?.key ?? "chat";
  const here = channels?.find((c) => c.key === channel);
  const title = tab === "chat" ? (here?.name ?? "Principal") : t.tabs[tab];
  const unread = channels?.some((c) => c.key !== channel && !c.archived && c.unread);
  return (
    <div className="flex h-svh overflow-hidden bg-background">
      <Drawer open={drawer} onClose={() => setDrawer(false)} />
      <div className="relative min-w-0 flex-1">
        <header className="pointer-events-none absolute inset-x-0 top-2 z-20 grid h-[52px] grid-cols-[1fr_auto_1fr] items-center px-2.5">
          <button
            type="button"
            aria-label={t.channels}
            aria-expanded={drawer}
            onClick={() => setDrawer(true)}
            className={cn(round, "justify-self-start md:invisible")}
          >
            <svg
              viewBox="0 0 24 24"
              className="size-[21px]"
              fill="none"
              stroke="currentColor"
              strokeWidth="1.7"
              strokeLinecap="round"
              aria-hidden="true"
            >
              <path d="M4 7h16M4 12h16M4 17h10" />
            </svg>
            {unread && (
              <i className="absolute top-[9px] right-[9px] size-2 box-content rounded-full border-2 border-background bg-seal" />
            )}
          </button>
          <button
            type="button"
            onClick={() => setDrawer(true)}
            className={cn(
              "glass pointer-events-auto flex h-[42px] max-w-[210px] items-center gap-[5px] rounded-[22px] px-2.5 font-display text-[17px] font-semibold md:pointer-events-none",
              focus,
            )}
          >
            {tab === "chat" && here && (
              <ChannelIcon
                icon={here.icon}
                color={here.color}
                className="size-[26px] rounded-lg"
                size="size-[15px]"
              />
            )}
            <span className="truncate">{title}</span>
            {tab === "chat" && <ChevronDown className="size-3.5 text-muted-foreground md:hidden" strokeWidth={1.7} />}
          </button>
          <div className="glass pointer-events-auto flex justify-self-end rounded-3xl">
            <button
              type="button"
              aria-label={t.pieces}
              onClick={() => setOpen("parts")}
              className={cn("grid size-[42px] place-items-center rounded-full", focus)}
            >
              <LayoutGrid className="size-5" strokeWidth={1.7} />
            </button>
            <button
              type="button"
              aria-label={t.clio}
              onClick={() => setOpen("clio")}
              className={cn("grid size-[42px] place-items-center rounded-full", focus)}
            >
              <Enso />
            </button>
          </div>
        </header>
        <main className="absolute inset-0">
          <Outlet />
        </main>
        <nav className="glass absolute inset-x-3 bottom-3.5 z-20 mx-auto flex h-[58px] max-w-xl gap-1 rounded-[30px] p-[5px]">
          {tabs.map(({ to, key, icon: Icon }) => (
            <NavLink
              key={to}
              to={to}
              end
              className={({ isActive }) =>
                cn(
                  "relative flex flex-1 flex-col items-center justify-center gap-px rounded-[25px] text-[10px] text-muted-foreground",
                  focus,
                  isActive && "bg-soft font-semibold text-foreground",
                )
              }
            >
              <Icon className="size-[21px]" strokeWidth={1.7} />
              {t.tabs[key]}
              {key === "approvals" && waiting > 0 && (
                <span className="absolute top-[5px] left-[calc(50%+6px)] grid h-4 min-w-4 place-items-center rounded-lg bg-seal px-1 text-[10px] font-semibold text-background">
                  {waiting}
                </span>
              )}
            </NavLink>
          ))}
        </nav>
      </div>
      <Pieces open={open === "parts"} onClose={() => setOpen(null)} />
      <ClioPanel open={open === "clio"} onClose={() => setOpen(null)} onStop={onStop} />
    </div>
  );
}
