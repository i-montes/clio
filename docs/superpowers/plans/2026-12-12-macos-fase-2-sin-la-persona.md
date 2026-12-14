# macOS fase 2 — lo que corre sin la persona — plan de implementación

> **Para quien lo ejecute:** lee primero `2026-12-12-macos-paridad.md`. Como la fase 1, empieza
> con una prueba rápida cuyas respuestas van al diseño antes de construir.

**Goal:** en macOS lo programado corre solo (servicios, ronda, despertares, away), el baúl se abre
sin nadie tras un reinicio, Clio avisa en el escritorio y se puede pegar una imagen en el chat.

**Architecture:** un LaunchAgent de la persona (`~/Library/LaunchAgents/com.clio.services.plist`)
corre `clio services run-due` cada minuto, igual que hoy el timer de systemd. Lo que en Linux es
un `systemd-run --scope` (parar desde fuera lo que se pasa de tiempo) es un proceso guardián del
propio `clio`. El sello del baúl va al Llavero de inicio de sesión, por `/usr/bin/security`. Los
avisos y la imagen del portapapeles, por `/usr/bin/osascript`.

**Tech Stack:** Rust (clio-brain, clio-toolhost), `launchd`, el Llavero, AppleScript.

**Spec:** `docs/superpowers/specs/2026-12-12-macos-sin-la-persona-design.md` (tarea 1).

**Depende de:** la fase 1. El guardián corre lo suyo dentro de la jaula, y el Llavero tiene que
estar fuera del alcance de un comando (fase 1, tareas 6 y 10) antes de guardar nada en él.

## Global Constraints

- Las de la hoja de ruta. Además:
- **El timer es de la persona.** Lo monta su propio `clio` (setup, o al abrir un chat), nunca el
  modelo ni una herramienta. `clio services disable` lo apaga y se queda apagado, como hoy.
- **La frase del baúl nunca es un argumento.** Ni al sellar ni al abrir: entra y sale por la
  entrada y la salida estándar de `security`. Tampoco va a un log, a una variable ni a un mensaje.
- **Lo que hay en el Llavero solo lo lee la persona.** Ninguna herramienta, ningún comando de la
  consola y ningún servicio: lo impiden el perfil de la jaula y el clasificador (fase 1).
- **El aviso lleva texto del modelo fuera de toda jaula.** Pasa por la limpieza y el recorte de hoy
  (S-83) y llega al notificador como dato, nunca dentro del guion que se ejecuta.
- **Un programa del sistema por su ruta fija**, y el doble de las pruebas solo en compilación de
  depuración, como hoy `CLIO_NOTIFY_SEND`.

## Review Focus

1. La frase del baúl visible en `ps`, en un `.plist`, en un log de `launchd` o en un mensaje de error.
2. Un texto del modelo que termina ejecutado por `osascript`.
3. Un servicio de agente o una ronda que sigue corriendo pasado su tiempo cuando `clio` se cuelga.
4. Dos `run-due` a la vez (el LaunchAgent y un chat abierto): los candados de hoy tienen que bastar.
5. Un `.plist` escrito con una ruta que rompe el XML.

---

### Task 1: Prueba rápida y diseño (puerta)

**Files:**
- Create (descartables): `.github/workflows/macos-spike.yml`, `testing/macos-spike/run2.sh`
- Create: `docs/superpowers/specs/2026-12-12-macos-sin-la-persona-design.md`

En el runner de `macos-latest`. Lo que el runner no pueda mostrar (reinicio, avisos en pantalla)
queda escrito como pregunta para la fase 5.

- [ ] **A. LaunchAgent.** Escribir un `.plist` con `StartInterval` 60 y `RunAtLoad`, y cargarlo
  con `launchctl bootstrap gui/$(id -u) <plist>`. ¿Corre? ¿Qué permisos de archivo exige `launchd`
  (¿acepta 0600?)? Estado con `launchctl print gui/<uid>/<etiqueta>`; quitarlo con
  `launchctl bootout`. Qué pasa al cargarlo dos veces.
- [ ] **B. Lo perdido.** Con el equipo dormido o el agente descargado un rato: al volver, ¿corre
  una vez o una por cada minuto perdido? (Hoy `Persistent=true` da una.)
