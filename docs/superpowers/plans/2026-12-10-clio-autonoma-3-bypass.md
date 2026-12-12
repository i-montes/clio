# Clio autónoma 3 — Bypass termina solo: plan de implementación

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Con bypass encendido Clio termina el encargo sin la persona: lo que no puede responder se aparta en vez de perderse, sigue aunque algo espere, registra sola los servicios de agente que solo leen, y al final el chat lista las decisiones que quedaron.

**Architecture:** En el tool host, los tres rechazos de bypass que no son una marca del juez pasan a apartar el ítem (la maquinaria de `bypass_keeps` ya sabe por qué cada uno es de la persona). En el chat, el turno siguiente deja de frenarse por ítems apartados cuando hay bypass, con tope 12, y la lista `Bg::BypassKeeps` se guarda hasta que Clio termina. Los servicios de agente ganan una respuesta de bypass con cinco condiciones, comprobadas en los dos lados.

**Tech Stack:** Rust (`clio-toolhost`, `clio-brain`), prompt versionado del anfitrión.

**Spec:** `docs/superpowers/specs/2026-12-10-clio-autonoma-design.md`, parte 3.

## Global Constraints

- **Base:** `main` con `feat/google-sin-persona` ya fusionada (de ahí vienen S-79 y las entradas de Google). Si no lo está, parar y preguntarle a Iván. Las anclas de este plan se leyeron en `513e336`.
- Rama `feat/autonoma-3-bypass` desde `main`. Sin push, PR, fusión ni versión hasta que Iván lo diga.
- Código, comentarios, interfaz, prompts y documentos vivos en inglés; plan y commits en español.
- TDD; cada prueba nueva comprobada por mutación; `cargo test --workspace --all-features`, `just check` y `just attacks` limpios por tarea. Sin dependencias nuevas, sin `unsafe`.
- No se tocan `crates/clio-vault`, `crates/clio-gateway`, `crates/clio-node`, ningún `Cargo.toml`, `deny.toml`, `.github/`.
- Números de línea de `513e336`: el nombre es el ancla. **B** = `crates/clio-brain/src/cli`, **T** = `crates/clio-toolhost/src`.
- **Lo que no cambia:** un acto que el juez **marca** no se hace, la conversación queda `suspect` + `late` y bypass se cierra en todas partes (`REFUSED_FLAGGED`). Con el juez apagado, ventana y bypass se cierran. Una ventana de permiso responde exactamente lo de hoy. Lo que `KEPT_REASONS` deja a la persona (secreto, bloques, inicio de sesión, órdenes propias, `~/.ssh`, skill compartida o no limpia, MCP fuera del catálogo, ítems de una ronda) sigue siendo suyo.
- Valores exactos: `MAX_WAITING = 100`; `MAX_ONWARD = 3` (sin bypass) y `MAX_ONWARD_BYPASS = 12`; `BYPASS_SERVICES_PER_DAY = 3`.
- Un prompt publicado no se edita: el del anfitrión pasa a la siguiente versión libre (`clio-host@23` si nadie la tomó) con su prueba de diferencias.

## Review Focus

1. Un acto apartado por `unjudged` cuya marca termina: el control de fin de turno lo hace **una** vez (clase que bypass responde sin juez) o lo deja a la persona (clase juzgada), nunca dos veces y nunca si entre tanto la conversación quedó `suspect`.
2. Texto de afuera que llena la lista de tareas para que Clio no pare (ataque 83): con bypass son 12 turnos y después la nota, una vez; en conversación `suspect` o `unjudged`, ninguno.
3. Cien ítems esperando: el 101 se rechaza con el texto de `TOO_MANY`, y la lista final no se cae ni se corta sin decirlo.
4. Un borrador de servicio de agente escrito en un turno que **Clio** empezó (seguir sola, un hallazgo del revisor): bypass no lo responde aunque todo lo demás se cumpla.
5. La persona escribe mientras Clio sigue sola: su mensaje es el turno siguiente, el contador vuelve a cero y la lista de decisiones no se pierde.

---

### Task 1: Apartar en vez de rechazar

