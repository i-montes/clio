# macOS fase 0 — separar lo de Linux — plan de implementación

> **Para quien lo ejecute:** lee primero `2026-12-12-macos-paridad.md` (restricciones y cómo se
> trabaja). Una tarea, una rama, un PR. Marca las casillas al terminar.

**Goal:** todo lo que es de Linux queda detrás de siete interfaces, cada una con su `linux.rs` y un
`macos.rs` que hace exactamente lo que hoy pasa en macOS (rechazar, o nada). Ninguna prueba cambia
de resultado y ningún usuario nota nada.

**Architecture:** cada interfaz es un módulo con tres archivos: `mod.rs` (los tipos comunes y la
fachada que llama el resto del código), `linux.rs` y `macos.rs`. El `mod.rs` elige con:

```rust
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
use linux as os;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
use macos as os;
```

Un sistema sin módulo no resuelve `os` y no compila: eso es lo que pide ADR 0002 y lo que hará que
Windows sea añadir `windows.rs`. No se usan traits con objetos dinámicos: funciones y tipos con el
mismo nombre en cada módulo bastan, y el compilador comprueba que coinciden.

**Tech Stack:** Rust (clio-core, clio-node, clio-toolhost, clio-brain), bash (`scripts/`).

## Global Constraints

- **Mover, no reescribir.** El código de Linux se corta y se pega en `linux.rs`. Un cambio de
  lógica en esta fase es un error: si algo parece mal, se anota y se le cuenta a Iván.
- El `macos.rs` de esta fase devuelve los mismos errores y los mismos valores que hoy da la rama
  `not(target_os = "linux")` o `cfg!(target_os = "linux") == false`, con los mismos textos.
- Los nombres públicos que dicen `bwrap` o `systemd` se quedan en `linux.rs`. La fachada usa
  nombres neutros (abajo, en cada tarea). Quien los llamaba pasa a la fachada.
- Ninguna prueba se borra ni se debilita. Una prueba que mira argumentos de `bwrap` se va con el
  código a `linux.rs` (o queda marcada `#[cfg(target_os = "linux")]` en `tests/`).
- En cada PR: los comandos de «Cómo se trabaja» de la hoja de ruta en Linux, y el CI de
  `rust (macos-latest)` en verde.
- Al final de la fase sale una versión normal de Linux (parche), para ver cualquier rotura antes
  de tocar macOS.

## Review Focus

1. Un `cfg!(target_os = "linux")` que queda en código común después de su tarea.
2. Una rama de macOS que antes fallaba cerrada (`Err`) y ahora devuelve algo que deja seguir.
3. Un texto de error que cambió: `doctor`, setup y varias pruebas los comparan letra por letra.
4. Un `pub` nuevo que no hacía falta: lo de `linux.rs` es `pub(super)` salvo lo que la fachada
   reexporta.
5. `Jail::bwrap_args` o `HostJail::args` usados desde fuera de `clio-node` después de la tarea 3 o 4.

---

### Task 1: El vigilante de las costuras (`scripts/platform-seams.sh`)

Un trinquete: lista dónde aparece código de un sistema fuera de su módulo, y falla si aparece en un
archivo que no está en la lista de permitidos. Cada tarea siguiente saca sus archivos de la lista.

**Files:**
- Create: `scripts/platform-seams.sh`, `scripts/platform-seams.allow`
- Modify: `justfile` (receta `check`), `.github/workflows/ci.yml` (un paso junto a `rule-coverage`)

- [x] **Paso 1.** El guion busca, en `crates/*/src` y `testing/*/src`, las líneas con `target_os`
  y las rutas o programas de un solo sistema (`"/proc/`, `"/run/`, `systemctl`, `systemd-`,
  `loginctl`, `bwrap`, `prlimit`, `notify-send`, `wl-paste`, `xclip`). Se permiten sin lista:
  archivos llamados `linux.rs`, `macos.rs`, `unix.rs`, las líneas de selección de un `mod.rs`
  (`#[cfg(target_os = …)]` seguido de `mod` o `use … as os`), y lo que esté dentro de
  `#[cfg(test)]` o en `tests/`.
