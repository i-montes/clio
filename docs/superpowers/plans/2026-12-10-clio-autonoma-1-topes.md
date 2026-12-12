# Clio autónoma 1 — El gasto se cuenta, no corta: plan de implementación

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Los topes de costo por turno y por día quedan apagados de fábrica (0 = sin tope); el gasto se sigue contando y se ve; un tope que la persona escriba sigue cortando.

**Architecture:** `Limits` cambia sus valores de fábrica a 0 y un solo ayudante traduce 0 a «sin tope» donde se arman `Budget` y `DayBudget`. `clio update` migra una vez los valores de fábrica viejos de un `config.json` existente. `/usage` muestra lo contado en el día.

**Tech Stack:** Rust (`clio-brain`).

**Spec:** `docs/superpowers/specs/2026-12-10-clio-autonoma-design.md`, parte 1. Léelo entero antes de empezar.

## Global Constraints

- **Base:** `main` con `feat/google-sin-persona` ya fusionada (de ahí vienen S-79 y las entradas de Google). Si no lo está, parar y preguntarle a Iván. Las anclas de este plan se leyeron en `513e336`.
- Rama `feat/autonoma-1-topes` desde `main`. Sin push, PR, fusión ni cambio de versión hasta que Iván lo diga.
- Código, comentarios, textos de interfaz, prompts y documentos vivos en inglés; este plan y los commits en español (`feat(limits): …`).
- TDD: la prueba primero y se la ve fallar; cada prueba nueva se comprueba por mutación (se rompe el código a mano, la prueba cae, se restaura).
- `cargo test --workspace --all-features` y `just check` limpios al cerrar cada tarea. Sin dependencias nuevas, sin `unsafe`.
- No se tocan `crates/clio-vault`, `crates/clio-gateway`, `crates/clio-node`, ningún `Cargo.toml`, `deny.toml` ni `.github/` (los revisa una persona).
- Los números de línea son de `513e336`: el nombre de la función es el ancla; si no coincide, se busca por nombre.
- Cada regla S-xx tocada lleva una prueba con `// S-xx` justo encima del `#[test]`.
- Registros históricos (`docs/specs`, `docs/superpowers`, ADR, `prompts/system/*@N.md` ya publicados) no se editan.
- Valores exactos: fábrica nueva `max_cost_micro_usd = 0`, `day_cost_micro_usd = 0`, `day_steps = 0`; fábrica vieja `100_000`, `3_000_000`, `1000`; `max_steps = 40` y `max_seconds = 600` no cambian; anti-bucle `max_repeats = 4` no cambia.

## Review Focus

1. Un `config.json` con un tope que la persona cambió (p. ej. `max_cost_micro_usd: 250000`): la migración no lo toca y el turno sigue parando en ese valor.
2. Un `config.json` sin la clave `limits`, o ilegible: nada se cae; los valores son los de fábrica nuevos y la migración no escribe nada.
3. Un `host/day.json` de ayer o de hoy con lo gastado por encima del tope viejo: tras la migración el siguiente turno corre.
4. `host/day.json` ilegible con tope 0: el turno corre (un archivo roto no puede cortar cuando no hay tope) y con tope fijado sigue «gastado», como hoy.
5. Sumas cerca de `u64::MAX`: ninguna suma desborda (`saturating_add`).

---

### Task 1: 0 es «sin tope» y es el valor de fábrica

**Files:**
- Modify: `crates/clio-brain/src/cli/home.rs` (`Limits`, `day_cost`, `day_steps`, `Config::default_with` ~629; prueba `the_mode_is_host_by_default…` ~1111)
- Modify: `crates/clio-brain/src/cli/chat/local.rs` (`task_budget` ~660, la construcción de `DayBudget::kept` ~573; prueba `a_prompt_is_a_task_with_the_configured_caps_and_the_builtin_anti_loop` ~4966)
- Modify: `crates/clio-brain/src/control.rs` (`DayBudget::kept`, solo si la prueba 4 lo pide)

**Interfaces:**
- Produces: `pub(crate) fn cap(v: u64) -> u64` en `home.rs`: `0 → u64::MAX`, otro valor igual. Lo usan `task_budget` (costo) y la llamada a `DayBudget::kept` (costo y pasos).

