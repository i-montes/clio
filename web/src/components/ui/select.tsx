import { ChevronDown } from "lucide-react";
import type * as React from "react";

import { cn } from "../../lib/utils";
import { fieldBase } from "./input";

/** A native select dressed as shadcn's: no portal and no injected style, so the CSP holds. */
function Select({ className, children, ...props }: React.ComponentProps<"select">) {
  return (
    <div className={cn("relative", className)}>
      <select
        data-slot="select"
        className={cn(fieldBase, "h-9 cursor-pointer appearance-none py-1 pr-9")}
        {...props}
      >
        {children}
      </select>
      <ChevronDown className="pointer-events-none absolute top-1/2 right-3 size-4 -translate-y-1/2 text-muted-foreground" />
    </div>
  );
}

export { Select };
