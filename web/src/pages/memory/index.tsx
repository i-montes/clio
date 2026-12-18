import { Brain, CircleAlert, LoaderCircle } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";

import { Alert, AlertDescription, AlertTitle } from "../../components/ui/alert";
import { fill, useT } from "../../i18n";
import { cn } from "../../lib/utils";
import { useUi } from "../../store/ui";
import { useGraph } from "./api";
import { Blocks } from "./blocks";
import { activeFilters, FilterButton, FilterCard, Legend, SearchBox, ViewButtons } from "./controls";
import { nodeKey, titleOf } from "./graph";
import { DARK, type Group, LIGHT, MemoryMap } from "./map";
import { Panel, RelateDialog, why } from "./panel";
import { PickBar, SectorDialog } from "./sectors";
import { useMap } from "./store";

const darkQuery = window.matchMedia("(prefers-color-scheme: dark)");

/** Whether the page is dark now (the chosen theme, or the system's). */
function useDark() {
  const theme = useUi((s) => s.theme);
  const system = useSyncExternalStore(
    (cb) => {
      darkQuery.addEventListener("change", cb);
      return () => darkQuery.removeEventListener("change", cb);
    },
    () => darkQuery.matches,
  );
  return theme === "dark" || (theme === "system" && system);
}

function Toasts() {
  const { toasts, dismiss } = useMap();
  return (
    <div className="pointer-events-none absolute inset-x-0 bottom-4 z-40 flex flex-col items-center gap-2 px-4" aria-live="polite">
      {toasts.map((t) => (
        <div
          key={t.id}
          className={cn(
            "pointer-events-auto flex max-w-md items-center gap-3 rounded-xl border bg-card px-4 py-2.5 text-sm shadow-lg",
            t.tone === "error" && "border-destructive/40 text-destructive",
          )}
        >
          <span className="min-w-0 flex-1 break-words">{t.text}</span>
          {t.action && (
            <button
              type="button"
              className="font-semibold text-brand hover:underline"
              onClick={() => {
                t.action?.run();
                dismiss(t.id);
              }}
            >
              {t.action.label}
            </button>
          )}
        </div>
      ))}
    </div>
  );
}

