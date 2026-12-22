import { ArrowUp } from "lucide-react";

import { chip, Empty, Group, Head } from "../components/design";
import { useT } from "../i18n";

/**
 * The Crear tab, as the design draws it. What it makes (documents, tables, pages) needs Clio's
 * artifacts, which come in a later part (6c): until then it says so and shows nothing made up.
 */
export function Create() {
  const w = useT().web.make;
  return (
    <>
      <Head title={useT().web.tabs.create} sub={w.sub} />
      <div
        className="pointer-events-none mb-1.5 rounded-[20px] border p-3.5 opacity-60 shadow-[0_6px_22px_var(--shade)]"
        aria-disabled="true"
      >
        <input
          disabled
          placeholder={w.placeholder}
          aria-label={w.placeholder}
          className="w-full bg-transparent px-0.5 pt-1 pb-3.5 text-[15px] outline-none placeholder:text-muted-foreground"
        />
        <div className="flex items-center gap-[5px]">
          {w.kinds.map((k, n) => (
            <span key={k} className={chip(n === 0)}>
              {k}
            </span>
          ))}
          <span
            className="ml-auto grid size-[34px] place-items-center rounded-full bg-primary text-primary-foreground"
            aria-hidden="true"
          >
            <ArrowUp className="size-[18px]" strokeWidth={1.7} />
          </span>
        </div>
      </div>
      <p className="px-1 text-[13px] text-muted-foreground">{w.soon}</p>
      <Group>{w.recent}</Group>
      <Empty title={w.none} />
    </>
  );
}
