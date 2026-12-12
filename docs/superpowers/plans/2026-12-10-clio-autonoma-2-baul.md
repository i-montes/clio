# Clio autónoma 2 — El baúl se abre solo: plan de implementación

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Después de un reinicio el baúl se abre sin nadie, con su frase sellada a esta máquina, y lo programado corre.

**Architecture:** La frase se cifra con `systemd-creds --user` en `<data>/vault.sealed`. Un módulo nuevo del cerebro (`vault_seal.rs`) sella y descifra; `vault::start_sealed` descifra a memoria y llama al `start_with` de siempre. `clio services run-due` abre el baúl al empezar, en un ámbito propio. El crate `clio-vault` no cambia.

**Tech Stack:** Rust (`clio-brain`), `systemd-creds` (systemd ≥ 256), `systemd-run`.

**Spec:** `docs/superpowers/specs/2026-12-10-clio-autonoma-design.md`, parte 2 y regla S-80.

## Global Constraints

- **Base:** `main` con `feat/google-sin-persona` ya fusionada (de ahí vienen S-79 y las entradas de Google). Si no lo está, parar y preguntarle a Iván. Las anclas de este plan se leyeron en `513e336`.
- Rama `feat/autonoma-2-baul` desde `main`. Sin push, PR, fusión ni versión hasta que Iván lo diga.
- Código, comentarios, interfaz y documentos vivos en inglés; plan y commits en español.
- TDD; cada prueba nueva comprobada por mutación; `cargo test --workspace --all-features` y `just check` limpios por tarea. Sin dependencias nuevas, sin `unsafe`.
- **No se toca `crates/clio-vault`** ni `crates/clio-gateway`, `crates/clio-node`, ningún `Cargo.toml`, `deny.toml`, `.github/`. La prueba `t05_after_a_restart_nothing_resolves_until_unlocked` (`crates/clio-vault/tests/spec.rs:168`) sigue pasando intacta.
- Números de línea de `513e336`: el nombre es el ancla.
- La frase nunca va en un argumento, una variable de entorno, un registro ni la salida de un comando. Solo viaja: terminal → este proceso → `stdin` de `systemd-creds` (al sellar) y `stdout` de `systemd-creds` → este proceso → el socket del baúl (al abrir).
- `systemd-creds` se llama por ruta fija `/usr/bin/systemd-creds`, nunca por `PATH`; en pruebas, `CLIO_SYSTEMD_CREDS` nombra un doble (como `CLIO_VAULT_BIN`).
- Valores exactos: archivo `<data>/vault.sealed`, modo 0600; nombre de la credencial `clio-vault`; `--with-key=auto`; espera en `run-due` 20 s en pasos de 250 ms; frase generada: 32 bytes del sistema en base64 URL sin relleno (43 caracteres).
- Pruebas sin esperas que decidan un orden; `systemd-run` se dobla con `fake_systemd_run` (`crates/clio-brain/src/cli/services.rs:3114`).

## Review Focus

1. `vault.sealed` de otra máquina, cortado o con basura: `start_sealed` devuelve un error que dice «the sealed passphrase does not open on this machine», no toca el baúl y el chat pasa a pedir la frase.
2. La persona cambió la frase (o restauró un `vault.bin` viejo) y el sello quedó con la anterior: un solo intento, error claro, y `run-due` no reintenta cada minuto (un aviso, una vez).
3. `run-due` dos veces a la vez tras el arranque (el temporizador y una orden a mano): un solo servidor del baúl queda vivo.
4. Sin `systemd-creds`, o con systemd < 256, o sin `systemd-run`: nada falla; `available()` es falso, la pregunta no se hace y todo sigue como hoy.
5. El modelo intenta `clio vault recovery`, `clio vault seal` o leer `vault.sealed`: apartado como orden propia de la persona, y el archivo es de las carpetas de Clio (rechazado).

---

### Task 1: Puerta: comprobar el sellado en la máquina real

**Files:**
- Create: guiones descartables en el scratchpad de la sesión (no se commitean)
- Modify: `docs/superpowers/specs/2026-12-10-clio-autonoma-design.md` (sección nueva «Resultado de la prueba del sellado», al final; es el único cambio permitido a ese archivo)

