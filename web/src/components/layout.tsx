import { ChevronLeft } from "lucide-react";
import { Link, Outlet } from "react-router";

import { useT } from "../i18n";
import { cn } from "../lib/utils";
import { Enso, focus } from "./design";

/**
 * The frame of the pages the design does not draw (Estado and its tabs, Ajustes, Piezas, Llaves):
 * a way back to the tabs and the page in a column. The Clio panel and Piezas lead here.
 */
export function Layout() {
  const t = useT();
  return (
    <div className="min-h-svh">
      <header className="sticky top-0 z-10 border-b bg-background/90 backdrop-blur">
        <div className="mx-auto flex h-14 max-w-5xl items-center gap-2 px-2 md:px-6">
          <Link to="/" aria-label={t.web.back} className={cn("grid size-10 place-items-center rounded-full", focus)}>
            <ChevronLeft className="size-[22px]" strokeWidth={1.7} />
          </Link>
          <Enso className="size-6" />
          <span className="font-display text-lg font-semibold">Clio</span>
        </div>
      </header>
      <main className="mx-auto w-full max-w-5xl px-4 py-6 md:px-10 md:py-10">
        <Outlet />
      </main>
    </div>
  );
}
