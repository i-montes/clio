# Clio autónoma 8 — El panel: plan de implementación

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `Ctrl-T` abre y cierra, a la derecha del chat, una columna que muestra de un vistazo el contexto y el gasto, la lista de tareas, lo que corre en segundo plano, las decisiones que quedaron a la persona y las sugerencias.

**Architecture:** Un módulo nuevo de la TUI (`panel.rs`) con dos mitades: `load`, que junta los datos de disco en un trabajador (nunca en el dibujo), y `draw`, puro, que pinta un `PanelData` y lo que el chat ya tiene en memoria. El panel no toma el teclado: el compositor sigue activo.

**Tech Stack:** Rust (`clio-brain`), ratatui 0.30, crossterm 0.29.

**Spec:** `docs/superpowers/specs/2026-12-10-clio-autonoma-design.md`, parte 8. No trae regla de seguridad nueva: solo muestra.

**Depende de:** plan 1 (`control::today`), plan 3 (`approvals.kept`), plan 4 (`<data>/away/running.json`), plan 5 (`wakes::list`), plan 7 (`suggest::open`). Cada sección cuyo plan no esté fusionado se deja fuera con su prueba, no se inventa.

## Global Constraints

- **Base:** `main` con `feat/google-sin-persona` y los planes 1 a 7 fusionados. Si falta alguno, parar y preguntarle a Iván qué secciones entran. Las anclas se leyeron en `513e336`: el nombre de la función es el ancla.
- Rama `feat/autonoma-8-panel`. Sin push, PR, fusión ni versión hasta que Iván lo diga.
- Código, comentarios, interfaz y documentos vivos en inglés; plan y commits en español.
- TDD; cada prueba nueva comprobada por mutación; `cargo test --workspace --all-features` y `just check` limpios por tarea. Sin dependencias nuevas, sin `unsafe`.
- Solo se toca `crates/clio-brain/src/cli/tui/` y los documentos. **B** = `crates/clio-brain/src/cli`, **T** = `crates/clio-toolhost/src`.
- El dibujo no lee disco ni bloquea: todo lo que viene de archivos llega por `Bg::Panel`.
- Todo texto que no escribió Clio (títulos de sugerencias, nombres de despertares y servicios, lo que espera) pasa por el saneador de pantalla de la casa antes de pintarse, y se corta al ancho con `…`.
- El panel no cambia nada: no tiene acciones propias. Lo que la persona hace, lo hace con las órdenes de siempre (`/wakes`, `/start N`, las cajas).
- Valores exactos: `PANEL_W = 42`; `PANEL_WIDE = 110`; refresco cada 5 s mientras está abierto; a lo sumo 8 líneas por sección, con `+N more` en la última.

## Review Focus

1. Terminal angosta (menos de 110 columnas) o que se achica con el panel abierto: el panel ocupa el lugar de la conversación, el compositor sigue visible y usable, y nada se desborda ni entra en pánico con 20 columnas.
2. El cajón de sesiones (`Ctrl-S`) y el panel a la vez: caben los dos o gana el cajón; nunca queda la conversación con menos de 16 columnas.
3. Archivos a medio escribir, vacíos o ilegibles (`running.json`, un despertar, `suggestions.json`): la sección dice `—` y las demás se pintan.
4. Listas largas (40 tareas, 12 despertares): 8 líneas y `+N more`; el panel no se desplaza ni roba la rueda del ratón de la conversación.
5. Una caja de aprobación o de pregunta abierta con el panel abierto: la caja se ve entera y `Ctrl-T` no la cierra ni la responde.

---

### Task 1: Los datos del panel

**Files:**
- Create: `B/tui/panel.rs`
- Modify: `B/tui/mod.rs` (declarar el módulo; el trabajador de `Cmd::LoadPanel`), `B/tui/app.rs` (`Cmd::LoadPanel`, `Bg::Panel(PanelData)`)
- Test: en `B/tui/panel.rs`

