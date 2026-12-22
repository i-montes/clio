import { ChevronDown, LayoutGrid, ListChecks, type LucideIcon, MessageCircle, Network, Pencil } from "lucide-react";
import { type ReactNode, useState } from "react";
import { NavLink, Outlet, useLocation } from "react-router";

import { useChannels } from "../api/channels";
import { useClioState } from "../api/client";
import { useT } from "../i18n";
import { cn } from "../lib/utils";
import { useUi } from "../store/ui";
import { ChannelMenu } from "./channel-menu";
import { ChannelIcon, colorOf } from "./channel-style";
import { ClioPanel } from "./clio-panel";
import { Enso, press } from "./design";
import { barRow, Drawer } from "./drawer";
import { Pieces } from "./pieces";

const tabs: { to: string; key: "chat" | "approvals" | "create" | "memory"; icon: LucideIcon }[] = [
  { to: "/", key: "chat", icon: MessageCircle },
  { to: "/approvals", key: "approvals", icon: ListChecks },
  { to: "/create", key: "create", icon: Pencil },
  { to: "/memory", key: "memory", icon: Network },
];

const round = cn("glass pointer-events-auto relative grid size-[42px] place-items-center rounded-full", press, "hover:bg-soft");

/** A tab's scrolling page, under the top bar and above the tab bar. */
export const Page = ({ children }: { children: ReactNode }) => (
  <div className="fade-top h-full overflow-y-auto px-[18px] pt-[62px] pb-[110px] [scrollbar-width:none] md:pb-12 md:[scrollbar-width:thin]">
    <div className="mx-auto max-w-2xl">{children}</div>
  </div>
);

/**
 * The design's frame: the top bar (channels, the title, Piezas and Clio), the tab page, the
 * floating tab bar, the drawer of channels and the sheets. On a wide screen the drawer is fixed at
 * the left and holds the tabs, so there is no tab bar.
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
      <Drawer open={drawer} onClose={() => setDrawer(false)}>
        {tabs
          .filter((x) => x.key !== "chat")
          .map(({ to, key, icon: Icon }) => (
            <NavLink key={to} to={to} className={({ isActive }) => barRow(isActive)}>
              <Icon className="mx-[3px] size-[18px]" strokeWidth={1.7} aria-hidden="true" />
              <span className="flex-1">{t.tabs[key]}</span>
              {key === "approvals" && waiting > 0 && (
                <span className="grid h-[18px] min-w-[18px] place-items-center rounded-full bg-seal px-1 text-[11px] font-semibold text-background">
                  {waiting}
                </span>
              )}
            </NavLink>
          ))}
      </Drawer>
      <div className="relative min-w-0 flex-1">
        <header className="pointer-events-none absolute inset-x-0 top-2 z-20 grid h-[52px] grid-cols-[1fr_auto_1fr] items-center px-2.5 md:top-0 md:grid-cols-[1fr_auto] md:px-4">
          <button
            type="button"
            aria-label={t.channels}
            aria-expanded={drawer}
            onClick={() => setDrawer(true)}
            className={cn(round, "justify-self-start md:hidden")}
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
          <div className="flex min-w-0 items-center md:col-start-1 md:justify-self-start">
            <button
              type="button"
              onClick={() => setDrawer(true)}
              className={cn(
                "pointer-events-auto flex h-[42px] max-w-[210px] items-center gap-[5px] rounded-[22px] px-2.5 text-[17px] font-semibold max-md:glass max-md:hover:bg-soft",
                "md:pointer-events-none md:max-w-full md:min-w-0 md:px-1 md:text-[15px]",
                // The others say their name in the page itself.
                tab !== "chat" && "md:hidden",
                press,
              )}
            >
              {tab === "chat" && here && (
                <ChannelIcon
                  icon={here.icon}
                  color={colorOf(here)}
                  className="size-[26px] rounded-lg md:bg-transparent"
                  size="size-[15px]"
                />
              )}
              <span className="truncate font-display">{title}</span>
              {tab === "chat" && here?.purpose && (
                <span className="ml-1.5 hidden truncate text-[13px] font-normal text-muted-foreground md:block">
                  {here.purpose}
                </span>
              )}
              {tab === "chat" && <ChevronDown className="size-3.5 text-muted-foreground md:hidden" strokeWidth={1.7} />}
            </button>
            {tab === "chat" && here && <ChannelMenu c={here} className="pointer-events-auto max-md:hidden" />}
          </div>
          <div className="pointer-events-auto flex justify-self-end rounded-3xl max-md:glass md:col-start-2 md:gap-1">
            <button
              type="button"
              aria-label={t.pieces}
              onClick={() => setOpen("parts")}
              className={cn("grid size-[42px] place-items-center rounded-full md:size-9 md:rounded-lg", press)}
            >
              <LayoutGrid className="size-5" strokeWidth={1.7} />
            </button>
            <button
              type="button"
              aria-label={t.clio}
              onClick={() => setOpen("clio")}
              className={cn("grid size-[42px] place-items-center rounded-full md:size-9 md:rounded-lg", press)}
            >
              <Enso />
            </button>
          </div>
        </header>
        <main className="absolute inset-0">
          <Outlet />
        </main>
        <nav className="glass absolute inset-x-3 bottom-3.5 z-20 mx-auto flex md:hidden h-[58px] max-w-xl gap-1 rounded-[30px] p-[5px]">
          {tabs.map(({ to, key, icon: Icon }) => (
            <NavLink
              key={to}
              to={to}
              end
              className={({ isActive }) =>
                cn(
                  "relative flex flex-1 flex-col items-center justify-center gap-px rounded-[25px] text-[10px] text-muted-foreground",
                  press,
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
