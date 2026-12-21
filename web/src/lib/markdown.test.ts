import assert from "node:assert/strict";
import { test } from "node:test";

import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";

import { markdown } from "./markdown.ts";

// The markup without the classes: what is tested is the structure and the text.
const html = (md: string) =>
  renderToStaticMarkup(createElement("div", null, ...markdown(md))).replace(/ class="[^"]*"/g, "");

test("paragraphs, and a line break inside one", () => {
  assert.equal(html("uno\ndos\n\ntres"), "<div><p>uno<br/>dos</p><p>tres</p></div>");
});

test("bold, italic and code, nested", () => {
  assert.equal(
    html("**negrita _y cursiva_** con `código **no**` y *otra*"),
    "<div><p><strong>negrita <em>y cursiva</em></strong> con <code>código **no**</code> y <em>otra</em></p></div>",
  );
});

test("a snake_case word is not italic", () => {
  assert.equal(html("usa max_per_call_now"), "<div><p>usa max_per_call_now</p></div>");
});

test("lists, bulleted and numbered", () => {
  assert.equal(
    html("- uno\n- dos\n  sigue\n\n1. primero\n2. segundo"),
    "<div><ul><li>uno</li><li>dos<br/>sigue</li></ul><ol><li>primero</li><li>segundo</li></ol></div>",
  );
});

test("headings, quotes and code blocks", () => {
  assert.equal(
    html("# Título\n> cita\n```\n<b>x</b>\n```"),
    "<div><h3>Título</h3><blockquote>cita</blockquote><pre><code>&lt;b&gt;x&lt;/b&gt;</code></pre></div>",
  );
});

test("https links open apart, without the opener", () => {
  assert.equal(
    html("[mira](https://example.com/a)"),
    '<div><p><a href="https://example.com/a" target="_blank" rel="noopener noreferrer">mira</a></p></div>',
  );
});

test("any other link stays text", () => {
  for (const url of ["javascript:alert(1)", "http://example.com", "data:text/html,x", "/relativo"]) {
    const out = html(`[x](${url})`);
    assert.ok(!out.includes("<a"), out);
    assert.ok(!out.includes("href"), out);
  }
});

test("HTML in the model's text is text", () => {
  const out = html('<img src=x onerror="alert(1)"> <script>alert(1)</script>');
  assert.ok(!out.includes("<img"), out);
  assert.ok(!out.includes("<script"), out);
  assert.ok(out.includes("&lt;script&gt;"), out);
});
