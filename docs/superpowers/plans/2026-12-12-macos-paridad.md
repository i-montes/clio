# Clio en macOS, igual que en Linux — hoja de ruta

> **Para quien lo ejecute:** este archivo es el índice. Cada fase tiene su plan de tareas en un
> archivo aparte (abajo). Lee este entero y después solo el de la fase que te toca. Los pasos usan
> casillas (`- [ ]`): márcalas al terminar y deja el archivo al día en el mismo PR.

**Goal:** Clio es igual de segura y de funcional en macOS que en Linux, y se instala con la misma
línea. Windows vendrá después con el mismo criterio: no entra en este trabajo, pero nada de lo que
se haga aquí debe obligar a reescribir para él.

**Decidido por Iván (2026-12-12):** paridad completa, no una versión recortada. No se publica macOS
sin jaula.

| Fase | Plan | Qué entrega |
|---|---|---|
| 0 | `2026-12-12-macos-fase-0-separar.md` | Lo de Linux detrás de siete interfaces. Nada cambia a la vista. |
| 1 | `2026-12-12-macos-fase-1-jaula.md` | Las tres jaulas y los muros en macOS, con sus pruebas obligatorias. |
| 2 | `2026-12-12-macos-fase-2-sin-la-persona.md` | Lo programado, el sello del baúl, avisos y portapapeles. |
| 3 a 5 | `2026-12-12-macos-fase-3-5-instalar-publicar.md` | Instalador, setup, `doctor`, publicación y la pasada en un Mac real. |

## Qué es «igual»

Una versión de macOS se publica solo cuando todo esto es cierto:

1. **Las mismas reglas.** Cada regla S-xx de `docs/security.md` tiene su prueba corriendo en macOS,
   o una línea en `scripts/rule-coverage.exempt` que dice por qué esa regla no existe allí.
2. **Las mismas pruebas, obligatorias.** El CI de macOS corre con `CLIO_REQUIRE_JAIL=1` y
   `CLIO_REQUIRE_PI=1`, como el de Linux: una prueba de jaula que se salta es una falla. Al empezar
   hay 36 pruebas marcadas solo-Linux y 24 archivos de prueba que se saltan sin `bwrap`.
   Al cerrar la fase 0, `grep -rn 'cfg(target_os = "linux")' crates testing` da 118 líneas:
   - 18 eligen el módulo de un sistema;
   - 60 apartan lo que usa los dobles de `systemd-creds` y `systemd-run`, que en macOS no tienen
     sentido (la fase 2 les da los de macOS);
   - 40 son las demás.
   Contadas por prueba, 73 `#[test]` llevan esa marca justo encima; al empezar eran 16.
3. **La misma batería de ataques.** Los casos de `just attacks` (109 al empezar) pasan en macOS,
   más los casos nuevos que son solo de macOS.
4. **Las mismas puertas al publicar.** `release.yml` corre `checks`, `attacks` y `chaos` también en
   macOS antes del paso `review`.
5. **El mismo `doctor`.** En macOS no hay ningún WARN que en Linux sería FAIL. La rama «donde no
   puede haber jaula» de ADR 0009 se quita.
6. **Corrido de punta a punta en un Mac real**, con la lista de la fase 5 firmada por Iván.

Donde macOS no puede dar lo mismo que Linux, no se baja la vara en silencio: se escribe en
`docs/threat-model.md` qué es distinto y por qué, y lo decide Iván.

## Las siete interfaces

Hoy lo de Linux está mezclado en el código común detrás de `cfg!(target_os = "linux")`, contra lo
que pide ADR 0002. Cada pieza pasa a una interfaz con un módulo por sistema.

