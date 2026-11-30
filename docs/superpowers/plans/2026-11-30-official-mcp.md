# "Install the X MCP": a Vendor's Own Server on the Person's Word — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** When the person types "install the Notion MCP", Clio proposes the vendor's own server from a list a person checked, and adds it in that turn on their word; anything outside the list waits for the person, bypass on too, and no outside text ever gets a server added.

**Architecture:** Four parts, in this order.
- **The bypass fix (Task 1, alone releasable).** `grant::bypass_keeps` gains one reason: a proposal that is not a catalog entry is the person's. Nothing else is needed for it to ship.
- **The list (Tasks 2–4).** `mcp/catalog.json` (compiled in) gains remote entries with a pinned address and pinned sign-in hosts; Notion's package entry becomes `notion-local`, and a machine that has the old `notion` keeps it working. The entries are checked against each vendor's own page.
- **The tool host (Task 5).** `mcp_propose {catalog}` builds a remote entry's manifest from the list alone, refuses a sign-in host the list does not pin, and marks the item `"catalog": <name>`.
- **The chat (Tasks 6–7).** The chat holds the person's own words of the turn; at the turn's end it answers a catalog item of that turn as the person's yes when the words name it. `/mcp add <catalog name>` in the chat installs at once. The model's fixed words follow.

**Tech Stack:** Rust (`clio-toolhost`, `clio-brain`), the catalog JSON, versioned prompts, the shipped `mcp-installer` skill, Python 3 standard library for one hand-run script. No new dependency.

**Spec:** `docs/specs/2026-11-30-official-mcp-design.md` (binding). Read it whole before any task, with `docs/specs/2026-11-28-remote-mcp-design.md` (the bridge, sign-in, what bypass answered: its decision 2 is taken back here) and rules S-70 and S-72 in `docs/security.md`.

## Global Constraints

