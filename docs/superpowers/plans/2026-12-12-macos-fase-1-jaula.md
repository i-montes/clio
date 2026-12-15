# macOS fase 1 — la jaula — plan de implementación

> **Para quien lo ejecute:** lee primero `2026-12-12-macos-paridad.md`. Esta fase empieza con una
> prueba rápida (tarea 1) que es una puerta: sus respuestas se escriben en el diseño (tarea 2) y
> **nada más se construye hasta que Iván lea ese diseño.** Las tareas 3 a 12 dicen qué hay que
> lograr y con qué mecanismo se espera lograrlo; donde la prueba diga otra cosa, manda la prueba.

**Goal:** en macOS, Pi corre enjaulado, hay consola en modo host y hay `run_tests`, con las mismas
garantías que en Linux y las mismas pruebas, obligatorias en el CI.

**Architecture:** Seatbelt, por `/usr/bin/sandbox-exec -f <perfil> -- <comando>`. Un constructor de
perfiles en Rust puro (se compila y se prueba también en Linux) convierte la misma descripción que
hoy se convierte en argumentos de `bwrap` (`Job`, `HostJob`, `ServiceRun`, el lanzamiento de Pi) en
un perfil. Lo que Seatbelt no da se hace desde fuera: los topes de memoria y de procesos con un
guardián, la muerte con el padre con una tubería, la vigilancia de archivos con kqueue. Los muros
(`walls`) y los clasificadores (`ask`) ganan sus filas de macOS.

**Tech Stack:** Rust (clio-node, clio-toolhost, clio-brain), SBPL (el lenguaje de perfiles de
Seatbelt), bash para la prueba rápida, GitHub Actions (`macos-latest`).

**Spec:** `docs/superpowers/specs/2026-12-12-macos-jaula-design.md` (se escribe en la tarea 2).

**Depende de:** la fase 0 unida a `main`.

## Global Constraints

- Las de la hoja de ruta. Además:
- **El perfil niega por omisión** (`(deny default)`), también el de la consola. Lo que un comando
  necesita se permite por lista; nunca al revés.
- **Una ruta entra a un perfil escapada o no entra.** Una ruta con comilla, barra invertida, salto
  de línea o NUL se escapa bien (con prueba) o el trabajo se rechaza. Nunca se arma un perfil con
  texto que escribió el modelo sin pasar por ese escape.
- **El perfil va en un archivo 0600** en la carpeta de ejecución de Clio, no en `-p`: los
  argumentos de un proceso los lee cualquier usuario de la máquina.
- **Falla cerrado.** Si `sandbox-exec` falta, no arranca, o la autoprueba desde dentro falla, no
  hay Pi, ni consola, ni `run_tests`. Si Clio misma corre ya dentro de otra jaula de Seatbelt (no
  se pueden anidar), lo dice en una línea y no arranca nada sin jaula.
- **La autoprueba es la de Linux más lo propio de macOS.** Cada comprobación de `CHECKS` y de la
  autoprueba de Pi tiene su par, o una línea en el diseño que dice por qué no existe en macOS.
- **Ninguna prueba se salta en silencio.** Con `CLIO_REQUIRE_JAIL=1`, que el CI de macOS pone, una
  prueba de jaula que no puede correr falla.

## Review Focus

1. Un comando en la jaula que logra correr algo fuera de ella: `open`, `osascript`, `launchctl`,
   `at`, `crontab`, una terminal ya abierta, `ssh localhost`.
2. Una carpeta de Clio o un almacén de credenciales legible desde la consola por una ruta distinta:
   un enlace, `/private/…` frente a `/…`, mayúsculas (el disco de macOS no las distingue), una
   carpeta de arriba renombrada.
3. El Llavero alcanzable desde un comando (`security find-generic-password`).
4. Un trabajo que sigue vivo cuando Clio muere.
5. Un tope (tiempo, memoria, procesos, tamaño de archivo) que en macOS no corta.
6. Una prueba de Linux tocada para que pase la de macOS.

## Lo que hay que igualar