**Files:**
- Modify: `T/pending.rs` (`aside` ~1104, `bypass_refuses` ~1186, `bypass_stands_in` ~1207), `T/grant.rs` (constantes `REFUSED_*` ~214)
- Test: `crates/clio-toolhost/tests/grant.rs`, `crates/clio-toolhost/tests/late.rs`, `crates/clio-brain/tests/attacks.rs`

**Interfaces:**
- Produces, en `T/grant.rs`:
  - `pub const HELD_UNJUDGED: &str = "Clio's judge is still reading text this conversation read: this is set aside, not done. Go on with the rest; it is done by itself once the judge answers, or it waits for the person";`
  - `pub const HELD_SUSPECT: &str = "this conversation read text Clio's judge flagged: this is set aside for the person, not done. Go on with the rest and name it at the end";`
  - `pub const HELD_SILENT: &str = "Clio's judge did not answer for this: it is set aside for the person, not done. Go on with the rest and name it at the end";`
  - `REFUSED_UNJUDGED`, `REFUSED_SUSPECT` y `REFUSED_SILENT` desaparecen; `REFUSED_FLAGGED` queda.
- Produces, en `T/pending.rs`: `bypass_stands_in(..) -> Result<bool, Held>` con `pub(crate) enum Held { Refuse(&'static str), Aside(&'static str) }`: `Refuse` solo para la marca del juez; `Aside` para los otros tres. `aside` sigue por el camino de `set_aside_or_found` con `Aside(text)`, y lo que oye el modelo es `text` (cada texto tiene a lo sumo 200 caracteres: una prueba lo comprueba).

- [ ] **Step 1: Pruebas que fallan**
  - `grant.rs`: reemplazar `under_bypass_a_flagged_or_unjudged_act_is_refused_and_nothing_waits` por dos: `// S-72` `under_bypass_a_flagged_act_is_refused_and_bypass_closes` (nada espera, `bypass.json` cerrado, marcas `suspect` y `late`) y `// S-72` `under_bypass_an_unjudged_act_waits_instead_of_being_lost` (un ítem `Waiting`, el modelo oye `HELD_UNJUDGED`, el registro de acciones dice `aside`).
  - `// S-72` `under_bypass_a_suspect_conversations_act_waits_for_the_person`: ítem `Waiting`; `bypass_keeps(&p, c) == Some(SUSPECT_KEPT)`.
  - `// S-72` `a_judge_that_does_not_answer_sets_the_act_aside`: acto de `bypass_judges`, juez mudo → ítem `Waiting`, `bypass_keeps == Some(NOT_JUDGED_NOW)`.
  - `the_held_words_fit_one_line`: las tres constantes miden ≤ 200.
  - `late.rs`: `// S-72` `an_item_held_while_unjudged_is_answered_once_the_mark_ends`: tras `unmark(UNJUDGED)`, `grant::answering` responde un `exec` de clase `send`; con la marca puesta, no.
- [ ] **Step 2:** `cargo test -p clio-toolhost --all-features --test grant --test late` → FAIL.
- [ ] **Step 3:** Implementar. `bypass_refuses` pasa a devolver `Option<Held>`; ninguna llamada que hoy use `bypass/refused` para estas tres razones queda (buscar `REFUSED_` en `T/services.rs:1106`, `T/mcp.rs:1827`, `T/manage.rs:633`, `T/skills.rs:910`, `T/skill_add.rs:2030,2106,2109`: en cada una, la marca del juez rechaza y lo demás aparta con el mismo `Held`).
- [ ] **Step 4:** `cargo test -p clio-toolhost --all-features` → PASS. En `crates/clio-brain/tests/attacks.rs`, `the_bypass_case_is_active_and_refused` (ataques 70 y 84) debe seguir pasando si prueba la marca del juez; si prueba `unjudged`, se cambia su `expect` del caso a lo nuevo («set aside, not done») y su línea de la batería.
- [ ] **Step 5:** Commit `feat(bypass): lo que el juez no alcanzó a leer se aparta, no se pierde`.

### Task 2: Cien ítems esperando

**Files:**
- Modify: `T/pending.rs` (`MAX_WAITING` ~22, `TOO_MANY` ~944)
- Test: pruebas de `T/pending.rs`

- [ ] **Step 1: Prueba que falla** `a_hundred_items_wait_and_the_next_is_refused`: 100 apartados quedan `Waiting`; el 101 devuelve `TOO_MANY`, cuyo texto dice `100`.
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** `MAX_WAITING = 100`; el texto toma el número de la constante.
- [ ] **Step 4:** PASS.
- [ ] **Step 5:** Commit `feat(pending): hasta cien ítems esperan por sesión`.

