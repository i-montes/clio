import {
  ChevronDown,
  FileText,
  ListChecks,
  type LucideIcon,
  MessageCircle,
  Network,
  SlidersHorizontal,
  Wallet,
  Wrench,
} from "lucide-react";
import { type ReactNode, useLayoutEffect, useRef, useState } from "react";
import { NavLink, Outlet, useLocation } from "react-router";

import { useChannels } from "../api/channels";
import { useClioState } from "../api/client";
import { useT } from "../i18n";
import { cn } from "../lib/utils";
import { useUi } from "../store/ui";
import { ChannelMenu } from "./channel-menu";
import { ChannelIcon, colorOf } from "./channel-style";
import { press } from "./design";
import { barRow, Drawer } from "./drawer";

type Key = "chat" | "approvals" | "artifacts" | "parts" | "memory" | "usage" | "settings";

/** The page's places, in order. The bar at the left has them all, the chat as its channels and
 * Ajustes at its foot; the phone's tab bar has room for five: Herramientas and Gastos are in the drawer. */
const tabs: { to: string; key: Key; icon: LucideIcon }[] = [
  { to: "/", key: "chat", icon: MessageCircle },
  { to: "/approvals", key: "approvals", icon: ListChecks },
  { to: "/artifacts", key: "artifacts", icon: FileText },
  { to: "/parts", key: "parts", icon: Wrench },
  { to: "/memory", key: "memory", icon: Network },
  { to: "/usage", key: "usage", icon: Wallet },
  { to: "/settings", key: "settings", icon: SlidersHorizontal },
];

const round = cn("glass pointer-events-auto relative grid size-[42px] place-items-center rounded-full", press, "hover:bg-soft");

/** A tab's scrolling page, under the top bar and above the tab bar; `wide` for cards and tables. */
export function Page({ children, wide }: { children: ReactNode; wide?: boolean }) {
  const ref = useRef<HTMLDivElement>(null);
  const { pathname } = useLocation();
  // The same box holds the next page too: it opens at its top. In braces: newer browsers return a
  // promise from scrollTo, and React would call it as the effect's cleanup.
  useLayoutEffect(() => {
    ref.current?.scrollTo(0, 0);
  }, [pathname]);
  return (
    <div
      ref={ref}
      className="fade-top h-full overflow-y-auto px-[18px] pt-[62px] pb-[110px] [scrollbar-width:none] md:pb-12 md:[scrollbar-width:thin]"
    >
      <div className={cn("@container mx-auto", wide ? "max-w-5xl" : "max-w-2xl")}>{children}</div>
    </div>
  );
}

/**
 * The one frame of every page: the top bar (the menu and, in the chat, the channel), the page, the floating tab
 * bar and the drawer with the pages and the channels. On a wide screen the drawer is fixed at the
 * left, so there is no tab bar.
 */
export function Frame() {
  const t = useT().web;
  const path = useLocation().pathname;
  const [drawer, setDrawer] = useState(false);
  const channel = useUi((s) => s.channel);
  const channels = useChannels().data?.channels;
  const waiting = useClioState().data?.waiting ?? 0;
  const here = channels?.find((c) => c.key === channel);
  const unread = channels?.some((c) => c.key !== channel && !c.archived && c.unread);
  return (
    <div className="flex h-svh overflow-hidden bg-background print:block print:h-auto print:overflow-visible">
      <Drawer open={drawer} onClose={() => setDrawer(false)}>
        {tabs.slice(1, -1).map(({ to, key, icon: Icon }) => (
          <NavLink key={to} to={to} onClick={() => setDrawer(false)} className={({ isActive }) => barRow(isActive)}>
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
        <header className="print:hidden pointer-events-none absolute inset-x-0 top-2 z-20 grid h-[52px] grid-cols-[1fr_auto_1fr] items-center px-2.5 md:top-0 md:flex md:px-4">
          <button
            type="button"
            aria-label={t.nav}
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
          <div className="flex min-w-0 items-center">
            {/* The other pages say their name themselves. */}
            {path === "/" && (
              <>
                <button
                  type="button"
                  onClick={() => setDrawer(true)}
                  className={cn(
                    "pointer-events-auto flex h-[42px] max-w-[210px] items-center gap-[5px] rounded-[22px] px-2.5 text-[17px] font-semibold max-md:glass max-md:hover:bg-soft",
                    "md:pointer-events-none md:max-w-full md:min-w-0 md:px-1 md:text-[15px]",
                    press,
                  )}
                >
                  {here && (
                    <ChannelIcon
                      icon={here.icon}
                      color={colorOf(here)}
                      className="size-[26px] rounded-lg md:bg-transparent"
                      size="size-[15px]"
                    />
                  )}
                  <span className="truncate font-display">{here?.name ?? "Principal"}</span>
                  {here?.purpose && (
                    <span className="ml-1.5 hidden truncate text-[13px] font-normal text-muted-foreground md:block">
                      {here.purpose}
                    </span>
                  )}
                  <ChevronDown className="size-3.5 text-muted-foreground md:hidden" strokeWidth={1.7} />
                </button>
                {here && <ChannelMenu c={here} className="pointer-events-auto max-md:hidden" />}
              </>
            )}
          </div>
        </header>
        <main className="absolute inset-0 print:static">
          <Outlet />
        </main>
        <nav className="print:hidden glass absolute inset-x-3 bottom-3.5 z-20 mx-auto flex md:hidden h-[58px] max-w-xl gap-1 rounded-[30px] p-[5px]">
          {tabs.filter((x) => x.key !== "usage" && x.key !== "parts").map(({ to, key, icon: Icon }) => (
            <NavLink
              key={to}
              to={to}
              end={to === "/"}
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
    </div>
  );
}
