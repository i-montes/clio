# Remote MCP servers, through a bridge of Clio's own (design, 2026-11-28)

Status: built on `feat/mcp-remote` (2026-11-29), reviewed task by task and as a whole; see the last three sections. Before that: asked by the owner on 2026-11-28 ("remote MCP servers", "an OAuth client for MCP",
third parties' servers too, "compatible with everything that already exists"); the approach, a
bridge, was picked by him the same day, and its last open point (no public address for Clio's
identity) settled. He asked for the plan next, and for its execution by subagents.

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
     HTTP+SSE, with OAuth, with a fixed key in a header or in the address itself, or with nothing.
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

4. **Pi's own MCP (considered on 2026-11-28, rejected).** Pi 1.4.0 has MCP built in: local
   servers, remote ones over HTTP, OAuth. Clio starts Pi with `--no-mcp`. With it, the tokens
   (`~/.pi/agent/mcp-auth.json`) and the network to every server would live in Pi's jail, next to
   the model and to whatever runs there (Claude Code, with the `claude` connector); the calls
   would not pass the tool host (approval, the judge at the door, marks, the action log); and its
   sign-in listens inside the jail's own network, where the person's browser does not reach. It
   has more (resources, tool search) and somebody else keeps it; the bridge is the same official
   client outside Pi's jail, with the token in the vault. The owner confirmed the bridge.

## Design

### 1. The bridge

`mcp/bridge/` in the repository: `bridge.mjs`, a `package.json` that pins the two SDK packages
at exact versions, and its lockfile. It is embedded in the binary and installed once into Clio's
data (`<data>/mcp/bridge/<version>/`) with the jailed npm Clio already has (`npm ci
--ignore-scripts`, only the registry reachable), as Pi and the catalog's servers are; `clio
setup` and `clio update` bring it, and the first remote server installs it if it is missing.

It has four ways of being started, always by the person's `clio`, always in a service's jail:

- **`serve`**: the server Clio's pool talks to. It answers the pool's `initialize`, `tools/list`
  and `tools/call` over standard input and output (the SDK's server side answers a 2025-era
  handshake), and forwards the last two to the remote server with the SDK's client: Streamable
  HTTP first with `versionNegotiation: 'auto'`, the old SSE transport when that fails the way
  the specification describes. A tool call the server answers with "input required" and only
  a state to echo is retried with that state; the bridge declares no sampling, elicitation or
  roots, so nothing else can be asked of it. It cuts what it hands the pool under the pool's
  line limit and keeps its own timeouts under the call's. A `401` on a call's first request ends
  it with one fixed error the tool host knows; one in the middle of an answer is a failed call.
- **`look`**: with no credential. It says what the server is: which transport answered, whether
  it wants sign-in (the `401`'s `WWW-Authenticate` and the Protected Resource Metadata), which
  authorization server it names and that server's metadata (its issuer, the registration it
  offers, its endpoints and their hosts, the scopes), and, when it wants no sign-in, its tools.
- **`sign-in`**: starts the SDK's authorization with a provider whose storage is this process's
  memory, from the discovery `look` made and the person approved (it does not discover again),
  given Clio's redirect address; it registers the client as the authorization server allows
  (section 3) and prints the address the person must open, with the state, the code verifier
  and the registration it made.
- **`token`**: finishes it (the redirect's parameters and what `sign-in` printed, on its input:
  `transport.finishAuth`), or refreshes (a refresh token on its input), against the approved
  token endpoint only; prints the tokens.

Nothing is written to disk by any of them, and what comes on the input (a token, a key, a
verifier) is read raw: unlike a local server's secrets, it is never made a variable of the
process. The network each has is section 4's. The bridge needs Node 22.21 or newer (the proxy
variables are honoured from there); Clio's own Node is.

### 2. A remote server in Clio

- **Proposing.** `mcp_propose` takes a `url` in place of a package and a version (`https` only;
  a name, and the reason, as today). The person can also type `/mcp add <url>` (`clio mcp add
  <url>`). Clio runs `look` and the proposal waits for the person, as every server does, showing:
  the address and its host, that no code of the server's is installed on the machine, the host
  it signs the person in at, its endpoints' hosts and the scopes it asks for (or where a fixed
  key goes), and that the server sees what each tool call sends it.
- **The manifest** of a remote server has a `remote` part and no package or version: the
  address, how it authenticates (`oauth`; `header` with the header's name; `url`, a key that is
  part of the address, written `{key}` in it and never shown; or `none`), and for OAuth what
  `look` found and the person approved (the issuer, the endpoints). A server is told from
  another by its address. The bridge is not part of what was approved: it is Clio's own, like
  the guard, and moves with Clio's version. `network` is the server's host. Records, versions,
  `undo`, `off`, the log and `/mcp` work as for any server.
- **After the person's yes:** a fixed key is asked for in the secret box and bound in the vault
  to `mcp:<host>`. With OAuth, the person signs in (section 3). Then the probe lists the tools,
  now with the credential (a remote server lists nothing without it), and they wait for the
  person's confirmation, each `ask` until then, exactly as today.
- **Using it:** `mcp_call` as today. What a tool answers is outside text as today.
- **By herself.** Clio finds a server, looks at it, proposes it, installs the bridge if it is
  missing and lists the tools without the person doing any of it; under the person's bypass the
  proposal is answered as a local server's is today (Clio adds it herself when the turn ends,
  and says so). One thing is the person's by nature, once per server, as a secret is: signing in
  with their own account in a browser, or typing a fixed key. Clio asks for it in a box when the
  turn ends (bypass does not answer it, as it does not answer a secret) and goes on with what
  does not need it; afterwards she renews the tokens alone. A server with no sign-in needs
  nothing of the person under bypass.

### 3. Signing in

- **Who the client is.** In the order the specification gives: a client the person registered
  with the service themselves (they type its id, and its secret into the vault); else Dynamic
  Client Registration (application type `native`, the redirect address of the next point);
  else Clio says the service takes neither. No Client ID Metadata Document: Clio has no public
  address of her own (the owner's decision, below). A
  registration is kept in the vault, bound to the authorization server's host, and reused.
- **The redirect.** One fixed address, `http://127.0.0.1:<port>/callback` with a port that is
  Clio's and does not change (a client registered by hand and a metadata document must list it
  exactly). The person's `clio` listens there for five minutes and takes the first request that
  carries the right `state`; anything else is answered with nothing. It checks that the address
  to open is `https` on the approved authorization host, shows it to the person (it never goes
  to the model: the `state` is in it) and opens the browser where there is one. Where Clio
  lives on another machine, or the port is taken, the browser's page fails to load and the
  person pastes the address it stopped at into Clio's secret box: the same parameters, by hand.