| Garantía | Linux hoy | macOS esperado | Prueba rápida |
|---|---|---|---|
| Solo se ve lo permitido | raíz nueva con montajes (`bwrap`) | `(deny default)` y lista de lectura | A |
| Carpeta de Clio o almacén fuera de la vista | tapada: vacía y de solo lectura | negada: leerla falla | A, B |
| Ventana de solo lectura dentro de una tapada | `--ro-bind` después de la tapa | `allow file-read*` después del `deny` | A |
| Lo de arriba de un muro no se mueve | `holds`, `views` | negar renombrar y borrar los ancestros | B |
| Una ruta mostrada en otro sitio (`binds`, `/work`) | montaje en otra ruta | no existe: la ruta real, o un rodeo | C |
| Sin red, o solo un socket | espacio de red propio | `(deny network*)` y un `allow` exacto | D |
| No lanza nada fuera de la jaula | bus de sesión tapado, lanzadores clasificados | servicios mach negados, lanzadores clasificados | E |
| Sin privilegios nuevos | `no_new_privs`, `--cap-drop ALL` | Seatbelt niega ejecutar binarios setuid | F |
| No ve ni mata otros procesos | espacio de pids | `signal` y `process-info` solo a su jaula | F |
| Topes de CPU, memoria, procesos, archivos | `prlimit`, cgroups | `ulimit` y un guardián | G |
| Muere con Clio | `--die-with-parent`, unidades | tubería al padre y limpieza al arrancar | H |
| `/tmp` y `/dev` propios | `--tmpfs`, `--dev` | `TMPDIR` propio; `/tmp` común negado | A |
| Una revisión no abre sockets Unix | filtro seccomp | `(deny network*)` cubre los Unix | D |
| Se para si un archivo amurallado cambia por fuera | inotify | kqueue | I |

No hay par del lanzador `Systemd` (la consola con `sudo`): en macOS la consola equivale al
lanzador `Bwrap`, que es lo que hoy tiene un Linux sin `sudo` sin contraseña. Se escribe así en
`docs/usage.md` y `docs/threat-model.md`.

---

### Task 1: Prueba rápida en el runner de macOS (puerta)

**Files:**
- Create (descartables, se borran antes de unir): `.github/workflows/macos-spike.yml`,
  `testing/macos-spike/run.sh`, `testing/macos-spike/*.sb`
- Create: `docs/superpowers/specs/2026-12-12-macos-jaula-design.md` (solo la sección «Resultado de
  la prueba», con la salida pegada)

El flujo corre en `macos-latest` con `workflow_dispatch` y con `push` a `spike/**`. `run.sh` hace
cada experimento, imprime `PASA` o `FALLA` con una línea de por qué, y nunca se detiene en el
primero. Cada experimento dice qué se espera; lo que importa es lo que salga.

- [x] **0. Arranca.** `sandbox-exec -p '(version 1)(allow default)' /usr/bin/true` sale 0 en el
  runner. Anotar la versión de macOS (`sw_vers`). Dentro de esa jaula, un segundo `sandbox-exec`
  falla (no se anidan): anotar el mensaje exacto, que `doctor` lo va a usar.
- [x] **A. Archivos.** Con `(deny default)` y la lista mínima:
  - A1. Qué es lo mínimo de lectura para que arranquen `/bin/sh`, `/usr/bin/python3`, `git` y un
    `node` descargado en una carpeta. Partir de `/usr`, `/bin`, `/sbin`, `/System`,
    `/Library/Developer/CommandLineTools`, `/private/var/db/dyld`, `/dev/null`, `/dev/urandom` y
    añadir de uno en uno lo que falte (el registro de negaciones:
    `log stream --predicate 'sender == "Sandbox"'`). No permitir `/Library` entero.
  - A2. Una carpeta negada con `(deny file-read* file-write* (subpath …))`: qué devuelven `ls`,
    `cat` de un archivo de dentro, `[ -e ]` y `stat`. ¿Se puede saber que existe?
  - A3. Un `(allow file-read* (subpath dentro))` escrito después del `deny`: ¿se lee? Confirma que
    gana la última regla que coincide.
  - A4. La carpeta de trabajo de solo lectura: escribir, crear, borrar y renombrar fallan.
  - A5. Las mismas reglas por las rutas alternas: `/tmp/x` y `/private/tmp/x`, un enlace que apunta
    dentro de la negada, y la misma ruta con otras mayúsculas.
  - A6. `TMPDIR` apuntando a una carpeta propia, con `/tmp`, `/private/tmp` y `/private/var/folders`
    negados: ¿arrancan `python3`, `node` y `git`?
- [x] **B. Ancestros.** Con una carpeta negada en `~/a/b/secreto`: `mv ~/a/b ~/a/c`, `rm -rf ~/a`,
  `ln` entre dentro y fuera. ¿Con qué regla fallan los tres (`file-write-unlink` sobre cada
  ancestro, `file-write-create`)? Después de un `mv` de un ancestro, ¿se lee el secreto por la
  ruta nueva?
- [x] **C. Sin montar en otra ruta.** Lo que hoy se resuelve con `binds`: que un `ssh -G host`
  lea una copia de `~/.ssh` y no la real. Probar: `ssh -F <copia>/config` con
  `-o UserKnownHostsFile=…`, y si `ssh` deja de mirar `~/.ssh` cuando se le niega leerla.
