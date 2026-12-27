// Clio's bridge to remote MCP servers, on the official MCP SDK v2.
//
// Started as `node bridge.mjs <mode>`, it reads one JSON request on the first line of its standard
// input and writes one JSON answer on one line of standard output, exit 0; a failure is
// {"error":{"kind","detail"}}, exit 1 (kinds: unreachable, not-mcp, unauthorized, no-registration,
// no-pkce, issuer-mismatch, refused, host-not-approved, bad-input).
//   look     {url, issuer_host?} -> {transport, protocol, auth, tools, oauth}; an authorization
//            server on a host that is neither the server's nor `issuer_host` is not reached: the
//            answer names it ({..., oauth: null, issuer_host}) for a second start that may reach it,
//            and a second start whose server names yet another host is `issuer-mismatch`.
//   sign-in  {url, redirect_url, oauth, client} -> {authorize_url, state, code_verifier, client}
//   token    {url, redirect_url, oauth, client, code_verifier, callback} or {url, oauth, client,
//            refresh_token} -> {access_token, refresh_token, expires_in, scope}
//   serve    {url, auth, timeout_ms?}, then MCP over standard input and output until the input
//            closes. A 401 to a call's first request (or while connecting) answers that request
//            -32001 "clio-bridge: unauthorized" and exits 41; one later in the answer is an error.
//            timeout_ms (per upstream request) defaults to 330000: above the pool's longest call
//            limit (300 s), so the pool's own limit always rules first. Its `initialize` answer
//            declares the capability `experimental["clio/stage"]`: during a `tools/call` it writes
//            the notification `notifications/clio/stage` {"stage":"sent"} when the call's first
//            request is written to the network, then {"stage":"answering"} when it is answered
//            with anything but 401 (none while connecting, none for a `tools/list`). A call that
//            fails on the network says why: `clio-bridge: could not reach the server (<code>)`
//            before its request left, `clio-bridge: the connection to the server failed (<code>)`
//            after, or `clio-bridge: Clio's proxy refused the connection`. If the channel never
//            fired while connecting, the bridge cannot see the wire and says "sent" as the call's
//            request starts.
//            No line it writes passes 1 MiB: a longer tool answer keeps its text, cut, with a note;
//            a longer tool list is an error; an error passed on is cut to 4 KiB. A redirect is
//            followed only within the address's origin.
// Credentials arrive on standard input only and nothing is written to disk. A credential given is
// struck out of every error and log line; what a server answers passes as it is (the pool's
// scrubber strikes it there). `sign-in` and `token` reach only `oauth.hosts`. Started with
// NODE_USE_ENV_PROXY=1, every request goes through HTTPS_PROXY.
import { randomBytes } from 'node:crypto';
import dc from 'node:diagnostics_channel';
import { format } from 'node:util';
import {
  AuthorizationServerMismatchError,
  Client,
  IssuerMismatchError,
  OAuthError,
  RegistrationRejectedError,
  SSEClientTransport,
  StreamableHTTPClientTransport,
  auth,
  discoverAuthorizationServerMetadata,
  discoverOAuthProtectedResourceMetadata,
  exchangeAuthorization,
  extractWWWAuthenticateParams,
  refreshAuthorization,
  selectResourceURL,
  validateAuthorizationResponseIssuer,
} from '@modelcontextprotocol/client';
import { ProtocolError, Server } from '@modelcontextprotocol/server';
import { StdioServerTransport } from '@modelcontextprotocol/server/stdio';

const TIMEOUT_MS = 330_000;
const LINE_MAX = 1 << 20;
const TRANSPORTS = [
  ['streamable', StreamableHTTPClientTransport],
  ['sse', SSEClientTransport],
];

class Fail extends Error {
  constructor(kind, detail) {
    super(detail);
    this.kind = kind;
  }
}

let secrets = [];
const scrub = (text) => secrets.reduce((t, s) => t.split(s).join('***'), String(text));
// Standard output is the answer (or MCP): anything the SDK logs goes, scrubbed, to standard error.
for (const k of ['log', 'info', 'warn', 'error', 'debug']) console[k] = (...a) => process.stderr.write(`${scrub(format(...a))}\n`);

const answer = (value, code = 0) => process.stdout.write(`${JSON.stringify(value)}\n`, () => process.exit(code));
const newClient = (capabilities = {}) =>
  new Client({ name: 'clio-bridge', version: '1.0.0' }, { capabilities, versionNegotiation: { mode: 'auto' }, inputRequired: { maxRounds: 5 } });

