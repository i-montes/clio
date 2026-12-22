import type * as React from "react";

import { cn } from "../../lib/utils";

export const fieldBase =
  "w-full min-w-0 rounded-md border border-control bg-card px-3 text-sm shadow-xs transition-[color,border-color,box-shadow] outline-none enabled:hover:border-ring placeholder:text-muted-foreground focus-visible:border-ring focus-visible:ring-[3px] focus-visible:ring-ring/50 disabled:cursor-not-allowed disabled:opacity-50 aria-invalid:border-destructive aria-invalid:ring-destructive/20";

function Input({ className, ...props }: React.ComponentProps<"input">) {
  return <input data-slot="input" className={cn(fieldBase, "h-9 py-1", className)} {...props} />;
}

export { Input };
