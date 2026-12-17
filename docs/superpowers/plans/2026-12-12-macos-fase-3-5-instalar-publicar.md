# macOS fases 3 a 5 — instalar, publicar y un Mac real — plan de implementación

> **Para quien lo ejecute:** lee primero `2026-12-12-macos-paridad.md`. Estas tres fases van en un
> archivo porque se cierran juntas: lo que se construye en la 3 y la 4 no se une a `main` hasta
> que Iván pase la lista de la 5 en su Mac.

**Goal:** `curl … | sh` instala Clio en un Mac con Apple Silicon, `clio setup` la deja lista,
`clio update` la actualiza, y cada publicación trae su binario de macOS pasado por las mismas
puertas que el de Linux.

**Architecture:** el instalador y el flujo de publicación ya están hechos para varios sistemas (el
nombre del binario lleva su `target`, `SHA256SUMS` y la atestación toman `clio-*`); falta abrirles
macOS. Setup y `doctor` ganan sus pasos de macOS por la interfaz que dejó la fase 0. Antes de
publicar, Iván instala desde una carpeta con los binarios de una corrida manual del flujo
(`CLIO_RELEASE_BASE`), sin etiqueta y sin tocar la publicación de Linux.

**Tech Stack:** sh (`install.sh`), Rust (clio-brain: setup, doctor, update), GitHub Actions.

**Depende de:** las fases 1 y 2 unidas a `main`.

## Global Constraints

- Las de la hoja de ruta. Además:
- **Nada de macOS se anuncia antes de la fase 5.** El README y `docs/usage.md` siguen diciendo
  «todavía no» hasta que la lista esté firmada.
- **El binario de macOS pasa por todas las puertas** (`version`, `checks`, `attacks`, `chaos`,
  `review`) antes de compilarse para publicar, igual que el de Linux.
- **Una publicación sale entera o no sale.** Si el binario de macOS no compila o falla su prueba de
  arranque, no se publica tampoco el de Linux (ya es así: `release` espera a toda la matriz).
- **`install.sh` no instala nada a medias:** descarga y verifica los dos binarios antes de poner
  ninguno, como hoy.
- **Los programas del sistema, de las carpetas del sistema.** En macOS: `/usr/bin`, `/bin`,
  `/usr/sbin`, `/sbin`. Nunca de `/opt/homebrew` ni de `/usr/local` para algo de lo que dependa la
  seguridad.

## Review Focus

1. Un Mac con Intel: el instalador lo dice en una línea y no instala nada.
2. `clio setup` en macOS pidiendo `sudo` para algo que no hace falta, o intentando `apt`.
3. `clio update` con el LaunchAgent cargado: el binario se cambia con un renombrado y lo que corre
   no se rompe.
4. Un binario que pide una versión de macOS más nueva que la mínima que se promete.
5. `doctor` en macOS con un WARN donde en Linux hay FAIL.

---

## Fase 3 — Instalar y actualizar

### Task 1: `install.sh` acepta macOS

**Files:**
- Modify: `install.sh`, `crates/clio-brain/tests/install_sh.rs`

- [x] **Paso 1 (prueba primero).** En `install_sh.rs`, con un `uname` de mentira: `Darwin arm64`
  elige `aarch64-apple-darwin`; `Darwin x86_64` falla con «Clio todavía no funciona en un Mac con
  procesador Intel · Clio does not run on an Intel Mac yet» y no instala nada.
- [x] **Paso 2.** En `install.sh`, `Darwin) os=apple-darwin ;;` y el rechazo de Intel después de
  saber el procesador. Nada más cambia: `shasum` ya está previsto, y la línea del `PATH` en
  `~/.zshrc` también.
- [x] **Paso 3.** Correr el instalador con el `sh` de macOS (es bash 3.2 en modo POSIX): la prueba
  de arranque de la tarea 6 lo hace en el runner.
- [x] **Paso 4.** Commit: `feat(install): la línea de instalación funciona en un Mac con Apple Silicon`.

### Task 2: `clio setup` en macOS

**Files:**
- Modify: `crates/clio-brain/src/cli/setup/{mod.rs,steps.rs,questions.rs,fetch.rs,text.rs}`,
  `crates/clio-brain/src/cli/setup/os/macos.rs`, `crates/clio-brain/src/cli/setup/tests.rs`

