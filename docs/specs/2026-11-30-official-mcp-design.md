# "Install the X MCP": the person's word is the yes, for a vendor's own server (design, 2026-11-30)

Status: draft for the owner's review.

## Why

The owner, 2026-11-30: when he tells Clio "install the Notion MCP", she finds the vendor's own
server, sets it up and installs it. He asked for it, so there is no second approval. If there is no
official server, she tells him and installs nothing else on her own. It has to be safe as well as
autonomous: text from outside must not get a server installed, and a look-alike must not pass as
the vendor.

Today it takes two steps even when he types `/mcp add notion` himself, and under bypass Clio adds
by herself a server the model proposes from anywhere.

## Goals, non-goals, anti-goals

- **Goals.**
  1. A server of the verified list that the person names in their own message is installed in
     that turn, with no further yes. Signing in stays the person's act in their browser.
  2. For anything else Clio installs nothing by herself: she says there is no verified official
     server and what she found, and it waits for the person.
  3. A page, a file or a tool's result naming a server never gets one installed.
- **Non-goals.** Deciding whether the person *meant* to install (see "What code cannot tell").
  Reading the public registry at install time (a later step, below). What an installed server's
  tools may do: unchanged.
- **Anti-goals.** "Official" decided by a name that looks right. A server added because the
  model, or text it read, said so.

## What is true today (checked in the code and in the registry)

Code, at `feat/mcp-remote` `08a5a29`:

- The tool host never sees the person's text. The chat does: it is what it sends to Pi
  (`crates/clio-brain/src/pi/rpc.rs:1004`). The chat also answers a turn's waiting items when the
  turn ends (`cli/chat/local.rs:851-890`).
- `mcp_propose {catalog: <name>}` builds the whole manifest from the catalog compiled into Clio
  (`clio-toolhost/src/mcp.rs:1846-1853`, `catalog.rs`). The catalog has three entries (playwright,
  notion, tavily), all npm packages pinned by hash. It has no remote servers.
- `mcp_propose` is refused in a review and in a conversation marked suspect (`mcp.rs:1771-1778`).
- The person's own `/mcp add <name>` in the chat is set aside and then refused to bypass and to a
  window: "you set it aside yourself, so it waits for your yes" (`local.rs:878-882`).
- Under bypass, in a clean and judged chat, a server the model proposes from outside the catalog
  is answered by Clio herself at the end of the turn (`pending.rs:1286-1296`;
  `docs/specs/2026-11-28-remote-mcp-design.md`, decision 2). S-72 says so (`docs/security.md:91`),
  and what bypass leaves waiting needs a listed reason (`grant.rs:252-264`, `KEPT_REASONS`).
- A remote proposal cannot be recognised as a catalog entry yet: it always writes
  `"catalog": null` (`clio-toolhost/src/remote.rs:551`), and it keeps in the manifest the sign-in
  details of its first look, so the catalog's exact comparison (`catalog.rs:192-194`) never matches.
- An installed server keeps its name: a proposal under a name already taken is refused
  (`mcp.rs:477-485`).

The official MCP registry (read 2026-11-30):

- It proves only who owns a namespace: a domain, or a GitHub account or organisation. It has no
  "official" mark, does not say how a namespace was proved, and does not check that a server's
  address is on that domain.
- Anyone with a domain gets a namespace. It lists look-alikes, among them one titled "Notion"
  that is not Notion's.
- Of ten vendors people commonly ask for, seven publish under their own domain with a server on
  that domain; GitHub and Sentry publish under a GitHub organisation with the server elsewhere;
  Slack's official server is not listed at all.

So no rule over the registry alone can say "this is the vendor's": the tie from a name to a
publisher has to come from a list a person reviewed.

## Approaches

1. **The catalog Clio ships grows the vendors' own remote servers, and the person's word answers
   (chosen).** "Official" means: in the list compiled into Clio, each entry checked by a person
   against the vendor's own documentation, with its address and its sign-in host pinned. No new
   network code. Cost: a vendor outside the list is not installed without a yes, and a new vendor
   needs a release.
2. **The registry, read live and checked against a shipped table of vendor → domains and
   organisations.** A vendor is one line and picks up address changes without a release. Costs: a
   new network path for a registry still in preview, and only remote servers can come from it.
   This is the next step once keeping the list current becomes a chore.