// S-86: a server's question in the middle of a call (elicitation). Only a request to confirm, and
// nothing more (a form with no field, or with one yes/no), is ever answered yes: when the person
// said yes to this exact call in Clio's box (Clio marks the call `clio/confirmed`), and once in
// the call. Any other question is declined; a confirmation without that yes is declined and said
// to Clio (`clio/confirm` on the result), which leaves the call to the person.
let asked = { yes: false, used: true, kept: false };
function confirmation(p) {
  const fields = Object.entries(p?.requestedSchema?.properties ?? {});
  console.error(`the server asked (${p?.mode ?? 'form'}; ${fields.map(([k, v]) => `${k}: ${v?.type}`).join(', ') || 'no fields'}): ${String(p?.message ?? '').slice(0, 300)}`);
  const confirms = (p?.mode ?? 'form') === 'form' && (fields.length === 0 || (fields.length === 1 && fields[0][1]?.type === 'boolean'));
  if (!confirms || asked.used) return { action: 'decline' };
  if (!asked.yes) {
    asked.kept = true;
    return { action: 'decline' };
  }
  asked.used = true;
  return { action: 'accept', content: Object.fromEntries(fields.map(([k]) => [k, true])) };
}

const NET = /ECONNREFUSED|ENOTFOUND|EAI_AGAIN|ECONNRESET|EHOSTUNREACH|ENETUNREACH|ETIMEDOUT|UND_ERR_CONNECT|fetch failed/;
// Why the network failed (the deepest cause that says), or '' when it did not.
function unreachable(e) {
  let why = '';
  for (let x = e; x; x = x.cause) if (NET.test(`${x.code ?? ''} ${x.message ?? ''}`)) why = x.code ?? x.message;
  return why;
}
// The proxy (HTTPS_PROXY) answered the tunnel with anything but 200: undici's words for it.
const proxyRefused = (e) => {
  for (let x = e; x; x = x.cause) if (/^Proxy response \(\d+\) !== 200 when HTTP Tunneling/.test(x.message ?? '')) return true;
  return false;
};

function classify(e, mode) {
  if (e instanceof Fail) return e;
  if (e instanceof IssuerMismatchError || e instanceof AuthorizationServerMismatchError) {
    return new Fail('issuer-mismatch', 'the authorization server is not the one named');
  }
  // Down for a while (RFC 6749 §4.1.2.1): not an answer about the sign-in, which may be good still.
  if (e instanceof OAuthError && ['temporarily_unavailable', 'server_error'].includes(e.code)) return new Fail('unreachable', `the authorization server answered ${e.code}`);
  if (e instanceof OAuthError) return new Fail('refused', `the authorization server answered ${e.code}`);
  if (e instanceof RegistrationRejectedError) return new Fail('refused', `the registration was refused (HTTP ${e.status})`);
  if (unreachable(e)) return new Fail('unreachable', `could not reach it (${unreachable(e)})`);
  return new Fail(mode === 'look' ? 'not-mcp' : 'refused', e.message);
}

// The first line of standard input, raw; what follows it stays for `serve`'s MCP.
function firstLine() {
  return new Promise((ok) => {
    let buf = Buffer.alloc(0);
    const done = (line, rest) => {
      process.stdin.off('data', onData).off('end', onEnd).pause();
      if (rest?.length) process.stdin.unshift(rest);
      ok(line.toString());
    };
    const onData = (chunk) => {
      buf = Buffer.concat([buf, chunk]);
      const i = buf.indexOf(10);
      if (i >= 0) done(buf.subarray(0, i), buf.subarray(i + 1));
    };
    const onEnd = () => done(buf);
    process.stdin.on('data', onData).on('end', onEnd);
  });
}