- [ ] **Step 1: Pruebas que fallan**
  - `home.rs`: `// S-47` `the_factory_limits_stop_nothing_for_money_or_day_steps`: `Config::default_with(..).limits` tiene `max_cost_micro_usd == 0`, `day_cost_micro_usd == 0`, `day_steps == 0`, `max_steps == 40`, `max_seconds == 600`; un JSON sin `day_*` se lee con 0 en ambos. Corregir la aserción `(3_000_000, 1000)` de `the_mode_is_host_by_default…` a `(0, 0)`.
  - `home.rs`: `cap_reads_zero_as_no_cap`: `cap(0) == u64::MAX`, `cap(7) == 7`.
  - `local.rs`: `// S-47` `a_zero_cost_cap_never_stops_a_turn`: `task_budget(&Limits{max_cost_micro_usd: 0, ..}).max_cost_micro == u64::MAX`; con `250_000` vale `250_000`.
  - `tests/control.rs`: `// S-47` `a_day_with_no_cap_runs_past_any_spend`: `DayBudget::kept(file, cap(0), cap(0))` sobre un `day.json` de hoy con `spent_micro: 9_000_000` → `Controller::check_limits` devuelve `Ok`. Y `a_broken_day_file_stops_only_under_a_cap`: archivo ilegible, tope `u64::MAX` → `Ok`; tope `3_000_000` → `Err(Stop::…)` del día.
- [ ] **Step 2:** `cargo test -p clio-brain --all-features limits cap day_with_no_cap broken_day_file` → FAIL.
- [ ] **Step 3:** Implementar `cap`, poner los tres valores de fábrica en 0 (`day_cost()`, `day_steps()` y `default_with`) y pasar `cap(..)` en `task_budget` y en la llamada a `DayBudget::kept`. Si la prueba del archivo roto lo pide, en `DayBudget::kept` el estado «gastado» solo se aplica cuando `max_cost_micro != u64::MAX`.
- [ ] **Step 4:** `cargo test -p clio-brain --all-features` → PASS. Las pruebas que fijan topes a mano (`tests/control.rs`, `pi/budget.rs`, `tests/pi_rpc.rs` 313-406, `tests/pi_chat.rs` 588, `tests/attacks.rs` `a_13_…`) deben seguir pasando sin tocarlas: prueban que un tope fijado corta.
- [ ] **Step 5:** Commit `feat(limits): 0 es sin tope y es el valor de fábrica`.

### Task 2: `clio update` migra una vez los topes de fábrica viejos

**Files:**
- Modify: `crates/clio-brain/src/cli/setup/steps.rs` (función nueva y su llamada en el camino de Update/Repair, antes de `Step::Doctor`)
- Modify: `crates/clio-brain/src/cli/setup/questions.rs` (solo se usa `note`)
- Test: `crates/clio-brain/src/cli/setup/tests.rs`

**Interfaces:**
- Consumes: `questions::note(dirs, said)` (`questions.rs:119`); la forma en que `connect::switch_config` (`connect.rs:293`) reescribe `config.json` conservando las demás claves.
- Produces: `pub(crate) fn caps_off(dirs: &Dirs) -> Res<Option<&'static str>>`: `Some(CAPS_OFF_LINE)` cuando cambió algo. `pub const CAPS_OFF_LINE: &str = "spending caps are off now: what is spent is counted (/usage); set limits.* in config.json to bring one back";`

- [ ] **Step 1: Pruebas que fallan** (`tests.rs`):
  - `caps_off_moves_only_the_old_factory_values`: `limits` = `{max_steps:40,max_seconds:600,max_cost_micro_usd:100000}` → queda `max_cost_micro_usd: 0`, lo demás igual, `answers.json` tiene `limits.caps = "off"`, devuelve `Some`.
  - `caps_off_leaves_a_value_the_person_chose`: `max_cost_micro_usd: 250000`, `day_cost_micro_usd: 3000000` → el primero queda, el segundo pasa a 0.
  - `caps_off_runs_once`: con `limits.caps` ya anotado y un valor `100000` vuelto a poner, no cambia nada y devuelve `None`.
  - `caps_off_writes_nothing_without_limits`: `config.json` sin `limits`, o que no es JSON → `Ok(None)`, archivo intacto byte a byte.
  - `caps_off_keeps_the_other_keys`: `jev`, `model`, `workspace` salen iguales.
