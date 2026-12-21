# Canales, fase 3: tareas — plan de implementación

> **Para quien lo ejecute:** sale del plan maestro `2026-12-20-canales-y-tareas.md` (decisiones 4 y
> 6, fase 3). Son dos PR: **3a** ahora y **3b** cuando exista `clio-host@31` (lo está haciendo el
> agente de bypass; aquí no se toca `prompts/system`).

**Por qué (Iván, 2026-12-20):** todo lo que pide y toma tiempo, o a lo que hay que volver, debe
quedar como tarea con estado en un tablero único (como Trello o Notion). «Avísame el martes» es una
tarea. Lo que necesita su visto bueno es una tarea en `listo_para_ti`, y en el chat sale como una
tarjeta que se responde ahí mismo, no como una caja que tapa el chat. Hoy nada de esto existe:
`todo_write` es la lista de pasos de un solo proceso, y los despertares y lo apartado son almacenes
separados, cada uno de su conversación.

**Goal:**
- Un almacén de tareas de la plataforma, en el toolhost, con el patrón de los despertares.
- Herramientas `task_add`, `task_update` y `task_list` para el modelo.
- Enlaces automáticos que no dependen de que el modelo se acuerde: `wake_set` y lo apartado.
- Se ven en `clio tasks`, `/tareas`, el panel y `GET /api/tasks`.

**Tech Stack:** Rust (clio-toolhost: `tasks.rs` nuevo, `wake_tools.rs`, `wakes.rs`, `pending.rs`;
clio-brain: CLI, TUI, web), TypeScript (`clio-guard/index.ts`).

## Reglas de siempre (no cambian)

- Responder a Iván en español. Código, commits y PR siguen el repo.
- **TDD con mutación:** cada prueba nueva se escribe antes y se rompe el código a mano para verla
  fallar.
- **Suite completa antes del PR:**
  `CLIO_REQUIRE_JAIL=1 CLIO_REQUIRE_PI=1 cargo test --workspace --all-features`, `cargo fmt
  --check` y `cargo clippy --workspace --all-targets --all-features -- -D warnings`.
- **Un PR por parte** (3a, 3b). Ninguna dependencia nueva. `unsafe` sigue prohibido.
- **El repo es público:** nada describe un agujero sin arreglar.
- **Documentación viva en el mismo PR:** `docs/usage.md`, `docs/security.md` (regla nueva S-89),
  `docs/threat-model.md`. No se tocan planes viejos, ADR, specs ni `prompts/system`.
- **Archivos que tocan otros agentes a la vez:** `tui/app.rs`, `home.rs`, `chat/mod.rs`,
  `runs.rs`, `preprompt.rs`, `wakes.rs` (`rebind`), `ask_person`, `envelope.rs`, `approvals.rs`,
  los prompts. En ellos, cambios de pocas líneas y sin reordenar nada.
- Las versiones las decide Iván.

## Qué se mantiene de la seguridad

1. **El texto de fuera nunca se vuelve tarea sin pasar por el juez.** Título, nota y línea de
   historia van como la nota de `wake_set` (S-82) y la sugerencia (S-85): el limpiador de la bóveda
   (si cambia algo, no se guarda), y en una conversación que leyó texto de fuera, el juez. Si lo
   marca, no se guarda y la conversación queda marcada; si no contesta, o está apagado, no se
   guarda. Una conversación marcada no escribe tareas.
2. **Las tareas son de la conversación de la persona.** Solo existen donde hay despertares
   (`--wakes`): una ronda, una revisión, un subagente, un servicio de agente y `clio run` no las
   tienen. La tarea en sí no autoriza nada: lo apartado sigue esperando su sí en `/pending`.
3. **El modelo no cierra tareas.** Deja `resuelta`; `cerrada` es de la persona (`clio tasks done`,
   `/tareas done`, la página). Una tarea cerrada no se cambia más, ni la reabre un enlace
   automático.