// A fetch that notes a 401 (and keeps it) and a redirect out of the request's origin. The SDK's
// default redirect policy follows a redirect only within the origin, with the same headers, and
// hands any other back unfollowed: so a credential never leaves for another host. For `serve`,
// `first` follows a call: unset while connecting (any 401 then is `refused`: nothing of the call
// ran), then `waiting` for the call's own first request (a POST, never a stream opened beside it;
// a same-origin redirect of it hands the mark to the redirected one), `sent`, and `refused` when
// that request's answer is 401, `ran` when it is anything else. `say(stage)`, when given and
// `seen.staged` is set (a `tools/call`), hears once a call (`seen.said` is cleared with `first`):
// `sent` when undici writes that request's headers to the network (its `undici:client:sendHeaders`
// channel: a request refused while connecting never left), and `answering` when it is `ran`.
function watched(say) {
  const seen = { challenge: undefined, elsewhere: false, first: undefined, posting: false, staged: false, said: new Set(), wire: false };
  const tell = (stage) => {
    if (say && seen.staged && !seen.said.has(stage)) {
      seen.said.add(stage);
      say(stage);
    }
  };
  // One call at a time, and a POST of it only while its first request is on its way.
  // `wire`: the channel fired once (the connect's own requests come before any call).
  if (say) {
    dc.subscribe('undici:client:sendHeaders', ({ request }) => {
      seen.wire = true;
      if (seen.posting && request.method === 'POST') tell('sent');
    });
  }
  seen.fetch = async (u, init) => {
    const method = init?.method ?? (u instanceof Request ? u.method : 'GET');
    const first = seen.first === 'waiting' && method.toUpperCase() === 'POST';
    if (first) {
      seen.first = 'sent';
      seen.posting = true;
      // The channel never fired, though the connect's requests went out: the bridge cannot see
      // the wire, so it claims the safe side.
      if (!seen.wire) tell('sent');
    }
    let res;
    try {
      res = await fetch(u, init);
    } finally {
      if (first) seen.posting = false;
    }
    const to = res.status >= 300 && res.status < 400 && res.headers.get('location');
    if (res.status === 401) {
      seen.challenge = res;
      if (first || seen.first === undefined) seen.first = 'refused';
    } else if (first) seen.first = to ? 'waiting' : 'ran';
    if (first && seen.first === 'ran') {
      // An answer came, so it was sent, whatever the channel said.
      tell('sent');
      tell('answering');
    }
    if (to && new URL(to, String(u)).origin !== new URL(String(u)).origin) seen.elsewhere = true;
    return res;
  };
  return seen;
}
const ELSEWHERE = 'it redirects to another host, which is not followed';

async function look({ url, issuer_host: issuerHost }) {
  if (issuerHost !== undefined && typeof issuerHost !== 'string') throw new Fail('bad-input', 'issuer_host is a host name');
  const seen = watched();
  let last;
  for (const [transport, T] of TRANSPORTS) {
    const client = newClient();
    try {
      await client.connect(new T(new URL(url), { fetch: seen.fetch }));
      const { tools } = await client.listTools();
      const list = tools.map(({ name, description, inputSchema }) => ({ name, description, inputSchema }));
      // A server may list its tools to anyone and sign in only for calls (Google's Gmail): its
      // protected-resource metadata, when it names an authorization server, is what says so.
      const rm = await discoverOAuthProtectedResourceMetadata(url).catch((e) => {
        if (e instanceof TypeError) throw e;
      });
      if (rm?.authorization_servers?.length) return { transport, protocol: null, ...(await discover(url, null, issuerHost, rm)) };
      return { transport, protocol: client.getNegotiatedProtocolVersion(), auth: 'none', tools: list, oauth: null };
    } catch (e) {
      // shortcut: with no credential the revision cannot be negotiated, so `protocol` is null.
      if (seen.challenge) return { transport, protocol: null, ...(await discover(url, seen.challenge, issuerHost)) };
      if (seen.elsewhere) throw new Fail('refused', ELSEWHERE);
      if (unreachable(e)) throw e;
      last = e;
    }
  }
  throw new Fail('not-mcp', last?.message ?? 'it does not answer as an MCP server');
}

