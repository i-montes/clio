import { Fragment, useState } from "react";
import useSWR from "swr";

import { type Doc, docPath, readVersion } from "../../api/artifacts";
import { btn, press } from "../../components/design";
import { sheet } from "../../components/options";
import { Dialog } from "../../components/ui/dialog";
import { fill, useT } from "../../i18n";
import { blocks, type Change, diff } from "../../lib/doc";
import { when } from "../../lib/format";
import { cn } from "../../lib/utils";
import { Failed } from "../state/tabs";

/** The document's versions, the last one first. */
export function Versions({ doc, onPick, onClose }: { doc: Doc; onPick: (n: number) => void; onClose: () => void }) {
  const t = useT();
  const w = t.web.docs;
  const last = doc.versions.at(-1)?.n;
  return (
    <Dialog open onClose={onClose} title={w.versions} description={w.versionsSub} closeLabel={t.settings.close} className={sheet}>
      <ul className="-mx-2 max-h-[60svh] overflow-y-auto">
        {doc.versions.toReversed().map((v) => (
          <li key={v.n}>
            <button type="button" onClick={() => onPick(v.n)} className={cn("flex w-full items-baseline gap-2 rounded-xl px-2 py-2.5 text-left", press)}>
              <b className="text-[14.5px] font-medium">{fill(w.version, { n: String(v.n) })}</b>
              <span className="text-[12.5px] text-muted-foreground">
                {v.by === "clio" ? t.web.clio : t.web.you} · {when(v.at_ms)}
                {v.n === last ? ` · ${w.now}` : ""}
              </span>
            </button>
          </li>
        ))}
      </ul>
    </Dialog>
  );
}

/** A text with what changed in it, each change in its place. */
export function Changes({ all }: { all: Change[] }) {
  const w = useT().web.docs;
  return all.map((c, i) => {
    const nodes = blocks(c.raw).map((b, k) => <Fragment key={k}>{b.node}</Fragment>);
    if (c.kind === "same") return <Fragment key={i}>{nodes}</Fragment>;
    const Tag = c.kind === "add" ? "ins" : "del";
    return (
      <Tag key={i}>
        <span className="sr-only">{c.kind === "add" ? w.added : w.taken}: </span>
        {nodes}
      </Tag>
    );
  });
}

/** Version `n` as it was, with what changed in it. */
export function Version({ doc, n, onBack, onClose }: { doc: Doc; n: number; onBack: () => Promise<unknown>; onClose: () => void }) {
  const t = useT();
  const w = t.web.docs;
  const [marks, setMarks] = useState(true);
  const [busy, setBusy] = useState(false);
  const before = doc.versions[doc.versions.findIndex((v) => v.n === n) - 1]?.n;
  const v = doc.versions.find((x) => x.n === n);
  // The last one may still be written on: its text is the document's.
  const { data, error } = useSWR([docPath(doc.id), n, doc.rev], async () => {
    const [now, was] = await Promise.all([readVersion(doc.id, n), before ? readVersion(doc.id, before) : null]);
    return { now: now.body, was: was?.body };
  });
  const all = data && (marks && data.was !== undefined ? diff(data.was, data.now) : [{ kind: "same" as const, raw: data.now }]);
  return (
    <>
      <div role="status" className="mb-5 flex flex-wrap items-center gap-2 rounded-2xl border bg-card p-3 text-sm print:hidden">
        <span className="mr-auto">
          <b className="font-medium">{fill(w.version, { n: String(n) })}</b>
          {v && ` · ${v.by === "clio" ? t.web.clio : t.web.you} · ${when(v.at_ms)}`}
        </span>
        {data?.was !== undefined && (
          <button type="button" className={cn(btn("g"), "py-1.5 text-[13px]")} onClick={() => setMarks((m) => !m)}>
            {marks ? w.plain : w.marks}
          </button>
        )}
        {n !== doc.versions.at(-1)?.n && (
          <button
            type="button"
            disabled={busy}
            className={cn(btn(), "px-3 py-1.5 text-[13px]")}
            onClick={() => {
              setBusy(true);
              void onBack().finally(() => setBusy(false));
            }}
          >
            {w.back}
          </button>
        )}
        <button type="button" className={cn(btn("p"), "px-3 py-1.5 text-[13px]")} onClick={onClose}>
          {w.close}
        </button>
      </div>
      {error && !data ? <Failed error={error} /> : null}
      <div className="doc">{all && <Changes all={all} />}</div>
    </>
  );
}