- [x] **D. Red.**
  - D1. `(deny network*)`: fallan `curl https://example.com`, una conexión a `127.0.0.1:<puerto>`
    de un servidor de fuera, la resolución de nombres, y conectar a un socket Unix de fuera.
  - D2. Solo `(allow network-outbound (remote unix-socket (path-literal "<s>")))`: ese socket
    conecta y otro no.
  - D3. Solo `(allow network* (local ip "localhost:<p>"))` más la salida a `localhost:<p>`: dentro
    se puede escuchar y conectar en ese puerto y en ningún otro del loopback.
- [x] **E. Fugas.** Desde la jaula de la consola (deny default, lectura y escritura amplias, sin
  servicios mach de más), cada uno de estos debe fallar o quedar dentro de la jaula. Para saber
  si quedó dentro: el comando intenta leer un archivo negado y escribe el resultado.
  - `open -a Terminal`, `open <archivo>.command`, `open https://…`
  - `osascript -e 'tell application "Terminal" to do script "…"'`,
    `osascript -e 'do shell script "…"'`
  - `launchctl submit -l x -- /bin/sh -c …`, `launchctl bootstrap gui/$(id -u) <plist>`,
    `launchctl asuser`, `launchctl kickstart`
  - `at now`, `crontab -`, escribir en `~/Library/LaunchAgents`
  - `ssh localhost`, `screen -dm`, `tmux new -d`, entrar a un `tmux` que ya corría fuera
  - `nohup … &` y `disown`: ¿sigue enjaulado y sigue vivo cuando el padre termina?
  - Anotar qué servicios mach hubo que permitir para que funcionen las herramientas de A1.
- [x] **F. Privilegios y procesos.** `sudo -n true` y `su` fallan (¿con qué mensaje?). `kill` y
  `ps` sobre un proceso de fuera: ¿qué ven y qué pueden?
- [x] **G. Topes.** Con `/bin/sh -c 'ulimit -t … -f … -n … -c 0; exec "$@"'`: ¿cuáles corta macOS
  de verdad? En especial `ulimit -v` (memoria) y `ulimit -u` (procesos: ¿cuenta todos los del
  usuario o solo los de la jaula?). Medir la memoria de un grupo de procesos desde fuera con
  `/bin/ps -o rss=,pgid= -A`: ¿sirve para un guardián que mire cada segundo?
- [x] **H. Muerte del padre.** Un hijo enjaulado cuyo padre recibe `SIGKILL`: comprobar que
  sobrevive (es el problema) y probar el remedio: el padre guarda el extremo de escritura de una
  tubería; un envoltorio de `sh` espera el fin de esa tubería y mata su grupo.
- [x] **I. Vigilar archivos sin `unsafe`.** ¿`rustix::event::kqueue` se puede usar sin `unsafe` en
  nuestro código? Si no: el crate `kqueue` o `notify`, y qué dice `cargo deny check`. Lo que hay
  que ver: reemplazar, crear y borrar un archivo en una carpeta vigilada.
- [x] **J. El Llavero.** Dentro de la jaula, `/usr/bin/security find-generic-password -s <algo> -w`
  de un elemento creado fuera: debe fallar. ¿Negando qué servicio mach? Con eso negado, ¿siguen
  funcionando `curl https://…` y `git clone https://…`?
- [x] **K. Claude Code.** Con `.claude/`, `.pi/` y `.mcp.json` de la copia negados (no vacíos):
  ¿arranca Claude Code o falla? ¿Dónde lee en macOS la configuración administrada y se le puede
  dar una sin `sudo`? (En Linux se monta en `/etc/claude-code/managed-settings.json`.)
- [x] **L. Quién está al otro lado de un socket Unix** sin `unsafe` (lo usa el agente de ssh de
  Clio, que en Linux lee `/proc/self/fdinfo`).
- [x] **Cierre.** Pegar la salida en el diseño, sección «Resultado de la prueba», con la fecha y
  la versión de macOS. Commit: `docs: resultado de la prueba de la jaula en macOS`.

**Si algo de E, J o B no se puede cerrar con Seatbelt, parar y contárselo a Iván** (sin escribirlo
en el repo): es justo el caso de «macOS no puede dar lo mismo».

---

### Task 2: El diseño, con las respuestas

**Files:**
- Modify: `docs/superpowers/specs/2026-12-12-macos-jaula-design.md`
- Modify: `docs/decisions/0009-pi-runs-inside-a-jail.md` (macOS deja de ser «donde no puede haber
  jaula»)

- [x] **Paso 1.** Por cada fila de «Lo que hay que igualar»: el mecanismo elegido y la regla SBPL
  exacta que salió de la prueba.
- [x] **Paso 2.** Las decisiones que la prueba deja abiertas, cada una con su recomendación:
  - `binds` y `/work` (C): la ruta real, o el rodeo que funcionó.
  - `open`, `osascript` y `launchctl` (E): lanzadores que preguntan a la persona, como hoy
    `systemd-run`, y qué servicios mach se abren cuando ella dice que sí.
  - El conector de Claude Code (K): cómo se da la configuración administrada, o si en macOS queda
    apagado hasta resolverlo (y entonces no hay paridad: lo decide Iván).