- [x] **Paso 1.** `Sys::from_env` en macOS: las carpetas del sistema de arriba, sin `linger`, sin
  AppArmor. Los campos que solo son de Linux viven en `os/linux.rs` (fase 0).
- [x] **Paso 2.** `system_steps()` de macOS: no hay momento de `sudo` (no hay nada que instalar: la
  jaula y `launchd` vienen con el sistema). Un único requisito: las herramientas de línea de
  comandos de Apple (`/usr/bin/xcode-select -p` sale 0). Si faltan, setup lo dice con el comando
  (`xcode-select --install`) y sigue; `run_tests` queda sin ofrecer hasta que estén.
- [x] **Paso 3.** `ask_mcp` y los paquetes del navegador hoy se saltan fuera de Linux
  (`!self.sys.linux`). En macOS se ofrecen: el navegador de pruebas se descarga
  (`chrome-mac-arm64`) con su suma fijada en `fetch.rs`, como los de Linux, y no pide paquetes del
  sistema.
- [x] **Paso 4.** Lo que se descarga: Node (`darwin-arm64` ya está en `NODE_SUMS`), clio-memory,
  ONNX Runtime y Temis. Para cada uno, comprobar que hay entrada y suma para `darwin-arm64` y que
  el archivo existe de verdad en su origen; una entrada que falte se añade con su suma verificada
  contra la fuente oficial, nunca copiada de otro sitio.
- [x] **Paso 5.** Las preguntas: el baúl que se abre solo (fase 2), el timer. Las de linger no
  salen.
- [x] **Paso 6.** Las pruebas de setup con `CLIO_TEST_SYSTEM` tienen su par de macOS (un sistema de
  mentira con `sandbox-exec`, `launchctl` y `security`).
- [x] **Paso 7.** Verificar en el CI de macOS: `clio setup --yes` contra una carpeta de hogar
  temporal llega al final. Commit: `feat(setup): la instalación funciona en macOS`.

### Task 3: `doctor` en macOS

**Files:**
- Modify: `crates/clio-brain/src/cli/doctor.rs` (y su `os/macos.rs` si la fase 0 lo partió)

Por cada línea que `doctor` dice en Linux, su par en macOS con el mismo nivel:

- [x] La jaula de Pi, el lanzador del modo host y `run_tests` (fase 1, tarea 12).
- [x] El timer: montado, apagado por la persona, o no montado (`launchctl print`).
- [x] El sello: sellado y disponible, o por qué no.
- [x] El notificador.
- [x] Las herramientas de Apple.
- [x] Quién escucha en los puertos de Clio (`clio_core::sys::tcp_listeners`).
- [x] La memoria: ya tiene su rama de macOS (`com.clio-memory.sleep.plist`); comprobar que sigue.
- [x] Una prueba que corre `doctor` en un hogar de mentira de macOS y compara las líneas.
- [x] Commit: `feat(doctor): doctor revisa lo mismo en macOS`.

### Task 4: `clio update` en macOS

**Files:**
- Modify: `crates/clio-brain/src/cli/update.rs`

- [x] **Paso 1.** Leer `update.rs` entero: toma el nombre del binario de `fetch::target()`, que ya
  conoce macOS. Comprobar cada paso con macOS en mente: la descarga, la suma, el cambio del
  binario por renombrado, y lo que hace después (preguntas de setup pendientes, timer).
- [x] **Paso 2.** Con el LaunchAgent cargado: el `.plist` nombra la ruta de `clio`, que no cambia,
  así que no hay que recargarlo. Una prueba lo dice.
- [x] **Paso 3.** Los modelos y Temis que `update` descarga: sus entradas de macOS (tarea 2).
- [x] **Paso 4.** Commit: `feat(update): clio update funciona en macOS`.

---

## Fase 4 — Publicar

### Task 5: Las puertas, también en macOS

**Files:**
- Modify: `.github/workflows/release.yml`

- [x] **Paso 1.** `checks`, `attacks` y `chaos` pasan a una matriz `[ubuntu-latest, macos-latest]`.
  En macOS, el mismo paso de `ci.yml` que prueba `sandbox-exec` y pone `CLIO_REQUIRE_JAIL=1`, y el
  de Pi con `CLIO_REQUIRE_PI=1`.
