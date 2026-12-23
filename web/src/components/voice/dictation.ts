import { type RefObject, useCallback, useEffect, useRef, useState } from "react";
import { z } from "zod";

import { api } from "../../api/client";
import { useT } from "../../i18n";
import { after, MAX_SECONDS, rms } from "../../lib/voice";
import { useSession, useUi } from "../../store/ui";
import { toast } from "../ui/toast";
import { kept, type VoiceFail } from "./store";
// As a file of its own: inlined, the page's CSP would refuse it.
import tap from "./tap.worklet.js?url&no-inline";
import type { Pace, VoiceIn, VoiceOut } from "./voice.worker";

const ModelSchema = z.object({
  files: z.array(z.object({ name: z.string(), size: z.number(), sha256: z.string() })),
  size: z.number(),
  ready: z.boolean(),
  running: z.boolean(),
  got: z.number(),
  error: z.string().nullable(),
});
/** `here`: Clio's own machine, `null` where it cannot write. */
const VoiceSchema = ModelSchema.extend({ here: ModelSchema.nullable() });
type Model = z.infer<typeof ModelSchema>;

/** `opening`: the browser asks for the microphone. `ask`: the dialog of the first time; then who is
 * downloading (Clio, or this device from her). */
export type Step =
  | { is: "off" | "opening" | "on" | "ending" }
  | { is: "ask"; size: number; at: "device" | "clio" }
  | { is: "clio" | "device" | "loading"; size: number; got: number };

/** `lost`: a phrase was not written; `clio`: from now on she writes it; the rest say why there is
 * no dictation. */
export type Trouble = {
  why: VoiceFail | "denied" | "nomic" | "died" | "limit" | "other" | "slow";
  said?: string;
  lost?: boolean;
  clio?: boolean;
};

/** Whether this browser can listen: without it there is no button. */
export const able = () => !!navigator.mediaDevices && "AudioWorkletNode" in window;

/** Whether it may write too, with the model on its GPU. When it cannot, or it could not (the
 * mark), Clio's own machine does. */
const capable = () => "gpu" in navigator && !!navigator.storage?.getDirectory;
// `-2`: a mark left before 2026-12-23 came from an error of this page, not of the device.
const AT_CLIO = "clio-voice-at-clio-2";
/** Its GPU's failures with no phrase written in between: one is tried again here. */
let broke = 0;

/** Whether the text falls behind the voice (a short phrase costs more than it lasts anywhere). */
export const behind = (p: Pace) => p.work > 1 && p.late > 5;

// While the model goes to the GPU a phone may close the page for its memory. The mark is what is
// left of it: the next try says so instead of dying again.
const MARK = "clio-voice-loading";
const mark = (on: boolean) => (on ? localStorage.setItem(MARK, "1") : localStorage.removeItem(MARK));
window.addEventListener("pagehide", () => mark(false));

/** The model, loaded in its worker: one for the page, let go a while after the last dictation. */
let ear: Worker | undefined;
let earAt: "device" | "clio" | undefined;
let idle: number | undefined;
const IDLE = 2 * 60_000;
const wake = () => {
  clearTimeout(idle);
  idle = undefined;
};
function letGo() {
  wake();
  if (ear) ear.onmessage = null;
  ear?.terminate();
  ear = undefined;
  mark(false);
}
document.addEventListener("visibilitychange", () => {
  if (document.hidden && idle !== undefined) letGo();
});
const rest = () => {
  clearTimeout(idle);
  idle = window.setTimeout(letGo, IDLE);
};
const tell = (m: VoiceIn, move: Transferable[] = []) => ear?.postMessage(m, move);

const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));

/** The end of the box's text that is still being said: the next words take its place. */
let loose = "";

/** `text` at the end of the box, as if it were typed there: the caret and what is selected stay
 * where the person has them. Not `firm`, it may still change. */
function put(el: HTMLTextAreaElement, text: string, firm: boolean) {
  const end = el.value.length;
  const following = document.activeElement !== el || el.selectionStart === end;
  // Not found: the person changed it, and it is theirs now.
  const at = loose ? el.value.lastIndexOf(loose) : -1;
  const [from, to] = at < 0 ? [end, end] : [at, at + loose.length];
  const words = text && after(el.value.slice(0, from), text);
  loose = firm ? "" : words;
  if (el.value.slice(from, to) === words) return;
  el.setRangeText(words, from, to, "preserve");
  if (following) {
    // Only with the focus: Safari would take it, and open the keyboard.
    if (document.activeElement === el) el.setSelectionRange(el.value.length, el.value.length);
    el.scrollTop = el.scrollHeight;
  }
  el.dispatchEvent(new Event("input", { bubbles: true }));
}