4. **Límites en el código:** 200 abiertas, 40 nuevas en 24 horas (las automáticas cuentan), título
   de 120 caracteres en una línea, nota de 2048, línea de historia de 300, las últimas 50 líneas.
   Las cerradas se borran a los 90 días.

---

## 3a — El almacén, las herramientas, los enlaces y dónde se ven (este PR)

**Rama:** `feat/tareas`.

### 1. Almacén `clio-toolhost/src/tasks.rs`

Copia la forma de `wakes.rs`: `<data>/tasks/t<n>.json` (0600, escrito entero con temporal y
`rename`), `.lock` con `flock` para cada cambio, contador `next` que nunca reutiliza un número.

- `Task {id, title, note, channel ("principal"), state, created_ms, updated_ms, due_ms?, by
  (person|clio), wake?, pending[], ask?, run, log[{at_ms, text}]}`. `ask` (pregunta, opciones,
  recomendación) queda en el formato pero en 3a nadie lo llena.
- `TaskState`: `trabajando`, `listo_para_ti`, `detenida`, `siguiente`, `resuelta`, `cerrada`.
- `add`, `get`, `list`, `update(root, id, now, f)` (rechaza una cerrada), `close(root, id, why,
  now)` para la persona. `add` borra las cerradas de más de 90 días.
- `beside(dir)`: `<data>/tasks` a partir de `<data>/wakes` o `<data>/host`.

**Pruebas (unitarias, en `tasks.rs`):** guardar y leer con su id y 0600; ids que no vuelven aunque
se pierda `next`; las 200 abiertas y las 40 del día; textos largos o vacíos; una cerrada no cambia;
la purga de los 90 días (y un reloj atrás no purga); un id nunca es una ruta; dos hilos a la vez.

### 2. Herramientas `task_add`, `task_update`, `task_list`

- `task_add {title, note?, state?, by?}`: por defecto `trabajando` y `by: person`. No acepta
  `cerrada`.
- `task_update {id, state?, title?, note?, log?}`: no acepta `cerrada`.
- `task_list {state?, channel?, all?}`: todas las conversaciones y canales; sin `all`, solo las
  abiertas.
- Despacho en `lib.rs` junto a `wake_*` (sin candado, porque el juez puede tardar), en
  `ROUND_REFUSED`, en `HOST_GUARD_TOOLS` (`pi/session.rs`) y en `clio-guard/index.ts`
  (`HOST_TOOL_NAMES`, `HOST_USE_WHEN`, `OWN_TOOLS`, `register`).

**Pruebas (`toolhost/tests/tasks.rs`):** una ronda, un hijo y una conversación sin `--wakes` no
las tienen; un secreto en el título no se guarda; con texto de fuera, el juez lee, y lo que marca
no se guarda y marca la conversación; juez mudo o apagado, nada; la lista ve otra conversación; el
modelo no cierra; el registro de acciones lleva el id y el título, nunca la nota.

### 3. Enlaces automáticos

- **`wake_set {…, task?}`:** con `task` pasa esa tarea a `detenida`, con `due_ms` y `wake`; sin
  ella crea una (`by: clio`, título = el nombre del despertar). Si la tarea no se puede crear, el
  despertar queda igual.
- **Al dispararse** (`wakes::settle_as` con `Fired`), la tarea pasa a `trabajando`. Si se descarta
  o se cancela, solo se anota en su historia.
- **Lo apartado** (`pending::save`): un ítem que espera se suma a la tarea abierta más reciente
  de su conversación en `trabajando` o `listo_para_ti`, o crea una («Visto bueno: <herramienta>»,
  sin texto de fuera), y la pasa a `listo_para_ti`. Cuando ya no le queda ninguno esperando, pasa a
  `trabajando` si se aprobó, o a `detenida` si se rechazó, caducó o se cerró sin correr; la que se
  hizo solo para ese ítem queda `resuelta`, para que la persona la cierre.

