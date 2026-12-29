import assert from "node:assert/strict";
import { test } from "node:test";

import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";

import { markdown, spoken } from "./markdown.ts";

// The markup without the classes: what is tested is the structure and the text.
const html = (md: string) =>
  renderToStaticMarkup(createElement("div", null, ...markdown(md))).replace(/^<link [^>]*>| (class|style|data-\w+)="[^"]*"/g, "");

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
    "<div><h3>Título</h3><blockquote><p>cita</p></blockquote><pre><code>&lt;b&gt;x&lt;/b&gt;</code></pre></div>",
  );
});

test("a table, with code, a | and a line break in its cells", () => {
  assert.equal(
    html("Va:\n\n| Qué | Tamaño |\n|---|---:|\n| `a\\|b` | **6 GB** |\n| x<br>y | <b>z</b> |"),
    "<div><p>Va:</p><div><table><thead><tr><th>Qué</th><th>Tamaño</th></tr></thead><tbody>" +
      "<tr><td><code>a|b</code></td><td><strong>6 GB</strong></td></tr>" +
      "<tr><td>x<br/>y</td><td>&lt;b&gt;z&lt;/b&gt;</td></tr></tbody></table></div></div>",
  );
});

test("nested lists, tasks, a list that starts at 3, a rule and struck text", () => {
  assert.equal(html("- uno\n  - hijo\n- dos"), "<div><ul><li>uno<ul><li>hijo</li></ul></li><li>dos</li></ul></div>");
  assert.equal(html("- [x] hecha\n- [ ] falta"), "<div><ul><li>☑ hecha</li><li>☐ falta</li></ul></div>");
  assert.equal(html("3. a\n4. b"), '<div><ol start="3"><li>a</li><li>b</li></ol></div>');
  assert.equal(html("a\n\n---\n\n~~b~~"), "<div><p>a</p><hr/><p><del>b</del></p></div>");
});

test("an image Clio keeps is drawn; any other name for one is not", () => {
  const id = "0123456789abcdef0123456789abcdef";
  assert.equal(html(`![Ventas](image:${id})`), `<div><p><img src="/api/image/${id}" alt="Ventas"/></p></div>`);
  for (const bad of [`image:${id}0`, "image:../state", `image:${id}?x`, `/api/image/${id}`, `data:image/png;base64,AA`])
    assert.ok(!html(`![x](${bad})`).includes("<img"), bad);
  assert.equal(spoken(`Va:\n\n![Ventas](image:${id})`), "Va:");
});

test("an image is a link, never fetched; a bare http address is text", () => {
  const out = html("![foto](https://example.com/a.png) http://example.com");
  assert.ok(!out.includes("<img"), out);
  assert.ok(out.includes('href="https://example.com/a.png"') && out.endsWith("http://example.com</p></div>"), out);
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

test("what a screen reader says is the words alone, each block apart", () => {
  assert.equal(
    spoken("Van **dos**, en [la lista](https://x.co):\n\n- `uno_a`\n- dos\n\n| a | b |\n|---|---|\n| 1 | 2 |"),
    "Van dos, en la lista:\nuno_a\ndos\na\nb\n1\n2",
  );
});
