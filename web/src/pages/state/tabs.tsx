import { CircleAlert } from "lucide-react";
import { type ReactNode, useLayoutEffect, useRef } from "react";
import { NavLink, useLocation } from "react-router";
import { useSWRConfig } from "swr";

import { ApiError } from "../../api/client";
import { Alert, AlertDescription, AlertTitle } from "../../components/ui/alert";
import { Button } from "../../components/ui/button";
import { Skeleton } from "../../components/ui/skeleton";
import { useT } from "../../i18n";
import { cn } from "../../lib/utils";

const tabs = [
  { to: "/settings/state", key: "overview" },
  { to: "/settings/state/doctor", key: "doctor" },
  { to: "/settings/state/activity", key: "activity" },
] as const;

/** For a row of links that scrolls sideways on a phone: it opens with the page's own in sight, and
 * again when `items` (how many it has) changes. */
export function useOwnInSight(items: number) {
  const nav = useRef<HTMLElement>(null);
  const { pathname } = useLocation();
  useLayoutEffect(() => {
    nav.current?.querySelector("[aria-current=page]")?.scrollIntoView({ block: "nearest", inline: "center" });
  }, [pathname, items]);
  return nav;
}

/** A row of tabs under a page's title. */
export function TabRow({ label, items }: { label: string; items: readonly { to: string; label: string }[] }) {
  const nav = useOwnInSight(items.length);
  return (
    <nav
      ref={nav}
      aria-label={label}
      className="-mx-[18px] flex gap-1 overflow-x-auto border-b px-[18px] md:mx-0 md:px-0"
    >
      {items.map(({ to, label }) => (
        <NavLink
          key={to}
          to={to}
          end
          className={({ isActive }) =>
            cn(
              "-mb-px shrink-0 border-b-2 border-transparent px-3 py-2 text-sm font-medium whitespace-nowrap text-muted-foreground transition-colors hover:text-foreground",
              isActive && "border-brand text-foreground",
            )
          }
        >
          {label}
        </NavLink>
      ))}
    </nav>
  );
}

/** The Estado's own tabs. */
export function StateTabs() {
  const t = useT().estado.tabs;
  return <TabRow label={t.overview} items={tabs.map(({ to, key }) => ({ to, label: t[key] }))} />;
}

/** A page of cards: its tabs, if it has them, its title and what it shows. */
export function StatePage({
  title,
  subtitle,
  aside,
  nav,
  children,
}: {
  title: string;
  subtitle: string;
  aside?: ReactNode;
  nav?: ReactNode;
  children: ReactNode;
}) {
  return (
    <div className="flex flex-col gap-6">
      {nav}
      <div className="flex flex-wrap items-end justify-between gap-2">
        <div className="flex flex-col gap-1">
          <h1 className="text-2xl font-semibold tracking-tight">{title}</h1>
          <p className="text-sm text-muted-foreground">{subtitle}</p>
        </div>
        {aside}
      </div>
      {children}
    </div>
  );
}

/** Where a list goes while it loads. */
export const Loading = () => (
  <div className="flex flex-col gap-3">
    <Skeleton className="h-24 rounded-xl" />
    <Skeleton className="h-24 rounded-xl" />
  </div>
);

/** What a failed read says, in the page's own words, and another try; the server's are folded. */
export function Failed({ error }: { error: unknown }) {
  const t = useT();
  const { mutate } = useSWRConfig();
  const why = error instanceof Error ? error.message : String(error);
  // No answer, or one this page does not read: the reason is already in the page's words.
  const own = error instanceof ApiError && error.status <= 0;
  return (
    <Alert variant="destructive">
      <CircleAlert />
      <AlertTitle>{t.error.title}</AlertTitle>
      <AlertDescription className="gap-2">
        <p>{own ? why : t.error.body}</p>
        <Button variant="outline" size="sm" className="text-foreground" onClick={() => void mutate(() => true)}>
          {t.closed.retry}
        </Button>
        {!own && (
          <details>
            <summary className="text-xs">{t.piezas.details}</summary>
            <p className="mt-1 font-mono text-xs break-all">{why}</p>
          </details>
        )}
      </AlertDescription>
    </Alert>
  );
}
