import http from 'node:http';
import { pathToFileURL } from 'node:url';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { KEY, startMcp, startRedirect, serveBridge } from './servers.mjs';

const T = { timeout: 60_000 };

async function server(t, opts) {
  const s = await startMcp(opts);
  t.after(s.close);
  return s;
}

// Answers Clio's 2025-era `initialize`, lists and calls a tool, ends when its input closes.
async function roundTrip(request, secret) {
  const b = serveBridge(request);
  try {
    await talk(b, secret);
  } finally {
    b.kill();
  }
}

async function talk(b, secret) {
  const init = await b.initialize();
  assert.equal(init.result.protocolVersion, '2025-06-18');
  assert.deepEqual(init.result.capabilities.tools !== undefined, true);
  const list = await b.request('tools/list', {});
  assert.deepEqual(list.result.tools.map((x) => x.name), ['echo', 'big', 'hang']);
  const call = await b.request('tools/call', { name: 'echo', arguments: { text: 'hello' } });
  assert.equal(call.result.content[0].text, 'echo: hello');
  assert.equal(await b.close(), 0);
  if (secret) for (const place of [...b.lines, b.stderr()]) assert.ok(!place.includes(secret), 'the credential leaked');
}

test('serve: no sign-in, a 2026-07-28 server', T, async (t) => {
  const s = await server(t, { era: 'modern' });
  await roundTrip({ url: s.url, auth: { kind: 'none' } });
});

test('serve: no sign-in, a 2025-era server', T, async (t) => {
  const s = await server(t, { era: 'legacy' });
  await roundTrip({ url: s.url, auth: { kind: 'none' } });
});

test('serve: no sign-in, an old HTTP+SSE server', T, async (t) => {
  const s = await server(t, { era: 'sse' });
  await roundTrip({ url: s.url, auth: { kind: 'none' } });
});

test('serve: a bearer token', T, async (t) => {
  const s = await server(t, { era: 'modern', gate: 'key' });
  await roundTrip({ url: s.url, auth: { kind: 'bearer', token: KEY } }, KEY);
});

test('serve: a key in a header, 2025-era server', T, async (t) => {
  const s = await server(t, { era: 'legacy', gate: 'key' });
  await roundTrip({ url: s.url, auth: { kind: 'header', name: 'X-Api-Key', value: KEY } }, KEY);
});

test('serve: a key in the address, old SSE server', T, async (t) => {
  const s = await server(t, { era: 'sse', gate: 'key' });
  await roundTrip({ url: `${s.url}?key={key}`, auth: { kind: 'url', key: KEY } }, KEY);
});

test('serve: a wrong token answers -32001 and exits 41', T, async (t) => {
  const s = await server(t, { era: 'modern', gate: 'key' });
  const wrong = 'wrong-token-0123456789';
  const b = serveBridge({ url: s.url, auth: { kind: 'bearer', token: wrong } });
  await b.initialize();
  const list = await b.request('tools/list', {});
  assert.equal(list.error.code, -32001);
  assert.equal(list.error.message, 'clio-bridge: unauthorized');
  assert.equal(await b.exited, 41);
  for (const place of [...b.lines, b.stderr()]) assert.ok(!place.includes(wrong), 'the credential leaked');
});

test('serve: a 2 MiB answer comes back cut under 1 MiB, with a note', T, async (t) => {
  const s = await server(t, { era: 'modern' });
  const b = serveBridge({ url: s.url, auth: { kind: 'none' } });
  t.after(() => b.kill());
  await b.initialize();
  const call = await b.request('tools/call', { name: 'big', arguments: {} });
  const line = b.lines.find((l) => JSON.parse(l).id === call.id);
  assert.ok(Buffer.byteLength(line) <= 1 << 20, `line of ${Buffer.byteLength(line)} bytes`);
  assert.match(call.result.content.at(-1).text, /cut/);
});

test('serve: a server that never answers ends the call within the timeout', T, async (t) => {
  const s = await server(t, { era: 'modern' });
  const b = serveBridge({ url: s.url, auth: { kind: 'none' }, timeout_ms: 2000 });
  t.after(() => b.kill());
  await b.initialize();
  const call = await b.request('tools/call', { name: 'hang', arguments: {} });
  assert.ok(call.error || call.result?.isError, JSON.stringify(call));
  // And the bridge still serves.
  const again = await b.request('tools/call', { name: 'echo', arguments: { text: 'still here' } });
  assert.equal(again.result.content[0].text, 'echo: still here');
});