/** Dictation into `box`: what the microphone hears, written on this device. */
export function useDictation(box: RefObject<HTMLTextAreaElement | null>) {
  const t = useT().web.voice;
  const words = useRef(t);
  useEffect(() => {
    words.current = t;
  }, [t]);
  const lang = useUi((s) => s.lang);
  const [step, setStep] = useState<Step>({ is: "off" });
  const [trouble, setTrouble] = useState<Trouble | null>(null);
  const [ready, setReady] = useState(false);
  const [firm, setFirm] = useState("");
  const [place, setPlace] = useState<"device" | "clio">("device");
  /** The loudest the microphone heard since the wave last looked. */
  const loud = useRef(0);
  /** The last phrase fell behind. */
  const slow = useRef(false);
  /** Takes the microphone away; set while there is one. */
  const quiet = useRef<(() => void) | null>(null);
  /** Whether Clio's machine can write in place of this device. */
  const helped = useRef(false);
  /** What the handlers read now, not as it was when they were made. */
  const now = useRef<Step["is"]>("off");
  const go = useCallback((s: Step) => {
    now.current = s.is;
    setStep(s);
  }, []);

  const fail = useCallback(
    (t: Trouble) => {
      const talking = now.current === "on" || now.current === "ending";
      if (helped.current && (t.why === "nogpu" || (t.why === "gpu" && ++broke > 1))) {
        localStorage.setItem(AT_CLIO, "1");
        t = { ...t, clio: true };
      }
      quiet.current?.();
      letGo();
      setReady(false);
      loose = "";
      // What the browser said is for whoever looks into it, not for the person.
      if (t.said) console.error("dictation:", t.why, t.said);
      setTrouble({ ...t, lost: talking });
      go({ is: "off" });
    },
    [go],
  );

  const hear = useCallback(
    (m: VoiceOut, size: number) => {
      if (m.type === "got") {
        go({ is: "device", size, got: m.got });
      } else if (m.type === "loading") {
        mark(true);
        if (now.current === "device") go({ is: "loading", size, got: size });
      } else if (m.type === "ready") {
        mark(false);
        setReady(true);
        // The first time, from its dialog.
        if (now.current === "loading") {
          go({ is: "off" });
          rest();
          toast({ kind: "ok", title: words.current.installed });
        }
      } else if (m.type === "open" || m.type === "firm") {
        const firm = m.type === "firm";
        if (box.current) put(box.current, firm ? m.text : m.text.replace(/[.…]+$/, ""), firm);
        if (firm) {
          slow.current = behind(m.pace);
          broke = 0;
          if (m.text) setFirm(m.text);
        }
      } else if (m.type === "done") {
        loose = "";
        go({ is: "off" });
        // It could not keep up with the voice: the next one is written by Clio.
        if (earAt === "device" && slow.current && helped.current) {
          localStorage.setItem(AT_CLIO, "1");
          letGo();
          setTrouble({ why: "slow", clio: true });
        } else rest();
      } else {
        fail({ why: m.why, said: m.said });
      }
    },
    [box, fail, go],
  );

  /** The worker with the model (or the one that hands the sound to Clio), or the one there is. */
  const load = useCallback(
    (v: Model, at: "device" | "clio") => {
      if (earAt !== at) letGo();
      const fresh = !ear;
      earAt = at;
      ear ??=
        at === "clio"
          ? new Worker(new URL("./clio.worker.ts", import.meta.url), { type: "module" })
          : new Worker(new URL("./voice.worker.ts", import.meta.url), { type: "module" });
      ear.onmessage = (e: MessageEvent<VoiceOut>) => hear(e.data, v.size);
      ear.onerror = (e) => fail({ why: "other", said: e.message });
      if (fresh) tell({ type: "load", files: v.files, csrf: useSession.getState().csrf });
    },
    [fail, hear],
  );

  const stop = useCallback(() => {
    if (now.current !== "on") return;
    go({ is: "ending" });
    // The end of the last word is still on its way from the microphone.
    window.setTimeout(() => {
      quiet.current?.();
      tell({ type: "stop" });
    }, 200);
  }, [go]);

  const start = async () => {
    setTrouble(null);
    if (!ear) setReady(false);
    const died = !!localStorage.getItem(MARK);
    // In the press itself: after a wait an iPhone starts no sound.
    const sound = new AudioContext();
    void sound.resume();
    let mic: MediaStream | undefined;
    let lock: WakeLockSentinel | undefined;
    let clock: number | undefined;
    const end = () => {
      quiet.current = null;
      clearInterval(clock);
      mic?.getTracks().forEach((t) => t.stop());
      if (sound.state !== "closed") void sound.close();
      void lock?.release();
    };
    quiet.current = end;
    go({ is: "opening" });
    setFirm("");
    loose = "";
    wake();
    try {
      const v = await api("/api/voice", VoiceSchema);
      helped.current = !!v.here;
      if (died) {
        end();
        // With nobody to do it for this device, the next press tries here again.
        if (v.here) {
          mark(false);
          localStorage.setItem(AT_CLIO, "1");
        }
        setTrouble({ why: "died", clio: !!v.here });
        return go({ is: "off" });
      }
      // Some browsers have WebGPU and no GPU to give.
      const here =
        capable() &&
        !(v.here && localStorage.getItem(AT_CLIO)) &&
        ((ear && earAt === "device") || !!(await navigator.gpu.requestAdapter()));
      const clio = !here && v.here;
      if (!here && !clio) {
        end();
        return fail({ why: "nogpu" });
      }
      const at = clio ? "clio" : "device";
      if (clio ? !clio.ready : !(ear && earAt === at) && (await kept(v.files)) < v.size) {
        end();
        return go({ is: "ask", size: (clio || v).size, at });
      }
      mic = await navigator.mediaDevices.getUserMedia({
        audio: { channelCount: 1, echoCancellation: true, noiseSuppression: true, autoGainControl: true },
      });
      await sound.audioWorklet.addModule(tap);
      // Stopped, or gone to another channel, while it asked.
      if (quiet.current !== end) return end();
      load(clio || v, at);
      setPlace(at);
      tell({ type: "start", lang, rate: sound.sampleRate });
      const node = new AudioWorkletNode(sound, "tap");
      node.port.onmessage = (e: MessageEvent<Float32Array>) => {
        loud.current = Math.max(loud.current, rms(e.data));
        tell({ type: "sound", x: e.data, at: Date.now() }, [e.data.buffer]);
      };
      // It gives out silence; unconnected, some browsers would not run it.
      sound.createMediaStreamSource(mic).connect(node).connect(sound.destination);
      mic.getAudioTracks().forEach((track) => (track.onended = stop));
      go({ is: "on" });
      const from = performance.now();
      clock = window.setInterval(() => {
        if (performance.now() - from >= MAX_SECONDS * 1000) {
          stop();
          setTrouble({ why: "limit" });
        }
      }, 500);
      // A phone turns its screen off after a while without a touch, and the microphone with it.
      lock = await navigator.wakeLock?.request("screen").catch(() => undefined);
      if (quiet.current !== end) void lock?.release();
    } catch (e) {
      const mine = quiet.current === end;
      end();
      if (!mine) return;
      const name = e instanceof Error ? e.name : "";
      const why = name === "NotAllowedError" ? "denied" : name === "NotFoundError" ? "nomic" : "other";
      console.error("dictation:", why, e);
      setTrouble({ why });
      go({ is: "off" });
      rest();
    }
  };

  /** The yes of the dialog: Clio gets the model if she has not, then this device takes it. */
  const get = async (size: number, at: "device" | "clio") => {
    const going = () => now.current === "clio";
    const of = (v: z.infer<typeof VoiceSchema>) => (at === "clio" && v.here) || v;
    go({ is: "clio", size, got: 0 });
    try {
      // Without it the browser may clear it when space runs short; its answer changes nothing here.
      if (at === "device") void navigator.storage.persist?.();
      let v = of(await api(at === "clio" ? "/api/voice/here" : "/api/voice/get", VoiceSchema, { method: "POST", body: {} }));
      while (v.running && going()) {
        await wait(1000);
        v = of(await api("/api/voice", VoiceSchema));
        if (going()) go({ is: "clio", size, got: v.got });
      }
      if (!going()) return;
      if (!v.ready) return fail({ why: "other", said: v.error ?? undefined });
      if (at === "clio") {
        go({ is: "off" });
        return void toast({ kind: "ok", title: words.current.installed });
      }
      const had = await kept(v.files);
      const { quota = Infinity, usage = 0 } = await navigator.storage.estimate();
      if (quota - usage < size - had) return fail({ why: "full" });
      go({ is: "device", size, got: had });
      load(v, at);
    } catch (e) {
      if (going()) fail({ why: "other", said: e instanceof Error ? e.message : String(e) });
    }
  };

  /** Out of the dialog: what is downloaded stays, and the next time goes on from there. */
  const cancel = () => {
    if (now.current === "ask" || now.current === "clio") return go({ is: "off" });
    if (now.current !== "device" && now.current !== "loading") return;
    letGo();
    go({ is: "off" });
  };

  // Out of the channel: the microphone goes off, and a phrase not written yet is said to be lost.
  useEffect(
    () => () => {
      if (now.current === "on" || now.current === "ending") toast({ kind: "error", title: words.current.gone });
      if (now.current !== "off") letGo();
      quiet.current?.();
      now.current = "off";
    },
    [],
  );

  return {
    step,
    trouble,
    ready,
    firm,
    loud,
    place,
    /** The microphone is on, or its last words are being written: the message waits for them. */
    busy: step.is === "opening" || step.is === "on" || step.is === "ending",
    press: () => {
      if (now.current === "on") return stop();
      if (now.current === "off") return void start();
      if (now.current !== "opening") return;
      quiet.current?.();
      go({ is: "off" });
      rest();
    },
    get,
    cancel,
    /** From the next dictation, on this device again: when it was set aside for a failure. */
    back: localStorage.getItem(AT_CLIO)
      ? () => {
          localStorage.removeItem(AT_CLIO);
          toast({ kind: "ok", title: t.backDone });
        }
      : undefined,
    /** Out of the message; after `died`, the next press tries again. */
    dismiss: () => {
      mark(false);
      setTrouble(null);
    },
  };
}
export type Dictation = ReturnType<typeof useDictation>;
