import assert from "node:assert/strict";
import { test } from "node:test";

import { createElement, isValidElement, type ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";

import { blocks, commentOf, diff, type Dom, find, merge, nthOf, spotsOf, swapped, swaps, written } from "./doc.ts";

/** What React would draw, as the DOM the page reads. */
function dom(n: ReactNode): Dom[] {
  if (Array.isArray(n)) return n.flatMap(dom);
  if (typeof n === "string") return [text(n)];
  if (!isValidElement<Record<string, unknown>>(n)) return [];
  const { children, style, ...attrs } = n.props;
  if (typeof n.type !== "string") return dom(children as ReactNode);
  const align = (style as { textAlign?: string } | undefined)?.textAlign;
  return [el(n.type, dom(children as ReactNode), { ...attrs, ...(align ? { style: `text-align: ${align};` } : {}) })];
}
const text = (s: string): Dom => ({ nodeType: 3, nodeName: "#text", nodeValue: s, childNodes: [] });
const el = (name: string, childNodes: Dom[], attrs: Record<string, unknown> = {}): Dom => ({
  nodeType: 1,
  nodeName: name.toUpperCase(),
  nodeValue: null,
  childNodes,
  getAttribute: (k) => (attrs[k] === undefined ? null : String(attrs[k])),
});

const look = (md: string) => renderToStaticMarkup(createElement("div", null, ...blocks(md).map((b) => b.node)));
const nodesOf = (md: string) => blocks(md).flatMap((b) => dom(b.node));
/** Every block written again. */
const again = (md: string) => written(nodesOf(md), [], () => "");
const html = (n: Dom): string =>
  n.nodeType === 3 ? (n.nodeValue ?? "") : `<${n.nodeName}>${Array.from(n.childNodes).map(html).join("")}</>`;
const drawn = (md: string) => blocks(md).map((b) => ({ raw: b.raw, own: b.own, html: dom(b.node).map(html).join("") }));

const ALL = `
# Plan de viaje

Salimos el **3 de febrero**, _muy_ temprano, con \`clio\` y ~~sin~~ prisa.
Segunda línea, [el mapa](https://example.com/a_b) y https://example.com/x_y_z.

## Qué llevar
* ropa
  * abrigo
  * botas
    1. nuevas
* pasaporte

1) uno
2) dos

- [x] comprar
- [ ] empacar

- suelto

  con otro párrafo

- y otro

> Una cita con **fuerza**
>
> - y lista

### Costos

![Costos por mes](image:0123456789abcdef0123456789abcdef)

| Cosa | Precio | Nota |
|:-----|-------:|:----:|
| Hotel | 120 | a \\| b |
| Vuelo | **300** | uno<br>dos |

\`\`\`js
const x = "\\*no\\*";

if (x) y();
\`\`\`

---

Costó 5 * 3 = 15, snake_case, a\\_b\\_ y 2 \\* 4; \\# no es título.
<div>crudo</div>

[ref]: https://example.com
Fin con [referencia][ref].
`;

test("the blocks of a text are the text", () => {
  assert.equal(blocks(ALL).map((b) => b.raw).join(""), ALL);
  assert.deepEqual(blocks("").length, 0);
});

test("a text nobody touched is written to the letter", () => {
  assert.equal(written(nodesOf(ALL), drawn(ALL), html), ALL);
});

test("every block written again reads the same", () => {
  assert.equal(look(again(ALL)), look(ALL));
  // And from then on nothing moves.
  assert.equal(again(again(ALL)), again(ALL));
});

test("only the block that changed is written again", () => {
  const md = "Uno *a*\n\n\nDos _b_\n\nTres __c__\n";
  const nodes = nodesOf(md);
  nodes[1] = el("p", [text("Dos "), el("b", [text("x ")]), text("y")]);
  assert.equal(written(nodes, drawn(md), html), "Uno *a*\n\nDos **x** y\n\nTres __c__\n");
  // One taken out, and one drawn as another: each keeps its own.
  assert.equal(written(nodesOf(md).slice(1), drawn(md), html), "Dos _b_\n\nTres __c__\n");
  const twins = "*a*\n\n_a_\n";
  assert.equal(written(nodesOf(twins), drawn(twins), html), twins);
});

test("what the person types is their text, not Markdown", () => {
  for (const s of [
    "# no", "- no", "+ no", "1. no", "2) no", "> no", "*no*", "**no**", "_no_", "`no`", "~~no~~", "[no](http://example.com)",
    "<b>no</b>", "---", "===", "* no", "| a | b |", "C:\\*x", "a\\", "~5 y ~6", "2*3*4", "a * b * c", "***", "```", "~~~", "![x](http://example.com)",
  ]) {
    const md = written([el("p", [text(s)])], [], () => "");
    assert.equal(look(md), `<div>${renderToStaticMarkup(createElement("p", null, s))}</div>`, md);
  }
  const lines = written([el("p", [text("a | b"), el("br", []), text("--- | ---"), el("br", []), text("# c")])], [], () => "");
  assert.equal(look(lines), "<div><p>a | b<br/>--- | ---<br/># c</p></div>");
});

test("an address the person writes stays an address", () => {
  for (const s of [
    "https://docs.google.com/document/d/1a-_b_-c/edit",
    "mira https://youtu.be/_x-_y y https://example.com/wiki/A_(b), ya",
    "https://example.com/a*b*c ~x ~y",
    "www.example.com/_a_",
  ]) {
    const md = written([el("p", [text(s)])], [], () => "");
    assert.equal(md.replace(/\\~/g, "~"), s);
    assert.equal(look(md).replace(/<[^>]+>/g, ""), s);
  }
});

test("a block written again takes no other's address with it", () => {
  const md = "Mira [esto][1].\n\nFin.\n\n[1]: https://example.com\n";
  const nodes = nodesOf(md);
  nodes[1] = el("p", [text("Fin de todo.")]);
  assert.equal(written(nodes, drawn(md), html), "Mira [esto][1].\n\nFin de todo.\n\n[1]: https://example.com\n");
  assert.equal(written([], drawn(md), html), "");
});

test("what a browser leaves of an edit", () => {
  const w = (...n: Dom[]) => written(n, [], () => "");
  const [p, li, ul, b, br] = [
    (...k: Dom[]) => el("p", k),
    (...k: Dom[]) => el("li", k),
    (...k: Dom[]) => el("ul", k),
    (...k: Dom[]) => el("b", k),
    el("br", []),
  ];
  // Empty paragraphs, a break at the end, loose text, a box around blocks, a list in a paragraph.
  assert.equal(w(p(text("a"), br), p(br), text("b"), el("div", [p(text("c")), p(text("d"))]), p(ul(li(text("e"))))), "a\n\nb\n\nc\n\nd\n\n- e");
  // Tab puts the deeper list beside its item.
  assert.equal(w(ul(li(text("a")), ul(li(text("b"))), li(text("c")))), "- a\n  - b\n- c");
  assert.equal(w(p(b(text("a")), b(text(" b "))), p(b(text(" ")), text("c d"))), "**a b**\n\nc d");
  assert.equal(w(ul(li(text("a"))), ul(li(text("b")))), "- a\n\n* b");
  assert.equal(w(el("h2", [text("T"), br])), "## T");
  assert.equal(w(el("pre", [el("code", [text("a"), br, text("```")])])), "````\na\n```\n````");
  assert.equal(w(p(br)), "");
  const cells = [el("td", [p(text("a")), p(text("b|c"))]), el("td", [])];
  assert.equal(w(el("table", [el("tr", [el("th", [text("x")]), el("th", [])]), el("tr", cells)])), "| x |  |\n| --- | --- |\n| a<br>b\\|c |  |");
});

test("what changed between two versions", () => {
  assert.deepEqual(diff("a\n\nb\n\nc", "a\n\nx\n\nc\n\nd"), [
    { kind: "same", raw: "a" },
    { kind: "del", raw: "b" },
    { kind: "add", raw: "x" },
    { kind: "same", raw: "c" },
    { kind: "add", raw: "d" },
  ]);
  // One item of a list, not all of it; what stays together is drawn together.
  assert.deepEqual(diff("a\n\n- b\n- c\n- d", "a\n\n- b\n- x\n- d"), [
    { kind: "same", raw: "a\n\n- b" },
    { kind: "del", raw: "- c" },
    { kind: "add", raw: "- x" },
    { kind: "same", raw: "- d" },
  ]);
  assert.ok(diff(ALL, `${ALL}\n\n`).every((c) => c.kind === "same"));
});

test("two texts made from one are put together", () => {
  const p = (...s: string[]) => s.join("\n\n");
  const base = p("a", "b", "c", "d");
  const both = (mine: string, theirs: string) => merge(base, mine, theirs);
  assert.deepEqual(both(base, p("z", "b")), { text: p("z", "b"), clash: false });
  assert.deepEqual(both(p("a", "x", "c", "d"), base), { text: p("a", "x", "c", "d"), clash: false });
  assert.deepEqual(both(p("A", "b", "c", "d"), p("a", "b", "C", "d", "e")), { text: `${p("A", "b", "C", "d", "e")}\n`, clash: false });
  // Side by side, each its own.
  assert.deepEqual(both(p("a", "B", "c", "d"), p("a", "b", "C", "d")), { text: `${p("a", "B", "C", "d")}\n`, clash: false });
  assert.deepEqual(both(p("a", "b", "d"), p("A", "b", "c", "d")), { text: `${p("A", "b", "d")}\n`, clash: false });
  // What one puts beside a block the other changed: both stay.
  assert.deepEqual(both(p("a", "b", "c", "D"), p("a", "b", "c", "d", "e")), { text: `${p("a", "b", "c", "D", "e")}\n`, clash: false });
  assert.deepEqual(both(p("a", "b", "C", "d"), p("a", "b", "x", "c", "d")), { text: `${p("a", "b", "x", "C", "d")}\n`, clash: false });
  assert.deepEqual(both(p("a", "b", "c", "d", "e"), p("a", "b", "c", "D")), { text: `${p("a", "b", "c", "D", "e")}\n`, clash: false });
  assert.deepEqual(both(p("a", "b", "c", "d", "e"), p("a", "b", "c", "d", "f")), { text: `${p("a", "b", "c", "d", "e")}\n`, clash: true });
  // The same block: the person's stays, and it is said.
  assert.deepEqual(both(p("a", "mío", "c", "d"), p("a", "suyo", "c", "D")), { text: `${p("a", "mío", "c", "D")}\n`, clash: true });
  assert.deepEqual(both(p("a", "c", "d"), p("a", "suyo", "c", "d")), { text: `${p("a", "c", "d")}\n`, clash: true });
  assert.deepEqual(both(p("a", "x", "c", "d"), p("a", "x", "c", "D")), { text: `${p("a", "x", "c", "D")}\n`, clash: false });
});

test("what is written over a text, as changes that give it back", () => {
  const p = (...s: string[]) => s.join("\n\n");
  const base = p("a b", "c", "a b", "- x\n- y", "d");
  const one = (text: string) => swaps(base, text);
  assert.deepEqual(one(base), []);
  assert.deepEqual(one(`${base}\n`), []);
  assert.deepEqual(one(p("a b", "C", "a b", "- x\n- y", "d")), [{ old: "c", new: "C" }]);
  // It takes the blank lines with it; at the end, those before it.
  assert.deepEqual(one(p("a b", "a b", "- x\n- y", "d")), [{ old: "c\n\n", new: "" }]);
  assert.deepEqual(one(p("a b", "c", "a b", "- x\n- y")), [{ old: "\n\nd", new: "" }]);
  // Put in at the start, in the middle and at the end: beside a block the text says once.
  assert.deepEqual(one(p("a b", "c", "a b", "- x\n- y", "d", "e")), [{ old: "d", new: p("d", "e") }]);
  assert.deepEqual(one(p("a b", "c", "z", "a b", "- x\n- y", "d")), [{ old: "c", new: p("c", "z") }]);
  assert.deepEqual(one(p("z", base)), [{ old: p("a b", "c"), new: p("z", "a b", "c") }]);
  // The second of two that say the same.
  assert.deepEqual(one(p("a b", "c", "A", "- x\n- y", "d")), [{ old: p("c", "a b"), new: p("c", "A") }]);
  assert.deepEqual(one(""), [{ old: base, new: "" }]);
  // Of a list, the line that changes; not one the text says elsewhere too.
  assert.deepEqual(one(p("a b", "c", "a b", "- x\n- Y", "d")), [{ old: "- y", new: "- Y" }]);
  assert.deepEqual(one(p("a b", "c", "a b", "- x\n- z\n- y", "d")), [{ old: "- y", new: "- z\n- y" }]);
  assert.deepEqual(swaps("- x\n- x y", "- z\n- x y"), [{ old: "- x\n- x y", new: "- z\n- x y" }]);

  // Any text made from any other. No luck in it: the same ones each time.
  let seed = 7;
  const dice = (n: number) => (seed = (seed * 48271) % 2147483647) % n;
  const some = () => ["a", "a", "b", "a b", "b a", "## a", "- a\n- b", "- a\n- c\n- b", "- c\n- b", "> a", "| a |\n| --- |\n| b |"][dice(11)]!;
  for (let k = 0; k < 400; k++) {
    const was = Array.from({ length: 1 + dice(7) }, some);
    const now = was.flatMap((b) => [[b], [b], [b], [], [some()], [b, some()], [some(), b]][dice(7)]!);
    const [x, y] = [p(...was), p(...now)];
    const all = swaps(x, y);
    const what = JSON.stringify([x, y, all]);
    for (const s of all) assert.equal(x.split(s.old).length, 2, what);
    const same = (t: string) => blocks(t).map((b) => b.own);
    assert.deepEqual(same(all.reduce((t, s) => t.replace(s.old, () => s.new), x)), same(y), what);
    assert.deepEqual(same(swapped(x, all)), same(y), what);
  }
});

test("changes are made on a text that moved on", () => {
  const s = [
    { old: "b", new: "B" },
    { old: "gone", new: "x" },
    { old: "twice", new: "x" },
    { old: "b c", new: "over the first" },
  ];
  assert.equal(swapped("a b c twice twice", s), "a B c twice twice");
  assert.equal(swapped("a", [{ old: "a", new: "$&" }]), "$&");
});

test("where a suggestion is in the words drawn", () => {
  const body = "uno\n\ndos **y** tres\n\nuno";
  const s = { old: "tres\n\nuno", new: "tres\n\ndos" };
  const at = (done: boolean) => spotsOf(body, [s], () => done).map(({ quote, nth }) => ({ quote, nth }));
  assert.deepEqual(at(false), [{ quote: "uno", nth: 1 }]);
  assert.deepEqual(at(true), [{ quote: "dos", nth: 1 }]);
  assert.deepEqual(spotsOf(body, [{ old: "dos **y**", new: "dos **y**\n\nz" }], () => false).map((x) => x.quote), ["dos y"]);
  assert.deepEqual(spotsOf(body, [{ old: "cuatro", new: "x" }], () => false), []);
});

test("what a comment is on, found again", () => {
  const t = "Uno dos.Tres uno dos.";
  assert.deepEqual(find(t, "uno dos", 0), [13, 20]);
  assert.deepEqual(find(t, "os.\nTres", 0), [5, 12]);
  assert.deepEqual(find("a b a b a", "a", 1), [4, 5]);
  assert.deepEqual(find("a b", "a", 5), [0, 1]);
  assert.equal(find(t, "cuatro", 0), null);
  assert.equal(find(t, " \n", 0), null);
  assert.equal(nthOf("a b a b a", "a", 4), 1);
  assert.equal(nthOf("a b a b a", "a", 0), 0);
});

test("a comment's message says its document", () => {
  assert.deepEqual(commentOf("En el documento «P», comentario 3: sí\n\n[doc:p-2#3]"), {
    text: "En el documento «P», comentario 3: sí",
    id: "p-2",
    n: "3",
  });
  assert.equal(commentOf("hola [doc:p] y ya"), null);
});