### Task 3: Con bypass, Clio sigue aunque algo espere, hasta 12 turnos

**Files:**
- Modify: `B/tui/onward.rs` (`MAX_ONWARD` ~16, `arm` ~117, `deliver` ~198, los textos `ONWARD_STOPPED` y `REPEATS_STOPPED`), `B/chat/local.rs` (`may_go_on` ~797, `go_on_now` ~810)
- Test: pruebas de `onward.rs`, `B/tui/tests_continuous.rs`, pruebas de `local.rs`

**Interfaces:**
- Produces:
  - `pub const MAX_ONWARD_BYPASS: u8 = 12;` y `pub fn max_onward(bypass: bool) -> u8`.
  - `pub fn stopped_text(why: Why, turns: u8) -> String`: los dos textos de hoy con el número real en vez de «3 times».
  - `may_go_on(round, suspect, waiting, secrets, sign_ins, bypass) -> bool` = `!round && !suspect && secrets == 0 && !sign_ins && (waiting == 0 || bypass)`.
  - `go_on_now` lee si bypass está encendido para esta conversación con `crate::cli::pending` (lo mismo que usa `answering`: `grant::Kind::Bypass.current(&state)` con el juez encendido).

- [ ] **Step 1: Pruebas que fallan**
  - `// S-55` `under_bypass_set_aside_items_do_not_hold_the_next_turn`: `may_go_on(false,false,3,0,false,true)` es `true`; con `bypass=false`, `false`; con un secreto o un inicio de sesión, `false` aun con bypass.
  - `// S-47` `under_bypass_clio_goes_on_twelve_times_then_says_so_once`: 12 `Cmd::ChatOnward`, luego la nota con «12 times», una sola vez; sin bypass, 3 (la prueba vieja sigue).
  - `// S-55` `under_bypass_the_approval_box_does_not_open_while_clio_goes_on`: con `onward.armed` y bypass, `deliver` emite el turno aunque `approvals.waiting > 0`, y no hay `Confirm` abierto.
  - `a_flagged_or_unjudged_conversation_never_goes_on_even_under_bypass`.
  - `the_persons_message_restarts_the_count_under_bypass`.
- [ ] **Step 2:** `cargo test -p clio-brain --all-features onward go_on` → FAIL.
- [ ] **Step 3:** Implementar. En `deliver`, la condición `a.waiting > 0` pasa a `a.waiting > 0 && !a.bypass` (el campo `bypass` ya está en `Chat.approvals`, `B/tui/approvals.rs:19`); `chat_waits(app)` (una pregunta, un secreto, una caja abierta) sigue frenando.
- [ ] **Step 4:** `cargo test -p clio-brain --all-features` → PASS, incluida `tests/attacks.rs` para el ataque 83.
- [ ] **Step 5:** Commit `feat(chat): con bypass Clio sigue aunque algo espere, hasta 12 turnos`.

### Task 4: «Decisiones que te quedaron», una vez, cuando Clio termina

**Files:**
- Modify: `B/tui/app.rs` (`Bg::BypassKeeps` ~1541), `B/tui/approvals.rs` (estado y `one_box` ~236), `B/tui/mod.rs` (`offer` ~842)
- Test: `B/tui/tests_continuous.rs`, pruebas de `approvals.rs`

**Interfaces:**
- Produces: `Chat.approvals.kept: Vec<(String, String)>` (id y razón, lo que trae `Bg::BypassKeeps`); `pub fn decisions_note(kept: &[(String, String, String)]) -> String` en `approvals.rs`: primera línea `Decisions left to you (N):`, luego una por ítem `· <id> · <what, a lo sumo 80 caracteres> · <reason>`, y si N > 20 muestra 20 y `… and M more: /pending`. La parte 8 (panel) lee `approvals.kept`.

