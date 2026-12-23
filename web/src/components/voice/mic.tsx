import { ChevronDown, CircleStop, LoaderCircle, Mic, X } from "lucide-react";

import { fill, useT } from "../../i18n";
import { clock, MAX_SECONDS } from "../../lib/voice";
import { cn } from "../../lib/utils";
import { btn, focus, press } from "../design";
import { sheet } from "../options";
import { Dialog } from "../ui/dialog";
import { able, behind, type Dictation, type Trouble } from "./dictation";

/** The composer's microphone: press to talk, press to stop. */
export function MicButton({ v }: { v: Dictation }) {
  const t = useT().web.voice;
  if (!able()) return null;
  const on = v.step.is === "opening" || v.step.is === "on";
  const Icon = on ? CircleStop : v.step.is === "ending" ? LoaderCircle : Mic;
  return (
    <button
      type="button"
      aria-label={on ? t.stop : v.step.is === "ending" ? t.ending : t.start}
      title={on ? t.stop : t.start}
      aria-disabled={v.step.is === "ending"}
      onClick={v.press}
      className={cn(
        "grid size-9 shrink-0 place-items-center rounded-full",
        on ? cn(focus, "bg-seal text-background transition hover:opacity-85") : cn(press, "text-ink2"),
      )}
    >
      <Icon className={cn("size-[18px]", v.step.is === "ending" && "motion-safe:animate-spin")} strokeWidth={1.7} />
    </button>
  );
}

/** Over the box: that it listens, what is being said and is not firm yet, or what went wrong. */
export function MicPanel({ v }: { v: Dictation }) {
  const t = useT().web.voice;
  const n = (x: number) => x.toFixed(1);
  return (
    <>
      <p role="status" className="sr-only">
        {v.firm}
      </p>
      {v.busy && (
        <div className="flex flex-col gap-1 px-1 pt-1 pb-2 text-[13px] leading-snug">
          {v.open && (
            <p aria-hidden="true" className="max-h-24 overflow-y-auto text-muted-foreground italic">
              {v.open.replace(/[.…]+$/, "")}…
            </p>
          )}
          <div className="flex flex-wrap items-center gap-x-2">
            <span aria-hidden="true" className="size-2 rounded-full bg-seal motion-safe:animate-pulse" />
            <b className="font-medium">
              {v.step.is === "opening" ? t.opening : v.step.is === "ending" ? t.ending : v.ready ? t.on : t.preparing}
            </b>
            <span className="text-muted-foreground tabular-nums">
              {clock(v.seconds)} / {clock(MAX_SECONDS)}
            </span>
            <details className="group basis-full text-xs text-muted-foreground">
              <summary className={cn("flex w-fit cursor-pointer list-none items-center gap-1 rounded", focus)}>
                {v.place === "clio" ? t.atClio : v.pace && behind(v.pace) ? t.slow : t.here}
                <ChevronDown aria-hidden="true" className="size-3 transition-transform group-open:rotate-180" />
              </summary>
              <span className="tabular-nums">
                {v.pace && v.ready
                  ? fill(v.place === "clio" ? t.paceClio : t.pace, {
                      late: n(v.pace.late),
                      worst: n(v.pace.worst),
                      work: v.pace.work.toFixed(2),
                      load: n(v.ready.seconds),
                      gpu: v.ready.gpu || "?",
                    })
                  : t.noPace}
              </span>
              {v.place === "clio" && v.back && (
                <button type="button" className={cn("block py-1 underline", focus)} onClick={v.back}>
                  {t.back}
                </button>
              )}
            </details>
          </div>
        </div>
      )}
      {v.trouble && !v.busy && <Why trouble={v.trouble} v={v} />}
    </>
  );
}

function Why({ trouble, v }: { trouble: Trouble; v: Dictation }) {
  const words = useT();
  const t = words.web.voice;
  return (
    <div role="alert" className="flex items-start gap-2 px-1 pt-1 pb-2 text-[13px] leading-snug">
      <div className="min-w-0 flex-1">
        <p>{t.why[trouble.why]}</p>
        {trouble.lost && <p>{t.lost}</p>}
        {trouble.clio ? <p>{t.nowClio}</p> : trouble.why === "gpu" && <p>{t.retry}</p>}
        {trouble.said && trouble.why !== "denied" && (
          <p className="text-xs break-words text-muted-foreground">{trouble.said}</p>
        )}
        {trouble.why === "died" && !trouble.clio && (
          <button
            type="button"
            className={cn(btn(), "mt-1.5 px-3 py-1.5 text-[13px]")}
            onClick={() => {
              v.dismiss();
              v.press();
            }}
          >
            {t.again}
          </button>
        )}
      </div>
      <button
        type="button"
        aria-label={words.settings.close}
        onClick={v.dismiss}
        className={cn("grid size-7 shrink-0 place-items-center rounded-full text-muted-foreground", press)}
      >
        <X className="size-4" />
      </button>
    </div>
  );
}

/** The first time on this device: what it downloads and how much, then how it goes. Out of the
 * composer's form, which the dialog's own close button would send. */
export function MicDialog({ v }: { v: Dictation }) {
  const words = useT();
  const t = words.web.voice;
  const s = v.step;
  const open = "size" in s;
  const mb = open ? String(Math.round(s.size / 1e6)) : "";
  return (
    <Dialog open={open} onClose={v.cancel} title={t.title} closeLabel={words.settings.close} className={sheet}>
      {s.is === "ask" ? (
        <>
          <p className="text-sm">{s.at === "clio" ? t.localClio : t.local}</p>
          <p className="text-sm">{fill(s.at === "clio" ? t.sizeClio : t.size, { n: mb })}</p>
          <div className="flex gap-2">
            <button type="button" className={cn(btn(), "flex-1")} onClick={v.cancel}>
              {t.notNow}
            </button>
            <button type="button" className={cn(btn("p"), "flex-[2]")} onClick={() => void v.get(s.size, s.at)}>
              {fill(t.get, { n: mb })}
            </button>
          </div>
        </>
      ) : (
        open && (
          <>
            <p className="text-sm">{fill(t[s.is], { got: String(Math.floor(s.got / 1e6)), n: mb })}</p>
            <progress
              aria-label={t.title}
              className="h-2 w-full appearance-none overflow-hidden rounded-full bg-border [&::-moz-progress-bar]:bg-primary [&::-webkit-progress-bar]:bg-border [&::-webkit-progress-value]:bg-primary"
              {...(s.is === "loading" ? {} : { value: s.got, max: s.size })}
            />
            <p className="text-[12.5px] text-muted-foreground">{t.keeps}</p>
            <button type="button" className={btn()} onClick={v.cancel}>
              {t.cancel}
            </button>
          </>
        )
      )}
    </Dialog>
  );
}
