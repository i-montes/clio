import "./index.css";

import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { BrowserRouter } from "react-router";

import { App } from "./App";
import { Boundary } from "./components/boundary";

function start() {
  const root = document.getElementById("root");
  if (root) {
    createRoot(root).render(
      <StrictMode>
        <BrowserRouter>
          <Boundary>
            <App />
          </Boundary>
        </BrowserRouter>
      </StrictMode>,
    );
  }
}

// `npm run dev:mock`: the API answered by a fake server, made-up data and all. Never in a build.
if (import.meta.env.MODE === "mock") void import("./api/mock").then((m) => (m.install(), start()));
else start();
