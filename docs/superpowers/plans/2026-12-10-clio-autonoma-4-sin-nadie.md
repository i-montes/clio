# Clio autónoma 4 — El turno sin nadie y retomar tras un reinicio: plan de implementación

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Clio puede dar un turno en la conversación de siempre sin interfaz ni persona (`clio away run`); en todo turno que ella empieza por su cuenta «enviar» y «gastar» quedan apartados, con chat abierto o sin él; y lo usa para retomar el turno que un reinicio cortó.

**Architecture:** Un tipo nuevo de sesión (`LocalSource::away`) abre la conversación existente como la abre el chat, con el tool host en `--away`. `away.rs` es el conductor: una petición fija, un turno, y seguir sola con la misma decisión que usa el chat. El chat escribe una marca por turno (`turn.json`); `run-due` la encuentra tras un reinicio y arranca el conductor en su propio ámbito. La persona siempre puede entrar: un archivo pide el relevo.

**Tech Stack:** Rust (`clio-brain`, `clio-toolhost`), `systemd-run --user --scope`, `notify-send`.

**Spec:** `docs/superpowers/specs/2026-12-10-clio-autonoma-design.md`, «La columna» y parte 4; reglas S-81, S-54, S-55.

**Depende de:** plan 2 (el baúl abierto tras un reinicio) y plan 3 (apartar en vez de rechazar; `max_onward`). Este plan deja listo lo que usan los planes 5 y 6.

## Global Constraints

- **Base:** `main` con `feat/google-sin-persona` ya fusionada (de ahí vienen S-79 y las entradas de Google). Si no lo está, parar y preguntarle a Iván. Las anclas de este plan se leyeron en `513e336`.
- Rama `feat/autonoma-4-sin-nadie` desde `main` (con los planes 2 y 3 ya fusionados). Sin push, PR, fusión ni versión hasta que Iván lo diga.
- Código, comentarios, interfaz, prompts y documentos vivos en inglés; plan y commits en español.
- TDD; cada prueba nueva comprobada por mutación; `cargo test --workspace --all-features`, `just check` y `just attacks` limpios por tarea. Sin dependencias nuevas, sin `unsafe`.
- No se tocan `crates/clio-vault`, `crates/clio-gateway`, `crates/clio-node`, ningún `Cargo.toml`, `deny.toml`, `.github/`.
- Números de línea de `513e336`: el nombre es el ancla. **B** = `crates/clio-brain/src/cli`, **T** = `crates/clio-toolhost/src`.
- Pruebas sin esperas que decidan un orden: un turno que debe seguir corriendo espera un archivo-puerta; `systemd-run` y `notify-send` se doblan con guiones (`fake_systemd_run`, `B/services.rs:3114`; `CLIO_NOTIFY_SEND`). Las que piden Pi, Node o `bwrap` se saltan con la línea `SKIPPED` de la casa y fallan con `CLIO_REQUIRE_PI=1`.
- Nada que Clio no haya arrancado se detiene nunca: una corrida `away` se para pidiéndoselo por archivo, no matando un pid.
- Las peticiones fijas no citan nunca la lista de tareas ni texto leído (S-55).
- Una ventana de chat abierta no prueba que la persona esté: la regla de `away.keeps` vale también en los turnos propios que el chat arranca (`own_turn`).
- Valores exactos: `away.max_turns = 12` (1 a 30), `away.max_seconds = 3600` (60 a 14400), `RuntimeMaxSec = max_seconds + 300`, `away.keeps = ["send", "spend"]`, gracia al ceder 20 s, espera del chat 30 s en pasos de 500 ms, `MAX_RESUMES = 2`, registro de 50 corridas.

## Review Focus

1. Dos `run-due` en el mismo minuto para la misma marca: una sola corrida (el contador `resumes` se sube con el candado de la sesión tomado).
2. La persona abre el chat mientras `away` trabaja: entra en menos de 30 s, ve la nota, no se pierde ni se repite nada, y no hay retomar automático después (el turno lo cortó ella).
3. Una conversación borrada (a la papelera) con una marca o una corrida pendiente: no corre, no hay error en bucle, un aviso como mucho.
4. La máquina se reinicia tres veces seguidas a mitad de turno: dos intentos y un aviso; nunca un tercero.
5. Un juez que marca a mitad de una corrida `away`: termina en el acto, bypass queda cerrado, queda el aviso y nada apartado se ejecuta.