- [x] **Paso 2.** `scripts/platform-seams.allow`: un archivo por línea con su razón, como
  `rule-coverage.exempt`. Se llena con lo que el guion encuentra hoy. Un archivo de la lista que ya
  no tiene nada falla también (la lista no se queda vieja).
- [x] **Paso 3.** Una prueba del propio guion sobre un árbol de mentira (como hace
  `rule-coverage.sh` con `RULE_COVERAGE_ROOT`): un `cfg!(target_os = "linux")` en un archivo fuera
  de la lista falla; el mismo en `linux.rs` pasa.
- [x] **Paso 4.** Añadirlo a `just check` y al CI. Verificar: `just check` pasa.
- [x] **Paso 5.** Commit: `chore(ci): un vigilante dice dónde queda código de un solo sistema`.

---

### Task 2: Datos del sistema (`clio_core::sys`)

Lo que hoy se lee de `/proc` y `/etc/passwd`.

**Files:**
- Create: `crates/clio-core/src/sys/{mod.rs,linux.rs,macos.rs}`
- Modify (cada uno pasa a llamar a `clio_core::sys`):
  - `crates/clio-brain/src/cli/services.rs` (`user_name`, la comparación de `/proc/<pid>/cgroup`)
  - `crates/clio-brain/src/cli/vault.rs` (el nombre del proceso, `/proc/<pid>/comm`)
  - `crates/clio-brain/src/cli/doctor.rs` (quién escucha en un puerto, `/proc/net/tcp*`, y el
    recorrido de `/proc`)
  - `crates/clio-brain/src/pi/net.rs` (las direcciones de esta máquina, `/proc/net/fib_trie` e
    `if_inet6`)
  - `crates/clio-node/src/host.rs` (`/proc/self` para el uid, `/proc/<pid>` para saber si vive)
  - `crates/clio-toolhost/src/walls.rs` (`uid()`), `grant.rs` (`boot_id` y el reloj),
    `wakes.rs` (cuándo arrancó un proceso), `ssh/agent.rs` (quién está al otro lado de un socket)

**Interface** (hecha; `sys/mod.rs` llama a `os`):

```rust
pub fn uid() -> u32;                 // geteuid, común
pub fn gid() -> u32;                 // getegid, común
pub fn user_name() -> Option<String>;
pub fn process_name(pid: u32) -> Option<String>;
pub fn process_start(pid: u32) -> Option<u64>;
pub fn process_alive(pid: u32) -> bool;
pub fn boot_id() -> Option<String>;
pub fn boot_clock_ms() -> Option<i64>;
pub fn local_addrs() -> Vec<IpAddr>;
/// None: this system cannot tell.
pub fn tcp_listeners(name_prefix: &str) -> Option<Vec<Listener>>;
pub fn session_program() -> Option<&'static Path>;   // setsid
pub fn runtime_parent() -> Option<&'static Path>;    // /run/user
```

- [x] **Paso 1.** Leer cada sitio y anotar qué devuelve hoy fuera de Linux. Además de la lista de
  arriba salieron `clio-core/src/child.rs` (`setsid`) y `clio-brain/src/cli/home.rs`
  (`/run/user`). La comparación de `/proc/<pid>/cgroup` de `services.rs` es del tope desde fuera
  y se queda para la tarea 6.
- [x] **Paso 2.** Mover el cuerpo de Linux a `sys/linux.rs`, con sus pruebas. Lo de macOS que ya
  existía (`ps`, `sysctl`) pasó a `sys/macos.rs` con rutas fijas (`/bin/ps`, `/usr/sbin/sysctl`)
  en vez del `PATH`.
- [x] **Paso 3.** `ssh/agent.rs` no necesitaba un dato sino señalar al broker con un pidfd: pasó a
  `ssh/agent/{mod.rs,linux.rs,macos.rs}`.
