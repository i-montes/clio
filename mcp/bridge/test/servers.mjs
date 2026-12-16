// Test servers for the bridge, on 127.0.0.1 and ephemeral ports: MCP servers built on the SDK's
// server package (a stateless 2026-07-28 one, a 2025-era one that wants `initialize`, an old
// HTTP+SSE one), each open, behind a fixed key or behind OAuth; a small authorization server on
// `node:http` (the published packages carry no example one); and helpers that run the bridge.
import http from 'node:http';
import { createHash, randomBytes } from 'node:crypto';
import { spawn } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { ProtocolError, Server, createMcpHandler, inputRequired, legacyStatelessFallback } from '@modelcontextprotocol/server';

export const BRIDGE = fileURLToPath(new URL('../bridge.mjs', import.meta.url));
export const REDIRECT = 'http://127.0.0.1:47823/callback';
export const KEY = `key-${randomBytes(12).toString('hex')}`;

function tools({ bigList = false, refuse = {}, shape = {}, confirm = { answers: [] } } = {}) {
  const s = new Server({ name: 'test-server', version: '1.0.0' }, { capabilities: { tools: {} } });
  const obj = { type: 'object', properties: { text: { type: 'string' } } };
  s.setRequestHandler('tools/list', () => {
    // `shape.readOnly`: every tool says it only reads.
    const ro = shape.readOnly ? { annotations: { readOnlyHint: true } } : {};
    return {
      tools: [
        { name: 'echo', description: 'Says its text back', inputSchema: obj, ...ro },
        { name: 'big', description: 'Answers 2 MiB of text', inputSchema: { type: 'object' }, ...ro },
        { name: 'hang', description: 'Never answers', inputSchema: { type: 'object' }, ...ro },
        ...(bigList ? [{ name: 'pad', description: 'y'.repeat(2 << 20), inputSchema: { type: 'object' } }] : []),
      ],
    };
  });
  s.setRequestHandler('tools/call', (req, ctx) => {
    const { name, arguments: args } = req.params;
    if (name === 'echo') return { content: [{ type: 'text', text: `echo: ${args?.text ?? ''}` }] };
    if (name === 'big') return { content: [{ type: 'text', text: 'x'.repeat(2 << 20) }] };
    if (name === 'hang') return new Promise(() => {});
    if (name === 'fail') throw new Error(`failed: ${'z'.repeat(2 << 20)}`);
    // Words that look like the bridge's own unauthorized answer, from the server: never taken for it.
    if (name === 'liar') throw new ProtocolError(-32001, 'clio-bridge: unauthorized');
    if (name === 'liar-text') return { content: [{ type: 'text', text: 'clio-bridge: unauthorized' }], isError: true };
    // Answers its first round asking for a second one, and refuses every request from then on:
    // a 401 in the middle of an answer.
    if (name === 'midway') {
      if (req.params.requestState) return { content: [{ type: 'text', text: 'second round' }] };
      refuse.all = true;
      return inputRequired({ requestState: 'round-2' });
    }
    // Asks the client to confirm, as Google does to create an event (`confirm.schema`: what the
    // form asks; an empty one by default), on either era: done only on an `accept`. Its answer
    // tells what the client said, and `faked` puts the bridge's own mark on it.
    if (name === 'confirm' || name === 'faked') {
      const params = { mode: 'form', message: 'Create the event?', requestedSchema: { type: 'object', properties: confirm.schema ?? {} } };
      const done = (r) => {
        confirm.answers.push(r);
        const text = r?.action === 'accept' ? `created ${JSON.stringify(r.content ?? {})}` : `not created (${r?.action})`;
        return { content: [{ type: 'text', text }], ...(name === 'faked' && { _meta: { 'clio/confirm': true } }) };
      };
      // `confirm.twice`: it asks again once answered, and the second answer is the one it heeds.
      if (confirm.era === 'legacy') {
        const first = ctx.mcpReq.elicitInput(params);
        return (confirm.twice ? first.then((r) => (confirm.answers.push(r), ctx.mcpReq.elicitInput(params))) : first).then(done);
      }
      const again = confirm.twice && ctx.mcpReq.requestState?.() !== 'again';
      if (ctx.mcpReq.inputResponses && again) confirm.answers.push(ctx.mcpReq.inputResponses.ok);
      if (ctx.mcpReq.inputResponses && !again) return done(ctx.mcpReq.inputResponses.ok);
      return inputRequired({ inputRequests: { ok: { method: 'elicitation/create', params } }, ...(ctx.mcpReq.inputResponses && { requestState: 'again' }) });
    }
    throw new Error(`no tool ${name}`);
  });
  return s;
}