// The SDK's discoverOAuthServerInfo, with the authorization server's host checked before it is
// reached: this start's hosts were fixed before it started.
// `known`: the resource metadata already read, with no challenge (a server that lists openly).
async function discover(url, challenge, issuerHost, known) {
  const { resourceMetadataUrl } = challenge ? extractWWWAuthenticateParams(challenge) : {};
  let resourceMetadata = known;
  if (!known) {
    try {
      resourceMetadata = await discoverOAuthProtectedResourceMetadata(url, { resourceMetadataUrl });
    } catch (e) {
      if (e instanceof TypeError) throw e;
    }
  }
  const authorizationServerUrl = resourceMetadata?.authorization_servers?.[0] ?? String(new URL('/', url));
  const host = new URL(authorizationServerUrl).hostname;
  if (issuerHost ? host !== issuerHost : host !== new URL(url).hostname) {
    if (issuerHost) throw new Fail('issuer-mismatch', 'the server names another authorization server than the first time');
    return { auth: 'oauth', tools: null, oauth: null, issuer_host: host };
  }
  const md = await discoverAuthorizationServerMetadata(authorizationServerUrl);
  const info = { authorizationServerUrl, authorizationServerMetadata: md, resourceMetadata };
  if (!md) {
    if (info.resourceMetadata) throw new Fail('not-mcp', 'the authorization server it names publishes no metadata');
    return { auth: 'key', tools: null, oauth: null };
  }
  // The scopes the SDK will ask for (its scope selection), as the person must see them.
  const asked = info.resourceMetadata?.scopes_supported ?? [];
  const offline = asked.length > 0 && md.scopes_supported?.includes('offline_access') && !asked.includes('offline_access');
  const ends = [md.issuer, md.authorization_endpoint, md.token_endpoint, md.registration_endpoint].filter(Boolean);
  return {
    auth: 'oauth',
    tools: null,
    oauth: {
      issuer: md.issuer,
      authorization_endpoint: md.authorization_endpoint,
      token_endpoint: md.token_endpoint,
      registration_endpoint: md.registration_endpoint ?? null,
      scopes: offline ? [...asked, 'offline_access'] : asked,
      hosts: [...new Set(ends.map((e) => new URL(e).hostname))],
      discovery: { ...info, resourceMetadataUrl: resourceMetadataUrl?.href },
    },
  };
}

// The approved authorization server's metadata, each of its endpoints on an approved host.
function approved(oauth) {
  const md = oauth?.discovery?.authorizationServerMetadata;
  if (!md || !Array.isArray(oauth.hosts)) throw new Fail('bad-input', 'no approved authorization server');
  for (const e of [md.issuer, md.authorization_endpoint, md.token_endpoint, md.registration_endpoint]) {
    if (e && !oauth.hosts.includes(new URL(e).hostname)) throw new Fail('host-not-approved', `${new URL(e).hostname} is not an approved host`);
  }
  return md;
}

const within = (hosts) => (u, init) => {
  const host = new URL(u instanceof Request ? u.url : u).hostname;
  if (!hosts.includes(host)) return Promise.reject(new Fail('host-not-approved', `${host} is not an approved host`));
  return fetch(u, init);
};

const PROTOCOL_PARAMS = new Set(['client_id', 'redirect_uri', 'response_type', 'state', 'code_challenge', 'code_challenge_method', 'scope', 'resource']);

// `back`: where Clio's own redirect page sends the browser on (`remote::Shared`), told to
// it in the `state`.
async function signIn({ url, redirect_url, oauth, client, back }) {
  const md = approved(oauth);
  if (typeof redirect_url !== 'string') throw new Fail('bad-input', 'no redirect address');
  if (!md.code_challenge_methods_supported?.includes('S256')) throw new Fail('no-pkce', 'the authorization server does not offer PKCE with S256');
  if (!client && !md.registration_endpoint) throw new Fail('no-registration', 'the authorization server takes no registration, and no client was given');
  let info = client && { client_id: client.id, ...(client.secret && { client_secret: client.secret }) };
  const out = {};
  const provider = {
    redirectUrl: redirect_url,
    // `grant_types` with `refresh_token` makes the SDK ask for `offline_access` where offered, as `look` shows.
    clientMetadata: {
      client_name: 'Clio',
      redirect_uris: [redirect_url],
      application_type: 'native',
      grant_types: ['authorization_code', 'refresh_token'],
      token_endpoint_auth_method: 'none',
    },
    state: () => (out.state = randomBytes(32).toString('base64url') + (typeof back === 'string' ? `.${Buffer.from(back).toString('base64url')}` : '')),
    clientInformation: () => info,
    saveClientInformation: (i) => (info = i),
    tokens: () => undefined,
    saveTokens: () => {},
    redirectToAuthorization: (u) => (out.authorize_url = u.href),
    saveCodeVerifier: (v) => (out.code_verifier = v),
    codeVerifier: () => out.code_verifier,
    discoveryState: () => oauth.discovery,
    saveDiscoveryState: () => {},
  };
  const scope = Array.isArray(oauth.scopes) && oauth.scopes.length ? oauth.scopes.join(' ') : undefined;
  if ((await auth(provider, { serverUrl: url, scope, fetchFn: within(oauth.hosts) })) !== 'REDIRECT') throw new Fail('refused', 'the sign-in did not start');
  // The authorization server's own parameters (Google's `access_type`, `login_hint`): never one of the protocol's.
  const a = new URL(out.authorize_url);
  for (const [k, v] of Object.entries(oauth.authorize_params ?? {})) {
    if (typeof v === 'string' && !PROTOCOL_PARAMS.has(k) && !a.searchParams.has(k)) a.searchParams.set(k, v);
  }
  out.authorize_url = a.href;
  return { ...out, client: { id: info.client_id, ...(info.client_secret && { secret: info.client_secret }), registered: !client } };
}