- [x] **Paso 4.** Salieron de `platform-seams.allow` `child.rs`, `grant.rs`, `wakes.rs`,
  `ssh/agent.rs` y `home.rs`.
- [x] **Paso 5.** Commit: `refactor(core): los datos del sistema se leen en un solo sitio`.

**Lo que salió al mover (2026-12-12):**
- `doctor` (S-38) decía PASS en macOS sin poder mirar quién escucha. Ahora `tcp_listeners`
  devuelve `None` allí y `doctor` dice WARN hasta la fase 2.
- El mismo chequeo leía mal en Linux una dirección IPv4 escrita como IPv6 (`::ffff:127.0.0.1`).
  Al pasar a direcciones tipadas quedó bien, con su prueba.
- En macOS `local_addrs` está vacío, así que el proxy de salida de Pi no reconoce las direcciones
  públicas de la propia máquina. Se cierra en la fase 1, tarea 8.
- En macOS un hijo tiene grupo de procesos pero no sesión propia (no hay `setsid(1)`). Se cierra
  en la fase 1, tarea 13.

---

### Task 3: La jaula de `run_tests` (`clio_node::jail`)

**Files:**
- Move: `crates/clio-node/src/jail.rs` → `crates/clio-node/src/jail/mod.rs`
- Create: `crates/clio-node/src/jail/{linux.rs,macos.rs}`
- Modify: `crates/clio-node/src/{run_tests.rs,selftest.rs,selftest.py,lib.rs}`,
  `crates/clio-brain/src/cli/{jail.rs,doctor.rs}`, `crates/clio-node/tests/jail.rs`

**Qué queda en `mod.rs`:** `Limits`, `Job`, `JailOutput`, `Sink`, `run_command`, `Reaper`, `Tail`,
`ScratchDir`, `find_in_trusted`, y la fachada `Jail`.

**Qué va a `linux.rs`:** `MIN_BWRAP`, `SIZE_BWRAP`, `FIXED_PATH`, `parse_version`,
`bwrap_version`, la detección de `bwrap` y `prlimit`, y la construcción de argumentos.

**Fachada** (hecha; los nombres de antes entre paréntesis):

```rust
impl Jail {
    pub fn detect() -> Result<Self, String>;
    pub fn probe(&self) -> Result<(), String>;
    /// The program that builds the jail (was `bwrap()`).
    pub fn program(&self) -> &Path;
    /// The exact arguments (was `bwrap_args()`); argv[0] absolute is checked here, for every system.
    pub fn args(&self, job: &Job) -> Result<Vec<String>, String>;
    /// "bwrap 0.9.0" (was `bwrap_version()`, which gave "0.9.0").
    pub fn describe(&self) -> String;
    /// Where a job sees its working folder: `/work` on Linux.
    pub fn work_inside(&self, work: &Path) -> PathBuf;
    pub fn run(&self, job: &Job) -> Result<JailOutput, String>;
}
```

`work_inside` existe porque Seatbelt no puede cambiar una ruta de sitio: en macOS la carpeta de
trabajo se verá en su ruta real.

- [x] **Paso 1.** El único que daba `/work` por sabido fuera de la jaula era `selftest.py`: ahora
  recibe la ruta (`P["work"]`). Las pruebas de `tests/jail.rs` siguen escribiendo `/work`: miran
  la jaula de Linux.
- [ ] **Paso 2.** `CHECKS` por sistema: se deja para la fase 1, tarea 5, que es cuando macOS tiene
  autoprueba. Hoy solo la de Linux corre.
- [x] **Paso 3.** `jail/macos.rs`: `Launcher` es un tipo vacío (no se puede construir) y `detect`
  devuelve el texto de hoy. Mientras `host.rs` siga nombrando `bwrap_version`, `macos.rs` le da
  una versión que falla (se quita en la tarea 4).