**Pruebas:** en `toolhost/tests/tasks.rs` (despertar con y sin `task`, disparo, apartar, aprobar y
rechazar) y en `tasks.rs` (las funciones de enlace por separado; una cerrada no se toca).

### 4. Dónde se ven

- **CLI** `clio tasks [list | show <id> | done <id> | cancel <id>]` (`cli/tasks.rs`, como
  `cli/wakes.rs`). `done` y `cancel` cierran la tarea (con «hecha» o «cancelada» en su historia) y
  cancelan su despertar si aún espera.
- **TUI:** `/tasks` (alias `/tareas`) con `done <id>` y `cancel <id>`, y la sección «Tareas» del
  panel (`listo_para_ti` primero).
- **Web:** `GET /api/tasks` y `POST /api/tasks/:id/{done,cancel}`, con la misma sesión y CSRF que
  el resto (S-88).

**Pruebas:** `cli/tasks.rs` (líneas, cerrar cancela el despertar), el comando del TUI en
`tests_commands.rs`, el panel en `panel.rs`, y la API en `web/tests_parts.rs` (pide sesión y
cierra).

### 5. Documentación

`docs/usage.md` (las herramientas, `clio tasks`, `/tareas`, el panel, la API), `docs/security.md`
(S-89) y `docs/threat-model.md`.

---

## 3b — Lo que queda para después (otro PR)

1. **Regla en `clio-host@32`** (o la que siga a la de bypass): todo pedido que toma tiempo o al que
   hay que volver es una tarea; los pasos del trabajo van en `todo_write`; si la persona no da hora,
   Clio escoge una y se la dice; al despertar, revisa lo original. Con su prueba de diferencias en
   `pi/session.rs`.
2. **Red de final de turno:** `Why::TaskMissing` en `tui/onward.rs`, como mucho una vez por turno,
   cuando la persona pidió algo y el turno no tocó ninguna tarea.
3. **La tarjeta en el chat:** lo que espera a la persona sale en línea con los mensajes (pregunta,
   opciones, recomendación; «Aprobar» y «Rechazar», en el TUI el número o `s`/`n`). No tapa el
   chat; si no contesta es «todavía no»; responder en el chat o en el tablero actualiza el otro.
   Aquí se llena `ask`.
4. **Las sugerencias en la lista** (`suggest.rs`), que se vuelven tarea solo si la persona las
   agrega.
5. **Bypass:** lo que no puede hacer solo queda en la tarea como `listo_para_ti`, con las
   decisiones que tomó anotadas.

---

## 3b — Plan exacto (añadido el 2026-12-20, antes de escribir código)

