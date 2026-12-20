# Canales 2: bypass sin preguntas — plan de implementación

> Fase 2 del plan maestro `2026-12-20-canales-y-tareas.md` (decisión 6). Un solo PR, rama
> `feat/bypass-sin-preguntas`.

**Por qué (Iván, 2026-12-20):** «cuando está en el modo bypass lo que yo espero es que no me haga
absolutamente ninguna pregunta, ninguna». Aprobado el mismo día: lo que bypass no puede hacer solo
(un secreto, un inicio de sesión, enviar o gastar en su nombre) queda esperando sin preguntar, y
Clio sigue con lo demás.

**Hoy:**
- `ask_person` (`adapters/pi/extensions/clio-guard/index.ts`) solo mira `CLIO_GUARD_PERSON`, fijo al
  abrir la sesión. Bypass nunca llega ahí: con bypass encendido abre su caja igual.
- El texto de bypass dice que «una pregunta» sigue siendo de la persona: `BYPASS_ON`
  (`pi/envelope.rs`), `clio-host@30.md` (línea de las cuatro clases de acción) y `BYPASS_KEEPS`
  (`cli/pending.rs`, «las preguntas de la propia Clio»). La caja de `/bypass on` dice lo contrario
  («Clio no te pregunta nada»).
- Al final del turno, lo que bypass deja a la persona abre la caja de aprobación
  (`tui/mod.rs::offer` → `approvals::offer_box`), y un secreto abre su propia caja.
- La habilidad `first-day` pregunta paso a paso aunque bypass esté encendido.

**Goal:**
- Con bypass encendido, Clio no le hace ninguna pregunta a la persona: ni `ask_person`, ni la caja
  de lo apartado, ni la de un secreto, ni el primer día.
- Lo que espera a la persona sale una sola vez en una nota de una línea por ítem
  («Decisiones que te quedan (N):») y se responde con `/pending` cuando ella quiera. Las tareas
  (fase 3) y la tarjeta en el chat (fase 3) lo recogerán después.

## Reglas de siempre

Las de `2026-12-17-aprobar-sin-estorbar.md`: TDD con mutación, suite completa
(`CLIO_REQUIRE_JAIL=1 CLIO_REQUIRE_PI=1 cargo test --workspace --all-features`, `cargo fmt
--check`, `cargo clippy --workspace --all-targets --all-features -- -D warnings`, `npm run check`
en `adapters/pi`), ninguna dependencia nueva, sin `unsafe`, repo público, versiones de Iván. Los
prompts publicados no se tocan: se publica uno nuevo con su prueba de diferencias.

Otros agentes cambian a la vez `preprompt.rs`, `envelope.rs` (rotación), `home.rs`, `tui/app.rs`
y la web: aquí esos archivos se tocan lo mínimo.

## Qué se mantiene de la seguridad

1. **No preguntar nunca concede nada.** `ask_person` respondido «decide tú» no aprueba ningún acto:
   lo que esperaba sigue esperando (S-72 no cambia qué responde bypass).
2. **Un secreto lo escribe solo la persona** (S-36). Con bypass no se abre su caja; queda esperando
   y se responde con `/pending`.
3. **Nada se esconde** (ataque 102): la nota nombra 20 y dice cuántos más y dónde (`/pending`).
4. **La consulta de bypass es de solo lectura.** La nueva operación del tool host solo dice si
   bypass actúa aquí (`bypass_here`: ni revisión, ni hijo, ni ronda, juez encendido); no cambia
   nada y no la puede encender nadie.

## Tarea única — Bypass sin preguntas

1. **El tool host dice si bypass está encendido** (`crates/clio-toolhost/src/lib.rs`): operación
   interna `bypass`, en el `match` que no toma el candado de uno-a-la-vez, que responde
   `data: {"bypass": bool}` con `bypass_here(state)` (`false` sin modo host).
   - Prueba (`crates/clio-toolhost/tests/grant.rs`): apagado → `false`; `grant::bypass_on` →
     `true`; con el juez apagado → `false`.
2. **`ask_person` lo pregunta en cada llamada** (`index.ts`): con persona y UI, antes de preguntar
   llama a `host("bypass", …)`; si es `true` responde `NOBODY`. Si el tool host falla, pregunta
   como antes (preguntar nunca es menos seguro). Su `promptGuidelines` dice que bajo bypass no
   pregunta.
   - Prueba e2e (`crates/clio-brain/tests/pi_chat.rs`): chat en modo host con el juez falso y
     bypass encendido; el modelo llama `ask_person`; el turno termina solo (sin caja) y el modelo
     recibe `NOBODY`. Mutación: quitar la consulta deja la pregunta en pantalla y el turno no
     termina.
3. **Prompt `clio-host@31`** (copia de `@30`, `session.rs` lo usa): en la línea de `ask_person`
   «bajo bypass no pregunta»; en la de las cuatro clases, «Only a secret, a question, …» pierde «a
   question», se añade «Under bypass you ask the person nothing: …» y la caja del final del turno
   pasa a ser solo sin bypass. `clio-agent@32` no cambia: en modo copia no hay bypass.
   - Prueba de diferencias `@31` contra `@30` (los `replacen` exactos), y los tests que fijan el
     nombre pasan a `@31`. `tests/words.rs` lee `@31`.
4. **`BYPASS_ON`** (`pi/envelope.rs`, una línea): fuera «a question» de lo que sigue siendo de la
   persona, y la frase de no preguntar. Prueba en `bypass_names_everything_that_still_waits`.
5. **`BYPASS_KEEPS`** (`cli/pending.rs`, es y en): «Lo que te sigue esperando, sin preguntarte…»;
   sin «las preguntas de la propia Clio». Se ajustan `tests_ask.rs` y `web/tests_status.rs`.
6. **Sin caja al final del turno** (`tui/mod.rs`, la revisión `Cmd::CheckApprovals`): con bypass
   encendido, `note_under_bypass` va en lugar de `offer` (que sigue igual para el sí de la persona
   en una caja): no manda `ChatSecrets` ni `ChatAsks`, sino `Bg::BypassNote` con cada ítem (id,
   qué, por qué). El TUI
   (`approvals::bypass_note`) escribe una sola nota por ítem nuevo (`Approvals::noted`) con
   «… /pending las responde» y no abre caja. Un secreto en espera ya no detiene a Clio bajo bypass
   (`chat/local.rs::may_go_on`).
   - Pruebas (`tui/approvals.rs`): bajo bypass, ninguna caja y una nota; el mismo ítem otra vez no
     repite la nota; 100 ítems → una nota con 20 y «… y 80 más: /pending» (ataque 102 reescrito);
     `may_go_on` con un secreto bajo bypass.
7. **`first-day`**: un párrafo nuevo: bajo bypass no pregunta nada, salta lo que necesita una
   respuesta o un inicio de sesión, dice en una línea qué dejó para después y guarda
   `First day: done.`. Prueba en `skills.rs`.
8. **Documentación:** `docs/security.md` S-72 (ya no «the model's question»; `ask_person` responde
   «decide tú»; ninguna caja) y S-55 (la nota en vez de la caja); `docs/usage.md` (bypass);
   `docs/threat-model.md`.

## Fuera de este PR

- El inicio de sesión de un servidor MCP remoto que bypass añadió sigue abriéndose en la pantalla
  de la persona (`open_sign_ins`): es el final de un acto ya aprobado, no una pregunta. Si Iván
  quiere que también espere, va con la fase 3.
- Las decisiones que Clio toma sola quedan dichas en su respuesta; en la tarea, con la fase 3.
