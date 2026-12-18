import { Hammer } from "lucide-react";

import { routes } from "../components/layout";
import { Card, CardContent } from "../components/ui/card";
import { useT } from "../i18n";

type Key = Exclude<(typeof routes)[number]["key"], "state" | "settings" | "parts">;

/** A part of the page that comes in a later phase: what it will hold. */
export function Soon({ page }: { page: Key }) {
  const t = useT();
  const route = routes.find((r) => r.key === page);
  const Icon = route?.icon ?? Hammer;
  return (
    <div className="flex flex-col gap-6">
      <h1 className="text-2xl font-semibold tracking-tight">{t.nav[page]}</h1>
      <Card className="border-dashed">
        <CardContent className="flex flex-col items-center gap-4 py-10 text-center">
          <div className="flex size-12 items-center justify-center rounded-full bg-accent">
            <Icon className="size-5 text-muted-foreground" />
          </div>
          <div className="flex max-w-md flex-col gap-1.5">
            <p className="font-medium">{t.soon.title}</p>
            <p className="text-sm text-muted-foreground">{t.soon[page]}</p>
          </div>
        </CardContent>
      </Card>
    </div>
  );
}
