import { Bell } from "lucide-react";
import { useEffect, useState } from "react";
import { useLocation, useNavigate } from "react-router";
import useSWR from "swr";
import { z } from "zod";

import { api } from "../api/client";
import { useT } from "../i18n";
import { needsHome, pushAgain, pushOff, pushOn, type PushState, pushState } from "../lib/push";
import { useUi } from "../store/ui";
import { Opt } from "./design";
import { Button } from "./ui/button";
import { Switch } from "./ui/switch";
import { toast } from "./ui/toast";

const NoticesSchema = z.object({
  notices: z.array(
    z.object({
      channel: z.string(),
      name: z.string(),
      text: z.string(),
      alert: z.boolean().optional(),
      /** Its channel is this document's conversation: it opens the document. */
      doc: z.string().nullish(),
      /** It is this task's: it opens the task's page. */
      task: z.string().nullish(),
    }),
  ),
});

/** When the person last touched the page. */
let touched = Date.now();
const touch = () => {
  touched = Date.now();
};
const TOUCHES = ["pointermove", "pointerdown", "keydown", "wheel", "touchmove", "focus"];

/**
 * What Clio notifies while the page is looked at: a toast that opens its channel, nothing for the
 * channel on the screen, but her own alerts (a wake dropped, a service's), which the conversation
 * does not say. Asked only while the page is visible, with how long ago it was touched:
 * that is how the server knows, and with no page looked at it sends them to the person's devices.
 */
export function Notices() {
  const path = useLocation().pathname;
  const chatting = path === "/";
  const navigate = useNavigate();
  const { channel, setChannel } = useUi();
  const { data } = useSWR(
    "/api/notices",
    async (p: string) =>
      document.hidden
        ? { notices: [] }
        : api(p, NoticesSchema, {
            method: "POST",
            quick: true,
            body: { open: chatting ? channel : null, idle_ms: Date.now() - touched },
          }),
    { refreshInterval: 5000, compare: Object.is },
  );
  useEffect(() => {
    for (const e of TOUCHES) window.addEventListener(e, touch, { passive: true });
    document.addEventListener("visibilitychange", touch);
    return () => {
      for (const e of TOUCHES) window.removeEventListener(e, touch);
      document.removeEventListener("visibilitychange", touch);
    };
  }, []);
  /** Where a notice of Clio's own work opens, when it is of no channel of the person's. */
  const placeOf = (n: { doc?: unknown; task?: unknown }) =>
    typeof n.doc === "string"
      ? `/artifacts/${encodeURIComponent(n.doc)}`
      : typeof n.task === "string"
        ? `/approvals/${encodeURIComponent(n.task)}`
        : null;
  const go = (key: string, place?: string | null) => {
    if (place) return void navigate(place);
    setChannel(key);
    void navigate("/", { replace: true });
  };
  useEffect(() => {
    for (const n of data?.notices ?? []) {
      const place = placeOf(n);
      const here = place ? path === place : chatting && n.channel === channel;
      if (here && !n.alert) continue;
      toast({ kind: "note", title: n.name, body: n.text, go: () => go(n.channel, place) });
    }
    // Each answer once, with the channel on the screen as it came.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [data]);
  useEffect(() => {
    // A notification tapped: with the page closed it opens its address, else it says so here.
    const asked = new URLSearchParams(window.location.search).get("c");
    if (asked !== null) go(asked);
    const hear = (e: MessageEvent) => {
      const said = e.data as { channel?: unknown; doc?: unknown; task?: unknown } | null;
      if (typeof said?.channel === "string") go(said.channel, placeOf(said));
    };
    navigator.serviceWorker?.addEventListener("message", hear);
    pushAgain().catch(() => undefined);
    return () => navigator.serviceWorker?.removeEventListener("message", hear);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  return null;
}

/** This device's notifications and their switch; what the person chose here is not asked again. */
function usePush() {
  const w = useT().web.push;
  const setPushAsked = useUi((s) => s.setPushAsked);
  const [state, setState] = useState<PushState>();
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    void pushState().then(setState);
  }, []);
  const turn = async (on: boolean) => {
    setBusy(true);
    try {
      await (on ? pushOn() : pushOff());
    } catch (e) {
      toast({ kind: "error", title: w.failed, body: e instanceof Error ? e.message : String(e) });
    } finally {
      const now = await pushState();
      setState(now);
      setBusy(false);
      if (!on || now === "on") setPushAsked();
    }
  };
  return { state, busy, turn };
}

/** Offers this device Clio's notifications until the person says yes or not now. */
export function PushAsk() {
  const w = useT().web.push;
  const { state, busy, turn } = usePush();
  const { pushAsked, setPushAsked } = useUi();
  const home = state === "none" && needsHome();
  if (pushAsked || (state !== "off" && !home)) return null;
  return (
    <div className="pointer-events-auto flex flex-col gap-3 rounded-lg border bg-card p-4 text-sm shadow-lg">
      <div className="flex items-start gap-3">
        <Bell className="mt-0.5 size-4 shrink-0 text-ink2" />
        <div className="flex min-w-0 flex-1 flex-col gap-1">
          <p className="font-medium">{w.ask}</p>
          <p className="text-muted-foreground">{home ? w.home : w.askSub}</p>
        </div>
      </div>
      <div className="flex justify-end gap-2">
        <Button size="sm" variant="ghost" onClick={setPushAsked}>
          {home ? w.gotIt : w.later}
        </Button>
        {!home && (
          <Button size="sm" disabled={busy} onClick={() => void turn(true)}>
            {w.turnOn}
          </Button>
        )}
      </div>
    </div>
  );
}

/** «Notificaciones en este dispositivo»: on, off, or why this browser has none. */
export function PushSwitch() {
  const w = useT().web.push;
  const { state, busy, turn } = usePush();
  return (
    <Opt title={w.title} sub={w[state ?? "off"]}>
      <Switch
        aria-label={w.title}
        checked={state === "on"}
        disabled={busy || (state !== "on" && state !== "off")}
        onCheckedChange={(v) => void turn(v)}
      />
    </Opt>
  );
}