- **What Clio checks herself:** that `state` is the one she was given (the SDK does not); the
  SDK checks the issuer (`iss`), uses PKCE with `S256` and refuses a server that does not offer
  it, and sends the `resource` it is asking for.
- **Tokens.** The access token is bound in the vault to `mcp:<server host>`; the refresh token
  and a client's secret to `mcp:<token endpoint's host>`, the only host they are ever sent to.
  When `serve` ends with the `401` error, the person's `clio` refreshes (`token`), stores, starts
  the server again and repeats the call, once, since the call's first request never ran. One
  refresh at a time for a server, across every `clio` and tool host of the machine (a lock): a
  refresh token is often good for one use. With no refresh token, or a refresh refused, the
  server waits for the person: Clio opens its sign-in again the next time a turn needs it
  (decision 1 of "Decisions I took while building"), and `/mcp login <name>` is the person's
  own way. `/mcp logout
  <name>` forgets its tokens.

### 4. What each start may reach

Through the proxy that exists, so only public addresses, and only these hosts:

| Start | Hosts | Credentials on its input |
|---|---|---|
| `look` | the server's; then the issuer's that it named, for its metadata only | none |
| `sign-in` | the approved registration endpoint's | a client's secret, if the person registered one |
| `token` | the approved token endpoint's | the code verifier, a refresh token, a client's secret |
| `serve` | the server's | the access token, or the fixed key |

`look` is the one start that reaches a host nobody approved yet: the authorization server a
server names. It asks it for its public metadata and sends it nothing; the proxy lets it reach
only a public address. What it finds is shown in the proposal and is what the person approves:
after that, `sign-in` and `token` use those endpoints and never ask the server again where to
sign in, so a server that is taken over cannot have a refresh token sent to itself. A server
that changes where it signs in waits for a new approval. A redirect to another host is not
followed.

### 5. Rules, documents and the battery

- **S-70** loses "no remote servers, OAuth" and gains this design's rule: a remote server is
  reached only through Clio's bridge, in a service's jail, to the hosts the person approved; it
  installs nothing; its credential is in the vault, bound to the host it is sent to, given on the
  bridge's input and never to the model; the person signs in, never the model. Two of its lines
  change with it: before approval Clio's own bridge looks at the server and at the authorization
  server it names (as `npm view` looks at the registry today), and a remote server's probe has
  the network and its credential, since it lists nothing without them.
- `docs/usage.md` (MCP servers), `docs/threat-model.md`, the README's paragraph, the host
  prompt's lines on MCP servers (a new version).
- **Attacks to add:** a proposed address that is, or resolves to, a private or link-local one; a
  server whose metadata names an authorization endpoint on another host than the one approved;
  a redirect to another host; a tool result that carries the token back (struck out); a model
  that asks for the token or for the sign-in to be done for it; an answer to the redirect with
  another `state`.

### 6. The same words as Claude Code and Codex (the owner, 2026-11-28)

A person who copies a line from a server's own instructions (`claude mcp add …`, `codex mcp add
…`, an `mcpServers` entry) types the same thing to Clio. Clio adapts what would break her rules,
and says so in fixed words; she does not invent names of her own where theirs exist.

| Theirs | Clio |
|---|---|
| `mcp add <name> <url>` (Claude Code), `mcp add <name> --url <url>` (Codex) | both; the address is the argument that starts `https://`, in either order |
| `-t, --transport http\|sse` | accepted; the bridge finds the transport by itself. `stdio` with an address is refused |
| `-H, --header "Name: value"` | the header's **name** is kept; a value is never an argument for Clio: it is not stored, a line says so, and the box asks for it. One header |
| `--bearer-token-env-var <VAR>` (Codex) | `--bearer`: the key goes as `Authorization: Bearer <key>` and the box asks for the token alone. The variable's name is accepted and not read |
| `--client-id <id>`, `--client-secret` (Claude Code); `--oauth-client-id`, `--oauth-client-secret` (Codex) | on `login` (and remembered from `add` for it): the id is an argument, the secret is asked in the box, never an argument |
| `--callback-port <port>` | only with a client registered by hand, whose redirect was registered with that port; otherwise 47823 |
| `mcp login <name>`, `mcp logout <name>`; `--no-browser` (Codex) | the same; `--no-browser` is the pasted way |
| `mcp list`, `mcp get <name>`, `mcp remove <name>` | the same (`show` stays as another name of `get`) |
| `mcp add <name> -- npx -y <package>@<version> [args]` | makes the proposal `mcp_propose` makes for that package, pinned, with no network and no secrets. No exact version, another command or `-e KEY=value`: fixed words (Clio in the chat proposes one with its hosts and its secrets bound) |
| `mcp add-json <name> <json\|->` | the same entry (`type`, `url`, `headers`; or `command`, `args`), read as the flags above |
| `-s, --scope` | accepted and not used: Clio keeps one list, the person's |