- [x] **Paso 4.** `pi/jail.rs` llama a `program()` y `describe()`.
- [x] **Paso 5.** Commit: `refactor(node): la jaula de run_tests tiene su módulo por sistema`.

Visible: `doctor --json` da `jail.launcher` (`"bwrap 0.9.0"`) donde daba `jail.bwrap`
(`"0.9.0"`); los textos de `doctor` y `clio run` son los mismos.

---

### Task 4: El lanzador del modo host (`clio_node::host`)

Es el archivo más grande (1.587 líneas) y el más delicado. Va solo.

**Files:**
- Move: `crates/clio-node/src/host.rs` → `crates/clio-node/src/host/mod.rs`
- Create: `crates/clio-node/src/host/{linux.rs,macos.rs}`
- Modify: quien llama a `HostJail` (`grep -rln 'HostJail\|Launcher::' crates`):
  `clio-toolhost/src/{host.rs,jobs.rs,ops.rs,ask.rs,walls.rs,ssh/mod.rs,ssh/hosts.rs}`,
  `clio-brain/src/cli/{services.rs,mcp_servers.rs,ssh.rs,doctor.rs,chat/review.rs}`

**Qué queda en `mod.rs`:** `HostJob`, `ServiceRun`, `JOB_ENV_KEYS`, `SERVICE_TASKS`, `Launcher`,
la fachada `HostJail` (`detect`, `with`, `launcher`, `args`, `service_args`, `run`, `run_until`,
`run_streaming`, `run_service`, `spawn_service`, `self_test`), `holders`, `multiplexer_dirs`,
`spawn_kept`.

**Qué va a `linux.rs`:** `Tools`, `build` (los argumentos de `systemd-run` y de `bwrap`), `Watch`
con inotify, `unit_name`, `stop_units_*`, `dead_unit_pids`, `stop_leftover_units`, `scope_prefix`,
`scope_starts`, `with_scope`, `no_unix_sockets` y `seccomp_fd`.

- [x] **Paso 1.** `Launcher` NO gana todavía la variante `Seatbelt`: fuera de `clio-node` nadie
  hace un `match` completo sobre `Launcher`, solo comparaciones con `Bwrap`. La fase 1 añade la
  variante cuando exista el lanzador y revisa esas comparaciones, que tratarían `Seatbelt` como
  `Systemd`: `walls.rs:139` (`launcher != Some(Bwrap)`), `services.rs:816`
  (`launcher() != Bwrap`), `doctor.rs:1082` y `subagent.rs:53`.
- [x] **Paso 2.** `stop_leftover_units()` → `clean_up_leftovers()`, `stop_units_of(pid)` →
  `stop_started_by(pid)`; en macOS no hacen nada. `with_scope`, `scope`, `with_user_scopes` quedan
  en la fachada; `scope_prefix` y `systemd_run` viven en `linux.rs` (en macOS, `systemd_run` da
  `None`); su nombre neutro es de la tarea 6.
- [x] **Paso 3.** El `struct HostJail` es de cada sistema (sus campos, salvo `kill` y `scope`, solo
  los usa Linux). `host/macos.rs`: `Tools` es un tipo vacío, `with` y `detect` se niegan,
  `Watch::new` da el texto de hoy. `multiplexer_dirs`, `holders`, `quiet`, `no_unix_sockets` y
  `seccomp_fd` viven en `linux.rs`; la fase 1 sube a `mod.rs` lo que Seatbelt comparta.
- [x] **Paso 4.** Verificado, y además `cargo clippy -p clio-core -p clio-node -p clio-toolhost
  --target aarch64-apple-darwin` desde Linux (`rustup target add aarch64-apple-darwin`; `clio-brain`
  no, porque sus dependencias en C necesitan el SDK de Apple).
- [x] **Paso 5.** Commit: `refactor(node): el lanzador del modo host tiene su módulo por sistema`.

---

### Task 5: La jaula de Pi (`clio_brain::pi::jail`)