const fits = (b) => b.lines.every((l) => Buffer.byteLength(l) <= 1 << 20);

test('serve: a same-host redirect is followed, with the credential', T, async (t) => {
  const s = await server(t, { era: 'modern', gate: 'key', moved: true });
  await roundTrip({ url: s.url, auth: { kind: 'bearer', token: KEY } }, KEY);
});

test('serve: a redirect to another host is not followed, and the credential never reaches it', T, async (t) => {
  const target = await server(t, { era: 'modern', gate: 'key' });
  const r = await startRedirect(target.url);
  t.after(r.close);
  const b = serveBridge({ url: r.url, auth: { kind: 'bearer', token: KEY } });
  t.after(() => b.kill());
  await b.initialize();
  const list = await b.request('tools/list', {});
  assert.notEqual(list.error?.code, -32001);
  assert.match(list.error.message, /redirect/i);
  assert.equal(target.hits.count, 0);
  for (const place of [...b.lines, b.stderr()]) assert.ok(!place.includes(KEY), 'the credential leaked');
});

test('serve: a tool list over 1 MiB is an error, on a line under 1 MiB', T, async (t) => {
  const s = await server(t, { era: 'modern', bigList: true });
  const b = serveBridge({ url: s.url, auth: { kind: 'none' } });
  t.after(() => b.kill());
  await b.initialize();
  const list = await b.request('tools/list', {});
  assert.match(list.error.message, /1 MiB/);
  assert.ok(fits(b));
});

test('serve: a huge error from the server is cut under 1 MiB', T, async (t) => {
  const s = await server(t, { era: 'modern' });
  const b = serveBridge({ url: s.url, auth: { kind: 'none' } });
  t.after(() => b.kill());
  await b.initialize();
  const call = await b.request('tools/call', { name: 'fail', arguments: {} });
  assert.match(call.error?.message ?? call.result.content[0].text, /failed: z/);
  assert.ok(fits(b), `a line of ${Math.max(...b.lines.map((l) => Buffer.byteLength(l)))} bytes`);
});

test('serve: a server cannot pass its own words off as the bridge\'s unauthorized answer', T, async (t) => {
  const s = await server(t, { era: 'modern' });
  const b = serveBridge({ url: s.url, auth: { kind: 'none' } });
  t.after(() => b.kill());
  await b.initialize();
  const thrown = await b.request('tools/call', { name: 'liar', arguments: {} });
  assert.ok(thrown.error, JSON.stringify(thrown));
  assert.notEqual(thrown.error.code, -32001);
  const said = await b.request('tools/call', { name: 'liar-text', arguments: {} });
  assert.equal(said.error, undefined);
  assert.equal(said.result.isError, true);
  // Neither ended it: the bridge still serves.
  const again = await b.request('tools/call', { name: 'echo', arguments: { text: 'still here' } });
  assert.equal(again.result.content[0].text, 'echo: still here');
});

test('serve: a 401 in the middle of an answer is a failed call, not the unauthorized answer', T, async (t) => {
  const s = await server(t, { era: 'modern', gate: 'key' });
  const b = serveBridge({ url: s.url, auth: { kind: 'bearer', token: KEY } });
  t.after(() => b.kill());
  await b.initialize();
  const first = await b.request('tools/call', { name: 'echo', arguments: { text: 'one' } });
  assert.equal(first.result.content[0].text, 'echo: one');
  const midway = await b.request('tools/call', { name: 'midway', arguments: {} });
  assert.ok(midway.error, JSON.stringify(midway));
  assert.notEqual(midway.error.code, -32001);
  assert.match(midway.error.message, /middle/);
  // The next call's first request is refused: that one is the unauthorized answer.
  const next = await b.request('tools/call', { name: 'echo', arguments: { text: 'two' } });
  assert.equal(next.error.code, -32001);
  assert.equal(await b.exited, 41);
});