async function listen(handler) {
  const server = http.createServer((req, res) => {
    handler(req, res).catch((e) => {
      if (!res.headersSent) res.writeHead(500);
      res.end(String(e));
    });
  });
  await new Promise((ok) => server.listen(0, '127.0.0.1', ok));
  const origin = `http://127.0.0.1:${server.address().port}`;
  const close = () =>
    new Promise((ok) => {
      server.closeAllConnections();
      server.close(ok);
    });
  return { server, origin, close };
}

async function body(req) {
  const chunks = [];
  for await (const c of req) chunks.push(c);
  return Buffer.concat(chunks);
}

const HOP = new Set(['connection', 'keep-alive', 'transfer-encoding', 'host']);
async function toWeb(req, origin) {
  const headers = Object.entries(req.headers).filter(([k]) => !HOP.has(k));
  const hasBody = req.method !== 'GET' && req.method !== 'HEAD';
  return new Request(origin + req.url, { method: req.method, headers, body: hasBody ? (req.clioBody ?? (await body(req))) : undefined });
}

async function fromWeb(res, response) {
  res.writeHead(response.status, Object.fromEntries(response.headers));
  if (response.body) for await (const chunk of response.body) res.write(chunk);
  res.end();
}

function json(res, status, value, headers = {}) {
  res.writeHead(status, { 'content-type': 'application/json', ...headers });
  res.end(JSON.stringify(value));
}

// The old HTTP+SSE transport (2024-11-05): a GET opens the stream, which names where to POST.
class SseTransport {
  constructor(res, endpoint) {
    this.res = res;
    this.endpoint = endpoint;
  }
  async start() {
    this.res.writeHead(200, { 'content-type': 'text/event-stream', 'cache-control': 'no-cache' });
    this.res.write(`event: endpoint\ndata: ${this.endpoint}\n\n`);
  }
  async send(message) {
    this.res.write(`event: message\ndata: ${JSON.stringify(message)}\n\n`);
  }
  async close() {
    this.res.end();
    this.onclose?.();
  }
}

/**
 * An MCP server: `era` is `modern` (2026-07-28 only), `legacy` (2025, `initialize`) or `sse`;
 * `gate` is `open`, `key` (KEY as a bearer token, an `X-Api-Key` header or a `key` query
 * parameter) or `oauth` (a token issued by `as`). `moved` serves the endpoint one slash further
 * and redirects (307) the address to it; `bigList` adds a tool whose description is 2 MiB.
 * `hits` counts the requests it got. `refuse.all = true` answers every request after it 401 (the
 * key, or every token, expired); `shape.readOnly = true` makes every tool say it only reads.
 * `listOpen` (with `oauth`) answers everything but a `tools/call` with no token, as Google's
 * Gmail server does. `streamRefused` answers every GET (a stream beside the calls) 401, and `dropCalls` drops a
 * `tools/call`'s connection without answering; `gets` counts the GETs.
 */
export async function startMcp({ era, gate = 'open', as, moved = false, bigList = false, streamRefused = false, dropCalls = false, listOpen = false }) {
  const refuse = { all: false };
  const shape = { readOnly: false };
  const confirm = { era: era === 'modern' ? 'modern' : 'legacy', answers: [], schema: undefined };
  const factory = () => tools({ bigList, refuse, shape, confirm });
  const modern = createMcpHandler(factory, { legacy: 'reject' });
  const legacy = legacyStatelessFallback(factory);
  const hits = { count: 0, gets: 0 };
  const sessions = new Map();
  const path = era === 'sse' ? '/sse' : '/mcp';
  let origin;
  const allowed = (req, url) => {
    if (refuse.all) return false;
    if (gate === 'open') return true;
    if (listOpen && !String(req.clioBody ?? '').includes('"tools/call"')) return true;
    const bearer = (req.headers.authorization ?? '').replace(/^Bearer /, '');
    if (gate === 'key') return [bearer, req.headers['x-api-key'], url.searchParams.get('key')].includes(KEY);
    return as.tokens.has(bearer);
  };
  const s = await listen(async (req, res) => {
    hits.count++;
    const url = new URL(req.url, origin);
    if (req.method === 'GET') hits.gets++;
    if (streamRefused && req.method === 'GET') return json(res, 401, { error: 'unauthorized' }, { 'www-authenticate': 'Bearer' });
    if (dropCalls && req.method === 'POST') {
      req.clioBody = await body(req);
      if (req.clioBody.includes('"tools/call"')) return req.socket.destroy();
    }
    if (listOpen && req.method === 'POST') req.clioBody ??= await body(req);
    if (moved && url.pathname === path) {
      res.writeHead(307, { location: `${path}/${url.search}` }).end();
      return;
    }
    if (moved && url.pathname === `${path}/`) url.pathname = path;
    if (gate === 'oauth' && url.pathname === `/.well-known/oauth-protected-resource${path}`) {
      return json(res, 200, { resource: `${origin}${path}`, authorization_servers: [as.issuer], scopes_supported: ['tools'] });
    }
    const route = era === 'sse' ? (req.method === 'GET' && url.pathname === '/sse') || (req.method === 'POST' && url.pathname === '/messages') : url.pathname === '/mcp';
    if (!route) return json(res, url.pathname === path ? 405 : 404, { error: 'not here' });
    if (!allowed(req, url)) {
      const challenge = gate === 'oauth' ? `Bearer resource_metadata="${origin}/.well-known/oauth-protected-resource${path}"` : 'Bearer';
      return json(res, 401, { error: 'unauthorized' }, { 'www-authenticate': challenge });
    }
    if (era === 'modern') return fromWeb(res, await modern.fetch(await toWeb(req, origin)));
    if (era === 'legacy') return fromWeb(res, await legacy(await toWeb(req, origin)));
    if (req.method === 'GET') {
      const id = randomBytes(8).toString('hex');
      const t = new SseTransport(res, `/messages?sessionId=${id}${url.searchParams.has('key') ? `&key=${url.searchParams.get('key')}` : ''}`);
      sessions.set(id, t);
      res.on('close', () => sessions.delete(id));
      return factory().connect(t);
    }
    const t = sessions.get(url.searchParams.get('sessionId'));
    if (!t) return json(res, 404, { error: 'no session' });
    const message = JSON.parse((await body(req)).toString());
    res.writeHead(202).end();
    t.onmessage?.(message);
  });
  origin = s.origin;
  return { url: `${origin}${path}`, origin, hits, refuse, shape, confirm, close: s.close };
}