**Files:**
- Move: `crates/clio-brain/src/pi/jail.rs` → `crates/clio-brain/src/pi/jail/mod.rs`
- Create: `crates/clio-brain/src/pi/jail/{linux.rs,macos.rs}`
- Modify: `crates/clio-brain/src/pi/net.rs`, `crates/clio-brain/src/cli/doctor.rs`,
  `crates/clio-brain/tests/pi_jail.rs`

**Qué queda en `mod.rs`:** `Status`, `status()`, `switched_off`, la política (`prepare`,
`unjailed`, `host_mode`, `refuse_odd_claude_paths`), `decoys`, `PROBE`, `selftest`, `proxy_env`.

**Qué va a `linux.rs`:** los argumentos de `bwrap`, `claude_masks`, `CLAUDE_POLICY_IN_JAIL`
(`/etc/claude-code/managed-settings.json`), `abstract_listener`, y de `net.rs` lo que solo vale
con una red propia: `FORWARD_ADDR` y `PROXY_URL` fijos, y `abstract_reachable`.

- [x] **Paso 1.** `unjailed(l, off, supported)`, con `os::SUPPORTED` (`true` en Linux, `false` en
  macOS). `status()` también lo lee. El consejo de qué instalar es `os::NEEDS`.
- [x] **Paso 2.** NO se hizo `net::forward_addr()`: `FORWARD_ADDR` y `PROXY_URL` no son código de
  un sistema, y los llaman cinco sitios. La fase 1 los cambia cuando macOS necesite un puerto
  libre. `abstract_reachable` (de `net.rs`) y `abstract_listener` viven en `jail/linux.rs`.
  `CLAUDE_POLICY_IN_JAIL` también, y deja de ser público; la ruta de macOS la pone la fase 1.
  El campo `PiJail::bwrap` pasa a llamarse `program`. Las pruebas que leen los argumentos de
  `bwrap` solo corren en Linux.
- [x] **Paso 3.** Verificado, y mutación: con `SUPPORTED = false` en Linux fallan 6 de `pi_jail` y
  una de la unidad.
- [x] **Paso 4.** Commit: `refactor(pi): la jaula de Pi tiene su módulo por sistema`.

---

### Task 6: El programador y el tope desde fuera

**Files:**
- Create: `crates/clio-brain/src/cli/timer/{mod.rs,linux.rs,macos.rs}`,
  `crates/clio-brain/src/cli/outside/{mod.rs,linux.rs,macos.rs}` (no `scope`: ese nombre ya es de
  `clio-toolhost/src/scope.rs`, que es otra cosa)
- Modify: `crates/clio-brain/src/cli/{services.rs,round.rs,agent_service.rs,vault.rs,doctor.rs}`,
  `crates/clio-brain/src/cli/setup/{mod.rs,steps.rs,questions.rs}`

**Timer** (sale de `services.rs`: `UNITS`, `units`, `unit_dir`, `write_unit`, `systemctl`, `call`,
`enable_in`, `disable_in`, `timer_files_exist`, `timer_active`, `timer_on`, y la parte de
`ensure_timer` y de `timer_warning` que habla con systemd). Las firmas de hoy llevan un
`systemctl: Option<&Path>`; la fachada lo cambia por un «programa del sistema» opaco, que las
pruebas siguen dando con `CLIO_TEST_SYSTEM`:

```rust
/// The system's scheduler program, if this machine has one (`systemctl`; the tests' double).
pub fn tool() -> Option<PathBuf>;
pub fn enable_in(home: &Path, exe: &Path, tool: Option<&Path>) -> Res<Vec<String>>;
pub fn disable_in(home: &Path, tool: Option<&Path>) -> Res<Vec<String>>;
pub fn files_exist(home: &Path) -> bool;
pub fn on(home: &Path, tool: Option<&Path>) -> bool;
/// Whether what is scheduled keeps running with nobody logged in (lingering on Linux).
pub fn runs_without_a_session() -> Option<bool>;
/// The command the person runs to make it so, if there is one.
pub fn keep_running_hint() -> Option<String>;
```