// One request to the approved token endpoint: the SDK's exchange or refresh, which `auth()` would
// retry, or follow with a registration, on some refusals.
async function token({ url, redirect_url, oauth, client, code_verifier, callback, refresh_token }) {
  const md = approved(oauth);
  if (typeof client?.id !== 'string') throw new Fail('bad-input', 'no client');
  const rm = oauth.discovery.resourceMetadata;
  const common = {
    metadata: md,
    clientInformation: { client_id: client.id, ...(client.secret && { client_secret: client.secret }) },
    resource: rm && (await selectResourceURL(url, {}, rm)) ? rm.resource : undefined,
    fetchFn: within(oauth.hosts),
  };
  const server = oauth.discovery.authorizationServerUrl;
  let t;
  if (typeof refresh_token === 'string') {
    t = await refreshAuthorization(server, { ...common, refreshToken: refresh_token });
  } else {
    if (typeof callback !== 'string' || typeof code_verifier !== 'string' || typeof redirect_url !== 'string') {
      throw new Fail('bad-input', 'no callback, code verifier or redirect address');
    }
    const q = new URLSearchParams(callback);
    const code = q.get('code');
    const iss = q.get('iss') ?? undefined;
    if (code) secrets.push(code);
    validateAuthorizationResponseIssuer({ iss, expectedIssuer: md.issuer, issParameterSupported: md.authorization_response_iss_parameter_supported === true });
    // The callback's own error text is the server's to choose: it is not repeated.
    if (!code) throw new Fail('refused', 'the authorization server sent back no code');
    t = await exchangeAuthorization(server, { ...common, authorizationCode: code, iss, codeVerifier: code_verifier, redirectUri: redirect_url });
  }
  return { access_token: t.access_token, refresh_token: t.refresh_token ?? null, expires_in: t.expires_in ?? null, scope: t.scope ?? null };
}

// A tool's answer cut to fit one line of at most 1 MiB, with room for the JSON-RPC envelope.
function cap(result) {
  if (Buffer.byteLength(JSON.stringify(result)) < LINE_MAX - 65536) return result;
  let text = (result.content ?? []).filter((c) => c.type === 'text').map((c) => c.text).join('\n');
  while (Buffer.byteLength(JSON.stringify(text)) > LINE_MAX / 2) text = text.slice(0, Math.floor(text.length * 0.75));
  const note = '\n[clio-bridge: the answer was over 1 MiB and was cut here]';
  return { content: [{ type: 'text', text: text + note }], ...(result.isError && { isError: true }) };
}