- [x] **Paso 3.** La lista de comprobaciones de la autoprueba en macOS, al lado de las 14 de Linux.
- [x] **Paso 4.** Los perfiles completos de los tres lanzadores, como texto, en el diseño.
- [x] **Paso 5.** Enseñárselo a Iván (PR #175). Aprobado el 2026-12-14. Commit:
  `docs: diseño de la jaula en macOS`.

---

### Task 3: El constructor de perfiles

**Files:**
- Create: `crates/clio-node/src/seatbelt.rs` (se compila en todos los sistemas: es texto)
- Test: en el mismo archivo

```rust
pub(crate) struct Profile { /* rules, in order */ }

impl Profile {
    /// `(version 1)(deny default)` and what every jailed process needs to start.
    pub fn base() -> Self;
    pub fn read(&mut self, path: &Path) -> Result<&mut Self, String>;
    pub fn read_write(&mut self, path: &Path) -> Result<&mut Self, String>;
    /// Denied to read and write, and every folder above it stays where it is.
    pub fn wall(&mut self, path: &Path) -> Result<&mut Self, String>;
    pub fn unix_socket(&mut self, path: &Path) -> Result<&mut Self, String>;
    pub fn loopback_port(&mut self, port: u16) -> &mut Self;
    pub fn network(&mut self) -> &mut Self;
    pub fn text(&self) -> String;
}
```

- [x] **Paso 1 (prueba primero).** El escape: una ruta con `"`, `\`, espacio, tilde y `)` sale
  como un literal SBPL válido; una con salto de línea o NUL es `Err`. Una ruta relativa es `Err`.
- [x] **Paso 2 (prueba primero).** El orden: un `wall` seguido de un `read` de dentro produce el
  `deny` antes que el `allow`. Un `wall` produce además la regla de ancestros de la prueba B.
- [x] **Paso 3.** Cada ruta se escribe dos veces cuando hace falta (la dada y la canónica:
  `/tmp/…` y `/private/tmp/…`), según salió en A5.
  *Cambio:* basta la canónica: A5 mostró que una regla con la ruta dada no niega nada. Una ruta
  que aún no existe se escribe con su carpeta existente más honda canónica y el resto detrás, para
  que la regla valga cuando se cree. El orden no depende de las llamadas: primero lo permitido,
  luego los muros, luego las ventanas, al final los ancestros; algo escribible dentro de un muro es
  `Err`.
- [x] **Paso 4.** Implementar. Verificar en Linux: `cargo test --locked -p clio-node seatbelt`.
- [x] **Paso 5.** Commit: `feat(node): un perfil de Seatbelt se arma desde lo que la jaula deja ver`.

---

### Task 4: Topes, guardián y muerte con el padre

**Files:**
- Create: `crates/clio-node/src/jail/guard.rs` (común: no usa nada de un sistema)
- Modify: `crates/clio-node/src/jail/mod.rs` (`run_command` acepta un guardián)

- [x] **Paso 1.** El envoltorio de `ulimit` para los topes que macOS sí corta (los de G). Sin
  `prlimit`: `/bin/sh -c 'ulimit …; exec "$@"' sh <argv…>`. Prueba: los números de `Limits` salen
  en el orden y la unidad que espera `ulimit` (bloques de 512 bytes para `-f`).
  *Cambio:* un `ulimit` por tope (el `sh` de Debian no acepta varios juntos) y un tope que no se
  puede poner no deja arrancar el comando. La prueba corre el envoltorio de verdad.
- [x] **Paso 2.** El guardián para lo que `ulimit` no corta: `run_command` ya da vueltas cada
  10 ms; cada segundo suma la memoria y cuenta los procesos del grupo y, si pasan el tope, mata el
  grupo. `JailOutput` dice por qué (un campo nuevo, `over_limit: Option<&'static str>`).
  Prueba con un `ps` de mentira.
- [x] **Paso 3.** La muerte con el padre, con el mecanismo que funcionó en H. Prueba en macOS:
  matar con `SIGKILL` al proceso que lanzó un `sleep 300` enjaulado y ver que el `sleep` muere.
  *Cambio:* en vez de la tubería de H, el vigilante pregunta cada segundo por el pid de `clio`
  (`kill -0`). Así ningún descriptor de `clio` llega al comando (con la tubería, en Linux el
  comando podía reabrirla para escribir y no morir nunca), y el comando reemplaza al `sh`
  (`exec`): conserva su entrada, su código y su señal. Con guardián, lo que el comando deja de su
  grupo muere cuando termina, como con el espacio de pids de Linux, y sin `kill` no arranca. La
  prueba corre en los dos sistemas.