`timer_kept_off`, `timer_lock`, `timer_off_words` y el resto de `ensure_timer` son comunes y se
quedan en `services.rs`.

**Tope desde fuera** (`outside`; sale de `services.rs`, `round.rs`, `agent_service.rs` y
`vault.rs`: cada sitio que recibe un `systemd_run: Option<PathBuf>` y arma un
`systemd-run --user --scope`, y las constantes `NO_SCOPE`):

```rust
/// The program that puts a command where it is stopped from outside, if this machine has one.
pub fn tool() -> Option<PathBuf>;
/// The program and arguments that go before a command to run it with these limits.
pub fn prefix(tool: &Path, limits: &Limits) -> (PathBuf, Vec<String>);
```

Antes de mover, leer los cuatro sitios y escribir en el PR qué propiedades arma cada uno
(`RuntimeMaxSec`, `MemoryMax`, `TasksMax`…): `Limits` es la unión de lo que piden.

**Hecho así** (la interfaz real, más corta que la de arriba):

- `cli::outside`: `tool()` (con el doble `CLIO_SYSTEMD_RUN` en una compilación de depuración),
  `start_detached(tool, stop_after: Option<u64>, exe, args)` y `MISSING`. Los cuatro sitios
  pedían lo mismo, `RuntimeMaxSec` (los segundos del límite + 300, y nada en el del baúl): el
  límite es un número de segundos, no un `Limits`.
- `cli::timer`: `tool`, `enable_in`, `disable_in`, `files_exist`, `on`, `ready` (que el gestor
  responda) y `restart`. `UNITS` y lo que escribe los archivos de systemd viven en
  `timer/linux.rs`.

- [x] **Paso 1.** Movido. Los textos `NO_SCOPE` pasan a ser `no_scope()` y empiezan por
  `outside::MISSING` (en Linux, el mismo texto de hoy: "systemd-run is not here").
- [ ] **Paso 2.** NO se hizo: `setup` todavía mira `sys.linux` y `/var/lib/systemd/linger`. Es de
  la tarea 9, que separa `setup`.
- [x] **Paso 3.** `macos.rs`: los dos `tool()` dan `None`. Cambia una cosa en macOS: `clio services
  enable` ya no escribe archivos de systemd que nadie lee, dice que el timer no existe allí todavía.
  Las pruebas que miran esos archivos solo corren en Linux. Lo mismo con el doble de
  `systemd-run` (`fake_systemd_run`, `CLIO_SYSTEMD_RUN`): en macOS `start_detached` se niega, así
  que las 25 pruebas que arrancan algo con él (servicios, prueba de un agente, salida, baúl,
  `manage` y los ataques 101 y 104) corren solo en Linux; la fase 2 les da el doble de macOS.
  `agent_service_red_team.rs` pasa a llamarse `agent_service_red_team_tests.rs`: es solo de
  pruebas, y así el vigilante lo sabe.
- [x] **Paso 4.** Verificado, y mutación: si `start_detached` cambia los segundos, fallan 6
  pruebas (servicios, prueba de un agente, ronda, salida, `manage`).
- [x] **Paso 5.** Commit: `refactor(services): el timer y el tope desde fuera tienen su módulo por sistema`.

---

### Task 7: El sello del baúl

**Files:**
- Move: `crates/clio-brain/src/cli/vault_seal.rs` → `crates/clio-brain/src/cli/vault_seal/mod.rs`
- Create: `crates/clio-brain/src/cli/vault_seal/{linux.rs,macos.rs}`

**Fachada** (las firmas de hoy, sin cambiarlas):

```rust
pub fn available() -> bool;
pub fn sealed(dirs: &Dirs) -> bool;
pub fn seal(dirs: &Dirs, pass: &SecretValue) -> Res<()>;
pub fn unseal(dirs: &Dirs) -> Res<Option<SecretValue>>;
pub fn forget(dirs: &Dirs) -> Res<bool>;
pub fn generated() -> Res<SecretValue>;
pub fn use_double(bin: &Path);
```