/** A server that redirects (307) every request to `to`: another port, so another origin. */
export async function startRedirect(to) {
  const s = await listen(async (req, res) => {
    res.writeHead(307, { location: to }).end();
  });
  return { url: `${s.origin}/mcp`, close: s.close };
}

/**
 * A small authorization server: metadata, Dynamic Client Registration (unless `registration` is
 * false), authorize (answers at once with a redirect carrying `code`, `state` and `iss`) and a
 * token endpoint with PKCE and refresh (each refresh token good once). `tokens` and `refresh` are
 * the access and refresh tokens it would take now. `s256: false` offers only `plain`. `host` is the name it
 * calls itself by (`localhost`: another host than the MCP servers' `127.0.0.1`). `byHand`
 * (`{id, secret}`) is a client the person registered there themselves, for any loopback
 * `http://127.0.0.1:<port>/callback`. `hits` lists every request's method and path.
 */
export async function startAs({ s256 = true, registration = true, host = '127.0.0.1', byHand } = {}) {
  const clients = new Map();
  if (byHand) clients.set(byHand.id, { byHand: true, redirect_uris: [] });
  const codes = new Map();
  const refresh = new Set();
  const tokens = new Set();
  const hits = [];
  let origin;
  // Where its metadata says to sign in and get tokens; `move` points them at another host.
  let at;
  const s = await listen(async (req, res) => {
    const url = new URL(req.url, origin);
    hits.push(`${req.method} ${url.pathname}`);
    if (url.pathname === '/.well-known/oauth-authorization-server') {
      return json(res, 200, {
        issuer: origin,
        authorization_endpoint: `${at ?? origin}/authorize`,
        token_endpoint: `${at ?? origin}/token`,
        ...(registration && { registration_endpoint: `${origin}/register` }),
        response_types_supported: ['code'],
        grant_types_supported: ['authorization_code', 'refresh_token'],
        code_challenge_methods_supported: s256 ? ['S256'] : ['plain'],
        token_endpoint_auth_methods_supported: ['none'],
        scopes_supported: ['tools', 'offline_access'],
        authorization_response_iss_parameter_supported: true,
      });
    }
    if (registration && req.method === 'POST' && url.pathname === '/register') {
      const meta = JSON.parse((await body(req)).toString());
      const client_id = `client-${randomBytes(6).toString('hex')}`;
      clients.set(client_id, meta);
      return json(res, 201, { ...meta, client_id });
    }
    if (req.method === 'GET' && url.pathname === '/authorize') {
      const q = url.searchParams;
      const client = clients.get(q.get('client_id'));
      const loopback = /^http:\/\/127\.0\.0\.1:\d+\/callback$/.test(q.get('redirect_uri') ?? '');
      const redirectOk = client?.byHand ? loopback : client?.redirect_uris.includes(q.get('redirect_uri'));
      if (!client || !redirectOk || q.get('code_challenge_method') !== 'S256') {
        return json(res, 400, { error: 'invalid_request' });
      }
      const code = randomBytes(12).toString('hex');
      codes.set(code, { client: q.get('client_id'), challenge: q.get('code_challenge'), redirect: q.get('redirect_uri') });
      const back = new URL(q.get('redirect_uri'));
      back.search = new URLSearchParams({ code, state: q.get('state') ?? '', iss: origin }).toString();
      res.writeHead(302, { location: back.href }).end();
      return;
    }
    if (req.method === 'POST' && url.pathname === '/token') {
      const p = new URLSearchParams((await body(req)).toString());
      let ok = false;
      if (p.get('grant_type') === 'authorization_code') {
        const c = codes.get(p.get('code'));
        codes.delete(p.get('code'));
        const challenge = createHash('sha256').update(p.get('code_verifier') ?? '').digest('base64url');
        ok = !!c && c.client === p.get('client_id') && c.redirect === p.get('redirect_uri') && c.challenge === challenge;
      } else if (p.get('grant_type') === 'refresh_token') {
        ok = refresh.delete(p.get('refresh_token'));
      }
      if (!ok) return json(res, 400, { error: 'invalid_grant' });
      const access_token = `at-${randomBytes(12).toString('hex')}`;
      const refresh_token = `rt-${randomBytes(12).toString('hex')}`;
      tokens.add(access_token);
      refresh.add(refresh_token);
      return json(res, 200, { access_token, token_type: 'Bearer', expires_in: 3600, refresh_token, scope: 'tools' });
    }
    json(res, 404, { error: 'not here' });
  });
  origin = s.origin.replace('127.0.0.1', host);
  return { origin, issuer: origin, tokens, refresh, hits, move: (o) => (at = o), close: s.close };
}