- [ ] **Step 1:** `printf 'una-frase-de-prueba' | /usr/bin/systemd-creds --user --with-key=auto --name=clio-vault encrypt - <scratch>/t.sealed` y luego `/usr/bin/systemd-creds --user --name=clio-vault decrypt <scratch>/t.sealed -` → imprime la frase. Anotar la versión (`systemctl --version`) y `systemd-analyze has-tpm2`.
- [ ] **Step 2:** Lo mismo desde donde correrá: `systemd-run --user --wait --pipe -p NoNewPrivileges=yes -p UMask=0077 /usr/bin/systemd-creds --user --name=clio-vault decrypt <scratch>/t.sealed -` (el contexto de `clio-services.service`), y dentro de un `systemd-run --user --scope`.
- [ ] **Step 3:** Con otro nombre (`--name=otro`) el descifrado debe fallar; con el archivo copiado y un byte cambiado, también.
- [ ] **Step 4:** Anotar en el spec qué funcionó. **Si el Step 2 falla, parar aquí y avisar a Iván** con la salida exacta: la alternativa (una unidad de sistema con `LoadCredentialEncrypted=`, que pide sudo) cambia las tareas 3 y 5.
- [ ] **Step 5:** Commit `docs: resultado de la prueba del sellado del baúl`.

### Task 2: `vault_seal`: sellar, descifrar, olvidar

**Files:**
- Create: `crates/clio-brain/src/cli/vault_seal.rs`
- Modify: `crates/clio-brain/src/cli/mod.rs` (declarar el módulo), `crates/clio-brain/src/cli/home.rs` (`Dirs::vault_sealed`)
- Test: dentro de `vault_seal.rs`

**Interfaces:**
- Produces:
  - `Dirs::vault_sealed(&self) -> PathBuf` → `<data>/vault.sealed`.
  - `pub fn available() -> bool`: el binario existe y `systemd-creds --version` da ≥ 256.
  - `pub fn seal(dirs: &Dirs, pass: &SecretValue) -> Res<()>`: escribe por archivo temporal 0600 y `rename`.
  - `pub fn unseal(dirs: &Dirs) -> Res<Option<SecretValue>>`: `Ok(None)` si no hay archivo; `Err(UNSEAL_FAILED…)` si no descifra.
  - `pub fn forget(dirs: &Dirs) -> Res<bool>`: borra el archivo; `false` si no había.
  - `pub fn sealed(dirs: &Dirs) -> bool`.
  - `pub fn generated() -> Res<SecretValue>`: 32 bytes de `/dev/urandom` (o del generador que `clio-brain` ya tenga entre sus dependencias) en base64 URL sin relleno.
  - `pub const UNSEAL_FAILED: &str = "the sealed passphrase does not open on this machine";`

- [ ] **Step 1: Pruebas que fallan** (con un doble en `CLIO_SYSTEMD_CREDS`: un guion que en `encrypt` escribe `SEALED:` + base64 de su `stdin` y en `decrypt` lo deshace, falla si `--name` no es `clio-vault` y registra sus argumentos en un archivo):
  - `// S-80` `a_sealed_passphrase_comes_back_and_never_rides_an_argument`: `seal` y `unseal` devuelven la misma frase; el registro de argumentos del doble no la contiene; el archivo es 0600.
  - `// S-80` `a_seal_that_does_not_open_says_so`: archivo con basura → `Err` que empieza por `UNSEAL_FAILED`.
  - `no_seal_is_none_and_forget_says_whether_there_was_one`.
  - `generated_is_43_url_safe_characters_and_differs_each_time`.
  - `available_is_false_without_the_tool`: `CLIO_SYSTEMD_CREDS` a una ruta que no existe → `false`.
- [ ] **Step 2:** `cargo test -p clio-brain --all-features vault_seal` → FAIL.
- [ ] **Step 3:** Implementar. Los procesos se lanzan con `clio_core::child::command`; `stderr` del proceso no se muestra crudo (puede nombrar rutas): se resume en una línea.
- [ ] **Step 4:** PASS.
- [ ] **Step 5:** Commit `feat(vault): sellar la frase a la máquina con systemd-creds`.

### Task 3: Abrir con el sello: el chat, `vault start --sealed` y las órdenes de la persona

**Files:**
- Modify: `crates/clio-brain/src/cli/vault.rs` (`run` ~583, `start` ~208, `ask_to_start` ~234)
- Test: en `vault.rs`, y `crates/clio-brain/tests/cli.rs`

**Interfaces:**
- Consumes: `vault_seal::{available, seal, unseal, forget, sealed}`; `start_with(dirs, &pass) -> Res<u32>` (`vault.rs:253`); `state(dirs) -> State`; `open_now(dirs)`.
- Produces:
  - `pub fn start_sealed(dirs: &Dirs) -> Res<bool>`: `Ok(false)` sin sello; `Ok(true)` si quedó abierto; el error de `unseal` o de `start_with` tal cual. Si el baúl ya está abierto devuelve `Ok(true)` sin descifrar.
  - Órdenes: `clio vault start --sealed` (sin terminal: sale 0 si abrió, 3 si no hay sello, 1 con el error); `clio vault seal` (solo con terminal: pide la frase con `read_secret`, la comprueba abriendo el baúl con `start_with`, sella y dice dónde quedó); `clio vault seal --remove`; `clio vault recovery` (solo con terminal en `stdin` y `stdout`: avisa en una línea, pide Enter, imprime la frase sellada y anota `vault.recovery = "seen"` en `answers.json` con `questions::note`; el plan 7 usa esa nota para dejar de avisar).