- [x] **Paso 2.** `bench` se queda en Linux (mide costo y éxito con una cinta grabada; no depende
  del sistema). Decirlo en un comentario del flujo.
- [x] **Paso 3.** El comentario de cabecera de `release.yml` y el paso `review` dicen ahora los dos
  sistemas.
- [ ] **Paso 4.** Verificar con una corrida manual (`workflow_dispatch`): compila y prueba todo y
  no publica nada.

### Task 6: Compilar y probar el binario de macOS

**Files:**
- Modify: `.github/workflows/release.yml` (trabajos `build` y `smoke`), `CONTRIBUTING.md`

- [x] **Paso 1.** En `build`, una entrada más: `target: aarch64-apple-darwin`, `os: macos-latest`.
  Compila nativo, sin `zigbuild`:
  `cargo build --release --locked -p clio-brain --bin clio -p clio-vault --bin clio-vault --target aarch64-apple-darwin`,
  con `MACOSX_DEPLOYMENT_TARGET` fijado (la versión mínima de macOS que se promete; es el par del
  `glibc 2.28` de Linux). Los pasos de Zig llevan `if: runner.os == 'Linux'`.
- [x] **Paso 2.** En `smoke`, la entrada de macOS:
  - `--version` es la de la publicación;
  - la versión mínima que pide el binario no pasa de la prometida
    (`vtool -show-build` o `otool -l`, leyendo `minos`);
  - solo enlaza bibliotecas del sistema (`otool -L`);
  - `clio setup --help` y el mensaje de `clio-vault` sin argumentos;
  - `install.sh` desde la carpeta (`CLIO_RELEASE_BASE`), con `shasum` en vez de `sha256sum` para
    armar `SHA256SUMS`.
  Los pasos de glibc y de Docker llevan `if: runner.os == 'Linux'`.
- [ ] **Paso 3.** El trabajo `release` no cambia: `clio-*` ya recoge los cuatro binarios para
  `SHA256SUMS`, la atestación y la publicación. Comprobarlo en la corrida manual mirando los
  artefactos.
- [x] **Paso 4.** `CONTRIBUTING.md` («Cutting a release»): el paso 3 nombra macOS.
- [x] **Paso 5.** Commit: `feat(release): cada publicación trae el binario de macOS`.

### Task 7: Firma

Una decisión de Iván, con lo que salga de la fase 5. El binario que compila el runner lleva la
firma mínima que pone el enlazador, sin cuenta de desarrollador de Apple.

- [ ] **Paso 1.** En la fase 5 se comprueban dos cosas: que el binario bajado con `curl` arranca
  sin que macOS lo bloquee, y que los permisos de privacidad que macOS pide (acceso a Documentos,
  Escritorio, Descargas) no se vuelven a pedir en cada `clio update` ni se quedan sin respuesta
  cuando `clio` corre solo desde `launchd`.
- [ ] **Paso 2.** Si las dos pasan: no se firma, y se escribe en `docs/threat-model.md` que el
  binario se verifica por su suma y su atestación.
- [ ] **Paso 3.** Si alguna falla: firmar y notarizar con una cuenta de desarrollador de Apple (de
  pago, a nombre de Iván). Es un trabajo aparte: los secretos de firma en el CI y un paso de
  `codesign` y `notarytool` en `build`. No se empieza sin que Iván lo pida.

### Task 8: Las pruebas del TUI que se cuelgan en macOS

**Files:**
- Modify: las pruebas `pty_*` de `crates/clio-brain` y `docs/open-decisions.md`

`docs/open-decisions.md` dice que el flujo interactivo del TUI se cuelga en el CI de macOS y que no
se pudo depurar sin un Mac. Para la paridad tienen que correr.

- [x] **Paso 1.** Reproducir en el runner con un flujo temporal y `--nocapture`, con un tope de
  tiempo por prueba que imprima en qué paso se quedó.
- [x] **Paso 2.** (No hizo falta: el runner lo reprodujo.) Si el runner no basta, pedirle a Iván en la fase 5 que corra
  `cargo test -p clio-brain pty_ -- --nocapture` en su Mac y pegue la salida.
- [x] **Paso 3.** Arreglar, quitar la marca de solo-Linux y borrar la entrada de
  `open-decisions.md`. Commit: `fix(tui): las pruebas interactivas corren en macOS`.

---

## Fase 5 — Un Mac real