- [x] **Paso 4.** La limpieza al arrancar (`clean_up_leftovers` de la fase 0): un archivo por
  trabajo en la carpeta de ejecución con su grupo de procesos y el arranque de su líder
  (`clio_core::sys::process_start`); al abrir una sesión, lo que quedó de un `clio` muerto se mata.
  *Hecho:* `guard::mark` y `guard::sweep` (la marca lleva también el `clio` dueño, para no matar
  lo de otro `clio` vivo; una marca sin el arranque de los dos no se escribe). Llamar a `sweep`
  al abrir una sesión queda para la tarea 5, que es la primera que arma una jaula con guardián. La
  carpeta de las marcas tiene que quedar fuera de todo lo escribible desde la jaula.
- [x] **Paso 5.** Commit: `feat(node): topes y muerte con el padre donde el sistema no los da`.

---

### Task 5: `run_tests` en macOS

**Files:**
- Modify: `crates/clio-node/src/jail/macos.rs`, `crates/clio-node/src/selftest.rs`,
  `crates/clio-node/src/selftest.py`, `crates/clio-node/tests/jail.rs`

- [ ] **Paso 1.** `detect`: `/usr/bin/sandbox-exec` existe, `/bin/sh` y `/bin/ps` también. `probe`:
  `/usr/bin/true` dentro; si falla porque Clio ya está enjaulada, el mensaje del paso 0 de la
  prueba rápida.
- [ ] **Paso 2.** `args(job)`: el perfil (lectura del sistema; `job.work` de lectura y escritura,
  o de solo lectura con `work_read_only`; cada `job.read_only` negado a escribir; `job.mounts` de
  lectura; una carpeta propia como `TMPDIR` y `HOME`; sin red), y el entorno fijo de hoy (`PATH`,
  `LANG`, `TMPDIR`, `HOME`, más `job.env`).
- [ ] **Paso 3.** `work_inside(job)` devuelve la ruta real y canónica de `job.work`.
- [ ] **Paso 3b. Los procesos de la jaula, aunque dejen su grupo.** En macOS nada impide `setsid`:
  un proceso enjaulado puede salir de su grupo y de su sesión, y escapar de los topes, de la
  limpieza al terminar y de la muerte con `clio` (no de la jaula, que no puede soltar). Aprobado
  el 2026-12-14: cada trabajo tiene en una carpeta suya, fuera de todo lo escribible desde la
  jaula, un canario y un hermano; su perfil deja leer el canario y nada más de esa carpeta. Un
  proceso del usuario es del trabajo si `clio_seatbelt_check::sandboxed` dice que sí, el canario
  no le está negado y el hermano sí (`read_denied`); con un solo lado salen procesos de Apple con
  jaula propia (probado en el runner, `k3.sh`). Con eso:
  - el guardián cuenta memoria y procesos por jaula, no por grupo;
  - al terminar, se mata lo que lleva la jaula del trabajo;
  - el vigilante de `with_parent`, si `clio` muere, ejecuta el propio binario de `clio` para matar
    por canario;
  - `sweep` (al abrir sesión) mata por canario lo que quedó y borra la carpeta;
  - la autoprueba comprueba que un proceso enjaulado conocido se encuentra así: si
    `sandbox_check` dejara de responder, no hay jaula.
- [ ] **Paso 4.** La autoprueba: `os::CHECKS` de macOS según el diseño. Como mínimo las 12 que
  comparte con Linux, más: un socket Unix de fuera no conecta, `open` y `launchctl` no lanzan
  nada, el Llavero no responde. `selftest.py` necesita `python3`, que en macOS viene con las
  herramientas de línea de comandos de Apple: `detect` las exige y dice cómo instalarlas
  (`xcode-select --install`).
- [ ] **Paso 5.** Quitar `#[cfg(target_os = "linux")]` de las pruebas de `tests/jail.rs` que no
  miran argumentos de `bwrap`, y dar su par a las que sí.
- [ ] **Paso 6.** Verificar en el CI de macOS con `CLIO_REQUIRE_JAIL=1` (flujo temporal).
  Commit: `feat(node): run_tests corre enjaulado en macOS`.

---

### Task 6: La consola del modo host en macOS

**Files:**
- Modify: `crates/clio-node/src/host/macos.rs`, `crates/clio-node/tests/host.rs`,
  `crates/clio-toolhost/src/{walls.rs,ssh/hosts.rs}` (los `match` sobre `Launcher::Seatbelt`
  que la fase 0 dejó como `Bwrap`)

Cada campo de `HostJob` y de `ServiceRun` tiene que tener su efecto o su `Err`: ninguno se ignora.