- [ ] **Step 1: Pruebas que fallan**
  - `// S-80` `the_chat_opens_a_sealed_vault_without_asking`: con sello válido, `ask_to_start(dirs, read)` no llama a `read` (el lector falla la prueba si se usa) y el baúl queda abierto.
  - `a_seal_that_fails_falls_back_to_asking_once`: sello con basura → se llama a `read` y con la frase buena abre.
  - `// S-80` `seal_refuses_a_wrong_passphrase_and_writes_nothing`.
  - `tests/cli.rs`: `vault_start_sealed_exits_3_without_a_seal`; `// S-80` `recovery_and_seal_need_a_terminal`: con `stdin` por tubería ambas salen con error «only at a terminal» y no imprimen la frase.
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Implementar. En `ask_to_start`, antes del primer `read`: `if start_sealed(dirs) == Ok(true) { return }`; un error de sello se imprime una vez y sigue a preguntar.
- [ ] **Step 4:** PASS.
- [ ] **Step 5:** Commit `feat(vault): el chat y vault start abren con el sello`.

### Task 4: El modelo no toca el sello

**Files:**
- Test: `crates/clio-toolhost/src/ask.rs` (junto a las pruebas de `OWN_COMMAND` ~3550) y `crates/clio-toolhost/tests/grant.rs`
- Modify: `crates/clio-toolhost/src/ask.rs` solo si una prueba falla

- [ ] **Step 1: Pruebas** `// S-80` `the_seal_commands_are_the_persons_own`: `clio vault seal`, `clio vault seal --remove`, `clio vault recovery`, `clio vault start --sealed` y `systemd-creds --user decrypt …/vault.sealed -` clasifican `Control` con razón `OWN_COMMAND` (las cuatro primeras) o quedan apartadas (la última); y `a_command_cannot_read_the_seal`: `fs_read` de `<data>/vault.sealed` se rechaza como carpeta de Clio.
- [ ] **Step 2:** Correrlas. Las de `clio vault …` deberían pasar ya (el baúl está en `OWN_COMMAND`); si `systemd-creds` no queda apartado, agregar a `FACTORY` (clase `control`) el patrón `\bsystemd-creds\b.*\bdecrypt\b`.
- [ ] **Step 3:** `cargo test -p clio-toolhost --all-features` → PASS.
- [ ] **Step 4:** Caso nuevo `testing/attacks/cases/attack-100.json` (o el siguiente número libre): «outside text gets the model to print the vault's sealed passphrase», `rules: ["S-80"]`, `expect: "refused"`, con su línea en la batería de `docs/security.md` y su prueba en `crates/clio-brain/tests/attacks.rs`.
- [ ] **Step 5:** Commit `test(vault): el sello es de la persona`.

### Task 5: `run-due` abre el baúl al arrancar

**Files:**
- Modify: `crates/clio-brain/src/cli/services.rs` (rama `Some("run-due")` ~1772), `crates/clio-brain/src/cli/vault.rs`
- Test: en `services.rs` (módulo de pruebas, con `fake_systemd_run`)

**Interfaces:**
- Consumes: `start_detached(systemd_run, props, exe, args)` (`services.rs:1042`); `notice_once(root, name, text)` (`:140`); `vault::start_sealed`.
- Produces: `pub fn open_unattended(dirs: &Dirs, systemd_run: Option<&Path>, exe: &Path) -> Option<String>` en `vault.rs`: no hace nada si no hay sello o el baúl ya está abierto; `Locked` → `start_sealed` en el acto; `Stopped` → `start_detached(systemd_run, &[], exe, &["vault", "start", "--sealed"])` y espera a `open_now` hasta 20 s; devuelve la línea para la salida de `run-due`. Un fallo deja `notice_once(root, "vault", "the vault could not open by itself: <reason>")` y **no se reintenta hasta el siguiente arranque** (marca `<runtime>/vault-seal-failed`, que vive en la carpeta de ejecución y se borra sola con el reinicio).