| # | Interfaz | Linux (existe) | macOS (falta) | Windows (después) |
|---|---|---|---|---|
| 1 | Jaula: `run_tests`, consola host, Pi | `bwrap`, `sudo systemd-run`, seccomp, `prlimit`, inotify | Seatbelt (`sandbox-exec`), `ulimit`, guardián, kqueue | AppContainer + Job Objects |
| 2 | Programador y tope desde fuera | timer de `systemctl --user`, linger, `systemd-run --scope` | `launchd` (LaunchAgent), proceso guardián | Programador de tareas, Job Objects |
| 3 | Sello del baúl | `systemd-creds --user` | Llavero | DPAPI |
| 4 | Avisos | `notify-send` | `osascript` | notificaciones de Windows |
| 5 | Portapapeles (imagen) | `wl-paste`, `xclip` | `osascript` | API del portapapeles |
| 6 | Datos del sistema | `/proc`, `/etc/passwd` | `ps`, `id`, `sysctl`, `ifconfig`, `lsof` | API de Windows |
| 7 | Política: muros y clasificadores | tabla de `walls.rs`, listas de `ask.rs` | almacenes y lanzadores de macOS | los de Windows |

## Restricciones de todo el trabajo

- **ADR 0002 se cumple de verdad.** El código de un sistema vive en `linux.rs` o `macos.rs` junto
  a la interfaz que implementa, y un sistema sin módulo no compila. `scripts/platform-seams.sh`
  (fase 0) lo vigila.
- **Falla cerrado en todos los sistemas.** Sin jaula probada desde dentro, Pi no arranca y no hay
  consola ni `run_tests`. El único rodeo sigue siendo `CLIO_PI_JAIL=off`, que `doctor` muestra como
  FAIL.
- **Nada de `unsafe`** (la puerta `unsafe-forbid` del CI sigue). Lo que macOS pida se hace con sus
  programas en rutas fijas, nunca buscados en el `PATH`: `/usr/bin/sandbox-exec`, `/bin/launchctl`,
  `/usr/bin/osascript`, `/usr/bin/security`, `/bin/ps`, `/usr/bin/id`. Un crate nuevo solo si no
  hay otra forma, y pasa `cargo deny check`.
- **Los secretos viajan como hoy:** por la entrada o la salida estándar de un hijo, nunca en un
  argumento, una variable, un log o un mensaje.
- **Solo Apple Silicon** (`aarch64-apple-darwin`) en la primera publicación. En Intel el instalador
  dice en una línea que todavía no.
- **Linux no empeora.** Cada PR pasa en Linux lo mismo que antes; ninguna prueba de Linux se
  debilita para que pase la de macOS.
- **El repositorio es público.** Un hueco encontrado en el camino, de macOS o de Linux, no se
  describe en un PR, un commit ni un documento del repo hasta que esté cerrado. Se le cuenta a Iván.
- **Publicar es de Iván.** Quien ejecute abre un PR por tarea y lo une a `main` (squash) cuando
  está terminado, revisado y con el CI en verde, como Iván autorizó el 2026-11-18. Poner la
  etiqueta de una versión y aprobar `release-review` lo decide Iván.

## Cómo se trabaja

- Una rama y un PR por tarea (`main` está protegida). Mensajes de commit como los del repo:
  `feat(ámbito): frase que dice lo que ahora es cierto`.
- Antes de cada PR, en Linux:

  ```sh
  cargo fmt --all --check
  cargo clippy --locked --workspace --all-targets --all-features -- -D warnings
  (cd adapters/pi && npm ci --ignore-scripts) && (cd mcp/bridge && npm ci --ignore-scripts)
  CLIO_REQUIRE_JAIL=1 CLIO_REQUIRE_PI=1 cargo test --locked --workspace --all-features --no-fail-fast
  just check && just attacks
  ```

  Sin `npm ci` y `CLIO_REQUIRE_PI=1` las pruebas con el Pi real se saltan sin avisar.
- **macOS se prueba en el CI.** Desde Linux sí se puede revisar que compile lo que no tiene
  dependencias en C: `rustup target add aarch64-apple-darwin` y luego
  `cargo clippy --locked -p clio-core -p clio-node -p clio-toolhost --all-targets --all-features
  --target aarch64-apple-darwin -- -D warnings` (`clio-brain` no: sqlite y otras piden el SDK de
  Apple). Para correr las pruebas, el ciclo es: empujar la rama y leer `rust (macos-latest)`. Para iterar rápido
  en algo de macOS, un flujo temporal con `workflow_dispatch` que corra solo esas pruebas; se borra
  antes de unir.