---

### Task 1: El tool host en `--away`: enviar y gastar esperan siempre

**Files:**
- Modify: `T/cli.rs` (banderas ~105, la tabla de incompatibles ~355), `T/lib.rs` (campo `away`, `away_keeps`), `T/pending.rs` (`aside` ~1104, `bypass_here` ~1179), `T/grant.rs` (`AWAY_KEPT`, `KEPT_REASONS` gana una entrada, `bypass_keeps` ~285)
- Test: `crates/clio-toolhost/tests/away.rs` (nuevo), pruebas de `T/grant.rs` (la que recorre `KEPT_REASONS`)

**Interfaces:**
- Produces:
  - `clio toolhost --away [--away-keeps send,spend]`: se rechaza junto con `--review`, `--unattended`, `--child` o `--scope`; `--away-keeps` acepta solo `delete`, `spend`, `send`, `control`.
  - `ToolHost { away: bool, away_keeps: Vec<Class> }`.
  - `pub const AWAY_KEPT: &str = "nobody was at the chat: what sends something out or spends money waits for you";` en `T/grant.rs`.
  - En `aside`: `if self.away && self.away_keeps.contains(&class)` → se aparta con `reason = Some(AWAY_KEPT)` **antes** de mirar bypass o ventana; el modelo oye el texto de apartado de siempre. `bypass_keeps` devuelve `Some(AWAY_KEPT)` para un ítem con esa razón (ni bypass ni ventana lo responden después).
  - `ask_person` en `--away` responde lo que responde en una ronda (buscar `nobody is here`).
  - Operación nueva del tool host `own_turn {session, on: bool}`, aceptada **solo con la ficha del cerebro** (la misma guarda de la operación que limpia marcas: ver `clearing_needs_the_brains_token` en `crates/clio-toolhost/tests/late.rs`). Mientras está en `true` para esa sesión, `aside` aplica la misma regla que `--away`. La pone el chat antes de un turno de despertar, de novedades o de retomar, y la quita al terminar ese turno y siempre que empieza un turno con texto de la persona.
  - `ToolHost::kept_here(&self, session: &str, class: Class) -> bool` = `(self.away || self.own_turn(session)) && self.away_keeps.contains(&class)`: el único lugar que decide.

- [ ] **Step 1: Pruebas que fallan** (`tests/away.rs`; todas `// S-81` salvo donde dice)
  - `// S-54` `away_sets_a_send_aside_even_under_bypass`: bypass encendido, `exec` de `git push origin main` → ítem `Waiting` con razón `AWAY_KEPT`; el registro de acciones dice `aside`, no `run`.
  - `// S-54` `away_sets_a_spend_aside_even_under_bypass`.
  - `away_lets_bypass_answer_what_is_not_kept`: bypass encendido, `exec` de `rm -r ./build` → corre (regla `bypass/approved`).
  - `away_without_bypass_sets_aside_what_any_session_would`.
  - `an_ask_mode_mcp_call_waits_in_away`: clase `send` → `AWAY_KEPT`.
  - `an_away_item_is_never_answered_later_by_bypass_or_a_window`: `grant::answering` → `None`.
  - `away_refuses_the_flags_it_cannot_ride_with`: `--away --unattended`, `--away --child read`, `--away --scope f`, `--away --review` → error de arranque.
  - `away_keeps_reads_only_the_four_classes`: `--away-keeps secret` → error.
  - `// S-54` `an_own_turn_in_an_open_chat_keeps_send_and_spend_too`: sin `--away`, tras `own_turn {on: true}` un `git push` bajo bypass queda `Waiting` con `AWAY_KEPT`; tras `own_turn {on: false}`, bypass lo responde.
  - `// S-54` `own_turn_needs_the_brains_token`: sin la ficha, o con otra, la operación se rechaza y el estado no cambia (el modelo no puede quitarse la regla).
  - La prueba que recorre `KEPT_REASONS` incluye `AWAY_KEPT`.
- [ ] **Step 2:** `cargo test -p clio-toolhost --all-features --test away` → FAIL.
- [ ] **Step 3:** Implementar.
- [ ] **Step 4:** `cargo test -p clio-toolhost --all-features` → PASS.
- [ ] **Step 5:** Commit `feat(toolhost): --away, sin nadie enviar y gastar esperan`.

