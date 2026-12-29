import { Bell, CircleAlert, CircleCheck, X } from "lucide-react";
import type { ReactNode } from "react";
import { create } from "zustand";

import { cn } from "../../lib/utils";

/** `note`: something Clio notifies; `go` opens what it is about. */
type Toast = { id: number; kind: "ok" | "error" | "note"; title: string; body?: string; go?: () => void };

type Toasts = {
  list: Toast[];
  push: (t: Omit<Toast, "id">) => void;
  drop: (id: number) => void;
};

let next = 1;

/** The page's notices: a store any part of the page pushes to, drawn by `Toaster`. */
export const useToasts = create<Toasts>()((set) => ({
  list: [],
  push: (t) => {
    const id = next++;
    set((s) => ({ list: [...s.list.slice(-3), { ...t, id }] }));
    setTimeout(() => set((s) => ({ list: s.list.filter((x) => x.id !== id) })), t.kind === "ok" ? 4000 : 8000);
  },
  drop: (id) => set((s) => ({ list: s.list.filter((x) => x.id !== id) })),
}));

export const toast = (t: Omit<Toast, "id">) => useToasts.getState().push(t);

function Body({ t, drop }: { t: Toast; drop: (id: number) => void }) {
  const text = (
    <>
      <span className="font-medium">{t.title}</span>
      {t.body && <span className="break-words text-muted-foreground">{t.body}</span>}
    </>
  );
  const box = "flex min-w-0 flex-1 flex-col gap-1 text-left";
  const go = () => {
    t.go?.();
    drop(t.id);
  };
  return t.go ? (
    <button type="button" onClick={go} className={cn(box, "rounded hover:opacity-80")}>
      {text}
    </button>
  ) : (
    <div className={box}>{text}</div>
  );
}

/** `children`: what stays above the toasts until the person answers it. */
export function Toaster({ closeLabel, children }: { closeLabel: string; children?: ReactNode }) {
  const { list, drop } = useToasts();
  return (
    <div
      aria-live="polite"
      className="print:hidden pointer-events-none fixed inset-x-4 top-16 z-50 flex flex-col items-stretch gap-2 sm:left-auto sm:w-96"
    >
      {children}
      {list.map((t) => (
        <div
          key={t.id}
          role={t.kind === "error" ? "alert" : "status"}
          className={cn(
            "pointer-events-auto flex items-start gap-3 rounded-lg border bg-card p-4 text-sm shadow-lg",
            t.kind === "error" && "border-destructive/40",
          )}
        >
          {t.kind === "ok" ? (
            <CircleCheck className="mt-0.5 size-4 shrink-0 text-success" />
          ) : t.kind === "note" ? (
            <Bell className="mt-0.5 size-4 shrink-0 text-ink2" />
          ) : (
            <CircleAlert className="mt-0.5 size-4 shrink-0 text-destructive" />
          )}
          <Body t={t} drop={drop} />
          <button
            type="button"
            onClick={() => drop(t.id)}
            aria-label={closeLabel}
            className="-m-1 rounded p-1 text-muted-foreground hover:text-foreground"
          >
            <X className="size-4" />
          </button>
        </div>
      ))}
    </div>
  );
}
