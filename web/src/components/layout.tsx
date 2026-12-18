import {
  Activity,
  Brain,
  KeyRound,
  Menu,
  Power,
  Puzzle,
  ShieldCheck,
  SlidersHorizontal,
  X,
} from "lucide-react";
import { useState } from "react";
import { NavLink, Outlet, useLocation } from "react-router";

import { useClioState } from "../api/client";
import { useT } from "../i18n";
import { cn } from "../lib/utils";
import { Logo } from "./logo";
import { ThemeToggle } from "./theme";
import { Button } from "./ui/button";

export const routes = [
  { to: "/", key: "state", icon: Activity },
  { to: "/settings", key: "settings", icon: SlidersHorizontal },
  { to: "/parts", key: "parts", icon: Puzzle },
  { to: "/approvals", key: "approvals", icon: ShieldCheck },
  { to: "/keys", key: "keys", icon: KeyRound },
  { to: "/memory", key: "memory", icon: Brain },
] as const;

function Nav({ onPick }: { onPick?: () => void }) {
  const t = useT();
  const waiting = useClioState().data?.waiting ?? 0;
  // The Estado's own tabs live under /state.
  const inState = useLocation().pathname.startsWith("/state/");
  return (
    <nav className="flex flex-col gap-0.5">
      {routes.map(({ to, key, icon: Icon }) => (
        <NavLink
          key={to}
          to={to}
          end={to === "/"}
          onClick={onPick}
          className={({ isActive }) =>
            cn(
              "flex items-center gap-3 rounded-md px-3 py-2 text-sm font-medium text-muted-foreground transition-colors hover:bg-accent hover:text-accent-foreground",
              (isActive || (to === "/" && inState)) && "bg-accent text-accent-foreground",
            )
          }
        >
          <Icon className="size-4" />
          <span className="flex-1">{t.nav[key]}</span>
          {key === "approvals" && waiting > 0 && (
            <span className="rounded-full bg-brand px-1.5 text-xs font-semibold text-stone-900 tabular-nums">
              {waiting}
            </span>
          )}
        </NavLink>
      ))}
    </nav>
  );
}

function Brand() {
  return (
    <div className="flex items-center gap-2.5 px-1">
      <Logo className="size-7" />
      <span className="text-base font-semibold tracking-tight">Clio</span>
    </div>
  );
}

/** The page's frame: the sidebar (a menu on a phone) and the page chosen. */
export function Layout({ onStop }: { onStop: () => void }) {
  const t = useT();
  const [open, setOpen] = useState(false);
  // The memory's map takes the whole page; the rest read as a column.
  const full = useLocation().pathname.startsWith("/memory");
  const stop = (
    <Button variant="ghost" size="icon" onClick={onStop} title={t.stop} aria-label={t.stop}>
      <Power />
    </Button>
  );
  return (
    <div className="min-h-svh md:grid md:grid-cols-[15rem_1fr]">
      <aside className="sticky top-0 hidden h-svh flex-col gap-6 border-r bg-sidebar p-3 md:flex">
        <div className="pt-2">
          <Brand />
        </div>
        <Nav />
        <div className="mt-auto flex items-center justify-between">
          <ThemeToggle />
          {stop}
        </div>
      </aside>
      <header className="sticky top-0 z-10 border-b bg-background/90 backdrop-blur md:hidden">
        <div className="flex h-14 items-center justify-between px-4">
          <Brand />
          <div className="flex items-center gap-1">
            <ThemeToggle />
            {stop}
            <Button
              variant="ghost"
              size="icon"
              onClick={() => setOpen(!open)}
              aria-expanded={open}
              aria-label={t.nav.menu}
            >
              {open ? <X /> : <Menu />}
            </Button>
          </div>
        </div>
        {open && (
          <div className="border-t px-2 py-2">
            <Nav onPick={() => setOpen(false)} />
          </div>
        )}
      </header>
      <main className={full ? "min-w-0" : "mx-auto w-full max-w-5xl px-4 py-6 md:px-10 md:py-10"}>
        <Outlet />
      </main>
    </div>
  );
}