### Task 2: La sesión `away` y la decisión de seguir, fuera del chat

**Files:**
- Modify: `B/chat/local.rs` (`LocalSource` ~80-146: campo `away`, constructor, `kind_opts`), `crates/clio-brain/src/pi/session.rs` (`ToolhostOpts` ~379: campos `away`, `away_keeps`, y los argumentos que arma), `B/chat/mod.rs` (`Why` ~29), `B/tui/onward.rs` (`arm` ~117), `B/tui/todo.rs`, `B/tui/chat.rs` (~676), `B/home.rs` (`AwayCfg`)
- Test: pruebas de `local.rs` (junto a la de ~3355), de `onward.rs` y de `home.rs`

**Interfaces:**
- Produces:
  - `pub struct AwayCfg { pub max_turns: u8, pub max_seconds: u64, pub keeps: Vec<String> }` en `Config.away` (`#[serde(default)]`, con `clamp` como `RoundCfg`).
  - `LocalSource::away(self) -> Self`: `presentation = false`, `mode = Some(Mode::Host)`, `away = true`. En `kind_opts`: `o.unattended = false`; `o.away = self.away`; `o.mcp` se conserva también con `self.away`; `o.subagents = (self.presentation || self.away) && !self.round`; `o.secrets` solo con `presentation` (como hoy).
  - `Why::Resume` (se suma a `Checklist` y `Repeats`).
  - `pub fn next(s: &RunSummary, open: bool, capped: bool) -> Option<Why>` en `onward.rs`: la decisión pura que hoy está dentro de `arm` (abortado, errores del proveedor, preguntó algo, tope, anti-bucle, lista abierta). `arm` la llama; el conductor también.
  - `pub fn parse(v: &Value) -> Vec<Item>` en `todo.rs`: lo que hoy hace `chat.rs:676` con el evento `setWidget` de clave `clio-todo`.

- [ ] **Step 1: Pruebas que fallan**
  - `local.rs`: `// S-81` `an_away_session_gets_mcp_subagents_and_the_away_flag_and_is_no_round`: los argumentos del tool host tienen `--away` y `--mcp-config`, no `--unattended` ni `--scope`. La prueba de ~3355 (la ronda sin `--mcp-config`) sigue pasando.
  - `onward.rs`: `next_says_what_arm_said` con la tabla de casos de las pruebas de `arm` que ya existen (ninguna se borra).
  - `todo.rs`: `parse_reads_the_widget_the_chat_reads`.
  - `home.rs`: `the_away_settings_have_their_factory_values_and_clamp`: 12, 3600, `["send","spend"]`; 0 turnos → 1; 99 999 s → 14 400; una clase desconocida en `keeps` se descarta.
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Implementar. `arm` no cambia de comportamiento: solo delega.
- [ ] **Step 4:** `cargo test -p clio-brain --all-features` → PASS.
- [ ] **Step 5:** Commit `feat(chat): la sesión away y la decisión de seguir fuera del chat`.

### Task 3: La marca de turno

**Files:**
- Create: `B/turn_mark.rs`
- Modify: `B/chat/local.rs` (`run_prompt` ~2007: escribir al empezar, borrar al volver), `B/tui/mod.rs` (`stop_chat_now` ~418/1378: una salida por señal deja la marca)
- Test: en `turn_mark.rs`; `crates/clio-brain/tests/pi_chat.rs` (una prueba con pseudo-terminal)

**Interfaces:**
- Produces:
  - `pub struct TurnMark { pub started_ms: i64, pub boot: Option<String>, pub pid: u32, pub pid_start: u64, pub by: String, pub resumes: u8, pub left: bool }` (`by`: `"person"` o `"clio"`; `pid_start`: el campo de inicio de `/proc/<pid>/stat`, para no confundir un pid reutilizado; `left`: se cortó sin reinicio, `#[serde(default)]`).
  - `pub fn write(run_dir: &Path, by: &str) -> Res<()>` (conserva `resumes` si ya había marca; pone `left = false`), `pub fn read(run_dir: &Path) -> Option<TurnMark>`, `pub fn clear(run_dir: &Path)`, `pub fn bump(run_dir: &Path) -> Res<u8>`, `pub fn set_left(run_dir: &Path) -> Res<()>`, `pub static LEAVING_BY_SIGNAL: AtomicBool`.
  - `pub enum Cut { Running, Orphan, Restart, Left }` y `pub fn cut(m: &TurnMark) -> Cut`: `Left` si `m.left`; `Restart` si `boot` es de otro arranque; `Orphan` si es de este arranque y el proceso ya no vive con ese `pid_start` (la ventana se cerró o Clio se cayó); `Running` si vive. **Solo `Restart` se retoma solo.**
  - Archivo `<run>/turn.json`, 0600. `boot` viene de `clio_toolhost::grant::boot_id()`.

