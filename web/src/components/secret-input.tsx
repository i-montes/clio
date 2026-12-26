import type { ReactNode } from "react";

import { Input } from "./ui/input";
import { Label } from "./ui/label";

/** A field that only goes in: never filled from Clio, emptied once sent. `fresh`: a password being
 * chosen, which the browser may offer to keep. */
export function SecretInput(props: {
  id: string;
  label: string;
  value: string;
  onChange: (v: string) => void;
  hint?: ReactNode;
  fresh?: boolean;
}) {
  return (
    <div className="flex min-w-0 flex-col gap-1.5">
      <Label htmlFor={props.id}>{props.label}</Label>
      <Input
        id={props.id}
        type="password"
        autoComplete={props.fresh ? "new-password" : "off"}
        spellCheck={false}
        value={props.value}
        onChange={(e) => props.onChange(e.target.value)}
      />
      {props.hint && <p className="text-xs text-muted-foreground">{props.hint}</p>}
    </div>
  );
}