- [ ] **Step 2:** `cargo test -p clio-brain --all-features caps_off` → FAIL.
- [ ] **Step 3:** Implementar `caps_off`: por cada clave (`max_cost_micro_usd` = 100000, `day_cost_micro_usd` = 3000000, `day_steps` = 1000), si existe con ese valor exacto pasa a 0; si no hubo cambio no se escribe; `note(dirs, vec![("limits.caps", Record{answer:"off"…})])` siempre que la clave no esté anotada y el archivo se leyó. Llamarla en Update/Repair e imprimir la línea con el estilo de las notas del setup.
- [ ] **Step 4:** `cargo test -p clio-brain --all-features` → PASS.
- [ ] **Step 5:** Commit `feat(update): los topes de fábrica viejos se apagan una vez`.

### Task 3: `/usage` dice lo contado hoy

**Files:**
- Modify: `crates/clio-brain/src/control.rs` (lector del día)
- Modify: `crates/clio-brain/src/cli/tui/meter.rs` (vista de `/usage` ~321)
- Test: `crates/clio-brain/src/cli/tui/tests_views.rs`, `crates/clio-brain/tests/control.rs`

**Interfaces:**
- Produces: `pub fn today(file: &Path, now_ms: i64) -> (u64, u64)` en `control.rs`: micro-USD y pasos del día UTC de `now_ms` según `host/day.json`; `(0, 0)` si el archivo no existe, es de otro día o no se lee. La parte 8 (panel) usa la misma función.

- [ ] **Step 1: Pruebas que fallan**
  - `control.rs` (tests): `today_reads_the_day_and_nothing_of_another_day`: archivo de hoy con 1 250 000 y 37 → `(1_250_000, 37)`; el mismo archivo leído con `now_ms` del día siguiente → `(0, 0)`; sin archivo → `(0, 0)`.
  - `tests_views.rs`: `usage_shows_the_day_and_says_when_there_is_no_cap`: con `day = (1_250_000, 37)` y topes 0 la vista contiene `today: $1.25 · 37 steps · no limit`; con `day_cost_micro_usd: 3_000_000` contiene `of $3.00`.
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Implementar `today` y la línea en la vista (el formato de dinero es el que ya usa `meter.rs`; `no limit` es la palabra que ya imprime `some`, `meter.rs:295`).
- [ ] **Step 4:** PASS.
- [ ] **Step 5:** Commit `feat(usage): lo contado en el día`.

### Task 4: La regla, los documentos y la batería

**Files:**
- Modify: `docs/security.md` (fila S-47 ~137 y las líneas de la batería que citan el tope diario), `docs/usage.md` (~518, ~690, ~827 y «When a cap stops a turn»), `docs/open-decisions.md` (~58), `README.md` si nombra los topes
- Modify: `crates/clio-brain/src/control.rs` (prueba `every_stop_says_which_cap_and_what_to_say` ~500, solo si cambia un texto)

- [ ] **Step 1:** Reescribir la fila S-47: lo que se cuenta siempre; un tope que la persona fija en `limits.*` es duro; de fábrica no hay tope de dinero ni de pasos al día; la quinta llamada idéntica para siempre; los topes propios de ronda, revisor, subagentes y servicios de agente no cambian. La columna de pruebas nombra las de las tareas 1 a 3.
- [ ] **Step 2:** Corregir en `docs/usage.md` cada frase que diga «3,000,000 by default», «1000», «0.10 USD per task» o «A budget per day»: verificar cada una contra el código antes de escribirla.
- [ ] **Step 3:** `scripts/rule-coverage.sh` y `cargo test -p clio-attacks -p clio-brain --test attacks --locked` → limpios (los casos 13, 22, 27, 28, 29, 47, 48, 50, 61, 82 y 83 fijan sus topes y no cambian).
- [ ] **Step 4:** `just check && just test` → limpio.
- [ ] **Step 5:** Commit `docs: S-47 dice que se cuenta y no corta`.