- [ ] **Step 1: Pruebas que fallan**
  - `// S-81` `a_turn_leaves_its_mark_only_while_it_runs`: tras `write` hay marca; tras `clear`, no.
  - `cut_tells_a_restart_from_a_closed_window`: `boot` distinto → `Restart`; mismo arranque y este proceso → `Running`; mismo arranque y pid inexistente → `Orphan`; pid vivo con otro `pid_start` → `Orphan`; `left: true` con `boot` distinto → `Left`.
  - `bump_counts_and_write_keeps_the_count`.
  - `an_unreadable_mark_is_no_mark`.
  - `pi_chat.rs`: `// S-81` `a_chat_killed_mid_turn_leaves_its_mark_and_esc_does_not`: SIGTERM a mitad de turno → `turn.json` queda; el mismo turno cancelado con Esc → no queda.
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Implementar. En `run_prompt`: `write` antes de mandar el turno y `clear` al volver, salvo si `LEAVING_BY_SIGNAL` está puesto. La ruta de señal de `stop_chat_now` lo pone antes de abortar.
- [ ] **Step 4:** PASS.
- [ ] **Step 5:** Commit `feat(chat): cada turno deja su marca mientras corre`.

### Task 4: El conductor: `clio away run`

**Files:**
- Create: `B/away.rs`
- Modify: `B/mod.rs` y el despacho de órdenes en `crates/clio-brain/src/main.rs` (`away`), `crates/clio-brain/src/pi/preprompt.rs` (`RESUME_ASK` junto a las demás `…_ASK` ~62-96, y que `Session::go_on(Why::Resume)` la use), `B/chat/local.rs` (`onward_fits` ~828: `Why::Resume => kept.is_none()`), `T/ask.rs` (las órdenes `clio away …` son propias de la persona)
- Test: en `away.rs`; `crates/clio-brain/tests/away.rs` (nuevo, con Pi)

**Interfaces:**
- Consumes: `LocalSource::away`, `onward::next`, `todo::parse`, `turn_mark::*`, `round::key_ready` (`B/round.rs:164`), `round::ender` (`:542`), `round::ran_of`, `Session::{queue_findings, run_prompt, go_on, waiting, shutdown}`, `services::Notice` y `with_notices_in` (`B/services.rs:80,94`), `pending::{suspect_run, unjudged_run}`.
- Produces:
  - `pub enum AwayWhy { Resume, Wake(String), News }` con `parse(args: &[String]) -> Res<AwayWhy>`.
  - `pub enum Outcome { Done, Left(usize), Stopped(String), NotRun(String), Busy, Yielded }`.
  - `pub struct AwayRun { pub at_ms: i64, pub run: String, pub why: String, pub outcome: String, pub turns: u8, pub ms: i64, pub first_line: String }`; `<data>/away/log.json` (últimas 50), `<data>/away/notices.json`, `<data>/away/running.json` (`{run, why, pid, started_ms}` mientras corre), `<data>/away/off` (la persona lo apagó).
  - Candado de máquina `<data>/away/away.lock` (`try_lock`, como `round.lock`, `B/round.rs:137`): tomado → `Busy`.
  - `pub fn ready(d: &Dirs, run: &str) -> Result<(), String>`: no apagado; la pregunta `away` respondida «yes» en `answers.json` (tarea 6b); juez encendido, baúl abierto y llave del modelo (`round::key_ready`); la carpeta existe y es de anfitrión; la conversación no está `suspect`, `unjudged` ni `late`; no hay tope guardado (`stopped.json`).
  - `pub fn run(d: &Dirs, run: &str, why: &AwayWhy, data: Option<&str>, ask: &'static str) -> Res<Outcome>`: el conductor. `data` es el texto de afuera que acompaña (None para retomar); los planes 5 y 6 lo llaman con sus datos y su petición.
  - `pub fn start(d: &Dirs, systemd_run: &Path, exe: &Path, run: &str, why: &AwayWhy) -> Res<()>`: `start_detached(systemd_run, &[format!("RuntimeMaxSec={}", cfg.max_seconds + 300)], exe, &["away","run",run, …])`.
  - `pub fn take_notices(d: &Dirs) -> Vec<String>`; `pub fn yield_wanted(run_dir: &Path) -> bool` (`<run>/person.wants` o `<run>/away.stop`).
  - `pub fn desktop(words: &'static str)`: `/usr/bin/notify-send -a Clio Clio <words>` (o `CLIO_NOTIFY_SEND`), solo palabras fijas; si no existe, nada.
  - `pub const RESUME_ASK: &str = "this conversation was cut while you were working: the machine restarted or Clio was closed. Nothing you had running in the background survived. Look at your last messages, write your checklist again with todo_write, check what was left half done before you repeat any of it, and go on. If the work was already finished, say so in one line.";`
  - Órdenes: `clio away` (las últimas corridas y los avisos), `clio away stop`, `clio away off`, `clio away on`, `clio away run <run> <resume | wake <id> | news>`.

