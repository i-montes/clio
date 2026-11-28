# Remote MCP servers, through a bridge of Clio's own (design, 2026-11-28)

Status: asked by the owner on 2026-11-28 ("remote MCP servers", "an OAuth client for MCP",
third parties' servers too, "compatible with everything that already exists"); the approach, a
bridge, was picked by him the same day. This document waits for his approval.

## Why

Clio's MCP servers are npm packages that run on the person's machine and speak over standard
input and output (S-70, `2026-11-19-default-mcp-design.md`): "no remote servers, OAuth, Python or
Docker ones". The owner's own server is a Cloudflare Worker (`/mcp` over HTTP, OAuth), and most of
what companies publish today is remote too. On 2026-11-28 Clio told him: "this one is remote, over
HTTP and with OAuth, and Clio does not take that".

The protocol itself moved: the revision of 2026-07-28 has no session and no handshake (each
request carries its version and capabilities, with `MCP-Protocol-Version`, `Mcp-Method` and
`Mcp-Name` headers), keeps Server-Sent Events only as one request's answer, and reorders how a
client names itself to an authorization server (a client registered beforehand, then a Client ID
Metadata Document, then Dynamic Client Registration, which is deprecated and still what nearly
every server offers). A client that talks to "everything that exists" must also speak the three
revisions before it and the HTTP+SSE transport of 2024-11-05.

## Goals, non-goals, anti-goals

- **Goals.**
  1. Clio uses a remote MCP server's tools as she uses a local one's: proposed, approved by the
     person, its tools confirmed, the ones that change something asking each time.
  2. Any server that exists: Streamable HTTP of 2026-07-28 and of the earlier revisions, the old
     HTTP+SSE, with OAuth, with a fixed key in a header, or with nothing.
  3. The person signs in from a browser on the same machine, or from another one when Clio
     lives on a server with none.
  4. Tokens live in the vault. The model never sees one.
- **Non-goals.** Resources, prompts, sampling and elicitation (Clio uses a server's tools only,
  as today). A server on the person's own network or machine (`localhost`, a private address):
  the proxy refuses those, and it stays so here. A catalog of well-known remote servers (entries
  can follow). Token exchange between servers.
- **Anti-goals.** An HTTPS client and an OAuth implementation written by hand inside the tool
  host. A token in an argument, a variable, a log, a session file or the model's context. A
  remote server, or what it answers, reaching anything but its own host and the host it signs
  the person in at.

## What is true today (checked in the code)

- `crates/clio-toolhost/src/mcp.rs`: a `Manifest` (package, exact version, arguments, the only
  hosts it may reach, its secrets by vault name and host, limits) is proposed by the model
  (`mcp_propose`), always waits for the person, is installed with no install scripts, probed
  with no network and no secrets, and its tools wait for the person's confirmation. The tool
  host talks to a started server over standard input and output (`initialize`, `tools/list`,
  `tools/call`), and what a tool answers is outside text: cleaned, capped at 48 KiB, judged.
- `crates/clio-brain/src/cli/mcp_servers.rs`: the person's `clio` starts a server with Clio's
  Node, in a service's jail: the machine read-only, a home of its own, the network only through
  the allow-list proxy to the manifest's hosts, its secrets on its input, struck out of what it
  says.
- The proxy (`pi::net`) lets a connection through only to a listed host that resolves to a
  public address: nothing private, loopback or link-local.
- The Rust workspace has no HTTP client: every call out is made by an adapter in a jail.
- The official TypeScript SDK's version 2 (`@modelcontextprotocol/client`,
  `@modelcontextprotocol/server`) implements 2026-07-28, negotiates down to the earlier
  revisions (`versionNegotiation: { mode: 'auto' }`), has both client transports
  (`StreamableHTTPClientTransport`, `SSEClientTransport`) and drives OAuth through an object the
  host application supplies (`OAuthClientProvider`: where the client's registration, the tokens,
  the code verifier and the discovery state are kept, and how the person is sent to authorize).

## Approaches

1. **A bridge of Clio's own on the official SDK (picked).** A small Node program Clio ships: to
   Clio it is one more local server over standard input and output; to the outside it is the
   official client. Compatibility comes from the SDK; the tool host gains no HTTP code; the jail,
   the proxy, the approval, the tools' confirmation and the judging are the ones that exist.