- [ ] **C. Llavero.** Con `/usr/bin/security -i` (lee órdenes de su entrada estándar):
  `add-generic-password -a <usuario> -s clio-vault -U -w <hex>` y después
  `find-generic-password -a <usuario> -s clio-vault -w`. Confirmar que el secreto no aparece en
  `ps` en ningún momento, que no hay ventana de permiso al leerlo desde el mismo programa, y qué
  sale cuando el Llavero está bloqueado o el elemento no existe (códigos y textos).
- [ ] **D. Guardián.** Un `clio` de mentira que lanza un `sleep 600` en su propio grupo y debe
  morir a los 5 s aunque quien lo pidió reciba `SIGSTOP`. Confirmar que el guardián, lanzado en su
  propia sesión, cumple.
- [ ] **E. Aviso.** `/usr/bin/osascript -e 'on run argv' -e 'display notification (item 1 of argv)
  with title (item 2 of argv)' -e 'end run' -- "<texto>" "Clio"`. Con un texto que lleva comillas,
  `\`, saltos de línea y algo que parece AppleScript: sale tal cual y nada se ejecuta. Anotar qué
  pasa sin sesión gráfica (el código de salida).
- [ ] **F. Portapapeles.** `osascript -e 'the clipboard as «class PNGf»'` con una imagen copiada
  (`osascript -e 'set the clipboard to (read (POSIX file "x.png") as «class PNGf»)'`): qué formato
  imprime y cómo se vuelve a bytes. Sin imagen: qué error.
- [ ] **G. La carpeta de los sockets.** Sin `XDG_RUNTIME_DIR` (macOS no lo define), Clio pone sus
  sockets en `<temp_dir>/clio-<uid>` (`cli::home::runtime_dir`). ¿El LaunchAgent ve el mismo
  `TMPDIR` que la terminal? Si no, la terminal y lo programado buscarían el baúl en carpetas
  distintas: fijar una ruta que no dependa del entorno (y que quepa en los 104 bytes de un socket
  en macOS). La ruta que quede se le dice a clio-memory, que pide la llave de Temis por
  `vault-gateway.sock` (hoy solo con `XDG_RUNTIME_DIR`).
- [ ] **Cierre.** El diseño con las respuestas, y con dos decisiones para Iván:
  - **Reinicio.** En Linux con linger lo programado corre sin que nadie inicie sesión. En macOS un
    LaunchAgent y el Llavero esperan al inicio de sesión. Con FileVault (lo normal en un Mac) el
    disco no se abre hasta que alguien pone su contraseña, y eso ya es iniciar sesión. Recomendación:
    aceptar el LaunchAgent, decirlo en `doctor` y en S-80, y confirmarlo en la fase 5. La
    alternativa (un LaunchDaemon, que pide `sudo` y no puede leer el Llavero de la persona) es peor.
  - **CPU.** No hay tope duro de CPU sin cgroups; queda prioridad baja.
- [ ] Commit: `docs: diseño de lo que corre sin la persona en macOS`. **No seguir sin el sí de Iván.**

---

### Task 2: El timer con `launchd`

**Files:**
- Modify: `crates/clio-brain/src/cli/timer/macos.rs`, `crates/clio-brain/src/cli/services.rs`
  (los textos que dicen «systemd»), `crates/clio-brain/src/cli/doctor.rs`
- Test: `crates/clio-brain/src/cli/timer/macos.rs`, y las pruebas de `services` con un `launchctl`
  de mentira en `CLIO_TEST_SYSTEM`

- [ ] **Paso 1 (prueba primero).** El `.plist`: etiqueta `com.clio.services`,
  `ProgramArguments` = `[<clio>, "services", "run-due"]`, `StartInterval` 60, `RunAtLoad` true,
  `ProcessType` `Background`, salida y errores a un archivo en la carpeta de datos de Clio. La
  ruta de `clio` pasa la misma regla que hoy (`units`): absoluta y sin espacios ni caracteres
  raros; además se escapa para XML. Una ruta mala es `Err` con el texto de hoy.
- [ ] **Paso 2.** `tool()` = `/bin/launchctl` (o el doble). `enable_in`: escribe el archivo con
  `write_unit` (el mismo cuidado de hoy: archivo nuevo, sin seguir enlaces, renombrado al final) y
  `launchctl bootstrap gui/<uid>`. Cargarlo cuando ya está cargado no es un error.
- [ ] **Paso 3.** `disable_in`: `bootout` y borrar el archivo. `files_exist` y `on` (por
  `launchctl print`).
- [ ] **Paso 4.** `runs_without_a_session()` devuelve lo que decidió el diseño, y
  `keep_running_hint()` `None` (no hay un `enable-linger` que ofrecer).
- [ ] **Paso 5.** `ensure_timer` al abrir un chat funciona sin cambios (ya es común). Sus mensajes
  dejan de decir «systemd» en macOS.
- [ ] **Paso 6.** Verificar en el CI de macOS: una prueba que monta el timer de verdad en el
  runner contra un `clio` de mentira, espera a que corra una vez y lo desmonta.
- [ ] **Paso 7.** Commit: `feat(services): lo programado corre con launchd en macOS`.

---

### Task 3: El tope desde fuera (el guardián)

**Files:**
- Create: un subcomando oculto de `clio` (junto a los que ya hay, como `pi-net`):
  `crates/clio-brain/src/cli/outside/guard.rs`
- Modify: `crates/clio-brain/src/cli/outside/macos.rs`, y los cuatro sitios que la fase 0 pasó a
  `outside` (`services.rs`, `round.rs`, `agent_service.rs`, `vault.rs`)

Lo que hay que igualar de `systemd-run --scope`: lo que corre dentro se para a su hora **aunque
quien lo lanzó se cuelgue o muera**, con su tope de memoria y de procesos, y queda dicho que se
paró desde fuera (`STOPPED_OUTSIDE`).

- [ ] **Paso 1 (prueba primero).** `clio outside-guard --secs N --memory-mb M --tasks T -- <cmd…>`:
  lanza `<cmd>` en un grupo propio, espera, y pasado `N` o pasado un tope mata el grupo y sale con
  un código que dice cuál. Prueba: un `sleep 600` con `--secs 2` muere a los 2 s; con el padre
  parado (`SIGSTOP`) también.
- [ ] **Paso 2.** El guardián corre en su propia sesión y no hereda nada de quien lo llama salvo
  la entrada, la salida y los errores. Reutiliza el guardián de memoria y procesos de la fase 1
  (`clio-node/src/jail/guard.rs`); no se escribe otro.
- [ ] **Paso 3.** `outside::tool()` en macOS devuelve la ruta del propio `clio`
  (`std::env::current_exe`), y `prefix` arma la línea del paso 1. Los `NO_SCOPE` dejan de salir.
- [ ] **Paso 4.** Las pruebas de servicios de agente, ronda y baúl que hoy usan un `systemd-run` de
  mentira corren en macOS con el guardián de verdad.
- [ ] **Paso 5.** En Linux no cambia nada: sigue `systemd-run`. (El guardián valdría también allí,
  pero los cgroups son mejores; no se toca.)
- [ ] **Paso 6.** Commit: `feat(services): en macOS un guardián para lo que se pasa de tiempo`.

---

### Task 4: El sello del baúl en el Llavero

**Files:**
- Modify: `crates/clio-brain/src/cli/vault_seal/macos.rs`, `crates/clio-brain/src/cli/doctor.rs`,
  `crates/clio-brain/src/cli/setup/{questions.rs,steps.rs}` (la pregunta del baúl que se abre solo)
- Modify: `docs/security.md` (S-80)

- [ ] **Paso 1 (prueba primero, con un `security` de mentira).** `seal_with`: la frase, codificada
  en hexadecimal, va en una orden escrita en la entrada estándar de `security -i`. El doble guarda
  sus argumentos y su entrada: la frase no está en los argumentos, y la entrada es exactamente la
  orden esperada. En hexadecimal no hay comillas que escapar.
- [ ] **Paso 2.** `unseal_with`: `find-generic-password … -w` por la entrada de `security -i`; la
  salida se decodifica. Elemento que no existe → `Ok(None)`. Llavero bloqueado o lectura negada →
  `Err(UNSEAL_FAILED)`, el texto de hoy.
- [ ] **Paso 3.** `sealed(dirs)`: hoy es «existe `<data>/vault.sealed`». En macOS se deja un
  archivo marcador vacío con ese nombre al sellar, para que quien pregunta `sealed` no tenga que
  hablar con el Llavero. `forget` borra el elemento y el marcador.
- [ ] **Paso 4.** `available()`: `/usr/bin/security` existe y hay un Llavero de inicio de sesión.
- [ ] **Paso 5.** La pregunta de setup («el baúl que se abre solo») y su texto valen para macOS. Si
  sellar falla, avisa y la instalación sigue, como hoy.
- [ ] **Paso 6.** `doctor`: en Linux dice «sellado pero linger apagado»; en macOS, lo que decidió
  el diseño sobre el reinicio.
- [ ] **Paso 7.** Las pruebas de S-80 (`el sello es de la persona`, `descifrar el sello es siempre
  de la persona`) tienen su par de macOS. S-80 nombra los dos mecanismos.
- [ ] **Paso 8.** Verificar en el CI de macOS, contra el Llavero de verdad del runner: sellar,
  abrir, olvidar. Commit: `feat(vault): en macOS el sello va al Llavero`.

---

### Task 5: `run-due` abre el baúl y retoma, en macOS

**Files:**
- Modify: lo que haga falta en `crates/clio-brain/src/cli/{services.rs,away.rs,wakes.rs,round.rs}`
- Test: `crates/clio-brain/src/cli/away/tests.rs` y las pruebas de punta a punta de despertares

Casi todo es común y debería funcionar sin tocarlo. Esta tarea es comprobarlo.

- [ ] **Paso 1.** Correr en macOS las pruebas de `away`, `wakes`, `round` y `services` que la fase
  0 dejó marcadas solo-Linux, y quitarles la marca una por una.
- [ ] **Paso 2.** La prueba «run-due con un systemd-run doble y sin red» tiene su par con el
  guardián.
- [ ] **Paso 3.** `wakes.rs` identifica un proceso por cuándo arrancó: en macOS viene de
  `clio_core::sys::process_start` (fase 0), que en macOS ya usa `/bin/ps`. Faltan en su
  `macos.rs`: `user_name` (`/usr/bin/id -un`) y `tcp_listeners`
  (`/usr/sbin/lsof -nP -iTCP -sTCP:LISTEN`; con eso `doctor` vuelve a decir PASS o FAIL en S-38).
  `local_addrs` es de la fase 1, tarea 8. Cada una con su prueba sobre el propio proceso.
- [ ] **Paso 4.** Commit: `feat(away): los turnos sin nadie y los despertares corren en macOS`.

---

### Task 6: Avisos

**Files:**
- Modify: `crates/clio-toolhost/src/notify/macos.rs`, `crates/clio-brain/src/cli/doctor.rs`

- [ ] **Paso 1 (prueba primero).** `PROGRAM = "/usr/bin/osascript"`, `NOTIFY_ENV` vacío, y
  `argv(text)` el guion fijo de la prueba E con el texto como argumento después de `--`. Prueba:
  para cualquier texto, los argumentos anteriores a `--` son siempre los mismos.
- [ ] **Paso 2.** El escape de marcado de `notify-send` no aplica; el recorte, la limpieza del
  baúl, los enlaces reemplazados y el tope por hora sí (son comunes).
- [ ] **Paso 3.** `doctor`: hay notificador si existe `osascript` y hay sesión gráfica.
- [ ] **Paso 4.** La prueba de S-83 («el notificador es el de la persona donde la máquina tiene
  uno») con su par. Commit: `feat(notify): Clio avisa en el escritorio de macOS`.

---

### Task 7: Pegar una imagen

**Files:**
- Modify: `crates/clio-brain/src/cli/desktop/macos.rs`

- [ ] **Paso 1 (prueba primero).** El texto que imprime `osascript` (prueba F) convertido a bytes;
  una salida que no es eso, o que no empieza por la firma PNG, es «no image on the clipboard».
- [ ] **Paso 2.** `clipboard_png()` con `/usr/bin/osascript`. El tope de tamaño es el común.
- [ ] **Paso 3.** Commit: `feat(chat): Ctrl-V pega la imagen del portapapeles en macOS`.

---

### Task 8: Cierre de la fase

- [ ] `platform-seams.allow` sigue vacío.
- [ ] `rule-coverage.sh` pasa por sistema: S-69, S-78, S-80 a S-83 tienen prueba en macOS.
- [ ] `docs/usage.md`: `/services`, `/wakes`, `clio away`, `clio vault seal` dicen los dos sistemas.
- [ ] Preguntas que quedan para el Mac real (fase 5), escritas al final del diseño: el reinicio
  con y sin FileVault, el aviso en pantalla, y los permisos de privacidad cuando `clio` corre
  desde `launchd` sin terminal.
