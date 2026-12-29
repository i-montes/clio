// Added to the page's service worker (`workbox.importScripts`): a notification of Clio's that came
// by Web Push (`cli/web/push.rs`), with the page closed or not looked at. Tapped, it opens its channel, or
// its document (`doc`) or its task (`task`).
self.addEventListener("push", (e) => {
  let n = {};
  try {
    n = e.data.json();
  } catch {
    // Shown anyway: a browser takes the permission away from a push that shows nothing.
  }
  const icon = "/icons/icon-192.png";
  const channel = n.channel || "principal";
  // One a channel: the new one takes the place of the last, and is heard.
  const o = { body: n.text || "", icon, tag: channel, renotify: true, data: { channel, doc: n.doc, task: n.task } };
  e.waitUntil(self.registration.showNotification(n.name || "Clio", o));
});

self.addEventListener("notificationclick", (e) => {
  e.notification.close();
  const { channel, doc, task } = e.notification.data;
  const place = doc ? `/artifacts/${encodeURIComponent(doc)}` : task ? `/approvals/${encodeURIComponent(task)}` : `/?c=${encodeURIComponent(channel)}`;
  e.waitUntil(
    self.clients.matchAll({ type: "window", includeUncontrolled: true }).then(async ([page]) => {
      if (!page) return self.clients.openWindow(place);
      page.postMessage({ channel, doc, task });
      return page.focus();
    }),
  );
});
