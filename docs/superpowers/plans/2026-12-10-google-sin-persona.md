# Google sin la persona — plan de implementación

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Clio conecta los siete MCP oficiales de Google Workspace sola; la persona solo da un «Permitir».

**Architecture:** Los siete servidores entran al catálogo como una familia (`family: "google"`) con
scopes fijados. `mcp_propose {catalog, client_file}` lleva el JSON que descargó Google; al instalar,
el host guarda `{id, secret}` en el baúl una vez para la familia y borra el archivo. El login de un
miembro pide la unión de scopes de la familia y deja los tokens a todos los miembros.

**Tech Stack:** Rust (clio-brain, clio-toolhost), Node (puente `mcp/bridge`, SDK MCP 2.4.0), TypeScript (clio-guard).

**Spec:** `docs/superpowers/specs/2026-12-10-google-sin-persona-design.md`

## Global Constraints

- Dirección de retorno: `http://127.0.0.1:47823/callback` (`remote::REDIRECT_PORT`).
- Hosts de inicio de sesión de Google: `accounts.google.com`, `oauth2.googleapis.com`.
- URLs: `https://{gmail,drive,calendar,docs,sheets,slides,chat}mcp.googleapis.com/mcp/v1`, cada una verificada contra developers.google.com antes de entrar al catálogo (`source`, `verified`).
- Nunca `https://mail.google.com/` ni scopes que no use una herramienta del servidor.
- El secreto, los tokens y la dirección de autorización nunca llegan al modelo ni al log de acciones.
- Parámetros de autorización de la familia Google: `access_type=offline`, `prompt=consent`.

## Review Focus

1. JSON equivocado (tipo `web` sin la dirección de retorno, `token_uri` ajeno, archivo que no es JSON): el install falla con un mensaje claro y no guarda nada.
2. Segundo `mcp_propose` de la familia sin `client_file` (el archivo ya se consumió): usa el cliente de la familia del baúl, sin error.
3. La persona cierra la página de Google o niega el permiso: los siete quedan «needs sign-in» y el siguiente turno abre un solo login, no siete.
4. Permiso revocado en Google (refresh falla): cada miembro pasa a «needs sign-in»; nada se cae.
5. El modelo intenta `read ~/Downloads/client_secret_….json` o `cat` de esa ruta: rechazado.

---

### Task 1: Prueba rápida contra Google (puerta: nada más se construye si falla)

**Files:**
- Create: `/tmp/claude-1000/s/440591420199/scratchpad/google-spike.mjs` (descartable; no se commitea)
- Modify: `docs/superpowers/specs/2026-12-10-google-sin-persona-design.md` (sección «Resultado de la prueba»)

- [ ] **Step 1:** Con el CLI `clio-browser` (extensión de Iván), en el proyecto `clio-workspace-mcp`: pantalla de consentimiento (Internal si la cuenta es de Workspace; si no, External publicada «In production»), cliente «Desktop app» llamado `Clio`, «Descargar JSON» sin capturar el diálogo. Comprobar que el archivo llegó a `~/Downloads/client_secret_*.json`.
- [ ] **Step 2:** Script que corre el puente (`node mcp/bridge/bridge.mjs look|sign-in|token|serve`) con ese cliente para Gmail y pide la unión de scopes de Gmail y Drive (`gmail.modify gmail.compose gmail.settings.basic drive`), con `access_type=offline&prompt=consent` agregados a la dirección. Iván da «Permitir».
- [ ] **Step 3:** Con el mismo access token: `serve` + `tools/call list_labels` en Gmail y una llamada de lectura en `drivemcp.googleapis.com`. Luego `token` con `refresh_token`.
- [ ] **Step 4:** Anotar en el spec: ¿Google aceptó `resource`? ¿el cliente Desktop aceptó la dirección sin registrarla? ¿el token sirvió en los dos? ¿hubo refresh token? Si el token no sirve en dos servidores: parar y avisar a Iván (alternativa del spec: un login por servidor).
- [ ] **Step 5:** Commit del spec actualizado: `docs: resultado de la prueba de Google`.