**Interfaces:**
- Consumes: `control::today(file, now_ms) -> (u64, u64)` (plan 1: gasto en micro-USD y pasos de hoy), `clio_toolhost::wakes::list` (plan 5), `clio_toolhost::suggest::open` (plan 7), `<data>/away/running.json` (plan 4), `services::due_now` y el lector de servicios instalados con su próxima corrida (`B/services.rs`, ~1014), `round` (la hora de la próxima ronda: `round::is_due` y su estado).
- Produces:
  - `pub struct PanelData { pub day_cost_micro_usd: u64, pub day_steps: u64, pub services: Vec<(String, String)>, pub round_next: Option<String>, pub wakes: Vec<(String, String, String)>, pub away: Option<(String, String)>, pub suggestions: Vec<(u32, String)>, pub at_ms: i64 }`: servicios como (nombre, próxima corrida en hora local); despertares como (nombre, hora local, título de su conversación); `away` como (por qué, desde cuándo).
  - `pub fn load(d: &Dirs, now_ms: i64) -> PanelData`: cada fuente por separado; una que falla deja su campo vacío y las demás siguen.

- [ ] **Step 1: Pruebas que fallan**
  - `load_reads_each_source`: con un despertar, una sugerencia, una corrida `away` y gasto de hoy en disco → cada campo lo trae.
  - `a_broken_file_empties_only_its_own_section`: `suggestions.json` con basura → `suggestions` vacío y `wakes` intacto.
  - `nothing_on_disk_is_an_empty_panel`.
  - `wakes_come_soonest_first_and_only_those_waiting`.
- [ ] **Step 2:** `cargo test -p clio-brain --all-features panel` → FAIL.
- [ ] **Step 3:** Implementar `load` y el trabajador (`Cmd::LoadPanel` → `Bg::Panel`).
- [ ] **Step 4:** PASS.
- [ ] **Step 5:** Commit `feat(tui): los datos del panel`.

### Task 2: La tecla, el estado y el refresco

**Files:**
- Modify: `B/tui/keys.rs` (`Act::Panel`; `Ctrl('t')` en las tablas `CHAT` ~886 y `CHAT_RUN` ~938, con ayuda `"Ctrl-T", "panel"`), `B/tui/app.rs` (`App.panel: bool`, `App.panel_data: Option<PanelData>`, `App.panel_at: u64`; `update` ~886 y la rama `Input::Tick` ~904), `B/home.rs` o el archivo de estado de la interfaz que ya guarde preferencias de pantalla (para recordar abierto/cerrado; si no hay ninguno, no se recuerda y se anota en el PR)
- Test: `B/tui/tests_keys.rs` o el archivo de pruebas de teclas que exista, `B/tui/tests_continuous.rs`

**Interfaces:**
- Produces: `Act::Panel` invierte `app.panel`; al abrir emite `Cmd::LoadPanel` en el acto; en `Tick`, con el panel abierto y la pantalla en el chat, emite `Cmd::LoadPanel` cuando pasaron 5000 ms desde `panel_at`; `Bg::Panel(d)` guarda `panel_data`. Cerrado, no hay cargas.

- [ ] **Step 1: Pruebas que fallan**
  - `ctrl_t_opens_and_closes_the_panel_idle_and_mid_turn` (las dos tablas).
  - `ctrl_t_is_free_everywhere_else`: ninguna otra tabla lo usa, y la prueba de la casa que busca teclas repetidas por tabla sigue pasando.
  - `opening_the_panel_loads_at_once_and_then_every_five_seconds`: `Tick` a 4 s → nada; a 5 s → un `Cmd::LoadPanel`.
  - `a_closed_panel_loads_nothing`.
  - `ctrl_t_does_not_touch_an_open_box`: con una caja de aprobación abierta, la caja sigue igual y sin respuesta.
  - `the_composer_keeps_the_keyboard_with_the_panel_open`: escribir con el panel abierto llega al compositor.
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Implementar. La ayuda (`F1`) gana la línea sola por la tabla.
- [ ] **Step 4:** PASS.
- [ ] **Step 5:** Commit `feat(tui): Ctrl-T abre el panel`.

### Task 3: El dibujo

**Files:**
- Modify: `B/tui/panel.rs` (`draw`), `B/tui/chat.rs` (`draw_screen` ~1618: partir `rest` en conversación y panel)
- Test: en `B/tui/panel.rs` con `ratatui::backend::TestBackend`; `B/tui/tests_gallery.rs` (una entrada de galería)