/** The map and everything over it. */
function Explorer() {
  const t = useT().memory;
  const near = useMap((s) => s.near);
  const { data, error } = useGraph(near);
  const { selected, select, filters, focus, setFocus } = useMap();
  const dark = useDark();
  const [query, setQuery] = useState("");
  const [groups, setGroups] = useState<Group[]>([]);
  const [laying, setLaying] = useState(false);
  const [shown, setShown] = useState(0);
  const [relayout, setRelayout] = useState(0);
  const [filtersOpen, setFiltersOpen] = useState(false);

  const byKey = useMemo(() => new Map((data?.nodes ?? []).map((n) => [nodeKey(n.id), n])), [data]);
  const projects = useMemo(
    () => [...new Set((data?.nodes ?? []).map((n) => n.project).filter((p): p is string => !!p))].sort(),
    [data],
  );
  const node = selected ? byKey.get(selected) : undefined;
  // A memory that went away (forgotten, corrected elsewhere) lets go of the selection; one the
  // map does not have yet (a correction's new number, before the map is read again) does not.
  const before = useRef(byKey);
  useEffect(() => {
    if (selected && before.current.has(selected) && !byKey.has(selected)) select(null);
    before.current = byKey;
  }, [selected, byKey, select]);
  const onGroups = useCallback((g: Group[]) => setGroups(g), []);
  const onLaying = useCallback((on: boolean) => setLaying(on), []);
  const onShown = useCallback((n: number) => setShown(n), []);
  const name = useCallback((k: string) => {
    const n = byKey.get(k);
    return n ? titleOf(n) : k;
  }, [byKey]);

  if (error && !data)
    return (
      <div className="p-6">
        <Alert variant="destructive">
          <CircleAlert />
          <AlertTitle>{t.title}</AlertTitle>
          <AlertDescription>{why(error)}</AlertDescription>
        </Alert>
      </div>
    );
  // Only the first time: read again after a change, the map keeps showing (and keeps its camera
  // and its open legend) until the new data replaces it.
  if (!data)
    return (
      <div className="relative flex size-full items-center justify-center overflow-hidden" aria-busy="true">
        <div className="memory-loading absolute inset-0" aria-hidden />
        <span className="flex items-center gap-2 rounded-full border bg-card px-4 py-2 text-sm text-muted-foreground shadow-sm">
          <LoaderCircle className="size-4 animate-spin" /> {t.loading}
        </span>
      </div>
    );
  if (data.nodes.length === 0)
    return (
      <div className="flex size-full items-center justify-center p-6">
        <div className="flex max-w-sm flex-col items-center gap-3 text-center">
          <div className="flex size-14 items-center justify-center rounded-2xl bg-muted">
            <Brain className="size-7 text-muted-foreground" />
          </div>
          <h2 className="text-lg font-semibold">{t.empty}</h2>
          <p className="text-sm text-muted-foreground">{t.emptyBody}</p>
        </div>
      </div>
    );
  const edgeCount = data.edges.length + (near ? data.near.length : 0);
  const filtered = activeFilters(filters) > 0 || focus !== null;
  return (
    <div className={cn("relative size-full overflow-hidden", dark ? "map-dark" : "map-light")}>
      <MemoryMap
        data={data}
        near={near && data.capabilities.near}
        palette={dark ? DARK : LIGHT}
        relayout={relayout}
        onGroups={onGroups}
        onLaying={onLaying}
        onShown={onShown}
        query={query}
      >
        <div className="pointer-events-none absolute inset-0 z-20 flex flex-col gap-3 p-3 md:p-4">
          <div className="flex items-start gap-2">
            <div className="pointer-events-auto min-w-0 flex-1 md:flex-none">
              <SearchBox nodes={data.nodes} query={query} setQuery={setQuery} />
            </div>
            <FilterButton count={activeFilters(filters)} open={filtersOpen} onClick={() => setFiltersOpen(!filtersOpen)} />
            {focus && (
              <button
                type="button"
                onClick={() => setFocus(null)}
                className="pointer-events-auto hidden h-10 items-center rounded-md border bg-card/95 px-3 text-sm shadow-sm backdrop-blur md:inline-flex"
              >
                {t.unfocus}
              </button>
            )}
          </div>
          {filtersOpen && <FilterCard projects={projects} sectors={data.sectors} onClose={() => setFiltersOpen(false)} />}
          <PickBar sectors={data.sectors} />
          <div className="mt-auto flex items-end justify-between gap-3">
            <div className="flex min-w-0 flex-col items-start gap-2">
              <Legend nodes={data.nodes} groups={groups} sectors={data.sectors} canNear={data.capabilities.near} nearPartial={!!data.near_partial} />
              <p className="pointer-events-auto rounded-md bg-card/80 px-2 py-1 text-xs text-muted-foreground tabular-nums backdrop-blur">
                {fill(t.counts, {
                  nodes: data.nodes.length.toLocaleString(),
                  edges: edgeCount.toLocaleString(),
                })}
                {filtered && ` · ${fill(t.shown, { n: shown.toLocaleString() })}`}
                {laying && ` · ${t.laying}`}
              </p>
            </div>
            <div className={cn(node && "md:mr-[25.5rem]")}>
              <ViewButtons onRelayout={() => setRelayout((r) => r + 1)} laying={laying} />
            </div>
          </div>
        </div>
        {node && (
          <div className="pointer-events-none absolute inset-x-0 bottom-0 z-30 flex max-h-[62svh] flex-col md:inset-y-4 md:right-4 md:left-auto md:max-h-none md:w-96">
            <Panel key={node.id} node={node} sectors={data.sectors} onClose={() => select(null)} />
          </div>
        )}
        <RelateDialog titleOf={name} />
        <SectorDialog />
        <Toasts />
      </MemoryMap>
    </div>
  );
}

/** The memory: the map of what Clio remembers, and the person's blocks. */
export function Memory() {
  const t = useT().memory;
  const [tab, setTab] = useState<"map" | "blocks">("map");
  return (
    <div className="flex h-[calc(100svh-3.5rem)] flex-col md:h-svh">
      <div className="flex flex-wrap items-end justify-between gap-x-6 gap-y-2 border-b px-4 pt-4 md:px-6 md:pt-5">
        <div className="flex flex-col gap-0.5 pb-3">
          <h1 className="text-xl font-semibold tracking-tight">{t.title}</h1>
          <p className="hidden text-sm text-muted-foreground sm:block">{t.subtitle}</p>
        </div>
        <div className="flex gap-1" role="tablist">
          {(["map", "blocks"] as const).map((k) => (
            <button
              key={k}
              type="button"
              role="tab"
              aria-selected={tab === k}
              onClick={() => setTab(k)}
              className={cn(
                "-mb-px border-b-2 px-3 pb-2.5 text-sm font-medium transition-colors",
                tab === k ? "border-brand text-foreground" : "border-transparent text-muted-foreground hover:text-foreground",
              )}
            >
              {t.tabs[k]}
            </button>
          ))}
        </div>
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto">{tab === "map" ? <Explorer /> : <Blocks />}</div>
    </div>
  );
}
