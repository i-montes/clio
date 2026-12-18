import type * as React from "react";

import { cn } from "../../lib/utils";

/**
 * A tooltip in CSS alone (no script, no injected style): it shows on hover and on keyboard
 * focus of what it wraps, which also says it to screen readers through `aria-describedby`.
 */
function Tooltip({
  text,
  id,
  side = "top",
  className,
  children,
}: {
  text: string;
  id: string;
  side?: "top" | "bottom";
  className?: string;
  children: React.ReactNode;
}) {
  return (
    <span className={cn("group/tip relative inline-flex", className)}>
      {children}
      <span
        role="tooltip"
        id={id}
        className={cn(
          "pointer-events-none absolute left-1/2 z-50 w-max max-w-60 -translate-x-1/2 rounded-md bg-primary px-2.5 py-1.5 text-center text-xs text-primary-foreground opacity-0 shadow-md transition-opacity group-focus-within/tip:opacity-100 group-hover/tip:opacity-100",
          side === "top" ? "bottom-full mb-2" : "top-full mt-2",
        )}
      >
        {text}
      </span>
    </span>
  );
}

export { Tooltip };