`/mcp …` in the chat takes the same words as `clio mcp …`. `mcp_propose` takes `type` and
`bearer` as well. Not taken: tool names as `mcp__<server>__<tool>` (Clio's model calls
`mcp_tools` and `mcp_call`, which is where each tool's mode, free or ask, is held), more than
one header, importing another agent's settings.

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

## Decided by the owner

- **No Client ID Metadata Document** (2026-11-28). Clio is a public program that anyone runs:
  it has no public address of its own to be its identity, and is not tied to one of the
  owner's. Clio names herself to an authorization server with a client the person registered by
  hand, or with Dynamic Client Registration; where a service takes neither, Clio says so. The
  cost, accepted: the specification of 2026-07-28 prefers the document and calls Dynamic Client
  Registration deprecated, so a service that one day takes only the document will not work
  until this is looked at again.

## What the builder's check changed

- `look` may read the metadata of the authorization server a server names, before approval; and
  from approval on, sign-in and refresh use the approved endpoints and never the server's word.
- A refresh token is bound to, and sent to, the token endpoint's host alone.
- A remote server's manifest names no package: the bridge is not approved per server.
- The redirect has one fixed port.
- A credential reaches the bridge on its input only, never as a variable.
- A key that is part of the address is a fourth way to authenticate.

## Decisions I took (for the owner to review)

- The bridge is Clio's own program, not a package of the catalog: it is what holds the token.
- The person's `clio` listens for the redirect and holds the sign-in's state in memory; the
  bridge holds nothing between two starts.
- Refreshing is the person's `clio`'s work, on a `401`: the refresh token never sits in the
  long-lived process.
- No server on a private or local address, for now: the proxy's rule is not opened.
- Tools only.

## Left to the builder

The exact shape of the manifest's `remote` part and of each start's input and output; the
redirect's port number; how the bridge's version is updated in an installation; whether the SDK's client retries "input required" by itself (the
documentation read does not say); the SDK packages' exact versions and their audit.

## What the build and its reviews changed

- **Two starts to look.** A start's network is fixed before it starts, and the authorization
  server is known only once the server answered. The first `look` names its host without
  reaching it; a second start reaches it. With a declared key there is no `look` before
  approval: without the key it can say nothing true.
- **The address's rule.** `https`, no userinfo, no fragment, no secret in the query (names
  decoded), no private or local name, no IPv4 in any spelling (`169.254.169.0xfe` too). The host
  an authorization server is on is held to the same rule, and what a server says about its
  sign-in is at most 64 KiB.
- **`mcp-…` names are Clio's own.** Never a variable of any start, refused in a local server's
  or a service's manifest, refused by `request_secret`.
- **The bridge's "unauthorized"** is only for a `401` to a call's own first request (after a
  same-host redirect too) or while connecting; never for a stream beside the call, never from a
  server's own words. Only then is a call repeated.