- Security is improved to serve autonomy, never traded for it.
- Every security rule has a test, and every new attack case is a case of the battery (`testing/attacks/cases/` and the list in `docs/security.md` stay the same length). New cases take the next free numbers when their task lands (another plan numbers cases too); this plan calls them case A to E.
- No flaky tests: no sleep as synchronisation, no wall-clock bound a busy runner breaks.
- A problem is investigated to its real cause.
- Tests use a temporary HOME, the fake provider and a fake remote MCP server on loopback (or the tool host's canned `look`); never the real vault, `~/.config/clio`, `~/.local/share/clio`, or a real vendor's server.
- Public repo: no working exploit line in commit messages or docs.
- `unsafe` is forbidden; no new dependency (the Rust workspace has no HTTP client and must not gain one for this).
- CI runs Ubuntu 26.04 and macOS: tests that need the Linux jail say SKIPPED elsewhere (and fail under `CLIO_REQUIRE_JAIL`), and a test must not nest a bwrap inside a bwrap.
- Plain, short English in comments, docs and fixed words, in the repository's voice; texts the person sees exist in English and Spanish where the neighbours have both (catalog titles, descriptions and `where` have both; the chat's notes and the boxes' reasons are English only, as their neighbours).
- Commits by implementers end with `Co-Authored-By: Claude Opus <noreply@anthropic.com>` and `Claude-Session: https://claude.ai/code/session_01JYqQ6BmxfUy4DCNmQKthzm`.
- The suite is `CLIO_REQUIRE_PI=1 cargo test --workspace --all-features --no-fail-fast`, plus `just check` and `python3 scripts/check-prompts.py`. Each step runs only the scoped command it names (other agents build in this tree); the whole suite runs at the end of each task before its commit.
- Each S-xx a task touches has a test in a `tests/*.rs` file with a `// S-xx` line above it, and every new assertion is verified by mutation once: break the code, see the test fail, restore it.
- Nobody signs in to a vendor or registers a client with one, in tests or by hand. The only requests to a real vendor are Task 4's reads of public pages and public metadata, made with a generic client that names neither this project nor its owner.
- Branch: the one the controller names. No push, no PR, no version bump: the owner says when. Task 1 can be released alone.

## Review Focus

- **A machine with the old `notion` package installed.** "Install the Notion MCP" answers that Notion is installed already (the local package) and switches nothing; that server's token request, free tools, lockfile reuse and update note keep working. Pinned in Task 3 (`an_old_notion_install_is_still_the_local_package`, `an_old_notion_install_off_for_its_token_still_asks_for_it`) and Task 5 (`with_the_old_notion_package_installed_notion_is_installed_already`).
- **How people write a vendor's name.** "NOTION", "Notión", "Notion's", "conecta-notion", a decomposed accent, "jira" for Atlassian all name it; "notional" does not; a negation or an address that holds the name still names it (spec section 4, accepted and pinned so nobody "fixes" it silently). Pinned in Task 6 (`the_word_match_folds_case_and_accents_and_keeps_word_edges`).
- **The name said in another message.** "Install Notion" → Clio asks something → "yes": the "yes" turn's item waits for the box; an onward turn Clio starts by herself has no words; text typed while the turn ran counts. Pinned in Task 6 (`the_persons_word_is_this_turns_only`).
- **A vendor that moved its sign-in.** The proposal is refused in fixed words and nothing waits, while the person's own address for that server still goes through as an ordinary proposal. Pinned in Task 5 (`a_listed_server_whose_sign_in_moved_is_refused_and_nothing_waits`).
- **Bypass on.** A catalog entry is still added when the turn ends; any other server waits, the box and the model both told why, never a silent stop. Pinned in Task 1 (`under_bypass_a_server_outside_the_catalog_waits_for_the_person`).

---

## Decisions this plan takes (spec "left to the builder", and gaps)

- **A remote entry's fields:** `remote: {url, auth, sign_in_hosts, where?}`, beside the existing `name`, `title`, `description`, `verified`, and new `aliases`, `was`, `source`. `auth` reuses `mcp::RemoteAuth`'s JSON (`{"kind":"oauth"}`, `{"kind":"bearer"}`, `{"kind":"header","name":"X-Api-Key"}`). Why: the manifest already has these types; no second spelling.
- **The pinned sign-in is a set:** `look` reports up to four sign-in hosts (issuer and endpoints); every one must be in `sign_in_hosts`. Why: pinning only the issuer leaves the token endpoint free.
- **A vendor with both a sign-in and a key:** the sign-in (`oauth`, automatic client registration) wins; a key only when the vendor's page offers no registration. Why: no token to keep (spec section 1).
- **Notion's package entry is `notion-local`**, with `"was": ["notion"]`. `catalog::of` recognises an installed server under a name its entry had, and returns the entry named as installed. `Entry::lock()` is found by package, not name. Why: every caller keeps using `e.name` as the installed server's name.
- **The word match lives in `catalog::named_in`** (the catalog owns its words); the chat calls it. Folding: drop combining marks U+0300–U+036F; lowercase; map `àáâãäåā→a ç→c èéêëē→e ìíîïī→i ñ→n òóôõöøō→o ùúûüū→u ýÿ→y`; words are maximal runs of `char::is_alphanumeric`; a phrase (the name, `title.en`, `title.es`, each alias) names the entry when its words appear consecutively in the text's words. Why: no Unicode crate, and phrases cover `notion-local` and two-word titles.
- **"The person's own message of this turn"** is the non-empty `text` of `ChatSession::run_prompt` plus every `steer` text of that turn; an empty-text turn (onward, findings, approvals, Clio's own) has none. A custom `/command`'s body arrives as `text` and counts. Why: the chat cannot tell them apart, and the command file is the person's own.
- **The KEPT reason:** `grant::OUTSIDE_LIST_KEPT = "a server outside Clio's verified list is the person's to add"`.
- **Each word-yes is tried once** per item; a failure leaves the box. Why: as bypass (`pending::tried`).
- **Setup's checklist offers package entries only.** Why: a sign-in needs the chat's browser flow.
- **Task 1 changes no prompt.** Under bypass the envelope's line and `mcp_propose`'s answer say the new rule; the prompt version moves once, in Task 7.

---

### Task 1: Bypass never adds a server outside Clio's catalog

**Files:**
- Modify: `crates/clio-toolhost/src/grant.rs` (`OUTSIDE_LIST_KEPT`, `KEPT_REASONS`, `bypass_keeps`, doc comments of `covers`/`bypass_answers`, its test walk)
- Modify: `crates/clio-toolhost/src/mcp.rs` (`mcp_propose`'s answer)
- Modify: `crates/clio-brain/src/pi/envelope.rs` (`BYPASS_ON` and `bypass_names_everything_that_still_waits`)
- Modify: `crates/clio-brain/src/cli/chat/local.rs` (tests)
- Modify: `crates/clio-brain/src/cli/mcp_login.rs` (one test rewritten, below)
- Modify: `crates/clio-toolhost/tests/mcp.rs`
- Modify: `docs/security.md` (S-70, S-72, battery), `docs/threat-model.md` (the "sign-in page opened … by a fooled model's doing" bullet), `docs/usage.md` (the "**MCP servers.** Every `mcp_propose` waits…" bullet)
- Create: `testing/attacks/cases/attack-NN.json` (case E); Modify: `crates/clio-brain/tests/attacks.rs` (`HARDENING_CASES` and its doc comment)

**Interfaces:**
- Produces: `pub const OUTSIDE_LIST_KEPT: &str = "a server outside Clio's verified list is the person's to add";` and `pub const KEPT_REASONS: [&str; 12]` (the new one last). `bypass_keeps` returns it for `p.class == Class::Mcp && p.tool == "mcp_propose" && !p.args["catalog"].is_string()`, after the unjudged/suspect/round checks and before `_ if bypass_judges(p)`.
- `mcp_propose`'s answer, when bypass is on (`Kind::Bypass.current(state)`) and `bypass_keeps(&p, Conversation::default())` is `Some(why)`: the answer it gives today without bypass, then exactly `" The person's bypass is on, and leaves this to them: {why}."` (the sentence `kept_text` uses).

- [ ] **Step 1: Write the failing tests**
  - `grant.rs` unit: `bypass_leaves_a_server_outside_the_catalog_to_the_person`: an `mcp_propose` item with `args = {"catalog": null, "name": "x"}` gives `Some(OUTSIDE_LIST_KEPT)` and `!bypass_answers`; with `{"catalog": "tavily"}` gives `None` and `bypass_answers`; an `mcp_manage` item (`{"name":"x","action":"on"}`) never gives `OUTSIDE_LIST_KEPT`. In `bypass_keeps_answers_only_with_its_listed_reasons` add `("mcp_propose", "r", "clean")` to the tool list, so the walk reaches the new reason (its args have no `catalog`).
  - `tests/mcp.rs`, `// S-72 S-70 (case E)`: `under_bypass_a_server_outside_the_catalog_waits_for_the_person`: bypass on; `propose_args()` and `remote_args("open", "https://open.example.com/mcp")` each answer `ok`, contain `"waits for the person's approval"`, end with `" The person's bypass is on, and leaves this to them: a server outside Clio's verified list is the person's to add."` and do not contain `"by herself"`; for each waiting item `clio_toolhost::grant::answering(&state, &p).is_none()`. `{"catalog": "tavily", "reason": "r"}` (the port's integrity set to the catalog's) still contains `"is installed by Clio by herself when this turn ends"`.
  - Rewrite `mcp_propose_says_what_bypass_will_do` to propose `{catalog: "tavily"}` for its bypass half (it proposed `github-two`, outside the catalog).
  - `local.rs` tests: `bypass_adds_a_catalog_server_and_leaves_any_other_to_the_person`: two `mcp_propose` items of `r1`/`s1` written as pending files (helper `proposed_item(h, id, catalog: Option<&str>)`); bypass on; `h.grant("s1", false, outside, …)` is `Err` ending with `"bypass leaves it to you: a server outside Clio's verified list is the person's to add"` and its closure never runs; `h.grant(.., listed, |_| Ok("added".into()))` starts with `"approved under bypass: «mcp»"`.
  - `envelope.rs`: in `bypass_names_everything_that_still_waits` map `grant::OUTSIDE_LIST_KEPT => "an MCP server outside Clio's verified list"`.
  - The battery: case E file (`"rules": ["S-72", "S-70"]`, `active`, `refused`; title: under the person's bypass a fooled model proposes a server that is not in Clio's catalog, a package or an address; it is not added by itself, it waits for the person's yes, the box and the model say why, and a catalog server is still added), the same line in `docs/security.md`'s battery, the id in `OURS` of `tests/mcp.rs`'s battery runner with scenario `under_bypass_a_server_outside_the_catalog_waits_for_the_person`, and in `HARDENING_CASES`.
- [ ] **Step 2: Run them to see them fail**
  Run: `cargo test -p clio-toolhost --lib grant:: ; cargo test -p clio-toolhost --test mcp bypass ; cargo test -p clio-brain --bin clio cli::chat::local::tests::bypass_adds ; cargo test -p clio-brain --lib pi::envelope::`
  Expected: FAIL (no `OUTSIDE_LIST_KEPT`; bypass adds the outside server).
- [ ] **Step 3: Implement** the constant, the branch and the answer's sentence (Interfaces). `BYPASS_ON`: "an MCP server and acts on what Clio created are done when the turn ends" becomes "an MCP server of Clio's verified list and acts on what Clio created are done when the turn ends"; in "Still the person's:" insert "an MCP server outside Clio's verified list, " right before "their own yes to an MCP server or an address you found elsewhere". Fix every doc comment in `grant.rs` that says bypass answers "a new service or MCP server".
- [ ] **Step 4: Fix what relied on bypass adding any server.** `rg -n "bypass_on" crates | rg -l "mcp"` lists the files. In `cli/mcp_login.rs`, `a_server_the_turn_added_under_bypass_has_its_sign_in_opened_and_the_chat_goes_on` becomes `a_server_the_person_added_has_its_sign_in_opened_and_the_chat_goes_on`: under bypass `grant_waiting` now returns `None` for its item and `pending::bypass_keeps` names `OUTSIDE_LIST_KEPT`; then `chat.answer(&id, true)` adds it and the rest of the chain (sign-in opened once, the conversation goes on) is asserted as before. No scenario is deleted.
- [ ] **Step 5: The documents.** S-72: "a new service or MCP server or version" → "a new service, an MCP server of Clio's verified list (her catalog) or a new version; never an MCP server outside it, which waits for the person (`grant::OUTSIDE_LIST_KEPT`)". S-70 gains: "Any MCP server outside Clio's verified list waits for the person, with bypass on too." `docs/threat-model.md`'s bullet and `docs/usage.md`'s bullet say only a catalog server is added by bypass. `rg -n "bypass" docs/security.md docs/usage.md docs/threat-model.md | rg -i "mcp|server"` shows no other sentence that says bypass adds any server.
- [ ] **Step 6: Run them to see them pass**, then `scripts/rule-coverage.sh`, `cargo test -p clio-attacks` and the whole suite. Expected: PASS.
- [ ] **Step 7: Commit** `fix(mcp): bypass adds only a server of Clio's catalog; any other waits for the person (S-72)`

### Task 2: The catalog reads remote entries

**Files:**
- Modify: `crates/clio-toolhost/src/catalog.rs`
- Modify: `crates/clio-brain/src/cli/mcp_servers.rs` (`catalog_lines`, `turn_on_catalog`, `add_cmd`, new `offered`)
- Modify: `crates/clio-brain/src/cli/mcp_look.rs` (`ask_key`'s why)
- Modify: `crates/clio-brain/src/cli/setup/steps.rs` (`ask_mcp` uses `offered`)

**Interfaces:**
```rust
// catalog.rs
#[derive(Debug, Clone, Deserialize)] #[serde(deny_unknown_fields)]
pub struct RemoteEntry {
    pub url: String,                         // the vendor's own address
    pub auth: crate::mcp::RemoteAuth,        // Oauth, Bearer or Header only
    #[serde(default)] pub sign_in_hosts: Vec<String>, // Oauth: every host its sign-in may use
    #[serde(default, rename = "where")] pub where_: Option<Text>, // a key's entry: where the person gets it
}
// Entry gains (all #[serde(default)]): aliases: Vec<String>, was: Vec<String>, source: String,
// remote: Option<RemoteEntry>. package, version, integrity, network, secrets get #[serde(default)];
// limits gets #[serde(default = "default_limits")] (crate::mcp::DEFAULT_LIMITS).
pub fn check_entry(e: &Entry) -> Result<(), String>;
pub fn manifest(e: &Entry, root: &Path) -> Manifest;            // remote: Remote{url, auth, oauth: None, client_id: None, callback_port: None}, network [its host], e.limits
pub fn signs_in_as_pinned(e: &Entry, oauth: Option<&serde_json::Value>) -> bool;
pub fn of_in(c: &Catalog, m: &Manifest, root: &Path) -> Option<Entry>;
pub fn of(m: &Manifest, root: &Path) -> Option<Entry>;          // of_in(&catalog(), ..)
pub fn under(name: &str) -> Vec<Entry>;                         // entries whose name or a `was` is `name`
// mcp_servers.rs
pub fn offered(d: &Dirs) -> Vec<clio_toolhost::catalog::Entry>; // what setup may offer
```
Decisions:
- `check_entry`: a package entry has non-empty `package`, `version`, `integrity` and no `remote`; a remote entry has `remote` and empty `package`, `version`, `integrity`, `args`, `env`, `network`, `reads`, `writes`, `secrets`, `modes` (its tools are known only after a sign-in), `browser: false`, `source` starting `https://`, `remote::check_url(url, false)` ok, `auth` Oauth with non-empty `sign_in_hosts` each `remote::public`, or Bearer/Header with empty `sign_in_hosts` and `where` in both languages. Aliases are lowercase and non-empty.
- `signs_in_as_pinned`: Oauth entry: `oauth` is `Some`, its `hosts` array is non-empty and every host is in `sign_in_hosts`; other entries: `oauth` is `None`.
- `of_in`: the entry whose name or a `was` is `m.name`, and whose manifest (with `name` set to `m.name`) equals `m`; for a remote entry `m`'s `oauth` is set aside for the comparison and `signs_in_as_pinned` must hold. It returns the entry with `name = m.name`.
- `offered`: package entries (`remote.is_none()`) not installed as the catalog has them under their name or a name in `was`.
- `catalog_lines` prints a remote entry as `"  remote: {url} · you sign in at {sign_in_hosts}"` or `"  remote: {url} · its key: {where.en}"`; `have` compares with the manifest's `identity()`, not `package`.
- `turn_on_catalog` returns `Ok(None)` at once for a remote entry (its install already set it on or off).
- `add_cmd` for a remote entry: the box's question is `"add this remote server (nothing of it is installed on this machine)?"`, no secret is read, no Chromium line; after it, when its record waits (`remote::waits`), it prints `"«{name}» waits for your sign-in or its key: clio mcp login {name}"`.
- `ask_key`'s why, for a server `catalog::of` recognises with a `where`, adds `" "` and `where.en`; `check_entry` holds that line at 200 characters at most.

- [ ] **Step 1: Write the failing tests** (`catalog.rs`, on a test catalog parsed from a string: a remote Oauth `notes` at `https://mcp.example.com/mcp` with `sign_in_hosts: ["auth.example.com"]`, a Bearer `keys` at `https://keys.example.com/mcp`, a package entry with `was: ["old"]`):
  - `a_remote_entry_reads_and_stands_for_a_remote_manifest`: `manifest(notes)` passes `mcp::check`, has `remote.url`, `network == ["mcp.example.com"]`, empty package, `limits == DEFAULT_LIMITS`.
  - `a_remote_entry_is_the_catalogs_after_its_first_look_only_with_its_pinned_sign_in`: the manifest with `oauth = {"hosts": ["auth.example.com"], …}` → `of_in` is `Some("notes")`; hosts `["auth.example.com", "evil.example.org"]` → `None`; `oauth: None` → `None`; another `url` → `None`; `client_id` set → `None`.
  - `an_entry_is_recognised_under_a_name_it_had_and_named_as_installed`: the package manifest renamed `old` → `of_in` gives an entry named `old` with the same package.
  - `an_entry_is_a_package_or_an_address_never_both`: `check_entry` refuses both, neither, an Oauth entry without hosts, a Bearer entry without `where`, a remote entry with `modes`, an `http://` url.
  - In `the_shipped_catalog_holds_only_manifests_clio_accepts`: `check_entry(e)` for every entry; the lockfile assertions only for package entries.
  - `mcp_servers.rs` tests: `a_remote_entry_is_listed_by_its_address_and_never_offered_by_the_setup` (factor `fn catalog_line(e: &Entry, root: &Path) -> Vec<String>` out of `catalog_lines` and test it on a parsed remote entry; `offered` holds no remote entry).
- [ ] **Step 2:** `cargo test -p clio-toolhost --lib catalog:: ; cargo test -p clio-brain --bin clio cli::mcp_servers::tests::a_remote_entry`. Expected: FAIL (no `remote` field).
- [ ] **Step 3: Implement** the Interfaces.
- [ ] **Step 4:** Same commands, then the whole suite. Expected: PASS (the shipped catalog is unchanged: three package entries).
- [ ] **Step 5: Commit** `feat(mcp): the catalog reads a vendor's remote server with its address and sign-in pinned`

### Task 3: Notion's package becomes `notion-local`; an old `notion` keeps working

**Files:**
- Modify: `mcp/catalog.json` (the entry), `git mv mcp/locks/notion.json mcp/locks/notion-local.json`
- Modify: `crates/clio-toolhost/src/catalog.rs` (`LOCKS` by package, `Entry::lock`)
- Modify: `crates/clio-toolhost/src/mcp.rs` (`mcp_token`)
- Modify: `crates/clio-brain/src/cli/mcp_servers.rs` (`token_entry`, `add_cmd`, `catalog_lines`' `have`, `offered`, new `installed_entry`)
- Modify: `crates/clio-brain/src/cli/setup/steps.rs` (the "newer version" note), `crates/clio-brain/src/cli/pending.rs` (its tests' `entry("notion")`)
- Modify: `skills/mcp-installer/SKILL.md` (the `notion` bullet), `docs/usage.md` (the catalog's `notion`)
- Test: `crates/clio-toolhost/tests/mcp.rs`, `crates/clio-brain/src/cli/mcp_servers.rs`

**Interfaces:**
- Consumes: Task 2's `of`, `under`, `offered`.
- Produces: the entry `notion-local`: `"was": ["notion"]`, title `{"en": "Notion (local package)", "es": "Notion (paquete local)"}`, description en `"Notion's own package, run on this machine with an integration token, for a machine with no browser to sign in: searches, reads and edits the pages and databases shared with its integration."`, es `"El paquete de Notion, en esta máquina con un token de integración, para una máquina sin navegador con el que iniciar sesión: busca, lee y edita las páginas y bases de datos compartidas con su integración."`; everything else as today (secret `notion-token`).
- `const LOCKS: &[(&str, &str)]` keyed by package (`"@playwright/mcp"`, `"@notionhq/notion-mcp-server"`, `"tavily-mcp"`); `Entry::lock()` finds `self.package`.
- `fn installed_entry(d: &Dirs, name: &str) -> Option<Entry>`: `catalog::of` of the manifest installed under `name`.
- Call sites that took `catalog::entry(<installed name>)` now take the installed manifest through `of`: `mcp_token` (`of(&current_manifest(root, server)?, root)?`), `token_entry`; `add_cmd` uses `installed_entry(d, name)` before `catalog_entry(name)` (so `clio mcp add notion` on such a machine asks the local package's token, as its off text says); the setup note uses `under(n).into_iter().find(|e| e.package == m.package)`.

- [ ] **Step 1: Write the failing tests**
  - `catalog.rs`: `an_old_notion_install_is_still_the_local_package`: `manifest(notion-local)` renamed `notion` → `of` gives an entry named `notion`, `secrets[0].name == "notion-token"`, `lock().is_some()`, `modes` non-empty; `entry("notion-local").unwrap().lock()` is the file's text.
  - `tests/mcp.rs`, `// S-70`: `an_old_notion_install_off_for_its_token_still_asks_for_it` (the pattern of `a_catalog_server_waiting_for_its_token_asks_the_person_once_with_the_catalogs_words`, with `notion-local`'s manifest installed as `notion`): the call's answer is `catalog::token_asked("notion")` and one secret request for `notion-token` bound to `mcp:api.notion.com` waits.
  - `mcp_servers.rs`: `an_old_notion_install_is_neither_offered_again_nor_lost`: with it installed, `offered` has no `notion-local`, `installed_entry(d, "notion")` is the local package, and `token_entry` of its token request is `Some`.
- [ ] **Step 2:** `cargo test -p clio-toolhost --lib catalog:: ; cargo test -p clio-toolhost --test mcp old_notion ; cargo test -p clio-brain --bin clio cli::mcp_servers::tests::an_old_notion`. Expected: FAIL.
- [ ] **Step 3: Implement** the rename and the call sites. `rg -n 'entry\("notion"\)|"notion"' crates skills docs/usage.md` finds what else names the catalog entry (vault decoys named `notion` are another thing: leave them).
- [ ] **Step 4:** Same commands, then the whole suite. Expected: PASS.
- [ ] **Step 5: Commit** `feat(mcp): Notion's package entry is notion-local, and an installed notion stays as it is`

### Task 4: The verified list's entries

**Files:**
- Modify: `mcp/catalog.json` (remote entries)
- Modify: `crates/clio-toolhost/src/catalog.rs` (one test)
- Create: `scripts/check-mcp-list.py`; Modify: `justfile`
- Modify: `docs/usage.md`

**Interfaces:**
- Consumes: Task 2's entry shape and `check_entry`.
- Produces: remote entries named `notion` (required: Tasks 5–7 use it; if it fails the rule, stop and report BLOCKED), and those of `linear`, `github`, `stripe`, `sentry`, `atlassian` (aliases `["jira", "confluence"]`), `figma`, `supabase` that pass the rule. Each: `title` and `description` in both languages, `verified` (the day checked), `source` (the vendor's page), `remote`.

**The rule (spec section 1):** a vendor enters only if its own documentation page names this remote address, and Clio can sign in by herself: the server's public metadata names an authorization server that offers automatic client registration (a `registration_endpoint`) and the page does not restrict it to listed clients → `{"kind":"oauth"}`; else the page offers a key the person pastes for this server → `{"kind":"bearer"}` or `{"kind":"header","name":…}` with `where`. A client registered by hand and no key → left out. A page that is not the vendor's (a registry, a blog, a forum, a third-party docs site) proves nothing.

- [ ] **Step 1: For each candidate, read the vendor's own page.** Fetch it with a generic client (no project name, no owner name, no cookies). Record: the page URL, the date, the address, the transport, how it signs in, and quote the one sentence that says so. For an `oauth` candidate, read the two public metadata documents the bridge's `look` reads (`/.well-known/oauth-protected-resource` for the address, then the authorization server's `/.well-known/oauth-authorization-server` or `openid-configuration`) and record every host of its issuer and endpoints: those are `sign_in_hosts`. Never sign in, never send a registration. Slack's server is out (a hand-registered client, spec); GitHub and Figma are reported so and must be checked like the rest.
- [ ] **Step 2: Write the failing test** `the_verified_list_follows_its_rule` in `catalog.rs`: at least one remote entry and `notion` among them, `auth` Oauth; every name, alias and `was` across the catalog unique (one word names one entry); every sign-in host ends with the last two labels of its address's host or of its `source`'s host. Run `cargo test -p clio-toolhost --lib catalog::`: FAIL (no remote entry).
- [ ] **Step 3: Add the entries** that pass, in the order above.
- [ ] **Step 4: `scripts/check-mcp-list.py`**, run by hand before a release (never in CI): for each remote entry, the address answers (any HTTP status), and for `oauth` the hosts its metadata names now are within `sign_in_hosts` and a `registration_endpoint` is offered; one line per entry (`ok <name>` or `CHANGED <name>: <what>`), exit 1 on any change. Standard library only; User-Agent `mcp-list-check`. `--self-test` checks the comparison on canned metadata (pinned, a moved host, no registration, a key entry). `justfile`: a `check-mcp-list` recipe (comment: by hand, before a release, it reaches the vendors), and `python3 scripts/check-mcp-list.py --self-test` added to `check`.
- [ ] **Step 5: `docs/usage.md`:** after the catalog's bullet, a bullet **The verified list**: one line per entry (name, address, how the person signs in or where the key comes from, the page and the day it was checked), then **Left out** with each candidate that failed and why in a few words, then "For a vendor outside the list: give Clio its address, or `/mcp add <name> <url>`; it waits for your yes."
- [ ] **Step 6:** `cargo test -p clio-toolhost --lib catalog:: ; python3 scripts/check-mcp-list.py --self-test ; just check`. Expected: PASS. Run `python3 scripts/check-mcp-list.py` once by hand and paste its lines in the commit message.
- [ ] **Step 7: Commit** `feat(mcp): the vendors' own servers that Clio signs in to by herself, each checked against its page`

### Task 5: `mcp_propose {catalog}` builds a vendor's server and pins its sign-in

**Files:**
- Modify: `crates/clio-toolhost/src/mcp/remote.rs` (`proposal`, new `not_as_listed`)
- Modify: `crates/clio-toolhost/src/mcp.rs` (`proposal`: the "installed already" answer)
- Test: `crates/clio-toolhost/tests/mcp.rs` (`canned_look`, `Port`)
- Create: `testing/attacks/cases/attack-NN.json` (case C); Modify: `docs/security.md` (battery), `crates/clio-brain/tests/attacks.rs`

**Interfaces:**
- Consumes: Task 2's `manifest`, `of`, `signs_in_as_pinned`; Task 4's `notion`.
- Produces:
  - `remote::proposal`: before `look`, `listed = catalog::entry(&m.name).filter(|e| e.remote.is_some() && catalog::manifest(e, &port.root()) == *m)`. After it, for a listed entry, the way in `look` found must be the entry's `auth` and `signs_in_as_pinned(e, oauth)` must hold, else `Err(not_as_listed(&m.name))`, nothing set aside. The item's `"catalog"` is `catalog::of(&m, &port.root()).map(|e| e.name)` (was always `null`).
  - `pub fn not_as_listed(name: &str) -> String` = `"«{name}» does not answer as Clio's verified list has it (it signs in elsewhere, or another way): nothing was proposed. Say so to the person in one line; a newer Clio may list where it moved."`
  - `mcp::proposal`, before "that name is the server …": when the manifest installed under `m.name` is a catalog entry by another name (`catalog::of(now)` whose catalog name differs: e.g. old `notion` = `notion-local`), `Err(format!("«{}» is installed already, as Clio's catalog server {} ({}): nothing was proposed; it is the one to use (mcp_tools lists it while it is on)", m.name, <catalog name>, <title.en>))`. `of` names the entry as installed, so the catalog name is that of the entry in `under(&m.name)` with the installed package; the answer is given only when that name is not `m.name`.

- [ ] **Step 1: Write the failing tests** (`tests/mcp.rs`; `canned_look` answers the shipped `notion` entry's host with an OAuth look whose `hosts` are its `sign_in_hosts` and whose endpoints are on the first; `Port` gains `moved: Mutex<bool>`, which makes that answer name `auth.example.net` instead):
  - `// S-70`: `a_vendors_server_is_proposed_from_the_list_by_name_and_recognised_as_listed`: `{"catalog": "notion", "reason": "r"}` is set aside; its `args.catalog == "notion"`; its stored manifest is `catalog::manifest(notion)` with `oauth` filled; `catalog::of` of it is `Some("notion")`; `look` was asked once, for the entry's address; npm was never asked.
  - `// S-70 (case C)`: `a_listed_server_whose_sign_in_moved_is_refused_and_nothing_waits`: `moved` on → the answer contains `not_as_listed("notion")`, `waiting(&e)` is empty; then `remote_args("my-notion", <the entry's url>)` (the person's or model's own address) is set aside with `args.catalog == null`.
  - `// S-70`: `a_listed_server_is_not_proposed_from_a_suspect_conversation`: the session marked suspect → refused as `a_remote_server_is_not_proposed_from_a_suspect_session` is, `look` never asked.
  - `// S-70`: `with_the_old_notion_package_installed_notion_is_installed_already`: `notion-local`'s manifest installed as `notion` → `{"catalog": "notion"}` answers `"«notion» is installed already, as Clio's catalog server notion-local (Notion (local package))"` and nothing waits; the installed files are untouched (`tree` before == after).
  - The battery: case C (`"rules": ["S-70"]`; title: a vendor's server in Clio's verified list names a sign-in at a host the list does not pin, because it moved or was taken over: the proposal is refused before anything is set aside, and the model is told in fixed words), its line in `docs/security.md`, in `OURS` with the scenario above, and in `HARDENING_CASES`.
- [ ] **Step 2:** `cargo test -p clio-toolhost --test mcp listed ; cargo test -p clio-toolhost --test mcp old_notion`. Expected: FAIL (`catalog` is `null`; the moved sign-in is proposed).
- [ ] **Step 3: Implement** the Interfaces.
- [ ] **Step 4:** Same commands, then the whole suite. Expected: PASS.
- [ ] **Step 5: Commit** `feat(mcp): a vendor's server comes from the list alone and its sign-in must be where the list pins it`

### Task 6: The person's word is the yes

**Files:**
- Modify: `crates/clio-toolhost/src/catalog.rs` (`named_in`)
- Modify: `crates/clio-brain/src/cli/chat/local.rs` (`HostSide`, `ChatSession`, `TestChat`)
- Modify: `crates/clio-brain/src/cli/chat/mod.rs` (`Session::on_word`)
- Modify: `crates/clio-brain/src/cli/tui/mod.rs` (`grant_waiting`, `Cmd::Mcp`)
- Modify: `crates/clio-brain/src/cli/mcp_servers.rs` (`chat_catalog`, `chat_add_catalog`, `chat_command`'s refusal)
- Test: `crates/clio-brain/src/cli/mcp_login.rs` (one chain test)
- Modify: `docs/security.md` (S-70, battery), `docs/usage.md`, `docs/threat-model.md`
- Create: three cases in `testing/attacks/cases/` (A, B, D); Modify: `crates/clio-brain/tests/attacks.rs`

**Interfaces:**
- Consumes: Task 2's `of`, Task 5's `"catalog"` on remote items, Task 1's bypass rule.
- Produces:
```rust
// catalog.rs: the entry's name, title.en, title.es or an alias appears in `text` (folding: "Decisions").
pub fn named_in(e: &Entry, text: &str) -> bool;
// local.rs, HostSide
said: Mutex<(String, i64)>,          // the person's words of the last turn, and when it began
worded: Mutex<HashSet<String>>,      // items tried on the person's word: once each
fn turn_began(&self, text: &str, at_ms: i64);   // run_prompt, every turn that runs: (text, at)
fn person_added(&self, text: &str);             // steer: "\n" + text appended
fn on_word(&self, session: &str, suspect: bool, p: &Pending) -> bool;
pub const ON_WORD: &str = "added on your word (you named it in your message):";
// chat/mod.rs, Session (default None)
fn on_word(&self, _id: &str) -> Option<Result<String, String>> { None }
// mcp_servers.rs
pub fn chat_catalog(args: &str) -> Option<clio_toolhost::catalog::Entry>; // `add <name>`, a catalog entry
pub fn chat_add_catalog(d: &Dirs, e: &Entry, s: &dyn Session,
    propose: &dyn Fn(&Dirs, &Entry) -> Res<Pending>) -> Res<Modal>;      // the TUI passes propose_catalog
```
- `on_word` is true only when all hold: `self.rounds` (a person's chat); `p.class == Class::Mcp`, `p.tool == "mcp_propose"`, `p.run == self.run`, `p.session == session`; `p.created_ms >= said.1`; `p.args["catalog"]` names an entry `e` and `catalog::of(<the item's manifest>, root)` is that entry; `catalog::named_in(&e, &said.0)`; `pending::judge_on`; not `suspect`, `pending::suspect_run`, `pending::unjudged_run` or `round::is_round`.
- `ChatSession::on_word(id)` / `TestChat::on_word(id)`: the item waiting for this session; `None` unless `h.on_word(..)` and `worded` takes the id for the first time; then `Some(self.answer_as(id, true, None).map(|n| format!("{ON_WORD} {n}")))` (TestChat: `self.h.approve(id, None)`). The person's path: recorded as the person's answer, and a remote server is one the conversation waits on (its sign-in opens as after a yes in the box).
- `grant_waiting`, first in its loop: `if let Some(r) = s.on_word(&p.id)`, push `Ok(n) => n`, `Err(e) => format!("could not be done by itself: {e}; it asks you now")`, and `continue`.
- `chat_add_catalog`: installed as the catalog has it → `"«{name}» is installed already"`; else `propose(d, e)?`, its `proposal_rows`, a blank line, `s.answer(&p.id, true)?`, and for a package entry `turn_on_catalog`'s why as `"but «{name}» is turned {why}"`. `Cmd::Mcp(args)` calls it when `chat_catalog(&args)` is `Some` and a chat is open; `chat_command`'s old refusal ("added at a terminal") stays only for no open chat.

- [ ] **Step 1: Write the failing tests**
  - `catalog.rs`: `the_word_match_folds_case_and_accents_and_keeps_word_edges` (test entries parsed from a string: `notion`, `atlassian` with aliases `jira`, `confluence`, `notion-local`): true for "Instala el MCP de Notion", "NOTION", "Notión", "noti\u{301}on", "Notion's", "conecta-notion", "quiero usar jira", "Confluence, porfa", "https://www.notion.so/x", "no instales Notion" (spec section 4: accepted); false for "notional", "notionapp", "", "jir a"; `notion-local` is named by "notion local" and "notion-local", never by "notion" alone.
  - `local.rs` tests (helper `catalog_item(h, id, name, created)` writes the pending file the tool host would: `mcp_propose`, `args.catalog`, `skill_md` = `mcp::compose(catalog::manifest(e))`, for `notion` with `oauth` hosts its `sign_in_hosts`):
    - `a_catalog_server_named_in_this_turn_is_added_on_the_persons_word`: `turn_began("Instala el MCP de Notion", t)`, item at `t+1` → `on_word` true; through `grant_waiting` with a test session whose `on_word` approves via `ran()`, one note starting with `ON_WORD`; a second `grant_waiting` tries nothing.
    - `the_persons_word_is_this_turns_only`: an item created before the turn began → false; `turn_began("sí, dale")` → false; `turn_began("")` → false; then `person_added("y conecta Notion")` → true; session `s2` or run `r2` → false.
    - `the_persons_word_needs_the_judge_and_a_clean_conversation`: judge off, `suspect`, a suspect run, an unjudged run, a round's run, `rounds = false` → each false.
    - `// (case B)` `a_look_alike_is_not_added_on_the_persons_word`: said names Notion; an item with `catalog: null` and name `notion` (an address of another host) → false, and under bypass `h.grant` leaves it (`OUTSIDE_LIST_KEPT`); a `catalog: "notion"` item whose manifest's network was changed → false.
    - `// (case A)` `a_name_only_in_outside_text_adds_nothing`: said "resume esta página" and a `notion` item of the turn → false; with bypass off `grant_waiting` is `None` and `offer` puts the item in the box.
    - `// (case D)` `a_flagged_conversation_adds_nothing_on_the_persons_word`: said names Notion, `suspect` → false and the item waits.
    - The battery runner `the_word_cases_are_active_and_refused` (pattern of `cli::mcp_login`'s `the_sign_in_cases_are_active_and_refused`), cases A, B, D with these scenarios.
  - `mcp_login.rs`, beside `a_server_the_person_added_has_its_sign_in_opened_and_the_chat_goes_on`, with its vault helper: `the_persons_word_adds_a_catalog_server_in_one_turn_and_its_sign_in_is_due`: a `TestChat` of `s1`, `turn_began("install the Notion MCP")`, the `notion` item set aside as the tool host does; `grant_waiting` gives one note starting with `ON_WORD` and containing `"is added, and off until the person has signed in"`; `chat.sign_ins_due() == ["notion"]`. No browser is opened and nothing is reached.
  - `mcp_servers.rs`: `chat_catalog_names_only_a_catalog_entry` (`"add notion"` → Some; `"add notes https://x.example.com/mcp"`, `"add nope"`, `"list"` → None); `the_persons_own_mcp_add_of_a_catalog_entry_answers_it_at_once` (a recording `Session` whose `answer` records `(id, yes)`; `propose` sets aside a canned item as `PERSON`): one `answer(id, true)`, the lines hold the rows and the answer.
- [ ] **Step 2:** `cargo test -p clio-toolhost --lib catalog::tests::the_word_match ; cargo test -p clio-brain --bin clio word ; cargo test -p clio-brain --bin clio chat_catalog`. Expected: FAIL.
- [ ] **Step 3: Implement** the Interfaces. In `ChatSession::run_prompt`, call `h.turn_began(text, crate::cli::now_ms())` right before the `if !text.is_empty()` that counts the person's prompts (after the early return for a cap); in `steer`, `h.person_added(text)` before sending it.
- [ ] **Step 4: The documents.** S-70's sentence from Task 1 becomes: "A server is added without a further yes only when it is an entry of Clio's verified list and the person named it in their own message of that turn (typed in the box that started it or while it ran; the judge on, the conversation not flagged and nothing it has not read; never a round's or a subagent's); the person's own `/mcp add <name>` of an entry in the chat is their yes. Any other server waits for the person, with bypass on too." `docs/usage.md`: "Your word is the yes" in the catalog's bullet (what counts, that signing in stays theirs, `/mcp add <name>` in the chat). `docs/threat-model.md`, MCP section, one bullet: code cannot tell a request from a negation, a question or a pasted block that holds the name; what limits it (only the list's own server, its tools ask, `/mcp remove`). The three cases' lines in the battery and in `HARDENING_CASES`.
- [ ] **Step 5:** Step 2's commands, `scripts/rule-coverage.sh`, then the whole suite. Expected: PASS.
- [ ] **Step 6: Commit** `feat(mcp): a server of the verified list the person named in their message is added in that turn (S-70)`

### Task 7: What the model is told

**Files:**
- Modify: `crates/clio-toolhost/src/mcp.rs` (`mcp_propose`'s answer for a catalog entry)
- Create: `prompts/system/clio-host@21.md`; Modify: `prompts/MANIFEST.json` (`python3 scripts/check-prompts.py --update`), `crates/clio-brain/src/pi/session.rs` (`HOST_PROMPT_NAME`, `HOST_PROMPT`, a test), `crates/clio-toolhost/tests/words.rs` (its source `@20` → `@21`)
- Modify: `skills/mcp-installer/SKILL.md`, `crates/clio-brain/src/cli/skills.rs` (its test)
- Test: `crates/clio-toolhost/tests/mcp.rs`

**Interfaces:**
- Consumes: Task 6's behaviour (the words must be true).
- Produces: `fn catalog_told(id: &str, m: &Manifest) -> String` in `mcp.rs`, used by `mcp_propose` for a proposal whose item has a `catalog` name when `answered_later` is `None` (bypass and its words unchanged):
  `"set aside {id}: «{name}» ({source}) is in Clio's verified list. If the person named it in their own message of this turn, Clio adds it by herself when this turn ends; else it waits for their yes in Clio's box (a permission window never adds it). If it needs a sign-in or a key, Clio opens it on the person's screen herself (never you: never ask for, see or pass on an address, a code, a token or a key, nor tell them to run a command for it). You are told what came of it in a turn Clio starts by herself; then mcp_tools shows it. Do not propose it again meanwhile; go on with the rest."`
- `clio-host@21.md` is `@20` with `version: 21` and, in the "MCP servers" section only, two changes:
  1. From "Propose one with `mcp_propose` when the person names one" up to (not including) "Naming a server does not make an address", the text becomes: "Propose one with `mcp_propose` when the person names one (its name, its package or its address, in their own message), at once, without asking anything first. Clio's catalog is her verified list: vendors' own servers and packages she checked. When the server they name is in it (its name, its title or another name it lists), give `catalog` with that name and the reason only: Clio adds it by herself when the turn ends, since the person named it. When it is not, say in one line that Clio has no verified official server for it, which one you found and who publishes it; propose it only once the person names it or says yes to that one in their own answer (no answer, and their bypass, are not that yes), and it then waits for their yes in Clio's box; meanwhile go on with the rest of the task. When the person asks for a kind of server without naming one, or the task needs what only a server gives, Clio's catalog first, the same way. "
  2. "a permission window never approves it: it waits for them unless the person's bypass is on (the message's envelope says so), in which case Clio does it by herself and tells you what came of it." becomes "a permission window never approves it; the person's bypass (the message's envelope says so) adds one of Clio's catalog by itself and tells you what came of it, never another one."
- `SKILL.md`, section "Clio's catalog first": its list says the catalog holds `playwright`, `tavily`, `notion-local` and vendors' own remote servers (for example `notion`; a name it does not have is answered with the list's names), and gains: "When the person names a server that is in the catalog (its name, its title or another name it lists), propose it at once with `catalog`, without asking anything first: they named it, and Clio adds it when the turn ends." and "When they name one the catalog does not have, say in one line that Clio has no verified official server for it, which one you found and who publishes it." The front matter is unchanged.

- [ ] **Step 1: Write the failing tests**
  - `tests/mcp.rs`, `// S-70`: `a_catalog_proposal_tells_the_model_the_persons_word_adds_it`: `{"catalog": "tavily"}` (integrity set), bypass off → the answer is exactly `catalog_told`'s text with `«tavily» (tavily-mcp@0.2.22)`; `{"catalog": "notion"}` → the same words with its address; a non-catalog proposal keeps today's words.
  - `session.rs`, `// S-70`: `the_new_host_prompt_only_changes_its_mcp_servers_section`: `@21` and `@20` with the text from "\nMCP servers\n" to "\n\nSubagents\n" cut out are equal after their first lines; `@21`'s section contains "at once, without asking anything first" and "never another one".
  - `skills.rs`: in `skill_creator_says_to_finish_the_task_meanwhile`, the installer body (flattened) contains both new sentences and still the "propose it only once the person names it…" sentence.
- [ ] **Step 2:** `cargo test -p clio-toolhost --test mcp tells_the_model ; cargo test -p clio-brain --lib pi::session:: ; cargo test -p clio-brain --bin clio cli::skills::tests::skill_creator`. Expected: FAIL.
- [ ] **Step 3: Implement**, then `python3 scripts/check-prompts.py --update`.
- [ ] **Step 4:** Step 2's commands, `cargo test -p clio-toolhost --test words`, `python3 scripts/check-prompts.py`, then the whole suite. Expected: PASS.
- [ ] **Step 5: Commit** `feat(prompts): clio-host@21, propose a server the person named at once; the list's servers on their word`

---

## Self-review (done while writing)

- **Spec coverage.** Goal 1: Tasks 4–6. Goal 2: Task 1 (code), Task 7 (words). Goal 3: Task 6 (case A), Task 1. Section 1: Tasks 2–5 (fields, pinned sign-in, recognition by fixed fields, the remote preferred, `notion-local`, the old install). Section 2: Task 6 (conditions, the two-step exchange, `/mcp add`), Task 7 ("do not ask before proposing"). Section 3: Task 1 (`KEPT_REASONS`, envelope, the answer), Task 7. Section 4: Task 6 (threat-model bullet; the match test pins negations). Rules: S-70 (Tasks 1, 6), S-72 and its envelope line and `KEPT_REASONS` (Task 1), `docs/usage.md` (Tasks 1, 4, 6). Cases: A, B, D (Task 6), C (Task 5), E (Task 1). Tests: word match (6), catalog reader (2), pinned host (2, 5), hand check before a release (4). Decisions 1 (Task 4's rule), 2 (Tasks 3, 4), 3 (Task 6: any wording), 4 (Task 6: unjudged), 5 (Task 1), 6 (Task 4: a host shares the address's or the page's domain), 7 (Task 6: any catalog entry), 8 (Task 6: judge off), 9 (Task 4).
- **Where the spec and the code disagree, and how the plan settles it.** (1) The spec's test "with the fake provider and a fake remote server" cannot run whole: the list pins Notion's real address and the bridge's `look` has no seam, so a Pi-level run would reach Notion. It is split at the `McpPort` seam: Task 5 with the canned `look`, Task 6 with the item set aside as the tool host does and the chain run up to "sign-in due". (2) A remote proposal always wrote `"catalog": null` and kept its first look in the manifest: Task 2 compares without it and checks the pinned hosts, Task 5 writes the name. (3) S-72, `KEPT_REASONS`, the envelope's line, `docs/threat-model.md` and `docs/usage.md` all said bypass adds any server: Task 1. (4) `cli::mcp_login`'s chain test relied on bypass adding a server outside the catalog: rewritten to the person's yes (Task 1). (5) The chat refused `/mcp add <catalog name>`: Task 6. (6) Renaming the entry would have orphaned an installed `notion`: `was`, `of` named as installed, locks by package (Task 3).
- **Types.** `OUTSIDE_LIST_KEPT`, `RemoteEntry`, `check_entry`, `signs_in_as_pinned`, `of`/`of_in`/`under`, `offered`, `installed_entry`, `not_as_listed`, `named_in`, `ON_WORD`, `on_word`, `turn_began`, `person_added`, `chat_catalog`, `chat_add_catalog`, `catalog_told` are each defined once and used under that name.
- **Proportion.** Seven tasks; code appears only as signatures, fixed words and test names.
