import { Check } from "lucide-react";
import type { ReactNode } from "react";

import { cn } from "../lib/utils";

// The design's small pieces, shared by the shell and its tabs.

/** Clio's ensō: the circle left open. */
export function Enso({ className }: { className?: string }) {
  return (
    <svg viewBox="0 0 24 24" aria-hidden="true" className={cn("size-[22px] shrink-0", className)}>
      <path d="M12 2.8a9.2 9.2 0 1 0 8.6 6" fill="none" stroke="currentColor" strokeWidth="2.4" strokeLinecap="round" />
    </svg>
  );
}

export const focus = "outline-none focus-visible:ring-[3px] focus-visible:ring-ring/60";

/** What is pressed and has no edge of its own (a row, an icon): the pointer washes it. */
export const press = cn(focus, "transition-colors hover:bg-hover");

/** A button of the design: `p` the main one, `g` quiet, `d` the seal's. */
export const btn = (kind?: "p" | "g" | "d") =>
  cn(
    "inline-flex items-center justify-center gap-2 rounded-[11px] border border-control px-[18px] py-2.5 text-sm font-medium text-ink2 transition active:scale-[.97] disabled:pointer-events-none disabled:opacity-50",
    focus,
    !kind && "hover:bg-hover hover:text-foreground",
    kind === "p" && "border-primary bg-primary text-primary-foreground hover:opacity-85",
    kind === "g" && "border-transparent px-2 text-muted-foreground hover:bg-hover hover:text-foreground",
    kind === "d" && "border-seal text-seal hover:bg-seal/12",
  );

/** A chip of a filter row. */
export const chip = (on: boolean) =>
  cn(
    "rounded-[14px] border px-[11px] py-1.5 text-xs whitespace-nowrap transition-colors",
    focus,
    on ? "border-soft bg-soft font-medium text-foreground" : "border-control text-muted-foreground hover:bg-hover hover:text-foreground",
  );

/** A page's title and the line under it. */
export function Head({ title, sub }: { title: string; sub?: ReactNode }) {
  return (
    <>
      <h1 className="mb-0.5 font-display text-[26px] font-semibold tracking-tight">{title}</h1>
      {sub && <p className="mb-[18px] text-[13.5px] text-muted-foreground">{sub}</p>}
    </>
  );
}

/** A group's label, in small capitals. */
export const Group = ({ children }: { children: ReactNode }) => (
  <h2 className="mt-5 mb-1.5 text-[11px] font-medium tracking-[0.1em] text-muted-foreground uppercase">{children}</h2>
);

/** A row of a list or a sheet (in a `divide-y`): what it is, a line under it, and its control. */
export function Opt({
  title,
  sub,
  children,
  className,
}: {
  title: ReactNode;
  sub?: ReactNode;
  children?: ReactNode;
  className?: string;
}) {
  return (
    <div className={cn("flex items-center gap-3.5 py-3", className)}>
      <div className="min-w-0 flex-1">
        <b className="block text-[14.5px] font-medium">{title}</b>
        {sub && <span className="block text-[12.5px] text-muted-foreground">{sub}</span>}
      </div>
      {children}
    </div>
  );
}

/** A task's or an item's state as a ring: waiting, working, done or stopped. */
export function Ring({ kind }: { kind: "wait" | "run" | "ok" | "off" }) {
  return (
    <span
      aria-hidden="true"
      className={cn(
        "grid size-5 shrink-0 place-items-center rounded-full border-2",
        kind === "wait" && "border-seal",
        kind === "run" && "animate-spin border-border border-t-seal",
        kind === "ok" && "border-success bg-success text-background",
        kind === "off" && "border-muted-foreground",
      )}
    >
      {kind === "ok" && <Check className="size-3" strokeWidth={3} />}
    </span>
  );
}

/** What a tab shows when it has nothing: the ensō and a line. */
export function Empty({ title, children }: { title: string; children?: ReactNode }) {
  return (
    <div className="flex flex-col items-center gap-2.5 px-8 py-16 text-center text-muted-foreground">
      <Enso className="size-11 text-foreground" />
      <b className="font-display text-xl font-semibold text-foreground">{title}</b>
      {children}
    </div>
  );
}