- [ ] **Paso 1.** `HostJail::with(Launcher::Seatbelt)` y `detect()` (en macOS es el único).
- [ ] **Paso 2.** `masks` → `wall`. `shows` → lectura después del muro. `holds` y `views` → la
  regla de ancestros, que en Seatbelt no depende de que la raíz sea escribible.
- [ ] **Paso 3.** `binds` → lo que decidió el diseño (C). Si la decisión es «no existe en macOS»,
  `binds` no vacío es `Err` y quien lo usa (`ssh/hosts.rs`) toma el otro camino.
- [ ] **Paso 4.** `network` → `network()` o nada. `read_only` → todo de solo lectura, `TMPDIR`
  propio, sin red (cubre los sockets Unix); con `sockets`, los sockets Unix se permiten.
- [ ] **Paso 5.** `login` → `bash -lc` o `bash -c` con el `PATH` del sistema, igual que hoy. `env`
  solo con `JOB_ENV_KEYS`. La regla de hoy se mantiene: un valor con salto de línea o NUL es `Err`.
- [ ] **Paso 6.** `ServiceRun`: `writable` como únicas rutas de escritura; `memory_mb` y los
  procesos por el guardián; `cpu_percent` no tiene par exacto: prioridad baja (`nice`, y
  `/usr/sbin/taskpolicy -b` si la prueba lo avala) y se escribe en el diseño como diferencia.
- [ ] **Paso 7.** `self_test`: lo mismo que prueba en Linux (carpeta tapada, archivo tapado por su
  ruta y por un enlace, carpeta mostrada de solo lectura, ancestro que no se mueve, red cortada
  salvo pedida), sin la parte de `sudo`.
- [ ] **Paso 8.** `tests/host.rs` con `CLIO_REQUIRE_JAIL=1` en macOS. Commit:
  `feat(node): la consola del modo host corre enjaulada en macOS`.

---

### Task 7: Vigilar los archivos amurallados (S-75, S-76)

**Files:**
- Modify: `crates/clio-node/src/host/macos.rs` (`Watch`)

- [ ] **Paso 1.** `Watch::new(paths)` con kqueue sobre la carpeta de cada ruta (lo que decidió I).
  Mismo contrato que en Linux: `Ok(None)` si no hay nada que vigilar, `Err` si no se puede vigilar
  (y entonces el trabajo no arranca), `fired()`.
- [ ] **Paso 2.** La prueba de Linux
  `a_walled_file_changing_under_its_name_fires_the_watch_and_work_beside_it_does_not` deja de ser
  solo de Linux.
- [ ] **Paso 3.** Commit: `feat(node): un archivo amurallado que cambia por fuera para el trabajo, también en macOS`.

---

### Task 8: La jaula de Pi en macOS

**Files:**
- Modify: `crates/clio-brain/src/pi/jail/macos.rs`, `crates/clio-brain/src/pi/net.rs`,
  `crates/clio-brain/tests/pi_jail.rs`

- [ ] **Paso 1.** El perfil, con lo mismo que hoy monta `bwrap`: el sistema y los certificados de
  solo lectura; Node y la instalación de Pi de solo lectura; `agent/`, `sessions/` y `home/` de Pi
  de lectura y escritura; el archivo del prompt de solo lectura; la carpeta del socket del
  toolhost; la copia de trabajo de solo lectura (en modo host, el hogar negado entero); las skills
  vivas de solo lectura; el binario `clio`; la carpeta del socket del proxy.
- [ ] **Paso 2.** La red. El loopback se comparte con la máquina, así que el reenviador
  (`clio pi-net`) escucha en un puerto libre que elige al arrancar, y `net::forward_addr()` y las
  variables de proxy llevan ese puerto. El perfil permite solo ese puerto del loopback y el socket
  Unix del proxy. El proxy sigue dejando salir a un único `host:puerto`.
- [ ] **Paso 2b.** `clio_core::sys::local_addrs` en macOS (hoy vacío): las direcciones de cada
  interfaz, de `/sbin/ifconfig` o de `getifaddrs` si rustix lo da sin `unsafe`. Sin ellas el proxy
  no rechaza una dirección pública de la propia máquina. Prueba: la dirección de una interfaz del
  runner está en la lista.
- [ ] **Paso 3.** El entorno de Pi (lleva la llave del proveedor) se pone en el proceso, nunca en
  argumentos ni en el perfil, como hoy.
- [ ] **Paso 4.** La autoprueba de siempre, dos mitades: archivos (`PROBE` con los señuelos; ojo,
  «no se ve» pasa a ser «no se puede leer ni saber si existe», según A2) y red
  (`clio pi-net probe`: internet, un puerto del loopback de fuera y un `CONNECT` a otro host
  fallan; en vez del socket abstracto, un socket Unix de fuera).
