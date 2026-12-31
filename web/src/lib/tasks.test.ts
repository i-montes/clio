import assert from "node:assert/strict";
import { test } from "node:test";

import { aboutOf, onIt, titleOf, waits } from "./tasks.ts";

test("a ready task waits unless an approval already stands for it", () => {
  const t = { aside: false, state: "listo_para_ti" as const, pending: [] as string[] };
  assert.equal(waits(t), true);
  // Something of it waits for a yes, or runs with it: that is what is shown, not the task too.
  assert.equal(waits({ ...t, pending: ["a"] }), false);
  // One made only for an approval is never one more.
  assert.equal(waits({ ...t, aside: true }), false);
  assert.equal(waits({ ...t, state: "trabajando" }), false);
});

test("a task done apart says who is on it, and how far", () => {
  const w = { asks: "Espera tu respuesta", queued: "En fila", working: "Trabajando", steps: "{n} de {of}", reviewing: "Revisando" };
  const steps = (["done", "now", "next"] as const).map((state) => ({ text: state, state }));
  assert.equal(onIt({ phase: "queued", steps }, w), "En fila");
  assert.equal(onIt({ phase: "working", steps: [] }, w), "Trabajando");
  assert.equal(onIt({ phase: "working", steps }, w), "Trabajando · 1 de 3");
  assert.equal(onIt({ phase: "reviewing", steps }, w), "Revisando");
  assert.equal(onIt({ phase: "over", steps }, w), null);
  assert.equal(onIt({ phase: "working", steps, asks: true }, w), "Espera tu respuesta");
});

test("an item is told by its kind and its name, never by its code or the server's sentence", () => {
  const w = {
    kinds: { delete: "Borrar", mcp: "Conectar una app" },
    kindOther: "Otra cosa",
    titles: { mcp: "Conectar {name}", mcp_call: "Usar {name}", skill: "Añadir «{name}»", secret: "Dar «{name}»" },
  };
  const said = (cls: string, tool: string, head?: string) =>
    titleOf({ class: cls, tool, rows: head ? [{ kind: "head", text: head }] : null, secret: null }, w);
  assert.equal(said("delete", "bash"), "Borrar");
  assert.equal(said("mcp", "mcp_propose", "Clio quiere instalar el servidor MCP «google-drive»."), "Conectar Google Drive");
  assert.equal(said("send", "mcp_call", "Clio wants to call a tool of the MCP server «notion»."), "Usar Notion");
  assert.equal(said("skill", "skill_add", "¿Añadir la skill «pdf» desde a/b?"), "Añadir «pdf»");
  const key = { class: "secret", tool: "request_secret", rows: null, secret: { name: "correo", dest: "x:y", why: "" } };
  assert.equal(titleOf(key, w), "Dar «correo»");
  // Taking one away is never told as adding it, in either language.
  assert.equal(said("skill", "skill_manage", "¿Quitar la skill «pdf» (versión 2): sus versiones…?"), "Quitar la skill «pdf»");
  assert.equal(said("mcp", "mcp_manage", "Turn the MCP server «notion» off?"), "Turn the MCP server «notion» off");
  // No name to say, or a kind the page does not know.
  assert.equal(said("mcp", "mcp_propose", "Something else"), "Conectar una app");
  assert.equal(said("wire", "wire_it", "wire «x»"), "Otra cosa");
  // A title that only says the kind goes with what the item does; one with a name says it already.
  const about = (cls: string, tool: string, head?: string) =>
    aboutOf(
      { class: cls, tool, rows: head ? [{ kind: "head", text: head }] : null, secret: null, what: "cd /x\nrm -rf build/" },
      w,
    );
  assert.equal(about("delete", "bash"), "cd /x\nrm -rf build/");
  assert.equal(about("wire", "wire_it", "wire «x»"), "wire «x»");
  assert.equal(about("mcp", "mcp_propose", "add «stripe»"), null);
});