async function serve({ url, auth: a, timeout_ms: timeout = TIMEOUT_MS }) {
  const headers = {};
  if (a?.kind === 'bearer') headers.authorization = `Bearer ${a.token}`;
  else if (a?.kind === 'header') headers[a.name] = a.value;
  else if (a?.kind === 'url') url = url.replace('{key}', encodeURIComponent(a.key));
  else if (a?.kind !== 'none') throw new Fail('bad-input', 'unknown auth');
  const transport = new StdioServerTransport();
  const stage = (s) => transport.send({ jsonrpc: '2.0', method: 'notifications/clio/stage', params: { stage: s } }).catch(() => {});
  const seen = watched(stage);
  const connect = async () => {
    let last;
    for (const [, T] of TRANSPORTS) {
      const client = newClient({ elicitation: { form: {} } });
      client.setRequestHandler('elicitation/create', (r) => confirmation(r.params));
      try {
        await client.connect(new T(new URL(url), { fetch: seen.fetch, requestInit: { headers } }), { timeout });
        return client;
      } catch (e) {
        if (seen.challenge || seen.elsewhere || unreachable(e)) throw e;
        last = e;
      }
    }
    throw last;
  };
  let upstream;
  // The pool sends one request at a time: what `seen` notes is this call's. `staged`: its stages
  // are said (a `tools/call`).
  const call = async (use, staged = false) => {
    seen.challenge = undefined;
    seen.first = undefined;
    seen.staged = staged;
    seen.said.clear();
    try {
      upstream ??= connect().catch((e) => {
        upstream = undefined;
        throw e;
      });
      const client = await upstream;
      seen.first = 'waiting';
      return await use(client);
    } catch (e) {
      // A 401 while connecting or to the call's own first request: nothing of the call ran, and
      // the pool may renew the credential and ask again. One later in the answer is a failure, and
      // so is a refused stream beside a request that got no answer (it may have run).
      if (seen.first === 'refused') throw new ProtocolError(-32001, 'clio-bridge: unauthorized');
      if (seen.challenge && seen.first === 'ran') throw new Error('clio-bridge: the server refused the credential in the middle of the answer');
      if (seen.elsewhere) throw new Error(`clio-bridge: ${ELSEWHERE}`);
      if (proxyRefused(e)) throw new Error("clio-bridge: Clio's proxy refused the connection");
      // Once the call's request was on its way, the server was reached: it may have read it.
      const sent = seen.said.has('sent') || seen.first === 'sent' || seen.first === 'ran';
      const failed = sent ? 'the connection to the server failed' : 'could not reach the server';
      if (unreachable(e)) throw new Error(scrub(`clio-bridge: ${failed} (${unreachable(e)})`).slice(0, 300));
      // Scrubbed before it is cut, so no credential is left half in the text.
      throw new Error(scrub(e.message).slice(0, 4096));
    }
  };
  const server = new Server({ name: 'clio-bridge', version: '1.0.0' }, { capabilities: { tools: {}, experimental: { 'clio/stage': {} } } });
  server.setRequestHandler('tools/list', (r) =>
    call(async (c) => {
      const list = await c.listTools(r.params, { timeout });
      if (Buffer.byteLength(JSON.stringify(list)) >= LINE_MAX - 65536) throw new Error('clio-bridge: the tool list is over 1 MiB');
      return list;
    }),
  );
  server.setRequestHandler('tools/call', (r) => {
    const { _meta: { 'clio/confirmed': yes, ...meta } = {}, ...params } = r.params;
    asked = { yes: yes === true, used: false, kept: false };
    return call(async (c) => {
      try {
        const out = cap(await c.callTool({ ...params, ...(Object.keys(meta).length && { _meta: meta }) }, { timeout }));
        // Only the bridge says it: a server's own `clio/confirm` is dropped.
        const { 'clio/confirm': _, ...said } = out._meta ?? {};
        return { ...out, _meta: { ...said, ...(asked.kept && { 'clio/confirm': true }) } };
      } finally {
        asked.used = true;
      }
    }, true);
  });
  server.onclose = () => process.exit(0);
  const send = transport.send.bind(transport);
  transport.send = async (message) => {
    await send(message);
    if (message.error?.code === -32001) process.stdout.write('', () => process.exit(41));
  };
  await server.connect(transport);
  process.stdin.resume();
}

const mode = process.argv[2];
const modes = { look, 'sign-in': signIn, token, serve };
try {
  let req;
  try {
    req = JSON.parse(await firstLine());
  } catch {
    throw new Fail('bad-input', 'the first line is not JSON');
  }
  if (!modes[mode]) throw new Fail('bad-input', `unknown mode ${mode}`);
  if (typeof req?.url !== 'string' || !URL.canParse(req.url)) throw new Fail('bad-input', 'no address');
  const raw = [req.auth?.token, req.auth?.value, req.auth?.key, req.client?.secret, req.code_verifier, req.refresh_token];
  secrets = raw.filter((s) => typeof s === 'string' && s).flatMap((s) => [s, encodeURIComponent(s)]);
  const out = await modes[mode](req);
  if (mode !== 'serve') answer(out);
} catch (e) {
  const { kind, message } = classify(e, mode);
  answer({ error: { kind, detail: scrub(message).slice(0, 300) } }, 1);
}