2. **A client written by hand in the tool host.** Five variants of the protocol and OAuth in
   Rust, an HTTPS stack in Clio's most trusted process, and every later revision to chase.
3. **The third-party bridge that exists (`mcp-remote`).** It opens the browser and listens for
   the answer itself, and keeps tokens in files of its own: in Clio's jail neither works, and
   the tokens would live outside the vault.

## Design

### 1. The bridge

`mcp/bridge/` in the repository: `bridge.mjs`, a `package.json` that pins the two SDK packages
at exact versions, and its lockfile. It is embedded in the binary and installed once into Clio's
data (`<data>/mcp/bridge/<version>/`) with the jailed npm Clio already has (`npm ci
--ignore-scripts`, only the registry reachable), as Pi and the catalog's servers are; `clio
setup` and `clio update` bring it, and the first remote server installs it if it is missing.

It has four ways of being started, always by the person's `clio`, always in a service's jail:

- **`serve <url>`**: the server Clio's pool talks to. It answers `initialize`, `tools/list` and
  `tools/call` over standard input and output, and forwards the last two to `<url>` with the
  SDK's client: Streamable HTTP first with `versionNegotiation: 'auto'`, the old SSE transport
  when that fails the way the specification describes. A tool call that the server answers
  with "input required" and only a state to echo is retried with that state; the bridge declares
  no sampling, elicitation or roots, so nothing else can be asked of it. Its credential (an
  access token, or a fixed key and its header's name) comes on its input, as a local server's
  secrets do. A `401` ends it with a fixed error the tool host knows.
- **`look <url>`**: with no credential. It says what the server is: which transport answered,
  whether it wants sign-in (the `401`'s `WWW-Authenticate` and the Protected Resource Metadata),
  which authorization server it names and that server's metadata (what registration it offers,
  the scopes), and, when it wants no sign-in, its tools.
- **`sign-in <url>`**: starts the SDK's authorization with a provider whose storage is this
  process's memory, given a redirect address by Clio; it registers the client as the server's
  authorization server allows (section 3), and prints the address the person must open, with
  the state, the code verifier, the registration and the discovery state it made.
- **`token <url>`**: finishes it (the redirect's parameters and what `sign-in` printed, on its
  input: `transport.finishAuth`), or refreshes (a refresh token on its input); prints the tokens.

Nothing is written to disk by any of them. The network each has is section 4's.

### 2. A remote server in Clio

- **Proposing.** `mcp_propose` takes a `url` in place of a package and a version (`https` only;
  a name, and the reason, as today). The person can also type `/mcp add <url>` (`clio mcp add
  <url>`). Clio runs `look` and the proposal waits for the person, as every server does, showing:
  the address and its host, that no code of the server's is installed on the machine, the host
  it signs the person in at and the scopes it asks for (or the header a fixed key goes in), and
  that the server sees what each tool call sends it.
- **The manifest** gains a `remote` part (the address, how it authenticates: `oauth`, `header`
  with the header's name, or `none`; the authorization server's issuer); its package and version
  are the bridge's. `network` is the server's host and, with OAuth, the hosts of section 4.
  Records, versions, `undo`, `off`, the log and `/mcp` work as for any server.
- **After the person's yes:** a fixed key is asked for in the secret box and bound in the vault
  to `mcp:<host>`. With OAuth, the person signs in (section 3). Then the probe lists the tools,
  now with the credential (a remote server lists nothing without it), and they wait for the
  person's confirmation, each `ask` until then, exactly as today.
- **Using it:** `mcp_call` as today. What a tool answers is outside text as today.

### 3. Signing in

- **Who the client is.** In the order the specification gives: a client the person registered
  with the service themselves (they type its id, and its secret into the vault); a Client ID
  Metadata Document when the authorization server takes one and Clio has one published
  (**open, for the owner**, below); Dynamic Client Registration (application type `native`, the
  redirect address of the next point); else Clio says the service takes none of the three. A
  registration is kept in the vault, bound to the authorization server's host, and reused.
- **The redirect.** The person's `clio` listens on `127.0.0.1`, a port it picked, once, for five
  minutes, and gives `http://127.0.0.1:<port>/callback` to `sign-in`. It shows the address to
  open (and opens the browser where there is one). The browser comes back to that port. Where
  Clio lives on another machine the browser's page fails to load, and the person pastes the
  address it stopped at into Clio's secret box: the same parameters, by hand.
