import { z } from "zod";

import { api } from "../api/client";
import { OkSchema } from "../api/schemas";

// This device's notifications: the browser's push subscription, and Clio told of it.

/** `none`: this browser takes no push (on an iPhone, until the page is on the home screen). */
export type PushState = "none" | "blocked" | "off" | "on";

/** The page's service worker, once it is ready (the first visit installs it); none in development. */
const worker = async () => {
  if (!("serviceWorker" in navigator)) return undefined;
  return import.meta.env.PROD ? navigator.serviceWorker.ready : navigator.serviceWorker.getRegistration();
};

const current = async () => (await worker())?.pushManager?.getSubscription() ?? null;

const tell = (s: PushSubscription, quiet: boolean) => {
  const { p256dh, auth } = s.toJSON().keys ?? {};
  return api("/api/push/on", OkSchema, { method: "POST", body: { endpoint: s.endpoint, p256dh, auth, quiet } });
};

/** An iPhone's browser takes them only from the home screen. */
export const needsHome = () => /iPhone|iPad/.test(navigator.userAgent) && !("PushManager" in window);

export async function pushState(): Promise<PushState> {
  if (!("PushManager" in window) || !("Notification" in window) || !(await worker())) return "none";
  if (Notification.permission === "denied") return "blocked";
  return Notification.permission === "granted" && (await current()) ? "on" : "off";
}

/** Asks the browser's permission (it must come from a click) and tells Clio of this device. */
export async function pushOn() {
  if ((await Notification.requestPermission()) !== "granted") return;
  const { key } = await api("/api/push", z.object({ key: z.string() }));
  const raw = atob(key.replace(/-/g, "+").replace(/_/g, "/"));
  // One made with another key would be refused.
  await (await current())?.unsubscribe();
  const s = await (await worker())?.pushManager.subscribe({
    userVisibleOnly: true,
    applicationServerKey: Uint8Array.from(raw, (c) => c.charCodeAt(0)),
  });
  if (s) await tell(s, false);
}

export async function pushOff() {
  const s = await current();
  if (!s) return;
  await s.unsubscribe();
  await api("/api/push/off", OkSchema, { method: "POST", body: { endpoint: s.endpoint } });
}

/** Clio told again of a device that has them on: the browser may have changed its address. */
export async function pushAgain() {
  const s = (await pushState()) === "on" && (await current());
  if (s) await tell(s, true);
}