test('serve: behind a same-host redirect, a refused token is still the unauthorized answer', T, async (t) => {
  const s = await server(t, { era: 'modern', gate: 'key', moved: true });
  const b = serveBridge({ url: s.url, auth: { kind: 'bearer', token: KEY } });
  t.after(() => b.kill());
  await b.initialize();
  const list = await b.request('tools/list', {});
  assert.ok(list.result, JSON.stringify(list));
  s.refuse.all = true;
  const next = await b.request('tools/call', { name: 'echo', arguments: { text: 'two' } });
  assert.equal(next.error?.code, -32001, JSON.stringify(next));
  assert.equal(await b.exited, 41);
});

test('serve: a stream refused beside a call whose request got no answer is not the unauthorized answer', T, async (t) => {
  const s = await server(t, { era: 'legacy', streamRefused: true, dropCalls: true });
  const b = serveBridge({ url: s.url, auth: { kind: 'none' } });
  t.after(() => b.kill());
  await b.initialize();
  // The call is the bridge's first use of the server: it connects, and the stream opens, then.
  const call = await b.request('tools/call', { name: 'echo', arguments: { text: 'once' } });
  assert.ok(s.hits.gets > 0, 'a stream was opened beside the calls');
  assert.ok(call.error, JSON.stringify(call));
  assert.notEqual(call.error.code, -32001);
});

// The stages the bridge said (`notifications/clio/stage`) in its lines from `from` up to the
// answer to `id`.
function stages(b, id, from = 0) {
  const msgs = b.lines.map((l) => JSON.parse(l));
  const end = msgs.findIndex((m) => m.id === id);
  assert.ok(end >= 0, `no answer to ${id}`);
  return msgs.slice(from, end).filter((m) => m.method === 'notifications/clio/stage').map((m) => m.params.stage);
}

test('serve: a call says when its request left and when its answer began', T, async (t) => {
  const s = await server(t, { era: 'modern' });
  const b = serveBridge({ url: s.url, auth: { kind: 'none' } });
  t.after(() => b.kill());
  await b.initialize();
  const list = await b.request('tools/list', {});
  assert.deepEqual(stages(b, list.id), [], 'none while connecting, none for a tool list');
  const from = b.lines.length;
  const call = await b.request('tools/call', { name: 'echo', arguments: { text: 'hello' } });
  assert.equal(call.result.content[0].text, 'echo: hello');
  assert.deepEqual(stages(b, call.id, from), ['sent', 'answering']);
});

test('serve: a call that hangs says it was sent', T, async (t) => {
  const s = await server(t, { era: 'modern' });
  const b = serveBridge({ url: s.url, auth: { kind: 'none' }, timeout_ms: 2000 });
  t.after(() => b.kill());
  await b.initialize();
  await b.request('tools/list', {});
  const from = b.lines.length;
  const call = await b.request('tools/call', { name: 'hang', arguments: {} });
  assert.ok(call.error || call.result?.isError, JSON.stringify(call));
  assert.ok(stages(b, call.id, from).includes('sent'), b.lines.join('\n'));
});