**Rama:** `feat/tareas-3b`, desde `origin/main` (con 3a, PR #269, y bypass, PR #268). Un PR.
Otros agentes cambian a la vez `tui/app.rs`, `tui/mod.rs`, `chat/local.rs` y `chat/mod.rs`
(renovar la sesión) y `memory_link.rs`, `memory_port.rs`, `main.rs` (canal en la memoria): en los
cuatro primeros, cambios de pocas líneas; los otros tres no se tocan.

### 1. La regla en `clio-host@32`

- `prompts/system/clio-host@32.md` = `@31` con `version: 32` y una sección nueva **Tasks** antes de
  **Wakes**: lo que la persona pide y toma tiempo, o a lo que hay que volver (un recordatorio, un
  seguimiento, un trabajo que sigue después de este turno, algo que espera a otra persona), es una
  tarea: `task_add` al empezar, `task_update` mientras avanza; hecha, queda `resuelta` (la cierra
  la persona). Una respuesta rápida no es una tarea. Los pasos de un trabajo van en `todo_write`
  (la tarea es el trabajo; la lista, sus pasos). Clio ya hace sola la tarea de un despertar y la
  de lo apartado: se mira `task_list` y se actualiza esa. Bajo bypass, cada decisión que toma sola
  va anotada en la tarea. Un recordatorio sin hora: Clio escoge una sensata y la dice en una línea.
  Al dispararse un despertar, revisa otra vez la fuente original (el correo, la página, el
  archivo) antes de actuar.
- `pi/session.rs`: `HOST_PROMPT_NAME`/`HOST_PROMPT` a `@32`; la prueba de `@31` lee el archivo
  (como pasó con `@30`) y una prueba nueva `the_host_prompt_32_makes_long_work_a_task`: `@32` sin
  la sección (`replacen` exacto) y con `version: 31` es `@31`. `tests/words.rs` lee `@32`.
  `scripts/check-prompts.py --update` añade `@32` a `prompts/MANIFEST.json`.

### 2. La red del final del turno: `Why::TaskMissing`

- `chat/mod.rs`: variante `Why::TaskMissing` (una línea y su doc).
- `pi/preprompt.rs`: `TASK_MISSING_ASK`, palabras fijas que no citan nada del turno (S-55): si lo
  que la persona pidió toma tiempo o hay que volver a ello y ninguna tarea lo tiene, regístralo con
  `task_add` (o actualiza la que ya lo tiene, `task_list`); si fue una respuesta rápida, nada; no
  empieces nada nuevo y di como mucho una línea. Prueba `the_task_missing_request_is_fixed`.
- `chat/local.rs` (dos líneas): `onward_fits(TaskMissing, kept)` = `kept.is_none()`, y el turno lleva
  `TASK_MISSING_ASK`.
- `tui/onward.rs`:
  - `Onward.person`: el turno que se asienta empezó con un mensaje de la persona (`Onward::after`
    lo pone; `arm` lo consume, así que vale una sola vez por mensaje).
  - **Heurística** (`untracked`): el turno no tocó ninguna herramienta de tareas (`task_*`) ni
    `wake_set` (que ya hace o enlaza su tarea), y además usó `todo_write` (un trabajo de 3 pasos o
    más), `subagent`, `job_output`/`job_stop` (un comando en segundo plano), o hizo
    `TASK_CALLS = 8` llamadas o más. Lo apartado ya hace su tarea (3a), así que no cuenta.
  - `arm`: con `person`, en modo host (`app.host`: solo ahí hay tareas), sin stop, sin abortar, sin
    errores, sin pregunta en el último texto y sin tope del chat, y con `untracked`, arma
    `TaskMissing` (antes que `Checklist`: la lista abierta se retoma en el turno siguiente). Nunca
    en `next` (el que usa `away`): los turnos sin nadie no la tienen.
  - Notas: `note_task` («Clio anota en el tablero lo que quedó pendiente») y su `stopped_text`.
- **Pruebas** (`onward.rs`): un turno de la persona con `todo_write` y sin tareas arma
  `TaskMissing` una vez y el siguiente ya no; con `task_add` o `wake_set`, nada; con 8 llamadas sí,
  con 7 no; un turno de despertar o de Clio, nada; fuera de modo host, nada; un stop de la persona,
  una pregunta o un tope, nada. Mutación: quitar el consumo de `person` hace que se repita.

### 3. La tarjeta en el chat

- **Lo que cambia:** un `Confirm` de `Action::Approve` ya no va a `app.confirm` (la caja donde
  estaba el compositor) sino a `Approvals.card` (`tui/approvals.rs`). Lo que pide se escribe entero
  en el chat como hasta hoy (`to_chat`, S-36) y debajo, en el mismo `Item::Detail`, las opciones
  numeradas (`1 Aprobar · …`, `2 Sí, y durante 4 h …` donde se abre ventana, `3 Rechazar`) y cómo se
  responde. No tapa nada: el compositor sigue escribiendo y la tarjeta no cuenta en `chat_waits`.
- **Cómo se responde** (`chat.rs::send`, `approvals::card_reply`): un mensaje que es exactamente el
  número de una opción, `s`/`y` (sí) o `n` (no) responde la tarjeta en vez de salir al modelo
  (`Cmd::ChatAnswer`/`ChatAnswers`, el mismo camino de siempre).
- **El segundo de calma se mantiene** (`approvals::typed`, desde `chat::key`): la respuesta cuenta
  solo si empezó a escribirse en el compositor vacío cuando la tarjeta ya llevaba `QUIET_MS` en
  pantalla. Si no, no responde ni sale: se borra y se avisa «escríbela otra vez». Un pegado nunca
  responde.
- **Una sola tarjeta** con todo lo que espera (como la caja): cada revisión manda todo lo que espera
  de la conversación (`offer`); si el conjunto cambió, la tarjeta se vuelve a escribir entera; si es
  el mismo, nada. Si una revisión no encuentra nada esperando (se respondió en `/pending`, en
  `clio approve` o en la página), la tarjeta se quita con una nota. Con tarjeta, la revisión se
  repite cada 30 s (`CARD_RECHECK_MS`) en vez de cada 10 min.
- **Bajo bypass** (`tui/mod.rs`, pocas líneas): `note_under_bypass` deja en la nota solo los
  secretos (que siguen yendo a su propia caja de secreto fuera de bypass, y a `/pending` bajo
  bypass); lo demás va a `offer` y sale como tarjeta, cada ítem con «bypass te lo deja a ti: …».
  Como la tarjeta no detiene a Clio, `holds_box`/`held`/`release_box` sobran y se quitan.
- `/pending` (`commands.rs`): elegir un ítem lo muestra como tarjeta.
- Lo que no cambia: las preguntas de Clio (`ask_person`), los secretos, la confirmación de un
  servidor MCP y la caja de `/bypass on` siguen siendo cajas con su segundo de calma.
- **Pruebas** (`approvals.rs`, y se reescriben las que esperaban la caja): la tarjeta sale en el chat
  con todo el ítem y sus opciones, sin caja y con el compositor libre; `s` tras el segundo aprueba,
  `n` rechaza, `2` abre ventana solo donde se ofrece; una respuesta empezada antes del segundo no
  responde ni sale; un texto que no es respuesta («sí, pero…») sale al modelo; un pegado no
  responde; bajo bypass, tarjeta y no caja, y el secreto sigue en la nota; lo respondido en otro
  sitio quita la tarjeta; el mismo conjunto no la repite.

### 4. `ask` de la tarea

`tasks::pending_saved`: mientras la tarea tiene ítems esperando, `ask = {question: "<ids> wait for your
yes: approve or reject them in the chat's card or in /pending", options: [approve, reject],
recommended: ""}` (palabras fijas de la plataforma, en inglés como la historia, sin nada del ítem:
el ítem entero solo se ve donde se aprueba, S-36); sin ítems, `ask = None`. `clio tasks show` y
`/api/tasks` lo muestran. No hay recomendación de Clio para lo apartado: el ítem no la trae y
escribirla sería texto del modelo junto a lo que se aprueba. Prueba en `tasks.rs` y en
`toolhost/tests/host.rs`.

### 5. Las sugerencias en la lista

`cli/tasks.rs`: `lines` y `/tasks` añaden, después de las tareas, «Sugerencias (no son tareas: /start
N la empieza)» con `N · título — por qué`; `/api/tasks` añade `suggestions: [{id, title, why}]`
(limpios). Una sugerencia se vuelve tarea solo si la persona la empieza (`/start N` y la envía): es
su mensaje, y la regla de `@32` (y la red) la registran. Pruebas en `cli/tasks.rs` y
`web/tests_parts.rs`.

### 6. Documentación

`docs/usage.md` (tarjeta, regla, red, sugerencias en la lista), `docs/security.md` (S-36, S-55,
S-72, S-89) y `docs/threat-model.md`.

### Fuera de este PR

La web (fase 6). El inicio de sesión de un MCP bajo bypass (pregunta abierta para Iván).