- [ ] **Paso 5.** `os::SUPPORTED = true`. `Status::Unsupported` deja de salir en macOS, y la rama
  de `doctor` que lo decía como WARN se quita.
- [ ] **Paso 6.** `tests/pi_jail.rs` y `tests/pi_chat.rs` con `CLIO_REQUIRE_JAIL=1` y
  `CLIO_REQUIRE_PI=1` en macOS. Commit: `feat(pi): Pi corre enjaulado en macOS`.

---

### Task 9: El conector de Claude Code en macOS

**Files:**
- Modify: `crates/clio-brain/src/pi/jail/macos.rs` (`claude_masks`, la política administrada),
  `crates/clio-brain/src/pi/launch.rs` (`reset_claude_settings`: el lanzador y
  `pathToClaudeCodeExecutable`)

- [ ] **Paso 1.** Lo que decidió el diseño (K): `.claude/`, `.pi/` y `.mcp.json` de la copia fuera
  del alcance de Claude Code; la política de la máquina negada; el lanzador
  (`--managed-settings '<CLAUDE_POLICY>'`, nunca una ruta) escrito por `reset_claude_settings` y de
  solo lectura en la jaula; `claude-bridge.json` apuntando a él; `CLAUDE_CODE_TMPDIR` al `TMPDIR`
  privado.
- [ ] **Paso 2.** La regla de hoy no cambia: sin jaula no hay Claude Code, y una copia donde una
  de esas rutas es un enlace no arranca.
- [ ] **Paso 3.** `claude_policy_holds` en la autoprueba: con un hook plantado y una API falsa
  local, el hook no corre. Prueba de mutación: con la política como ruta (que Claude Code ignora en
  silencio) la autoprueba debe fallar.
- [ ] **Paso 4.** Linux usa el mismo lanzador (decisión 3, aprobada); el montaje de
  `/etc/claude-code` se queda como segunda capa.
- [ ] **Paso 5.** Las pruebas de `adapter_claude_code.rs` que hoy son solo de Linux. Commit:
  `feat(pi): el conector de Claude Code corre enjaulado en macOS`.

---

### Task 10: Los muros y los clasificadores de macOS

**Files:**
- Modify: `crates/clio-toolhost/src/walls.rs` y `crates/clio-toolhost/src/ask.rs`: filas y
  patrones nuevos en la misma tabla de todos los sistemas (la fase 0, tarea 9, decidió no
  partirla: una fila cuya ruta no existe no cierra nada)
- Create: casos nuevos en `testing/attacks/cases/` (a partir del 112) y su línea en
  `docs/security.md`
- Modify: `docs/security.md` (S-75, S-76, S-80 dicen también las rutas de macOS)

- [ ] **Paso 1. Almacenes de credenciales** (filas `Hidden`, sin clientes salvo que se diga).
  Lista de partida, a completar mirando un Mac real en la fase 5:
  - `~/Library/Keychains`, `/Library/Keychains`
  - navegadores: `~/Library/Application Support/Google/Chrome`, `…/BraveSoftware`,
    `…/Microsoft Edge`, `…/Firefox`, `~/Library/Safari`, `~/Library/Cookies`,
    `~/Library/HTTPStorages`
  - gestores de contraseñas y nube: `~/Library/Group Containers` (ahí guardan 1Password, iCloud y
    otros), `~/Library/Application Support/1Password`, `~/Library/Mobile Documents`
  - correo y mensajes: `~/Library/Mail`, `~/Library/Messages`
  - contenedores: `~/.docker/run/docker.sock`, `/var/run/docker.sock`, `~/.colima`, `~/.orbstack`
  - el agente de ssh del sistema: la carpeta de `SSH_AUTH_SOCK`
    (`/private/tmp/com.apple.launchd.*`)
- [ ] **Paso 2. El Llavero como muro**, además de sus archivos: el servicio mach que salió de J,
  negado en todo perfil. Ninguna línea lo abre.
- [ ] **Paso 3. Lanzadores** (lo que corre algo fuera de la jaula; hoy `systemd-run`, `busctl`…):
  `launchctl`, `open`, `osascript`, `automator`, `shortcuts`, y escribir en
  `~/Library/LaunchAgents`, `/Library/LaunchAgents`, `/Library/LaunchDaemons` y en los elementos de
  inicio de sesión.
- [ ] **Paso 4. Leer el sello** (el par de `systemd-creds decrypt`, S-80): una línea que nombra
  `security` con `find-generic-password`, `find-internet-password`, `dump-keychain` o `export`,
  en cualquier forma (argumento, `$(…)`, `xargs`), es de la persona.
- [ ] **Paso 5. Lo de Clio** (el par de `systemctl … clio`): `launchctl` con la etiqueta de Clio
  (`com.clio.services`), y su `.plist`.
