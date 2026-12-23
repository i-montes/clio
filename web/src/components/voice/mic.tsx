import { LoaderCircle, Mic, Square, X } from "lucide-react";
import { useEffect, useRef } from "react";

import { fill, useT } from "../../i18n";
import { cn } from "../../lib/utils";
import { btn, focus, press } from "../design";
import { sheet } from "../options";
import { Dialog } from "../ui/dialog";
import { able, type Dictation, type Trouble } from "./dictation";

/** The composer's microphone: press to talk, press to stop. */
export function MicButton({ v }: { v: Dictation }) {
  const t = useT().web.voice;
  if (!able()) return null;
  const on = v.step.is === "opening" || v.step.is === "on";
  const Icon = on ? Square : v.step.is === "ending" ? LoaderCircle : Mic;
  return (
    <button
      type="button"
      aria-label={on ? t.stop : v.step.is === "ending" ? t.ending : t.start}
      title={on ? t.stop : t.start}
      aria-disabled={v.step.is === "ending"}
      onClick={v.press}
      className={cn("grid size-9 shrink-0 place-items-center rounded-full", press, on ? "bg-soft" : "text-ink2")}
    >
      <Icon
        className={cn(on ? "size-3.5 fill-current" : "size-[18px]", v.step.is === "ending" && "motion-safe:animate-spin")}
        strokeWidth={1.7}
      />
    </button>
  );
}

/** Of the wave: a bar each `BEAT` ms, `WIDE` px, and `STEP` px from one to the next. */
const BEAT = 100;
const WIDE = 3;
const STEP = 7;

/** What the microphone hears, as it comes: a bar each tenth of a second, a dot when nobody talks.
 * Drawn at each frame of the screen, sliding between one bar and the next. */
export function MicWave({ v }: { v: Dictation }) {
  const { loud } = v;
  const canvas = useRef<HTMLCanvasElement>(null);
  useEffect(() => {
    const el = canvas.current;
    const g = el?.getContext("2d");
    if (!el || !g) return;
    const still = window.matchMedia("(prefers-reduced-motion: reduce)");
    // The newest first, from 0 to 1.
    const bars: number[] = [];
    let [w, h, last, frame] = [0, 0, performance.now(), 0];
    const fit = new ResizeObserver(() => {
      const dots = window.devicePixelRatio || 1;
      [w, h] = [el.clientWidth, el.clientHeight];
      [el.width, el.height] = [Math.round(w * dots), Math.round(h * dots)];
      // Setting the size clears all of this.
      g.scale(dots, dots);
      g.lineWidth = WIDE;
      g.lineCap = "round";
      g.strokeStyle = getComputedStyle(el).color;
    });
    fit.observe(el);
    const draw = (now: number) => {
      frame = requestAnimationFrame(draw);
      // Back from another tab: it goes on from now.
      if (now - last > 10 * BEAT) last = now - BEAT;
      if (now - last >= BEAT) {
        const heard = Math.min(1, Math.sqrt(loud.current) * 2);
        loud.current = 0;
        bars.unshift(heard < 0.2 ? 0 : heard);
        bars.length = Math.min(bars.length, Math.ceil(w / STEP) + 1);
        last += BEAT;
      }
      const slide = still.matches ? 1 : (now - last) / BEAT;
      g.clearRect(0, 0, w, h);
      g.beginPath();
      for (let i = 0; (i - 1) * STEP < w; i++) {
        const x = w + WIDE - (i + slide) * STEP;
        // It grows as it comes in. Never of no length, which draws nothing.
        const half = 0.05 + (bars[i] ?? 0) * Math.min(1, (i + slide) / 2) * (h / 2 - WIDE);
        g.moveTo(x, h / 2 - half);
        g.lineTo(x, h / 2 + half);
      }
      g.stroke();
    };
    frame = requestAnimationFrame(draw);
    return () => {
      cancelAnimationFrame(frame);
      fit.disconnect();
    };
  }, [loud]);
  return <canvas ref={canvas} aria-hidden="true" className="h-9 w-0 min-w-0 flex-1 text-muted-foreground" />;
}

/** Over the box: that Clio's machine writes it, when it does, or what went wrong. */
export function MicPanel({ v }: { v: Dictation }) {
  const t = useT().web.voice;
  return (
    <>
      <p role="status" className="sr-only">
        {v.firm}
      </p>
      {v.busy && v.place === "clio" && (
        <p className="px-1 pt-1 text-xs text-muted-foreground">
          {t.atClio}
          {v.back && (
            <button type="button" className={cn("ml-2 rounded underline", focus)} onClick={v.back}>
              {t.back}
            </button>
          )}
        </p>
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
          {s.at === "clio" && v.back && (
            <button
              type="button"
              className={cn("block py-1 text-sm underline", focus)}
              onClick={() => {
                v.cancel();
                v.back?.();
              }}
            >
              {t.back}
            </button>
          )}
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