- [x] **Paso 1.** Movido a `linux.rs` todo lo de `systemd-creds`, con su doble de pruebas
  (`use_double`, `CLIO_SYSTEMD_CREDS`). En `mod.rs` quedan `UNSEAL_FAILED`, `sealed`, `forget`,
  `generated` y `base64url`. Nuevo: `UNAVAILABLE`, por qué no se puede sellar (el texto de
  `vault.rs`, que ya no nombra `systemd-creds`).
- [x] **Paso 2.** `macos.rs`: `available` da `false`, `seal` se niega, `unseal` da `None` (o el
  error de siempre si hubiera un `vault.sealed`). Antes, en macOS las pruebas sellaban con el doble
  de `systemd-creds`; ahora ese doble solo existe en Linux, y las pruebas que lo usan (14 de
  `setup/tests.rs`, 3 de `tests/cli.rs`, 4 de `tests/setup.rs` y 5 de este módulo) corren solo
  en Linux. Es lo que pasa en un Mac de verdad. La fase 2 les da el doble del llavero.
- [x] **Paso 3.** Verificado. Commit: `refactor(vault): el sello tiene su módulo por sistema`.

---

### Task 8: Avisos, portapapeles y abrir el navegador

**Files:**
- Move: `crates/clio-toolhost/src/notify.rs` → `notify/mod.rs`; Create: `notify/{linux.rs,macos.rs}`
- Create: `crates/clio-brain/src/cli/desktop/{mod.rs,linux.rs,macos.rs}`
- Modify: `crates/clio-brain/src/cli/away.rs` (`notify_path_of`), `cli/tui/mod.rs`
  (`clipboard_image`), `cli/mcp_login.rs` (`open` o `xdg-open`), `cli/doctor.rs` (`notify_line`)

**Aviso** (`clio_toolhost::notify`): lo que es del sistema son tres cosas, y pasan a `os`:

```rust
/// The system's notifier, never searched in the PATH (`/usr/bin/notify-send`).
pub const PROGRAM: &str;
/// The variables the notifier needs and the tool host's empty environment lacks.
pub const NOTIFY_ENV: &[&str];
/// The notifier's arguments for this text, the text where it can never be an option.
pub fn argv(text: &str) -> Vec<String>;
```

El resto de `notify.rs` (el tope por hora, el juez, el recorte, `shape`, `show`) es común y se
queda. Ojo: `shape` escapa el marcado que `notify-send` entiende; ese escape es de Linux y va con
`argv`.

**Escritorio** (`clio_brain::cli::desktop`):

```rust
/// The PNG on the clipboard, as the system's own tool gives it.
pub fn clipboard_png() -> Result<Vec<u8>, String>;
pub fn open_url(url: &str) -> Res<()>;
pub fn has_desktop() -> bool;
```

**Hecho así:** `cli::desktop` da `NOTIFIER`, `clipboard_png()` (el programa y sus argumentos, o
por qué no hay) y `browser()` (el programa que abre una dirección, si hay escritorio).
`clio_toolhost::notify` NO se separó: no tiene código de un solo sistema (recibe el programa y
sus variables de quien lo llama). La fase 3 lo separa cuando macOS tenga su notificador y haya
que cambiar `argv` y el escape del marcado.

- [x] **Paso 1.** `notify_path_of` toma `desktop::NOTIFIER`; `CLIO_NOTIFY_SEND` sigue igual.
- [x] **Paso 2.** De `clipboard_image` solo se movió la elección del programa.
- [x] **Paso 3.** En macOS el navegador se abre con `/usr/bin/open` (antes `open` del `PATH`). Sin
  notificador (la ruta no existe allí y `doctor` lo dice) y sin imagen del portapapeles (lo dice
  en vez de fallar buscando `xclip`).
