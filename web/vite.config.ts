import tailwindcss from "@tailwindcss/vite";
import react from "@vitejs/plugin-react";
import { defineConfig } from "vite";
import { VitePWA } from "vite-plugin-pwa";

// `clio web` serves dist/ from inside the binary, under a CSP with no inline script or style:
// the service worker registers from an external file (`injectRegister: "script"`).
//
// `npm run dev` proxies /api to a running `clio web` (port 7317). That server only answers its
// own Host and Origin, so the proxy rewrites both. Sign in by opening the address
// `clio web --no-browser` prints with 5173 in place of its port.
const clio = "http://127.0.0.1:7317";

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
        navigateFallback: "/index.html",
        // The API is never cached: without `clio web` the page says to open it.
        navigateFallbackDenylist: [/^\/api\//],
        cleanupOutdatedCaches: true,
        // An update takes over at once, so a reload brings the new page; without this, only once
        // every tab of Clio is closed (`autoUpdate` sets it only with another `injectRegister`).
        skipWaiting: true,
      },
    }),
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