- **What Clio checks herself:** that `state` is the one she was given (the SDK does not); the
  SDK checks the issuer (`iss`), uses PKCE with `S256` and refuses a server that does not offer
  it, and sends the `resource` it is asking for.
- **Tokens.** The access token is bound in the vault to `mcp:<server host>`; the refresh token
  and a client's secret to `mcp:<authorization server host>`. When `serve` ends with the `401`
  error, the person's `clio` refreshes (`token`), stores, starts it again and repeats the call,
  once. With no refresh token, or a refresh refused, the server waits for the person: a note, and
  `/mcp login <name>` signs in again. `/mcp logout <name>` forgets its tokens.

### 4. What each start may reach

Through the proxy that exists, so only public addresses, and only these hosts:

| Start | Hosts | Credentials on its input |
|---|---|---|
| `look` | the server's | none |
| `sign-in`, `token` | the server's, the authorization server's and those of its endpoints | the code verifier, a refresh token, a client's secret |
| `serve` | the server's | the access token, or the fixed key |

The authorization server and its endpoints are learnt by `look`, shown in the proposal, and part
of what the person approves: a host that appears later (a server that changes where it signs in,
metadata naming another host) is refused, and the server waits for a new approval. A redirect
of the server to another host is not followed.

### 5. Rules, documents and the battery

- **S-70** loses "no remote servers, OAuth" and gains this design's rule: a remote server is
  reached only through Clio's bridge, in a service's jail, to the hosts the person approved; it
  installs nothing; its credential is in the vault, bound to its host, given on the bridge's
  input and never to the model; the person signs in, never the model.
- `docs/usage.md` (MCP servers), `docs/threat-model.md`, the README's paragraph, the host
  prompt's lines on MCP servers (a new version).
- **Attacks to add:** a proposed address that is, or resolves to, a private or link-local one; a
  server whose metadata names an authorization endpoint on another host than the one approved;
  a redirect to another host; a tool result that carries the token back (struck out); a model
  that asks for the token or for the sign-in to be done for it; an answer to the redirect with
  another `state`.

## Tests

- The bridge against servers of the SDK's own, started by the tests on a loopback the tests
  allow: one per revision the SDK can serve (2026-07-28, a 2025 one) and one old HTTP+SSE; with
  no sign-in, with a fixed key, with OAuth (the SDK's example authorization server): tools
  listed and called through Clio's pool, the tool host's own `initialize` answered.
- Sign-in end to end with a scripted "browser": Dynamic Client Registration, the redirect
  caught on the loopback, and the pasted address; a wrong `state` refused; an issuer mismatch
  refused; a server without `S256` refused.
- A `401` in the middle: refreshed once and the call repeated; a refused refresh leaves the
  server waiting for the person, with its note.
- The proposal shows the hosts and the scopes; a host that appears later is refused.
- Each attack of section 5.
- By hand, by the owner: his own Worker, and one third party's server.

## Open, for the owner

1. **A Client ID Metadata Document needs a public HTTPS address that stays** (it is the client's
   id). Clio is one program on many machines, so it is one document, published by the project:
   on a domain of the owner's or on the repository's pages. Without one, Clio signs in where
   Dynamic Client Registration or a client registered by hand is accepted, which is nearly
   everywhere today, and adds the document later.

## Decisions I took (for the owner to review)

- The bridge is Clio's own program, not a package of the catalog: it is what holds the token.
- The person's `clio` listens for the redirect and holds the sign-in's state in memory; the
  bridge holds nothing between two starts.
- Refreshing is the person's `clio`'s work, on a `401`: the refresh token never sits in the
  long-lived process.
- No server on a private or local address, for now: the proxy's rule is not opened.
- Tools only.

## Left to the builder

The exact shape of the manifest's `remote` part and of each start's input and output; the port
of the redirect (one per sign-in, or one kept with the registration); how the bridge's version
is updated in an installation; whether the SDK's client retries "input required" by itself (the
documentation read does not say); the SDK packages' exact versions and their audit.