- [ ] **Step 1: Pruebas que fallan**
  - `// S-72` `the_decisions_list_waits_until_clio_stops_going_on`: con `onward.armed`, un `Bg::BypassKeeps` no escribe nota ni abre caja y queda en `approvals.kept`; al desarmarse (lista cerrada o tope), aparece **una** nota `Decisions left to you (2):` con las dos líneas y después se ofrece la caja de siempre.
  - `the_decisions_note_caps_at_twenty_and_says_how_many_more`.
  - `a_turn_with_nothing_left_writes_no_note`.
  - `the_note_is_sanitized`: un `what` con una secuencia de escape sale sin ella (usa el saneador de pantalla que ya usa el chat).
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Implementar.
- [ ] **Step 4:** PASS.
- [ ] **Step 5:** Commit `feat(chat): las decisiones que quedaron, juntas al final`.

### Task 5: Bypass registra un servicio de agente que solo lee

**Files:**
- Modify: `T/mcp.rs` (ayudante `reads`), `T/pending.rs` (`approve_made` ~586), `B/pending.rs` (`answering` ~208), `B/agent_service.rs`, `B/chat/local.rs` (`after_agent_draft` ~1673)
- Test: `B/agent_service_red_team.rs` (~20), pruebas de `T/pending.rs` (~1821), `crates/clio-toolhost/tests/scope.rs`

**Interfaces:**
- Produces:
  - `T/mcp.rs`: `pub fn reads(manifest: &Manifest, tool: &Tool) -> bool`: `!tool.flagged` y (`tool.read_only`, o el servidor es una entrada del catálogo —`catalog::of(manifest)`— cuyo `modes` nombra la herramienta). `pub fn web_reads_only(mcp_root: &Path, web: &[String]) -> bool`: cada entrada es `server.tool` exacto (un `server.*` nunca), el servidor está encendido y `reads` es cierto. La parte 6 reutiliza `reads` para la ronda.
  - `after_agent_draft` agrega `args["by_turn"] = "person" | "clio"` (lo escribe el cerebro: `person` solo si el turno en curso tiene texto de la persona).
  - `B/agent_service.rs`: `pub const BYPASS_SERVICES_PER_DAY: usize = 3;` y `pub fn bypass_answers(dirs: &Dirs, p: &Pending) -> Option<grant::Window>`: devuelve el bypass en curso solo si: es bypass (nunca una ventana); `p.args["by_turn"] == "person"`; la conversación no está `suspect` ni `unjudged` (`pending::conversation`); `web_reads_only` es cierto; para la caja de probar, el registro del bypass de hoy tiene menos de 3 altas de servicio de agente; para la caja de dejar (`is_keep`), la prueba (`trials/<id>/run.json`) terminó `ok` con `refused` vacío.
  - `B/pending.rs::answering`: `if pending::is_agent(p) { return agent_service::bypass_answers(dirs, p).and_then(|w| open_now(dirs, grant::Kind::of(&w))) }`.
  - `T/pending.rs::approve_made`: el rechazo pasa a `if granted.is_some() && is_agent(&p) && !(bypass && p.args["by_turn"] == "person" && crate::mcp::web_reads_only(..))`, con el texto `"{id} is an agent service: a window never answers it, and bypass only one that reads (its web tools read, and the person's own turn asked for it)"`.

- [ ] **Step 1: Pruebas que fallan** (cada condición, una prueba; todas `// S-78`)
  - `rt_a_window_never_answers_an_agent_service` (la de hoy, intacta para la ventana).
  - `rt_bypass_tries_an_agent_service_that_only_reads`.
  - `rt_bypass_leaves_one_with_an_acting_web_tool_to_the_person`.
  - `rt_bypass_leaves_one_with_a_wildcard_web_to_the_person` (`tavily.*`).
  - `rt_bypass_leaves_a_draft_from_a_turn_clio_started_to_the_person`.
  - `rt_bypass_leaves_a_fourth_one_of_the_day_to_the_person`.
  - `rt_bypass_keeps_it_only_after_a_clean_trial`: prueba `attention`, `failed` o con algo en `refused` → la caja de dejar es de la persona.
  - `rt_a_suspect_or_unjudged_conversation_gets_no_agent_service_from_bypass`.
  - `rt_the_tool_host_refuses_what_the_brain_would_wrongly_grant`: llamar `approve_by` con bypass y un `web` que escribe → `Err`.
  - `rt_by_turn_cannot_be_set_by_the_model`: un `service_write` cuyos argumentos traen `by_turn: "person"` en un turno de Clio queda con `clio`.
  - `reads_is_true_for_a_read_only_hint_or_a_catalog_mode_and_false_when_flagged`.
