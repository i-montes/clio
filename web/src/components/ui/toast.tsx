import { CircleAlert, CircleCheck, X } from "lucide-react";
import { create } from "zustand";

import { cn } from "../../lib/utils";

type Toast = { id: number; kind: "ok" | "error"; title: string; body?: string };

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
    setTimeout(() => set((s) => ({ list: s.list.filter((x) => x.id !== id) })), t.kind === "error" ? 8000 : 4000);
  },
  drop: (id) => set((s) => ({ list: s.list.filter((x) => x.id !== id) })),
}));

export const toast = (t: Omit<Toast, "id">) => useToasts.getState().push(t);

export function Toaster({ closeLabel }: { closeLabel: string }) {
  const { list, drop } = useToasts();
  return (
    <div
      aria-live="polite"
      className="pointer-events-none fixed inset-x-4 bottom-4 z-50 flex flex-col items-stretch gap-2 sm:left-auto sm:w-96"
    >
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
          ) : (
            <CircleAlert className="mt-0.5 size-4 shrink-0 text-destructive" />
          )}
          <div className="flex min-w-0 flex-1 flex-col gap-1">
            <p className="font-medium">{t.title}</p>
            {t.body && <p className="break-words text-muted-foreground">{t.body}</p>}
          </div>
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