**Interfaces:**
- Consumes: `app.chat` (contexto usado y tope, costo de la sesión, `todo`, `subagents`, `jobs`, `approvals.kept`), `app.panel_data`.
- Produces:
  - `pub const PANEL_W: u16 = 42; pub const PANEL_WIDE: u16 = 110;`
  - `pub fn split(rest: Rect, open: bool) -> (Rect, Rect)`: cerrado → `(rest, Rect::default())`; abierto y `rest.width >= PANEL_WIDE` → conversación a la izquierda y 42 columnas a la derecha; abierto y más angosto → la conversación en cero y el panel con todo el ancho **menos las filas del compositor**, que `draw_screen` sigue pintando abajo.
  - `pub fn draw(f: &mut Frame, area: Rect, app: &App)`: borde izquierdo de una columna; secciones en este orden, cada una con su título en el estilo tenue del tema y `—` cuando está vacía:
    1. `Context` — `<used> / <cap> tokens (NN%)` · `today $X.XX · N steps` · `session $X.XX`.
    2. `Checklist` — cada ítem con `[x]`, `[>]` o `[ ]`; el que está en curso, en el color de acento.
    3. `Background` — subagentes (`sub · <name> · <state>`), trabajos (`job · N running`), `away · <why> · since HH:MM`, despertares (`wake · HH:MM · <name>`), servicios (`svc · <name> · next HH:MM`), ronda (`round · next HH:MM`).
    4. `Decisions left to you` — una línea por ítem de `approvals.kept` (id y lo que es), y si hay cajas esperando, `N waiting`.
    5. `Suggestions` — `N · <title>`, y al pie `/start N`.
  - Si el alto no alcanza, las secciones se cortan desde abajo; `Context` siempre se ve.

- [ ] **Step 1: Pruebas que fallan** (con `TestBackend`, comparando el texto de las celdas)
  - `the_panel_takes_42_columns_on_a_wide_terminal`: 140×40 → la conversación mide 98 y el panel empieza en la columna 98.
  - `on_a_narrow_terminal_the_panel_takes_the_conversations_place_and_the_composer_stays`: 90×30 → la última fila del compositor sigue pintada y el panel ocupa lo demás.
  - `twenty_columns_do_not_panic`: 20×10 y 1×1.
  - `each_section_shows_its_lines`: con datos de ejemplo aparecen `Context`, `[>]` en el ítem en curso, `wake · 13:45 · reunion`, `away · wake w3 · since 13:30`, `Decisions left to you`, `1 · <title>`.
  - `an_empty_section_shows_a_dash`.
  - `a_long_list_ends_in_more`: 12 despertares → 8 líneas y `+4 more`.
  - `outside_text_is_cleaned_and_cut`: un título con `\x1b[31m` y 200 caracteres → sin escape, una línea, termina en `…`.
  - `the_drawer_and_the_panel_leave_the_conversation_sixteen_columns_or_the_panel_waits`: con el cajón abierto en 120 columnas, el panel no se pinta.
  - `tests_gallery.rs`: la entrada `chat with the panel open` (la galería de la casa la recorre).
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Implementar. `draw_screen` llama `panel::split(rest, app.panel)` justo después de apartar el cajón y antes de calcular `cw`.
- [ ] **Step 4:** `cargo test -p clio-brain --all-features` → PASS.
- [ ] **Step 5:** Commit `feat(tui): el panel dibuja contexto, tareas, segundo plano y decisiones`.

### Task 4: Documentos y prueba real

**Files:**
- Modify: `docs/usage.md` (teclas del chat; sección nueva «The panel»), `README.md` (si lista las teclas)

- [ ] **Step 1:** `docs/usage.md`: qué muestra cada sección, de dónde sale cada dato y que el panel no tiene acciones. Cada frase verificada contra el código.
- [ ] **Step 2:** Prueba real con Iván en su terminal: `Ctrl-T` con una lista en curso, un despertar puesto y una sugerencia; achicar la ventana por debajo de 110 columnas; abrir `Ctrl-S` con el panel abierto; confirmar que `Ctrl-T` no choca con su terminal ni con su multiplexor (si choca, la tecla la decide Iván: las libres hoy son G, K, N, O, P, R, X, Y, Z). Anotar en el PR.
- [ ] **Step 3:** `just check && just test` limpios.
- [ ] **Step 4:** Commit `docs: el panel del chat`.
