import { useEffect, useState } from "react";
import { useLocation, useNavigate } from "react-router";
import useSWR from "swr";
import { z } from "zod";

import { api } from "../api/client";
import { useT } from "../i18n";
import { pushAgain, pushOff, pushOn, type PushState, pushState } from "../lib/push";
import { useUi } from "../store/ui";
import { Opt } from "./design";
import { Switch } from "./ui/switch";
import { toast } from "./ui/toast";

const NoticesSchema = z.object({
  notices: z.array(z.object({ channel: z.string(), name: z.string(), text: z.string() })),
});

/**
 * What Clio notifies while the page is looked at: a toast that opens its channel, nothing for the
 * channel on the screen. Asked only while the page is visible: that is how the server knows, and
 * with no page looked at it sends them to the person's devices.
 */
export function Notices() {
  const chatting = useLocation().pathname === "/";
  const navigate = useNavigate();
  const { channel, setChannel } = useUi();
  const { data } = useSWR(
    "/api/notices",
    async (p: string) =>
      document.hidden ? { notices: [] } : api(p, NoticesSchema, { method: "POST" }),
    { refreshInterval: 5000, compare: Object.is },
  );
  useEffect(() => {
    const go = (key: string) => {
      setChannel(key);
      void navigate("/", { replace: true });
    };
    for (const n of data?.notices ?? []) {
      if (chatting && n.channel === channel) continue;
      toast({ kind: "note", title: n.name, body: n.text, go: () => go(n.channel) });
    }
    // Each answer once, with the channel on the screen as it came.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [data]);
  useEffect(() => {
    const go = (key: unknown) => {
      if (typeof key !== "string") return;
      setChannel(key);
      void navigate("/", { replace: true });
    };
    // A notification tapped: with the page closed it opens this address, else it says so here.
    go(new URLSearchParams(window.location.search).get("c"));
    const hear = (e: MessageEvent) => go((e.data as { channel?: unknown } | null)?.channel);
    navigator.serviceWorker?.addEventListener("message", hear);
    pushAgain().catch(() => undefined);
    return () => navigator.serviceWorker?.removeEventListener("message", hear);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  return null;
}

/** «Notificaciones en este dispositivo»: on, off, or why this browser has none. */
export function PushSwitch() {
  const t = useT();
  const w = t.web.push;
  const [state, setState] = useState<PushState>("off");
  const [busy, setBusy] = useState(true);
  useEffect(() => {
    void pushState().then((s) => {
      setState(s);
      setBusy(false);
    });
  }, []);
  const turn = async (on: boolean) => {
    setBusy(true);
    try {
      await (on ? pushOn() : pushOff());
    } catch (e) {
      toast({ kind: "error", title: w.failed, body: e instanceof Error ? e.message : String(e) });
    } finally {
      setState(await pushState());
      setBusy(false);
    }
  };
  return (
    <Opt title={w.title} sub={w[state]}>
      <Switch
        aria-label={w.title}
        checked={state === "on"}
        disabled={busy || state === "none" || state === "blocked"}
        onCheckedChange={(v) => void turn(v)}
      />
    </Opt>
  );
}