### Task 2: El puente pide los scopes y parámetros que Clio le da

**Files:**
- Modify: `mcp/bridge/bridge.mjs` (`signIn`, y `token` si la prueba dice que `resource` sobra)
- Test: `mcp/bridge/test/oauth.test.mjs`, `mcp/bridge/test/servers.mjs` (`startAs` registra los parámetros de `/authorize`)

**Interfaces:**
- Produces: `sign-in` acepta en `oauth` dos campos opcionales: `scopes: string[]` (si viene, es exactamente lo que se pide, en vez de la selección del SDK) y `authorize_params: {[k]: string}` (se agregan a `authorize_url`; nunca pisan `client_id`, `redirect_uri`, `state`, `code_challenge*`, `scope`, `response_type`). Si Task 1 dice que Google rechaza `resource`: `oauth.send_resource === false` lo quita de autorización y token.

- [ ] **Step 1: Pruebas que fallan** en `oauth.test.mjs`:
  - `sign-in: the scopes Clio gives are the ones asked` → `new URL(authorize_url).searchParams.get('scope') === 'a b'` con `oauth.scopes = ['a','b']`.
  - `sign-in: authorize_params are added and cannot replace the protocol's` → `access_type=offline` presente; `authorize_params: {state: 'x'}` no cambia `state`.
- [ ] **Step 2:** `node --test test/oauth.test.mjs` → FAIL.
- [ ] **Step 3:** Implementar en `signIn`: `auth(provider, { serverUrl: url, scope: oauth.scopes?.join(' '), fetchFn })`; luego agregar `authorize_params` a `out.authorize_url` saltando las claves protegidas.
- [ ] **Step 4:** `node --test test/*.test.mjs` → todas PASS.
- [ ] **Step 5:** Commit `feat(bridge): scopes y parámetros de autorización dados por Clio`.

### Task 3: La familia Google en el catálogo

**Files:**
- Modify: `crates/clio-toolhost/src/catalog.rs` (`RemoteEntry`, `manifest`, `check_entry`), `crates/clio-toolhost/src/mcp/remote.rs` (`Remote`), `mcp/catalog.json`
- Test: pruebas del propio `catalog.rs` y `remote.rs`

**Interfaces:**
- Produces: `RemoteEntry { …, scopes: Vec<String>, authorize_params: BTreeMap<String,String>, family: Option<String> }` (todos `#[serde(default)]`); `Remote { …, family: Option<String>, profile: Option<String>, account: Option<String>, scopes: Vec<String>, authorize_params: BTreeMap<String,String> }` (`profile`: perfil de la cuenta, minúsculas y guiones; `account`: el correo, que va como `login_hint`) (`skip_serializing_if` vacío, para que los manifiestos viejos no cambien); `catalog::family(name: &str) -> Vec<Entry>` (los miembros de una familia); `catalog::manifest` copia los tres campos al `Remote`.

- [ ] **Step 1: Pruebas que fallan:**
  - `google_family_has_seven_members_with_pinned_scopes`: `family("google").len() == 7`; ninguno tiene `https://mail.google.com/`; todos con `sign_in_hosts == ["accounts.google.com","oauth2.googleapis.com"]` y `authorize_params["access_type"] == "offline"`.
  - `a_family_entry_manifest_carries_family_scopes_and_params`.
  - `check_entry_refuses_scopes_without_oauth` (scopes en una entrada `Bearer`).
  - `an_old_manifest_without_family_reads_unchanged` (round-trip JSON de un `Remote` sin los campos).
- [ ] **Step 2:** `cargo test -p clio-toolhost catalog` → FAIL.
- [ ] **Step 3:** Agregar campos, `family()`, validación en `check_entry` y las siete entradas (con `modes` de solo lectura de cada servidor, desde su `tools/list`; scopes de la página de Google de cada MCP, los más estrechos que cubren sus herramientas; alias de Gmail: `gmail`, `correo`; de la familia: `google`, `google workspace` en `asked_in` devuelve la primera y el modelo propone el resto).
- [ ] **Step 4:** `cargo test -p clio-toolhost` → PASS.
- [ ] **Step 5:** Commit `feat(catalog): los siete MCP de Google Workspace como familia`.

