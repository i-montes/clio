import { test } from 'node:test';
import assert from 'node:assert/strict';
import { KEY, startMcp, serveBridge } from './servers.mjs';

const T = { timeout: 60_000 };

async function server(t, opts) {
  const s = await startMcp(opts);
  t.after(s.close);
  return s;
}

// Answers Clio's 2025-era `initialize`, lists and calls a tool, ends when its input closes.
async function roundTrip(request, secret) {
  const b = serveBridge(request);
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