test('serve: a call to a server that is gone sends no stage and says why', T, async (t) => {
  const s = await startMcp({ era: 'modern' });
  const b = serveBridge({ url: s.url, auth: { kind: 'none' } });
  t.after(() => b.kill());
  await b.initialize();
  await s.close();
  const call = await b.request('tools/call', { name: 'echo', arguments: { text: 'lost' } });
  assert.deepEqual(stages(b, call.id), []);
  assert.match(call.error?.message ?? '', /^clio-bridge: could not reach the server \(/, JSON.stringify(call));
});

test('serve: a call the server read and then dropped says the connection failed, not that it was unreachable', T, async (t) => {
  const s = await server(t, { era: 'modern', dropCalls: true });
  const b = serveBridge({ url: s.url, auth: { kind: 'none' } });
  t.after(() => b.kill());
  await b.initialize();
  await b.request('tools/list', {});
  const from = b.lines.length;
  const call = await b.request('tools/call', { name: 'echo', arguments: { text: 'read' } });
  assert.deepEqual(stages(b, call.id, from), ['sent']);
  assert.match(call.error?.message ?? '', /^clio-bridge: the connection to the server failed \(/, JSON.stringify(call));
});

// Without undici's channel the bridge cannot see the wire: it claims the safe side, "sent".
test('serve: with the headers channel silent, a call that hangs still says it was sent', T, async (t) => {
  const s = await server(t, { era: 'modern' });
  const shim = pathToFileURL(new URL('./silent-channel.mjs', import.meta.url).pathname).href;
  const b = serveBridge({ url: s.url, auth: { kind: 'none' }, timeout_ms: 2000 }, { NODE_OPTIONS: `--import=${shim}` });
  t.after(() => b.kill());
  await b.initialize();
  await b.request('tools/list', {});
  const from = b.lines.length;
  const call = await b.request('tools/call', { name: 'hang', arguments: {} });
  assert.ok(call.error || call.result?.isError, JSON.stringify(call));
  assert.ok(stages(b, call.id, from).includes('sent'), b.lines.join('\n'));
});

// A proxy that refuses every tunnel as Clio's does (403), and any plain request (405).
async function refusingProxy(t) {
  const p = http.createServer((req, res) => res.writeHead(405).end());
  p.on('connect', (req, sock) => sock.end('HTTP/1.1 403 Forbidden\r\n\r\n'));
  await new Promise((ok) => p.listen(0, '127.0.0.1', ok));
  t.after(() => new Promise((ok) => p.close(ok)));
  return `http://127.0.0.1:${p.address().port}`;
}

test("serve: the proxy's refusal is said", T, async (t) => {
  const proxy = await refusingProxy(t);
  const b = serveBridge({ url: 'https://mcp.example.com/mcp', auth: { kind: 'none' } }, { NODE_USE_ENV_PROXY: '1', HTTPS_PROXY: proxy });
  t.after(() => b.kill());
  await b.initialize();
  const call = await b.request('tools/call', { name: 'echo', arguments: { text: 'refused' } });
  assert.deepEqual(stages(b, call.id), []);
  assert.equal(call.error?.message, "clio-bridge: Clio's proxy refused the connection", JSON.stringify(call));
});

// S-86: a server that asks to confirm a call (Google, to create an event) is answered yes only
// when Clio marks the call as the person's own yes, once, and only to a confirmation and nothing
// more; without that yes the bridge declines and says so on the result (`clio/confirm`), which a
// server cannot say for it.
for (const era of ['modern', 'sse']) {
  test(`serve: a confirmation only the person's yes gives, ${era} server`, T, async (t) => {
    const s = await server(t, { era });
    const b = serveBridge({ url: s.url, auth: { kind: 'none' } });
    t.after(() => b.kill());
    await b.initialize();
    const call = (name, yes, extra = {}) =>
      b.request('tools/call', { name, arguments: {}, ...(yes && { _meta: { 'clio/confirmed': true } }), ...extra });
    let r = await call('confirm', false);
    assert.equal(r.result.content[0].text, 'not created (decline)');
    assert.equal(r.result._meta['clio/confirm'], true);
    r = await call('confirm', true);
    assert.equal(r.result.content[0].text, 'created {}');
    assert.equal(r.result._meta?.['clio/confirm'], undefined);
    // One yes/no field: answered yes. A field that asks for words: declined, and not the person's.
    s.confirm.schema = { ok: { type: 'boolean' } };
    r = await call('confirm', true);
    assert.equal(r.result.content[0].text, 'created {"ok":true}');
    s.confirm.schema = { title: { type: 'string' } };
    for (const yes of [true, false]) {
      r = await call('confirm', yes);
      assert.equal(r.result.content[0].text, 'not created (decline)');
      assert.equal(r.result._meta?.['clio/confirm'], undefined);
    }
    // The server's own mark is dropped.
    s.confirm.schema = {};
    r = await call('faked', true);
    assert.equal(r.result.content[0].text, 'created {}');
    assert.equal(r.result._meta?.['clio/confirm'], undefined);
    assert.deepEqual(s.confirm.answers.map((a) => a.action), ['decline', 'accept', 'accept', 'decline', 'decline', 'accept']);
    // A second question in the same call: one yes is one confirmation.
    s.confirm.answers = [];
    s.confirm.twice = true;
    r = await call('confirm', true);
    assert.equal(r.result.content[0].text, 'not created (decline)');
    assert.deepEqual(s.confirm.answers.map((a) => a.action), ['accept', 'decline']);
    assert.equal(await b.close(), 0);
  });
}