- Una regla nueva o cambiada va en `docs/security.md` con su prueba (`// S-xx` encima del
  `#[test]`). Un caso de ataque nuevo va en `testing/attacks/cases/` y en la lista de
  `docs/security.md`; una prueba falla si las dos listas no coinciden.
- Si cambia el texto de un prompt, sube su versión (`scripts/check-prompts.py`).
- Las pruebas usan los dobles que ya hay: `CLIO_TEST_SYSTEM` (una carpeta con programas de
  mentira), `CLIO_SYSTEMD_CREDS`, `CLIO_NOTIFY_SEND`. Lo de macOS sigue ese patrón.

## Lo que ya se sabe del código (verificado el 2026-12-12, v0.15.0)

- `crates/clio-node/src/jail.rs`: la jaula de `run_tests`. `Jail::detect` rechaza todo lo que no es
  Linux. La carpeta de trabajo se monta en `/work`.
- `crates/clio-node/src/host.rs`: el lanzador del modo host (`Launcher::Systemd` o `Bwrap`). Un
  `HostJob` lleva `masks`, `shows`, `holds`, `views`, `binds`, `read_only`, `sockets`, `network`.
  `HostJail::with` rechaza todo lo que no es Linux. `Watch` usa inotify (S-75, S-76).
- `crates/clio-brain/src/pi/jail.rs` y `pi/net.rs`: la jaula de Pi y su única salida a la red.
  Fuera de Linux devuelve `Status::Unsupported` y Pi arranca sin jaula.
- `crates/clio-brain/src/cli/services.rs`: un solo timer (`clio-services.timer`, cada minuto) corre
  `clio services run-due`, y de ahí salen servicios, ronda, despertares y away. Los servicios de
  agente, la ronda y el baúl exigen `systemd-run --scope` (`NO_SCOPE`).
- `crates/clio-brain/src/cli/vault_seal.rs`: el sello, con `/usr/bin/systemd-creds`.
- `crates/clio-brain/src/cli/away.rs`: el aviso, con `/usr/bin/notify-send`.
- `crates/clio-brain/src/cli/tui/mod.rs`: la imagen del portapapeles.
- `crates/clio-toolhost/src/walls.rs` y `ask.rs`: la tabla de muros y los clasificadores, con rutas
  y programas de Linux.
- `crates/clio-brain/src/cli/setup/fetch.rs` ya tiene los nombres de macOS para Node, clio-memory
  y lo demás que se descarga; nunca se han corrido allí.
- `install.sh` rechaza Darwin; `release.yml` solo compila Linux; `ci.yml` ya compila y prueba en
  `macos-latest`, con las pruebas de jaula saltadas.

## Lo que no se sabe de macOS

Nada de esto se ha probado. Cada punto es una pregunta de la prueba rápida de su fase, y la
respuesta se escribe en el diseño antes de construir:

- Si un perfil de Seatbelt puede dar cada garantía de `bwrap` (fase 1, tarea 1).
- Si un comando en la jaula puede lanzar algo fuera de ella con `open`, `osascript` o `launchctl`.
- Cómo se comporta Claude Code con su configuración negada en vez de vacía.
- Si tras un reinicio hay diferencia real con Linux cuando FileVault está encendido (fase 2).
- Si un binario sin firma de Apple basta, o los permisos de privacidad de macOS obligan a firmar
  con una cuenta de desarrollador (fases 4 y 5).

## Riesgos

- **`sandbox-exec` está marcado como obsoleto por Apple.** Sigue funcionando y no tiene reemplazo
  público para programas de terminal. Si Apple lo quita, la jaula de macOS hay que rehacerla.
- **Nada se puede probar desde el VPS.** Las fases 1 a 4 se apoyan en los runners de macOS del CI;
  la 5, en Iván.
- **La fase 0 toca las tres jaulas de Linux** (unas 3.200 líneas). Va sola, tarea por tarea, y con
  la batería de ataques en verde en cada PR.