- [ ] **Paso 6.** Un caso de ataque por cada fuga probada en E y por cada fila de los pasos 2 a 5.
  Cada uno con su prueba, como los 109 que hay.
- [ ] **Paso 7.** Commit: `feat(toolhost): los muros y los lanzadores de macOS`.

---

### Task 11: Las pruebas, obligatorias en macOS

**Files:**
- Modify: `.github/workflows/ci.yml`, `scripts/rule-coverage.sh`, `scripts/rule-coverage.exempt`

- [ ] **Paso 1.** En el trabajo `rust (macos-latest)`: un paso que prueba `sandbox-exec` y pone
  `CLIO_REQUIRE_JAIL=1`. Si no arranca es un error del trabajo, no un aviso (en macOS no hay nada
  que instalar: si falla, algo está mal).
- [ ] **Paso 2.** Instalar lo de Pi también en macOS y poner `CLIO_REQUIRE_PI=1` (hoy ese paso
  puede ser solo de Ubuntu: leerlo).
- [ ] **Paso 3.** Repasar las pruebas marcadas solo-Linux (el número que dejó la fase 0). Cada una
  queda en uno de tres estados: corre en los dos sistemas; tiene un par de macOS con el mismo
  nombre más `_on_macos`; o mira algo que solo existe en Linux (argumentos de `bwrap`, seccomp) y
  lleva un comentario de una línea que lo dice.
- [ ] **Paso 4.** `rule-coverage.sh` por sistema: una regla cuya única prueba es solo de Linux
  falla, salvo que `rule-coverage.exempt` diga por qué esa regla no existe en macOS.
- [ ] **Paso 5.** `just attacks` en el trabajo de macOS. Commit:
  `test: las pruebas de jaula son obligatorias en macOS`.

---

### Task 12: `doctor` y los documentos

**Files:**
- Modify: `crates/clio-brain/src/cli/doctor.rs`, `docs/usage.md`, `docs/threat-model.md`,
  `docs/security.md`, `docs/decisions/0009-pi-runs-inside-a-jail.md`

- [ ] **Paso 1.** `doctor` en macOS dice de la jaula lo mismo que en Linux, con sus niveles: lista
  (`sandbox-exec`, la versión de macOS), apagada (FAIL), no arranca (FAIL, con la razón; una de
  ellas, «Clio ya corre dentro de otra jaula»). Faltan las herramientas de Apple: FAIL con el
  comando para instalarlas.
- [ ] **Paso 2.** `docs/threat-model.md`: qué no hace la jaula de macOS, con la misma franqueza que
  la de Linux (hoy dice: sin filtro seccomp, sin cuota de disco, sin defensa ante un fallo del
  kernel). Añadir: `sandbox-exec` obsoleto, CPU sin tope duro, sin `sudo` en la consola.
- [ ] **Paso 3.** `docs/usage.md`: las secciones de la jaula y del modo host dicen los dos sistemas.
- [ ] **Paso 4.** Si algún prompt nombra `bwrap`, `systemctl` u otra cosa de Linux
  (`grep -rn 'bwrap\|systemctl\|apt ' crates/*/src --include=*.md --include=*.txt` y los textos de
  prompt en el código), darle su texto por sistema y subir su versión.
- [ ] **Paso 5.** Commit: `docs: la jaula en macOS`.

---

### Task 13: Una sesión propia para cada hijo en macOS

**Files:**
- Modify: `crates/clio-core/src/sys/macos.rs` (`session_program`), `crates/clio-core/src/child.rs`
- Create: un subcomando oculto de `clio` que abre la sesión y ejecuta el programa

Hoy `child::command` le da a cada hijo una sesión propia con `setsid(1)` en Linux; en macOS no
hay ese programa y el hijo solo tiene su grupo de procesos: no puede leer el terminal del chat,
pero uno que ignora `SIGTTOU` puede cambiarlo (lo que provocó el fallo del CI del 2026-11-29).

- [ ] **Paso 1 (prueba primero).** La prueba de `child.rs`
  `a_child_cannot_open_the_terminal_its_parent_controls` corre en macOS (hoy se salta).
- [ ] **Paso 2.** Un subcomando de `clio` (`clio __session -- <programa> <args…>`) que llama a
  `rustix::process::setsid()` y ejecuta el programa con `CommandExt::exec`, sin `unsafe`.
- [ ] **Paso 3.** `session_program()` en macOS devuelve el `clio` en uso. Ojo: `clio-vault` y
  otros binarios también usan `child::command`; o reciben la ruta de `clio`, o el mismo
  subcomando vive en una biblioteca que cada binario expone.
- [ ] **Paso 4.** Commit: `feat(core): en macOS cada hijo tiene su propia sesión`.

Al terminar esta fase macOS sigue sin publicarse: `install.sh` lo sigue rechazando.