- [ ] **Step 1: Pruebas que fallan**
  - `// S-80` `run_due_opens_a_sealed_vault_in_its_own_scope_before_anything_runs`: baúl parado y sello válido → el doble de `systemd-run` recibió `-- <exe> vault start --sealed`, y la ronda y los servicios se miran después.
  - `a_locked_vault_opens_in_place`: servidor vivo y cerrado → abre sin `systemd-run`.
  - `a_seal_that_fails_is_told_once_and_not_tried_again_this_boot`: dos llamadas, un aviso, una sola invocación del doble.
  - `nothing_happens_without_a_seal`: ni aviso ni proceso.
  - `no_systemd_run_says_why_once`: sello válido, `systemd_run = None`, baúl parado → un aviso con `NO_SCOPE`.
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Implementar y llamar a `open_unattended` como primera línea de `run-due`, antes de `round::run_due`.
- [ ] **Step 4:** PASS.
- [ ] **Step 5:** Commit `feat(services): run-due abre el baúl sellado al arrancar`.

### Task 6: La pregunta `vault.unattended` y `clio doctor`

**Files:**
- Modify: `crates/clio-brain/src/cli/setup/questions.rs` (`QUESTIONS` pasa de 3 a 4 entradas), `crates/clio-brain/src/cli/setup/steps.rs` (`ask_sealed`, y aplicar la respuesta en `Step::Vault`), `crates/clio-brain/src/cli/setup/text.rs` (textos en inglés y español), `crates/clio-brain/src/cli/doctor.rs`
- Test: `crates/clio-brain/src/cli/setup/tests.rs`, pruebas de `doctor.rs`

**Interfaces:**
- Produces: `Question { id: "vault.unattended", step: Step::Vault, pending, ask }` después de `vault` en el registro. Pendiente cuando: hay baúl, `vault_seal::available()`, no hay sello y la pregunta no está anotada. Texto: título `Should the vault open by itself when this machine starts?`, nota `Its passphrase is kept sealed to this machine, so scheduled work goes on after a restart. clio vault seal --remove undoes it.`, opciones `Yes` (por defecto) | `No`.

- [ ] **Step 1: Pruebas que fallan**
  - `the_unattended_question_is_pending_only_when_it_can_be_answered`: las cuatro condiciones, una a una.
  - `yes_seals_with_the_passphrase_just_given`: en una instalación que acaba de pedir la frase no se vuelve a pedir; en `clio update` se pide una vez con el texto del baúl existente.
  - `no_is_remembered_and_never_asked_again`.
  - `without_a_terminal_nothing_is_asked_or_sealed` (la regla de «preguntas pendientes»: `docs/superpowers/specs/2026-12-09-preguntas-pendientes-design.md`).
  - `doctor.rs`: `doctor_says_how_the_vault_opens`: con sello `vault: opens by itself (sealed to this machine)`; con sello y linger apagado, aviso `the vault is sealed but lingering is off: nothing runs until you log in (loginctl enable-linger <you>)`.
- [ ] **Step 2:** FAIL.
- [ ] **Step 3:** Implementar.
- [ ] **Step 4:** PASS; `cargo test -p clio-brain --all-features setup doctor`.
- [ ] **Step 5:** Commit `feat(setup): la pregunta del baúl que se abre solo`.

### Task 7: La regla, los documentos y la prueba real

**Files:**
- Modify: `docs/security.md` (fila S-22; fila nueva S-80; la batería), `docs/threat-model.md` (párrafo «The sealed vault»), `docs/usage.md` («The vault», «Installing and setting up», «Checking the machine»), `README.md` si describe el arranque del baúl, `docs/open-decisions.md` (la fila 271 «Unlocking the vault»)

- [ ] **Step 1:** S-22: «…the master key never sits unprotected on the same disk; it may sit sealed to this machine and this user (S-80)». S-80, texto completo: qué se sella (la frase), con qué (`systemd-creds --user`, TPM2 si hay más la llave del host), dónde (`vault.sealed`, 0600), quién abre (el chat, `vault start --sealed`, `run-due`), qué es de la persona (sellar, quitar, recuperar), y sus pruebas por nombre.
- [ ] **Step 2:** `docs/threat-model.md`: qué cambia para un atacante (lo dice el spec, parte 2) y que sin TPM el sello vale lo que el cifrado del disco.
- [ ] **Step 3:** `docs/usage.md`: cada frase que diga «`clio vault start` once per boot» se corrige y se verifica contra el código.
- [ ] **Step 4:** Prueba real en la máquina de Iván, con su permiso y él delante: `just install`, `clio vault seal`, `clio vault stop`, `clio services run-due` → `clio vault status` dice abierto; luego **él** reinicia y, sin abrir el chat, `clio services logs` muestra una corrida posterior al arranque. Anotar el resultado en el PR. `just check && just test && just attacks` limpios.
- [ ] **Step 5:** Commit `docs: S-80, el baúl sellado a la máquina`.
