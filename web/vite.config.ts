import { existsSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { brotliCompressSync, brotliDecompressSync } from "node:zlib";

import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig, type Plugin } from "vite";
import { VitePWA } from "vite-plugin-pwa";

// `clio web` serves dist/ from inside the binary, under a CSP with no inline script or style:
// the service worker registers from an external file (`injectRegister: "script"`).
//
// `npm run dev` proxies /api to a running `clio web` (port 7317). That server only answers its
// own Host and Origin, so the proxy rewrites both. Sign in by opening the address
// `clio web --no-browser` prints with 5173 in place of its port.
const clio = "http://127.0.0.1:7317";

/**
 * Each text file of `dist/` again, compressed, as `<file>.br`: what `clio web` sends. Brotli may
 * come out in other bytes on another machine, and the CI builds the committed `dist/` again to
 * compare it: a copy already there that still opens to its file stays as it is.
 */
function brotli(): Plugin {
  const before = new Map<string, Buffer>();
  let dist = "";
  const files = (kind: RegExp) => readdirSync(dist, { recursive: true, encoding: "utf8" }).filter((f) => kind.test(f));
  return {
    name: "clio-brotli",
    apply: "build",
    configResolved(c) {
      dist = resolve(c.root, c.build.outDir);
    },
    buildStart() {
      if (existsSync(dist)) for (const f of files(/\.br$/)) before.set(f, readFileSync(join(dist, f)));
    },
    closeBundle: {
      order: "post",
      sequential: true,
      handler() {
        for (const f of files(/\.(js|css|html|svg|webmanifest)$/)) {
          const whole = readFileSync(join(dist, f));
          const old = before.get(`${f}.br`);
          const same = old && brotliDecompressSync(old).equals(whole);
          writeFileSync(join(dist, `${f}.br`), same ? old : brotliCompressSync(whole));
        }
      },
    },
  };
}

export default defineConfig({
  plugins: [
    react(),
    tailwindcss(),
    VitePWA({
      registerType: "autoUpdate",
      injectRegister: "script",
      includeAssets: ["favicon.svg"],
      manifest: {
        id: "/",
        name: "Clio",
        short_name: "Clio",
        description: "Clio's page: how she stands, and everything you can set.",
        start_url: "/",
        scope: "/",
        display: "standalone",
        background_color: "#ffffff",
        theme_color: "#1b1d1f",
        icons: [
          { src: "/icons/icon-192.png", sizes: "192x192", type: "image/png" },
          { src: "/icons/icon-512.png", sizes: "512x512", type: "image/png" },
          {
            src: "/icons/maskable-512.png",
            sizes: "512x512",
            type: "image/png",
            purpose: "maskable",
          },
        ],
      },
      workbox: {
        // Clio's notifications (`public/push-sw.js`).
        importScripts: ["/push-sw.js"],
        globPatterns: ["**/*.{js,css,html,png,svg,webmanifest}"],
        // The memory's map comes when it is opened, and the microphone when it is used: not on the
        // first visit.
        globIgnores: ["assets/memory-*", "assets/layout.worker-*", "assets/voice.worker-*", "assets/clio.worker-*", "assets/tap.worklet-*"],
        navigateFallback: "/index.html",
        // The API is never cached: without `clio web` the page says to open it.
        navigateFallbackDenylist: [/^\/api\//],
        cleanupOutdatedCaches: true,
        // An update takes over at once, so a reload brings the new page; without this, only once
        // every tab of Clio is closed (`autoUpdate` sets it only with another `injectRegister`).
        skipWaiting: true,
      },
    }),
    // After the service worker, which is compressed too.
    brotli(),
  ],
  build: { sourcemap: false },
  server: {
    proxy: {
      "/api": {
        target: clio,
        changeOrigin: true,
        headers: { Origin: clio },
      },
    },
  },
});