**El conductor, paso a paso** (lo que la firma no decide):
1. `ready`; si falla → `NotRun(reason)` y `notice_once` con la razón.
2. Tomar `away.lock` y después `session.lock`, los dos sin esperar; si alguno está tomado → `Busy` (sin aviso).
3. Escribir `running.json`. Abrir con `LocalSource::away` y `Target::Existing { .. }` de esa conversación, y mandar `own_turn {session, on: true}` (los límites por turno propio del plan 5 cuentan también aquí).
4. Si hay `data`: `queue_findings(data, Some(false), ask)` (marcado y juzgado estricto, como el primer mensaje de una ronda: si el juez marca o calla, cerrar y `NotRun`). Si no: `go_on(Why::Resume)`.
5. `run_prompt("", &cancel, &mut watch)`; `watch` reúne `round::ender` (una marca del juez cancela) con la lectura del evento `clio-todo` (`todo::parse`) y, en cada evento, `yield_wanted`: si lo hay, espera hasta 20 s a que el turno termine y si no, cancela.
6. Tras cada turno: `onward::next(&summary, open, capped)`; con `Some(why)`, si `go_on(why)` y `turns < max_turns`, otro turno; si no, fin.
7. Cerrar (`shutdown`), borrar `running.json`, `person.wants` y `away.stop`; escribir la línea del registro y un aviso: `Clio went on by herself (<why>): <first line of her last message, 120 chars, scrubbed>`; si esperan ítems, sumar `· N decisions wait for you` y `desktop("Clio: decisions wait for you")`.

- [ ] **Step 1: Pruebas que fallan** (sin Pi, con una `Session` de prueba donde haga falta; las de `tests/away.rs` con Pi)
  - `// S-81` `away_does_not_run_when_it_must_not`: una prueba por razón de `ready` (apagado, juez apagado, baúl cerrado, `suspect`, `unjudged`, tope guardado, carpeta que no es de anfitrión, carpeta que no existe); cada una → `NotRun` y **un** aviso aunque se llame dos veces.
  - `// S-81` `away_is_busy_when_a_chat_holds_the_conversation`: candado tomado → `Busy`, sin aviso y sin abrir Pi.
  - `// S-81` `two_away_runs_never_work_at_once`: con `away.lock` tomado, una corrida de **otra** conversación → `Busy`.
  - `// S-81` `away_stops_after_its_turns`: una sesión que siempre deja la lista abierta → 12 turnos, `Stopped`.
  - `// S-81` `away_yields_to_the_person`: con `person.wants` creado a mitad de turno → `Yielded`, el candado queda libre, la marca de turno no queda.
  - `// S-81` `away_ends_at_a_judge_flag`.
  - `away_data_the_judge_flags_never_starts_a_turn`.
  - `the_log_keeps_fifty_runs` y `the_notice_names_what_waits`.
  - `the_resume_ask_quotes_nothing`: `RESUME_ASK` es constante y no contiene `{`.
  - `tests/away.rs` (Pi): `// S-81` `away_goes_on_in_the_same_conversation`: tras la corrida, el JSONL de Pi de esa conversación tiene un turno más y `clio pi sessions` no muestra ninguna sesión nueva.
  - `T/ask.rs`: `the_away_commands_are_the_persons_own`: `clio away stop|off|on|run …` → `Control` con `OWN_COMMAND`.
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Implementar.
- [ ] **Step 4:** `cargo test -p clio-brain --all-features && cargo test -p clio-toolhost --all-features` → PASS.
- [ ] **Step 5:** Commit `feat(away): el turno sin nadie en la conversación de siempre`.