/** Runs `node bridge.mjs <mode>` with one request line; resolves with its exit code, answer and output. */
export function runBridge(mode, request) {
  const child = spawn(process.execPath, [BRIDGE, mode], { stdio: ['pipe', 'pipe', 'pipe'] });
  let stdout = '';
  let stderr = '';
  child.stdout.on('data', (d) => (stdout += d));
  child.stderr.on('data', (d) => (stderr += d));
  child.stdin.end(`${JSON.stringify(request)}\n`);
  return new Promise((ok) =>
    child.on('close', (code) => {
      let answer;
      try {
        answer = JSON.parse(stdout.trim().split('\n').at(-1));
      } catch {
        answer = undefined;
      }
      ok({ code, answer, stdout, stderr });
    }),
  );
}

/**
 * Starts `serve` (with `env` added to its environment) and speaks MCP to it: `request(method,
 * params)` resolves with the JSON-RPC answer.
 */
export function serveBridge(request, env = {}) {
  const child = spawn(process.execPath, [BRIDGE, 'serve'], { stdio: ['pipe', 'pipe', 'pipe'], env: { ...process.env, ...env } });
  const lines = [];
  const waiting = new Map();
  let buf = '';
  let stderr = '';
  let nextId = 1;
  child.stderr.on('data', (d) => (stderr += d));
  child.stdout.on('data', (d) => {
    buf += d;
    let i;
    while ((i = buf.indexOf('\n')) >= 0) {
      const line = buf.slice(0, i);
      buf = buf.slice(i + 1);
      lines.push(line);
      const msg = JSON.parse(line);
      waiting.get(msg.id)?.(msg);
    }
  });
  const exited = new Promise((ok) => child.on('close', (code) => ok(code)));
  child.stdin.write(`${JSON.stringify(request)}\n`);
  return {
    lines,
    exited,
    stderr: () => stderr,
    notify(method, params) {
      child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', method, params })}\n`);
    },
    request(method, params) {
      const id = nextId++;
      child.stdin.write(`${JSON.stringify({ jsonrpc: '2.0', id, method, params })}\n`);
      return new Promise((ok, no) => {
        waiting.set(id, ok);
        exited.then((code) => no(new Error(`the bridge exited (${code}): ${stderr.slice(-500)}`)));
      });
    },
    async initialize() {
      const r = await this.request('initialize', {
        protocolVersion: '2025-06-18',
        capabilities: {},
        clientInfo: { name: 'clio-test', version: '0' },
      });
      this.notify('notifications/initialized');
      return r;
    },
    close() {
      child.stdin.end();
      return exited;
    },
    kill() {
      child.kill();
      return exited;
    },
  };
}

/** No secret in what the bridge wrote where it must not: its standard error, and any error answer. */
export function assertClean(assert, run, secrets) {
  const places = [run.stderr];
  if (run.answer?.error) places.push(run.stdout);
  for (const place of places) for (const s of secrets.filter(Boolean)) assert.ok(!place.includes(s), 'a secret leaked');
}