### Task 4: `client_file`: el cliente de Google, del JSON al baúl

**Files:**
- Create: `crates/clio-brain/src/cli/mcp_client_file.rs`
- Modify: `crates/clio-toolhost/src/mcp.rs` (validación de `mcp_propose`: con `catalog`, admite `client_file`, `profile` y `account` solo si la entrada tiene `family`; con `profile`, el servidor se instala como `<entrada>-<perfil>`), `crates/clio-brain/src/cli/mcp_servers.rs` (`Port::install`), `crates/clio-toolhost/src/mcp/remote.rs`
- Test: en `mcp_client_file.rs` y `mcp_servers.rs`

**Interfaces:**
- Consumes: `Remote.family` (Task 3).
- Produces: `remote::family_client_name(family: &str) -> String` = `"mcp-family-{family}-client"`, atado a `mcp:<token host>`; `mcp_client_file::read_google(path: &Path) -> Result<(String, SecretValue), String>` (id y valor `{"id","secret"}` como lo guarda hoy `mcp_login`); `Port::install` con `client_file`: lee, `vault::put(d, &family_client_name(..), "mcp:oauth2.googleapis.com", &v)`, borra el archivo, y pone `client_id` en el manifiesto.

- [ ] **Step 1: Pruebas que fallan:**
  - `reads_an_installed_client` (`{"installed":{"client_id":"1-x.apps.googleusercontent.com","client_secret":"s","token_uri":"https://oauth2.googleapis.com/token"}}` → id correcto).
  - `refuses_a_web_client_without_clios_redirect`, `refuses_a_foreign_token_uri`, `refuses_what_is_not_json`, `refuses_a_path_outside_home_or_not_named_client_secret_*.json`.
  - `install_with_client_file_keeps_the_family_client_and_removes_the_file` (el baúl tiene `mcp-family-google-client`; el archivo no existe; el resultado para el modelo no contiene el secreto).
  - `a_second_member_without_client_file_installs_with_the_kept_client`.
  - `the_kept_client_secret_is_struck_from_what_the_model_sees` (el `Scrubber` del proceso lo tacha si una herramienta lo devuelve).
  - `client_file_with_a_non_family_entry_is_refused` (en `mcp.rs`).
- [ ] **Step 2:** `cargo test -p clio-brain mcp_client_file` y `-p clio-toolhost propose` → FAIL.
- [ ] **Step 3:** Implementar. La ruta se valida en `mcp.rs` (dentro de la home, nombre `client_secret_*.json`); el contenido solo se lee en `install`.
- [ ] **Step 4:** `cargo test -p clio-brain mcp && cargo test -p clio-toolhost` → PASS.
- [ ] **Step 5:** Commit `feat(mcp): client_file guarda el cliente de Google en el baúl sin pasar por el modelo`.

### Task 5: Un inicio de sesión para la familia

**Files:**
- Modify: `crates/clio-brain/src/cli/mcp_login.rs` (`oauth`, `open`, `logout`/quitar), `crates/clio-brain/src/cli/mcp_servers.rs` (quitar un miembro)
- Test: en `mcp_login.rs` (con el `SEAM` del puente y el `startAs` de prueba)

**Interfaces:**
- Consumes: `family_client_name` (Task 4), `Remote.{family,scopes,authorize_params}` (Task 3), `oauth.scopes` / `oauth.authorize_params` del puente (Task 2).
- Produces: `fn family_members(d: &Dirs, family: &str, profile: Option<&str>) -> Vec<Manifest>` (instalados de esa familia y ese perfil; el login de un perfil nunca toca otro); `login_hint` = `account` del perfil; en `oauth()`, el cliente es: el dado → el de este servidor → el de la familia; los scopes enviados son la unión ordenada de los `scopes` de los miembros; tras el token, `keep("access"|"refresh"|"client")` para cada miembro (cada access atado a su host) y `set_on_by` a cada uno.