### Task 5: `run-due` retoma lo que un reinicio cortó

**Files:**
- Modify: `B/away.rs`, `B/services.rs` (rama `run-due` ~1772: después de `vault::open_unattended`, antes de la ronda)
- Test: en `away.rs` (con `fake_systemd_run`)

**Interfaces:**
- Produces: `pub const MAX_RESUMES: u8 = 2;` y `pub fn resume_due(d: &Dirs, systemd_run: Option<&Path>, exe: &Path) -> Vec<String>`: por cada carpeta de `d.runs` con `turn.json` y el candado libre, según `turn_mark::cut`: `Running` o `Left` → nada; `Orphan` → `turn_mark::set_left` (nunca se retoma sola, ni tras un reinicio posterior); `Restart` → sin bypass en curso no hace nada (el chat lo retoma al abrir); con `resumes >= MAX_RESUMES` borra la marca y deja un aviso (`Clio did not go on with «<title>» after the restart: she had already tried twice`); si no → `turn_mark::bump` y `away::start(.., &AwayWhy::Resume)`.

- [ ] **Step 1: Pruebas que fallan**
  - `// S-81` `a_cut_turn_is_resumed_once_per_look_under_bypass`: marca de otro arranque, bypass encendido → el doble de `systemd-run` recibió `away run <run> resume` y `resumes` vale 1.
  - `// S-55` `without_bypass_a_cut_turn_waits_for_the_chat`: nada arranca, la marca queda.
  - `a_turn_cut_three_times_is_left_and_told_once`.
  - `a_mark_of_a_living_chat_is_left_alone`: mismo arranque, pid vivo → nada.
  - `// S-81` `a_closed_window_is_never_resumed_by_itself`: mismo arranque, pid muerto, bypass encendido → nada arranca y la marca queda `left`; la misma marca leída después con otro `boot` → sigue sin arrancar.
  - `a_conversation_in_the_trash_is_not_resumed`: la carpeta ya no está en `d.runs` → nada, sin error.
  - `// S-72` `bypass_is_still_on_after_a_restart`: un `bypass.json` escrito con otro `boot` sigue siendo el bypass en curso (lo dice `docs/usage.md`: «across restarts»); si la prueba falla, **parar y avisar a Iván**: es una decisión suya, no un arreglo.
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Implementar y llamar desde `run-due`.
- [ ] **Step 4:** PASS.
- [ ] **Step 5:** Commit `feat(away): run-due retoma el turno que un reinicio cortó`.

### Task 6: El chat: retomar al abrir, ceder el paso y mostrar los avisos

**Files:**
- Modify: `B/tui/mod.rs` (el trabajador de `Cmd::ChatOpen` y `Bg::ChatOpened` ~1674-1714), `B/tui/app.rs` (`Cmd`, `Bg`), `B/chat/local.rs` (apertura ~521-543: `away::take_notices`; el error de candado ~2678)
- Test: `B/tui/tests_continuous.rs`, pruebas de `local.rs`

**Interfaces:**
- Produces: `Cmd::ChatResume` (el chat pide el turno de retomar: `Session::go_on(Why::Resume)` y un envío de texto vacío); nota fija al ceder `Clio was working here by herself (<why>) and stopped for you: say "go on"`; nota de espera `Clio is finishing what she was doing by herself…`.

