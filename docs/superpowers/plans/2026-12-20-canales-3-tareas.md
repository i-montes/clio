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