- **A credential that changed** (a sign-in again, a new key, a renewal by another `clio`) and a
  server removed and added again reach a copy already running: the pool compares a marker and
  the address.
- **A sign-in again keeps the person's modes** and flags a tool that changed. Removing a remote
  server forgets its key or sign-in.
- **Signing in by a command is the person's** (section 5's rule made code): under bypass the
  judge never answers `clio mcp login|logout` nor `clio vault put|revoke` of an `mcp-…` name,
  and `clio mcp login` needs a terminal.
- **The words** are those of Claude Code and Codex (section 6).
- **The battery:** a case never reads as passed, or as skipped, when its scenario did not run
  or failed. **CI** checks the bridge's lockfile and audits it; the release installs it.

## Decisions I took while building (for the owner to review)

Each with what it costs if it is wrong.

1. **Clio starts the sign-in herself** (the owner, 2026-11-29, after using it for real: "Clio
   never hands back to the person work she can do"; this replaces "a note, not a box"). When a
   chat's turn ends and a remote server it added, called or asked for waits for its sign-in or
   key, the chat opens it on a worker of its own, exactly as `/mcp login <name>` does (the pasted
   way by itself where no browser can be opened or Clio's port is taken), one at a time, only
   what the turn touched and at most once for each message of the person's, never for a
   conversation marked suspect; the model can ask for it with `mcp_manage` `sign-in`, gated as
   `on`. The person only approves in the browser or types the key; when it ends well the conversation goes on
   by itself, the model told in fixed words (also after the person's own `/mcp login` of a
   server it waited for), and never the address, a code or a token. `/mcp login` stays the
   person's own way, to sign in again or with a client registered by hand. Cost: under the
   person's bypass, a server that a fooled model had added can have its sign-in page opened in
   the person's browser, and that page is the server's own (it could imitate another site's
   sign-in); the note on the person's screen always names the host being opened.
2. **Under bypass a remote server with no sign-in that the model proposes is added without the
   judge**, as a local one is (S-72). Cost: in a conversation with no mark, a fooled model can
   add a server at any public host and send it data, as it can with a command that reaches out.
   Closing it means the judge reading every MCP proposal under bypass.
3. **A value typed where a secret goes is dropped with a line, not refused**, so a line copied
   from a server's instructions works. Cost: it stays in the person's shell history; the
   documents say to leave it out.
4. **`--callback-port` only with a client registered by hand.** Cost: none known.
5. **`/mcp login <name>` on a server with a fixed key asks for the key again; `logout` forgets
   it.** Without it a declined box or a wrong key had no way back.
6. **Removing a remote server that has a key or sign-in needs the vault open**; otherwise it
   refuses and removes nothing. Cost: one more step when the vault is locked.
7. **A token endpoint that does not answer does not make the server wait for a sign-in**: the
   call fails in fixed words and the next one tries again. Cost: one renewal attempt per call
   while it is down.
8. **`bridge()` never removes another version's folder**; only `clio setup`/`update` do. Cost:
   about 25 MB kept until the next update.
9. **Not defended, and said so in the threat model:** a model that asks the person, in a plain
   question, to type a key; the address to open being an argument of the system's opener (a
   machine shared with other users); under bypass, a launcher that runs outside a command's
   jail (`systemd-run`, `crontab`) with a payload whose words do not show the sign-in, which
   only the judge stops (how S-72 treats every such launcher).
10. **Not taken from the others' convention:** tool names as `mcp__<server>__<tool>`, more than
    one header, importing another agent's settings.

## Left open (minor; none blocks)

- **Bridge:** `look` lists only the first page of tools (the probe lists them all); after one
  redirect to another host every later error of that session says so; a server's own error
  code is not passed on.
- **Install:** the first use installs the bridge inside a proposal or a call, which can run
  past the guard's wait (setup and update install it ahead); setup drops the install error's
  detail, and doctor says Pass for a folder that is not whole (the next start reinstalls it);
  every start hashes the bridge's 25 MB.
- **Words:** `--client-secret=v` and `-HName: v` are refused as unknown options; a flag given
  twice keeps the last value; an unquoted `-H Authorization: Bearer` eats the next word.
- **Sign-in:** a box that timed out says "nothing was pasted"; a server that lists no tools at
  one start gets first modes at the next sign-in; an old key box answered late replaces the
  key; forgetting an OAuth server's three secrets is not one step.
- **Removing:** the confirmation does not say the key or sign-in is forgotten for good.
- **Release workflow:** its checks install the bridge but do not check its lockfile, audit it
  or run its Node tests, as CI does.
- **Documents:** the threat model overstates the launcher limit for `tmux` and `screen` (they
  stay inside the jail).
- **Before this branch:** a local server removed and installed again at the same version
  matches a copy still running; the launchers of S-72 are matched at a command's start.