- [x] **Paso 4.** Verificado. Commit: `refactor(cli): avisos, portapapeles y navegador tienen su
  módulo por sistema`.

---

### Task 9: La política: muros, clasificadores y setup

**Files:**
- Move: `crates/clio-toolhost/src/walls.rs` → `walls/mod.rs`; Create: `walls/{linux.rs,macos.rs}`
- Create: `crates/clio-toolhost/src/ask/{linux.rs,macos.rs}` (si `ask.rs` es un archivo, pasa a
  `ask/mod.rs`)
- Modify: `crates/clio-brain/src/cli/setup/{mod.rs,steps.rs}`

**Hecho así (cambia el plan):** no se partió nada. Lo que queda se explica en
`scripts/platform-seams.allow`, archivo por archivo, para que Iván lo vea en la tarea 10.

- **Muros y clasificadores: una sola tabla para todos los sistemas.**
  - Una fila cuya ruta no existe no cierra nada (`WALLS`: «Only the rows that exist when a command
    starts are closed»).
  - Un patrón que nombra un programa que no está nunca coincide.
  - Así que las filas de Linux no le cuestan nada a macOS. Partirlas era tocar el código más
    delicado sin ganar nada, con el riesgo de dejar a un sistema con menos muros.
  - La fase 1 añade las filas y los patrones de macOS a esa misma tabla (ver su tarea 10).
  - `WALLS` se indexa por posición desde `ask.rs`: unirla con `COMMON` + `os::WALLS` habría
    pedido una tabla hecha al arrancar.
- **Setup: el momento de `sudo` y el paso del timer siguen en `steps.rs`**, tras `Sys.linux`.
  - Se probó moverlos a `steps/{linux,macos}.rs`. En macOS quedaba muerta toda la maquinaria del
    momento (`package_manager`, `as_root`, los campos de `Sys`, `services::set_up` y unos veinte
    textos de la tabla de textos), y el CI de macOS falla con avisos.
  - Los textos no se pueden apartar uno por uno sin partir la tabla.
  - macOS no tendrá nunca ese momento: la fase 1 no instala nada y el timer de la fase 2 es de
    `launchd`, sin `sudo`.
- `pending.rs`: el aviso del bypass nombra los programas de los clasificadores, de todos los
  sistemas.

---

### Task 10: Cerrar el trinquete y publicar

**Files:**
- Modify: `scripts/platform-seams.allow`, `docs/decisions/0002-platform-compatibility.md`,
  `Cargo.toml`, `crates/clio-vault/Cargo.toml`, `crates/clio-brain/tests/setup.rs`, `Cargo.lock`

- [x] **Paso 1.** `scripts/platform-seams.allow` queda vacío, o con las pocas líneas que tengan una
  razón escrita (un `cfg` de reloj en `grant.rs` puede ser una). Lo que quede se le enseña a Iván.
- [x] **Paso 2.** ADR 0002: una sección «Cómo se añade un sistema» con la lista de los módulos
  `os` que hay que escribir (los de las tareas 2 a 9) y la mención del vigilante.
- [x] **Paso 3.** Contar otra vez: `grep -rn 'cfg(target_os = "linux")' crates testing | wc -l` en
  las pruebas, y dejar el número en la hoja de ruta («Qué es igual», punto 2). Es la medida con la
  que arranca la fase 1.
  Quedaron 13 archivos, cada uno con su razón (ver la tarea 9 y la lista). Iván los revisa.
- [x] Pasos 1 a 3 en un PR; el número del paso 3 está en la hoja de ruta. Commit:
  `docs: la fase 0 de macOS se cierra con lo que queda y por qué`.
- [ ] **Paso 4.** Subir la versión de parche como dice `CONTRIBUTING.md` («Cutting a release»),
  incluidos los cinco sitios de `crates/clio-brain/tests/setup.rs`. El PR de versión lo une y lo
  etiqueta Iván.