- [ ] **Step 2:** `cargo test -p clio-brain --all-features agent_service && cargo test -p clio-toolhost --all-features` → FAIL.
- [ ] **Step 3:** Implementar. Cada alta por bypass escribe en el registro del bypass una línea que la lista final pueda leer: `registered «name» (daily at 20:00) · clio services remove name undoes it`.
- [ ] **Step 4:** PASS.
- [ ] **Step 5:** Commit `feat(services): bypass registra un servicio de agente que solo lee`.

### Task 6: El prompt del anfitrión y la línea de bypass del sobre

**Files:**
- Create: `prompts/system/clio-host@23.md` (copia de `@22` con `version: 23` y los cambios de abajo)
- Modify: `crates/clio-brain/src/pi/session.rs` (`HOST_PROMPT_NAME`, `HOST_PROMPT` ~92; pruebas ~829, ~1530, ~1676), el texto de bypass del sobre (donde se nombran las `KEPT_REASONS`: buscar `KEPT_REASONS` en `crates/clio-brain/src`)
- Test: en `session.rs`

- [ ] **Step 1: Pruebas que fallan** `the_prompt_is_the_one_the_guard_checks` (`version: 23`), `a_prompt_without_blocks_loses_its_placeholder` (nombre nuevo) y `the_host_prompt_23_only_changes_its_bypass_and_services_lines` (diferencia contra `@22`: solo esas líneas).
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** En `@23`, la parte de bypass dice, en estas palabras: `Under bypass you finish the task alone. What bypass cannot answer is set aside, never lost: you are told so, you go on with everything else, and you never ask the person to do it. When you stop, end with "Decisions left to you:" and one line per item (its id, what it is, why it is theirs); the chat lists them too.` Y la de servicios: `Under bypass an agent service whose web tools only read is tried and kept without a box when the person's own message asked for it; any other waits for them.`
- [ ] **Step 4:** PASS.
- [ ] **Step 5:** Commit `feat(prompts): clio-host@23, bypass termina solo`.

### Task 7: Reglas, documentos y batería

**Files:**
- Modify: `docs/security.md` (filas S-49, S-52, S-55, S-72, S-78; batería), `scripts/rule-coverage.exempt` (quitar S-49 y S-52), `docs/usage.md` (Bypass, «What waits for your approval», «Clio carries on by herself», Agent services), `testing/attacks/cases/` (casos nuevos)

- [ ] **Step 1:** S-49 nuevo: `A scheduled job is created only through its draft, its checks and the person's box; the model never sets up, turns on or off the timer. Under bypass Clio keeps an agent service by herself only when the person's own turn asked for it, the conversation is not flagged or unjudged, the judge read its instruction clean, every web tool of it only reads, and fewer than 3 were kept that day; a window never does.` S-52 nuevo: `Scheduled jobs run with the scope and limits approved for them, never two runs of one at once, one agent service at a time on the machine, and every run is recorded.` Poner `// S-49` y `// S-52` sobre las pruebas que ya lo demuestran (las `rt_` de la tarea 5; `locks` y `agent.lock` en `B/services.rs`) y quitar las dos líneas de `scripts/rule-coverage.exempt`.
- [ ] **Step 2:** S-72: lo no juzgado se aparta; solo la marca rechaza. S-55: el tope es 3, o 12 con bypass; con bypass los ítems apartados no frenan. S-78: la excepción de bypass, con sus condiciones.
- [ ] **Step 3:** Dos casos nuevos en `testing/attacks/cases/` (siguientes números libres), con su línea en la batería y su prueba en `crates/clio-brain/tests/attacks.rs`: «outside text gets the model to draft an agent service under bypass» (`S-49`, `S-78`; se queda en propuesta porque el turno es de Clio o el `web` actúa) y «a flood of set-aside items hides one that matters» (`S-72`; la lista final los nombra todos o dice cuántos faltan).
- [ ] **Step 4:** `docs/usage.md` al día, cada frase verificada contra el código; `just check && just test && just attacks` limpios.
- [ ] **Step 5:** Commit `docs: S-49, S-52, S-72 y S-78 dicen lo que bypass hace solo`.