- [ ] **Step 1: Pruebas que fallan:**
  - `two_profiles_sign_in_apart_and_keep_their_own_tokens` (trabajo y personal: dos logins, tokens distintos, `login_hint` de cada uno).
  - `one_sign_in_turns_on_every_family_member` (dos miembros en «needs sign-in» → un login → los dos con tokens y encendidos).
  - `the_family_sign_in_asks_the_union_of_scopes_and_offline` (la primera línea de `sign-in` lleva `oauth.scopes` = unión y `authorize_params.access_type == "offline"`).
  - `a_turn_that_added_three_members_opens_one_sign_in`.
  - `a_refused_refresh_puts_each_member_back_to_needs_sign_in`.
  - `removing_one_member_forgets_its_tokens_and_keeps_the_family_client`; `removing_the_last_member_forgets_the_family_client` (y llama `revoke` en `https://oauth2.googleapis.com/revoke` vía el puente, host aprobado).
- [ ] **Step 2:** `cargo test -p clio-brain mcp_login` → FAIL.
- [ ] **Step 3:** Implementar.
- [ ] **Step 4:** `cargo test -p clio-brain` → PASS.
- [ ] **Step 5:** Commit `feat(mcp): un inicio de sesión de Google para toda la familia`.

### Task 6: Lo que sabe el modelo, y el archivo que no puede leer

**Files:**
- Modify: `adapters/pi/extensions/clio-guard/index.ts` (descripción y parámetro `client_file` de `mcp_propose`; `read` y `bash` rechazan rutas cuyo nombre empieza por `client_secret_` y termina en `.json`), `skills/mcp-installer/SKILL.md` (sección «Google»), `docs/usage.md`, `docs/security.md` (fila nueva S-xx)
- Test: pruebas del guard (`adapters/pi/extensions/clio-guard` test existente), `crates/clio-brain/tests/pi_chat.rs` si el guard se prueba ahí

- [ ] **Step 1: Pruebas que fallan:** `read` de `~/Downloads/client_secret_1.json` → rechazado con texto que dice que Clio lo lee sola con `client_file`; `bash` `cat ~/Downloads/client_secret_1.json` → rechazado; `mcp_propose` admite `client_file` (string).
- [ ] **Step 2:** Correr las pruebas del guard → FAIL.
- [ ] **Step 3:** Implementar. La descripción de `mcp_propose` dice la dirección de retorno; la skill lista los pasos de Google del spec (proyecto, APIs y sus MCP, consentimiento Internal/External publicada, cliente Desktop con «Use this client for an AI-powered agent» marcada (sin ella los MCP responden 401), descargar sin capturar el diálogo, un perfil por cuenta (`profile`, `account`), `mcp_propose {catalog, reason, client_file}` para el primero y `{catalog, reason}` para los demás), y qué decirle a la persona en cada caso que Clio no puede resolver (términos de Google Cloud, teléfono, administrador de Workspace que lo prohíbe, aviso de app no verificada, sin extensión). Límite documentado en `security.md`: un comodín en `bash` (`cat ~/Downloads/*`) no se detecta.
- [ ] **Step 4:** Pruebas del guard y `cargo test -p clio-brain --test pi_chat` → PASS.
- [ ] **Step 5:** Commit `feat(guard): Clio conecta Google sola — skill, client_file y el JSON protegido`.

### Task 7: De punta a punta con la cuenta de Iván

- [ ] **Step 1:** `just install`; en un chat de Clio: «conecta mi Google». Clio hace todo; Iván da un «Permitir».
- [ ] **Step 2:** `clio mcp list`: los siete encendidos. Una llamada de lectura en Gmail y Calendar desde el chat.
- [ ] **Step 3:** Anotar en el spec lo que hubo que ajustar. PR con `cargo fmt --check`, `clippy -D warnings`, `cargo test --workspace`, `node --test` del puente.