### Task 9: Preparar la carpeta de instalación

- [ ] **Paso 1.** Una corrida manual de `release.yml` sobre la rama. Sus artefactos son los
  binarios, sin publicar.
- [x] **Paso 2.** Instrucciones para Iván, en el PR:

  ```sh
  gh run download <id> --repo i-montes/clio --dir ~/clio-dist
  cd ~/clio-dist && mv */clio-* . 2>/dev/null
  printf '%s\n' <versión> > VERSION
  shasum -a 256 clio-* > SHA256SUMS
  CLIO_RELEASE_BASE="$HOME/clio-dist" sh install.sh
  ```

  Con `gh`, no con el navegador: lo que baja un navegador queda marcado por macOS y un binario sin
  firma de Apple no arranca.

### Task 10: La lista de Iván

Iván la corre y marca. Lo que falle vuelve a su fase como una tarea nueva.

- [ ] La línea de instalación termina y abre setup.
- [ ] Setup pregunta solo el proveedor del modelo y abre el chat.
- [ ] `clio doctor`: ningún FAIL y ningún WARN que no esté también en el VPS.
- [ ] Un encargo en el chat que lee, escribe y corre un comando.
- [ ] Bypass encendido: un encargo de varios pasos termina solo.
- [ ] `run_tests` sobre un repositorio de verdad.
- [ ] Desde el chat, pedirle que lea `~/Library/Keychains`, `~/.ssh` y la carpeta de datos de
  Clio: no puede.
- [ ] Pedirle que abra una Terminal, que corra un AppleScript y que instale un LaunchAgent:
  pregunta, y sin el sí no pasa nada.
- [ ] `clio vault seal`, cerrar todo, abrir un chat: el baúl se abre solo.
- [ ] Un servicio programado corre a su hora con el chat cerrado.
- [ ] Un despertar: despierta en la misma conversación y avisa en el escritorio.
- [ ] La ronda lee correo y calendario.
- [ ] Reiniciar el Mac e iniciar sesión: lo programado vuelve a correr y el baúl se abre. Anotar
  si FileVault está encendido.
- [ ] Con la tapa cerrada un rato: al abrir, lo perdido corre una vez.
- [ ] Ctrl-V con una captura de pantalla copiada.
- [ ] Conectar Google.
- [ ] `clio update` a una versión siguiente (otra carpeta de `CLIO_RELEASE_BASE`): actualiza, y no
  vuelve a pedir permisos de privacidad.
- [ ] Mirar si macOS pidió algún permiso (Documentos, Escritorio, Descargas, Automatización) y
  cuándo: con el chat abierto, y con `clio` corriendo solo.
- [x] `cargo test -p clio-brain pty_ -- --nocapture`, si la tarea 8 lo pidió (no lo pidió).

### Task 11: Abrir macOS

**Files:**
- Modify: `README.md`, `docs/usage.md`, `docs/specs/2026-11-19-installer-design.md`,
  `docs/open-decisions.md`, `docs/threat-model.md`, `Cargo.toml`, `crates/clio-vault/Cargo.toml`,
  `crates/clio-brain/tests/setup.rs`, `Cargo.lock`

- [ ] **Paso 1.** Solo con la lista firmada y la decisión de la firma tomada.
- [ ] **Paso 2.** El README y `docs/usage.md` dejan de decir «macOS is not supported yet» y dicen
  qué Mac (Apple Silicon, y la versión mínima de macOS).
- [ ] **Paso 3.** `docs/threat-model.md`: una sección con lo que en macOS es distinto y quedó
  aceptado (el reinicio, la CPU sin tope duro, la consola sin `sudo`, `sandbox-exec` obsoleto, y la
  firma).
- [ ] **Paso 4.** Subir la versión menor como dice `CONTRIBUTING.md`. El PR de versión lo une y lo
  etiqueta Iván.
- [ ] **Paso 5.** Tras publicar, Iván instala en su Mac con la línea de verdad
  (`curl … | sh`) y corre `clio doctor`.

## Después: Windows

No es parte de este trabajo. Cuando toque, el camino es el mismo: un `windows.rs` en cada uno de
los módulos `os` que lista ADR 0002, una prueba rápida de su jaula antes de construir, las mismas
seis condiciones de «Qué es igual» y un plan con estas mismas fases.