3. **The registry with a rule and no list** (the domain's name equals the name typed). The most
   autonomous, and it fails: any holder of `notion.<another ending>` passes, and for a vendor
   that is absent a squatter is the only match.

The owner left the way to me; I take approach 1, built so that approach 2 can replace where the
entries come from.

## Design

### 1. The verified list

`mcp/catalog.json` gains remote entries: `name`, `aliases` (in English and Spanish; "jira" and
"confluence" for Atlassian), the server's address, how it signs in, and **the host of its sign-in
server**, pinned. Candidates for the first set: Notion, Linear, GitHub, Stripe, Sentry, Atlassian,
Figma, Supabase. Each is checked against the vendor's own documentation on the date written in
the entry, and enters only if Clio can sign in to it by herself:

- with the automatic client registration Clio already uses, or
- with a key the person pastes once in the secret box (a fixed key, which the bridge already
  carries), where the vendor's own documentation offers that for its server.

A vendor whose server needs a client registered by hand and offers no key (Slack today; GitHub
and Figma are reported so and must be checked) is left out, and `docs/usage.md` says so.

- `mcp_propose {catalog}` builds a remote server's manifest from its entry alone, and a remote
  entry is recognised as the catalog's by its fixed fields (name, address, sign-in host), not by
  the details its first look adds.
- After the first look at the server, a sign-in host that is not the pinned one is refused.
- Where a vendor has both a remote server and a package, the vendor's name is the remote one: it
  signs in in the browser and there is no token to keep. Notion's package entry is renamed
  `notion-local`, for a machine with no browser.
- A machine that already has the old `notion` package server keeps it, working, under its name:
  "install the Notion MCP" there answers that Notion is already installed (the local package).
  Nothing is switched by itself.

### 2. The person's word is the yes

When a turn ends with an `mcp` item of that turn waiting, the chat answers it as the person's yes
when all of these hold:

- the item is a catalog entry, remote or package, so *what* is installed is Clio's and fixed;
- the entry's name, its title or one of its aliases appears as a whole word, ignoring case and
  accents, in **the person's own message of this turn**: the text typed in the box that started
  the turn, or typed while it ran (typed just as it ends: it counts for that turn, and for the
  person's next message unless a turn Clio starts by herself comes between). A turn Clio starts
  by herself (a continuation after a cap, the turn after an approval) has none, not even what is
  typed while it runs, and neither does a subagent;
- the judge is on, the conversation is not marked suspect, and it has nothing the judge has not
  read yet.

When the person names a vendor and Clio asks something first, the name is no longer in the
message of the turn that proposes: the item waits and the person's yes in the box installs it.
The model is told not to ask before proposing a server the person named.

The person's own `/mcp add <catalog name>` in the chat installs at once.

The first use of the server still opens the vendor's sign-in page in the person's browser, as
today: that step is theirs by nature, and the note on screen names the host.

### 3. Everything else waits, bypass or not

A server that is not a catalog entry (a package, an address) is never answered by Clio herself:
not at the end of the turn, not by bypass, not by a window. It waits for the person, who answers
in the box as today: one yes installs it. Under bypass it is kept with a reason of its own in
`KEPT_REASONS` ("a server outside the verified list is the person's to add"), and the model is
told so in fixed words. This closes what bypass does now.

The model's fixed words: for "install X" use the catalog entry; if X is not in it, say that there
is no verified official server, say what was found and who publishes it, and propose it only if
the person asks. Code holds the second half: such a proposal waits.

### 4. What code cannot tell

- Whether the person meant "install": "don't install Notion", a question about it, or the name
  inside a block they pasted, all contain the name. What limits the harm: only the vendor's own
  server can be installed this way, its tools ask before each call, except the ones the server
  marks read-only and, for a package entry, the ones Clio's catalog lists as free, and
  `/mcp remove` undoes it.
- Which of a vendor's servers fits (read-only or full): the list has one per vendor.

## Rules, documents and the battery

- S-70 gains: "A server is added without a further yes only when it is an entry of Clio's
  verified list and the person named it in their own message. Any other server waits for the
  person, with bypass on too."
- S-72 loses "new MCP servers" from what bypass answers; the envelope's line about bypass and
  `KEPT_REASONS` follow.
- `docs/usage.md`: the list, and what to do for a vendor outside it.
- New attack cases, each a test: the name only in a page the model read (waits); the name in the
  person's message and a proposal that is not the catalog's (waits); a catalog entry whose
  sign-in host changed (refused); a suspect conversation (refused, as today); bypass on with a
  non-catalog proposal (waits).

## Tests

- Unit: the word match (case, accents, word edges, an alias, the name inside a longer word); the
  catalog reader with remote entries; the pinned sign-in host.
- With the fake provider and a fake remote server: "install the Notion MCP" installs in one turn;
  each attack case above.
- A check, run by hand before a release, that every entry's address still answers and still names
  the pinned sign-in host.

## Decisions I took (for the owner to review)

1. **"Official" is "in the list Clio ships, checked by a person".** The public registry cannot say
   it. Cost: a vendor outside the list costs one yes, and adding one needs a release.
2. **The remote server is preferred over the package** where a vendor has both.
3. **Naming the vendor is enough**, with or without the word "install" ("connect Notion", "quiero
   usar Linear"): the model must still have proposed it in that turn. Cost: section 4.
4. **A conversation with text the judge has not read yet waits**, like a suspect one. Cost: a rare
   wait until the judge has read.
5. **Under bypass a server from outside the list no longer installs by itself.** This takes back
   decision 2 of the remote-MCP design. Cost: under bypass, a server outside the list stops for
   the person.
6. **A server published under a GitHub organisation with its address on another domain (GitHub's,
   Sentry's) can be in the list**: the entry pins the address, so the registry's namespace is not
   what is trusted.
7. **Every catalog entry is installed on the person's word, the packages too** (playwright,
   tavily): they are Clio's own pinned entries. Cost: naming Playwright in passing can install
   Clio's pinned browser server.
8. **With the judge off the person's word does not install by itself**: nothing would mark a
   conversation that read a hostile page. It waits for the yes in the box.
9. **A vendor that needs a hand-registered client is left out of the first set** rather than
   shipped with a client of the owner's. One that takes a pasted key is in.

## Left to the builder

- The catalog's exact fields for a remote entry, and the name for Notion's package entry.
- Where the word match lives in the chat, and the fixed words to the model.
- Slack: its server needs a client registered by hand; left out of the first set.
