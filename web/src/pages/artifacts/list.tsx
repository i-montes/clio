import { ArrowUp, FileText, MessageSquare } from "lucide-react";
import { type FormEvent, useState } from "react";
import { Link, useNavigate } from "react-router";

import { useDocs } from "../../api/artifacts";
import { send } from "../../api/channels";
import { MAIN } from "../../api/contract";
import { Empty, focus, Head, press } from "../../components/design";
import { toast } from "../../components/ui/toast";
import { fill, useT } from "../../i18n";
import { when } from "../../lib/format";
import { cn } from "../../lib/utils";
import { useUi } from "../../store/ui";
import { Failed } from "../state/tabs";

/** The Artefactos tab: a line to ask Clio for a document, and the ones she wrote. */
export function Artifacts() {
  const t = useT();
  const w = t.web.docs;
  const { data, error } = useDocs();
  const [ask, setAsk] = useState("");
  const [busy, setBusy] = useState(false);
  const navigate = useNavigate();
  const setChannel = useUi((s) => s.setChannel);

  const go = async (e: FormEvent) => {
    e.preventDefault();
    const text = ask.trim();
    if (!text || busy) return;
    setBusy(true);
    try {
      await send(MAIN, fill(w.askFor, { text }), `doc-${Date.now().toString(36)}`);
      setChannel(MAIN);
      void navigate("/");
    } catch (x) {
      toast({ kind: "error", title: t.web.notSent, body: x instanceof Error ? x.message : String(x) });
      setBusy(false);
    }
  };

  return (
    <>
      <Head title={t.web.tabs.artifacts} sub={w.sub} />
      <form
        onSubmit={(e) => void go(e)}
        className="mb-5 flex items-end gap-1 rounded-[22px] border bg-background px-2 py-1.5 shadow-[0_8px_28px_var(--shade)] transition-colors focus-within:border-control dark:bg-bubble"
      >
        <textarea
          value={ask}
          rows={1}
          maxLength={4000}
          onChange={(e) => setAsk(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) void go(e);
          }}
          placeholder={w.ask}
          aria-label={w.ask}
          className="max-h-40 min-w-0 flex-1 resize-none self-center bg-transparent px-2 py-1.5 text-[15px] outline-none [field-sizing:content] placeholder:text-muted-foreground"
        />
        <button
          type="submit"
          aria-label={t.web.send}
          disabled={!ask.trim() || busy}
          className={cn(
            "grid size-9 shrink-0 place-items-center rounded-full bg-primary text-primary-foreground transition hover:opacity-85 disabled:opacity-40",
            focus,
          )}
        >
          <ArrowUp className="size-[19px]" strokeWidth={1.7} />
        </button>
      </form>
      {error && !data ? <Failed error={error} /> : null}
      {data && !data.docs.length && (
        <Empty title={w.none}>
          <p className="text-sm">{w.noneSub}</p>
        </Empty>
      )}
      <ul className="flex flex-col divide-y">
        {data?.docs.map((d) => (
          <li key={d.id}>
            <Link to={`/artifacts/${d.id}`} className={cn("-mx-2.5 flex items-center gap-3.5 rounded-xl px-2.5 py-3", press)}>
              <FileText className="size-5 shrink-0 text-muted-foreground" strokeWidth={1.6} aria-hidden="true" />
              <span className="min-w-0 flex-1">
                <b className="block truncate text-[15px] font-medium">{d.title}</b>
                <span className="block text-[12.5px] text-muted-foreground">
                  {d.writing ? (
                    d.working ? w.writing : w.unwritten
                  ) : (
                    <>
                      {d.working ? `${w.working} · ` : ""}
                      {fill(d.by === "clio" ? w.byClio : w.byYou, { when: when(d.at_ms) })}
                    </>
                  )}
                </span>
              </span>
              {d.comments > 0 && (
                <span className="flex items-center gap-1 text-xs text-ink2">
                  <MessageSquare className="size-4" strokeWidth={1.7} aria-hidden="true" />
                  <span aria-hidden="true">{d.comments}</span>
                  <span className="sr-only">{fill(w.open, { n: String(d.comments) })}</span>
                </span>
              )}
            </Link>
          </li>
        ))}
      </ul>
    </>
  );
}