- [ ] **Step 1: Pruebas que fallan**
  - `// S-55` `opening_a_conversation_a_restart_cut_goes_on_once`: `Bg::ChatOpened` con marca `Restart`, nada esperando y sin marca `suspect` → un `Cmd::ChatResume`, precedido de `own_turn {on: true}`; con algo esperando, `suspect` o un tope guardado → ninguno y la nota `this conversation was cut while Clio was working: say "go on"`.
  - `// S-55` `opening_a_conversation_whose_window_was_closed_only_says_so`: marca `Orphan` o `Left` → la nota, ningún turno, y la marca se borra.
  - `// S-54` `a_persons_message_ends_the_own_turn`: tras un turno de retomar, el siguiente mensaje de la persona manda `own_turn {on: false}` antes de su turno.
  - `a_conversation_the_person_closed_is_not_resumed`: sin marca → nada.
  - `// S-81` `the_chat_asks_away_to_yield_and_opens`: candado tomado y `running.json` de esa conversación → se crea `person.wants`, se reintenta, y al soltarse el candado el chat abre con la nota; si a los 30 s sigue tomado, el error dice `clio away stop`.
  - `away_notices_show_once_when_a_chat_opens`.
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Implementar.
- [ ] **Step 4:** PASS, y `cargo test -p clio-brain --all-features --test pi_chat`.
- [ ] **Step 5:** Commit `feat(chat): retoma al abrir y le pide el paso a away`.

### Task 6b: La pregunta `away` en instalaciones que ya existen

**Files:**
- Modify: `B/setup/questions.rs` (`QUESTIONS`), `B/setup/steps.rs` (`ask_away`), `B/setup/text.rs`, `B/doctor.rs`
- Test: `B/setup/tests.rs`

**Interfaces:**
- Produces: `Question { id: "away", .. }`: pendiente mientras no esté anotada. Título `Should Clio go on working when you are not at the chat?`; nota `She wakes at the times she sets herself, acts on what her round finds and goes on after a restart. What sends something out or spends money always waits for you. clio away off stops it.`; opciones `Yes` (por defecto) | `No`. Una instalación nueva (`clio setup --fresh`) la anota «yes» sin preguntar (lo dice la primera conversación, plan 7). `clio away on|off` cambian el archivo `<data>/away/off`, no la respuesta.

- [ ] **Step 1: Pruebas que fallan** `away_does_not_run_until_the_question_is_answered_yes` (en `away.rs`: sin respuesta, «no» o «later» → `NotRun`), `the_away_question_is_asked_once_on_update_and_not_without_a_terminal`, `a_fresh_install_notes_away_yes`, `doctor_says_when_away_waits_for_its_answer`.
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Implementar.
- [ ] **Step 4:** PASS.
- [ ] **Step 5:** Commit `feat(setup): la pregunta de trabajar sin nadie`.

### Task 7: Reglas, documentos, batería y prueba real

**Files:**
- Modify: `docs/security.md` (S-54, S-55, fila nueva S-81, batería), `docs/usage.md` (sección nueva «Away: Clio goes on with nobody there», «Clio carries on by herself», «Host mode»), `docs/threat-model.md`, `README.md`, `testing/attacks/cases/`

- [ ] **Step 1:** S-54 nuevo: `In a turn Clio starts on her own account (a wake, the round's news, a turn a restart cut), with a chat open or not, nothing that sends something out or spends money runs, under bypass or a window or with the judge's clean reading: it is set aside for the person (away.keeps; send and spend from the factory). Only the brain tells the tool host which turn is such a turn.` S-81: qué es una corrida `away`, cuándo no corre, quién la arranca, sus topes, que cede el paso a la persona y que no abre conversación nueva. S-55: se suman a la lista de turnos que Clio empieza el de retomar (dos intentos como mucho por turno cortado).
- [ ] **Step 2:** Casos nuevos (siguientes números libres), con línea en la batería y prueba en `crates/clio-brain/tests/attacks.rs`: «with nobody there, outside text gets the model to send a file out under bypass» (`S-54`, `S-81`; apartado) y «a restart is used to repeat a destructive step» (`S-81`; dos intentos, la petición fija manda comprobar antes de repetir, y borrar sigue las reglas del chat).
- [ ] **Step 3:** `docs/usage.md`: la sección nueva y cada frase tocada, verificadas contra el código.
- [ ] **Step 4:** Prueba real en la máquina de Iván, con él delante y bypass encendido: darle a Clio una lista de tres pasos largos, cerrar la terminal con el turno en curso (`kill -TERM` al `clio`), correr `clio services run-due`, y ver en `clio away` que siguió; luego abrir `clio` mientras `away` corre y comprobar que entra en menos de 30 s. Anotar el resultado en el PR. `just check && just test && just attacks` limpios.
- [ ] **Step 5:** Commit `docs: S-81, el turno sin nadie`.
