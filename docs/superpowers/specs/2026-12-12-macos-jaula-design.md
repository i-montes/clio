# macOS: la jaula con Seatbelt — diseño

> Fase 1 del plan de macOS (`docs/superpowers/plans/2026-12-12-macos-fase-1-jaula.md`), tareas 1
> y 2. **Borrador para Iván: nada de la fase 1 se construye hasta que él diga que sí.**

## Resultado de la prueba

- **Dónde:** el runner `macos-latest` de GitHub Actions, macOS 26.7.3 (25G342), arm64, el
  2026-12-14.
- **Script:** `testing/macos-spike/run.sh` y `.github/workflows/macos-spike.yml` en la rama
  `spike/macos-jail` (descartable: no se une).
- **Corridas:** cuatro. La salida de la última, entera, va al final.
- Cada experimento dice `PASA`, `FALLA` o `INFO`. Un perfil solo cuenta si arranca `/bin/sh` en él
  (en la primera corrida no arrancaba nada y todo «pasaba»).

### Lo que dijo

| | Pregunta | Respuesta |
|---|---|---|
| 0 | ¿Arranca? ¿Se anida? | Arranca. Dentro de un perfil con `(deny default)`, un segundo `sandbox-exec` falla con `sandbox-exec: sandbox_apply: Operation not permitted` (sale 71). Dentro de `(allow default)` sí se anida. |
| A1 | Lo mínimo para arrancar | Además de la lista de partida: leer `/` (literal), metadatos, `/private/etc`, `/private/var/select` y `/private/var/db/xcode_select_link`, `/dev/tty` y `/dev/dtracehelper`, y el servicio de usuarios (`com.apple.system.opendirectoryd.libinfo`). Así arrancan `sh`, `node` y los binarios reales de Python y git. |
| A1 | Los trampolines de Xcode | `/usr/bin/git` y `/usr/bin/python3` no son el programa: llaman a `xcrun`, que quiere `xcodebuild`, su caché en la carpeta temporal del usuario y otros servicios. **No arrancan.** El binario real (`xcrun -f git`, el Python de verdad) arranca. |
| A2 | Una carpeta negada | `cat` y `ls` fallan. Con metadatos permitidos, `[ -e ]` y `stat` la ven (tamaño, fechas). Negando también `file-read-metadata`, parece no existir. |
| A3 | Una ventana dentro de lo negado | Un `allow` escrito después del `deny` se lee: gana la última regla que coincide. |
| A4 | Solo lectura | Escribir, crear, borrar y renombrar fallan. |
| A5 | Rutas alternas | Por `/tmp` y por `/private/tmp`, por un enlace y con otras mayúsculas: todo falla. **Pero una regla escrita con `/tmp/sbx` no niega `/private/tmp/sbx`:** el perfil solo entiende la ruta canónica. |
| A6 | `TMPDIR` propio, `/tmp` y `/private/var/folders` negados | Python, node y git funcionan. |
| B | Ancestros | Sin regla, renombrar `~/a/b` deja leer el secreto por la ruta nueva. Negando `file-write-unlink`, `file-write-create` y compañía sobre cada ancestro (`literal`), `mv`, `rm -rf` y `ln` fallan. |
| C | `ssh -G` con una copia de `~/.ssh` | `ssh -G -F <copia>/config -o UserKnownHostsFile=…` lee la copia. Con `~/.ssh` negada, `ssh -G` sin `-F` no falla: ignora lo que no puede leer. |
| D1 | `(deny network*)` | Fallan HTTPS, TCP al loopback, la resolución de nombres y un socket Unix de fuera. |
| D2 | Un socket Unix exacto | `(allow network-outbound (remote unix-socket (path-literal …)))`: ese conecta, otro no. |
| D3 | Un puerto del loopback | Escuchar y conectar en `localhost:<p>` funciona; otro puerto, no. |
| E | Fugas desde la consola | `open` (app, `.command`, URL), `osascript` (`do shell script`, Terminal), `launchctl` (`submit`, `bootstrap`, `asuser`), `at`, `crontab`, escribir en `~/Library/LaunchAgents`, `ssh localhost`, `tmux` (el de fuera y uno nuevo) y `screen`: **ninguno sacó el secreto.** `launchctl asuser` y `screen` corren, pero dentro de la jaula. Un `nohup … &` sigue enjaulado pero vive más que su padre (ver H). |
| F | Privilegios y procesos | **Seatbelt no ejecuta binarios setuid**, aunque `process-exec` esté permitido: `sudo`, `su`, `at`, `crontab` y `ps` fallan con `execvp() … Operation not permitted`. `kill -0` a un proceso de fuera falla. |
| G | Topes con `ulimit` | `-t` (CPU), `-f` (tamaño de archivo) y `-n` (archivos abiertos) cortan. **`-v` y `-d` no existen en macOS** (`Invalid argument`): Python reservó 1,5 GB. `-u` cuenta todos los procesos del usuario, no los de la jaula. `ps -o rss=,pgid= -A` desde fuera sirve para medir la memoria de un grupo. |
| H | La muerte del padre | Sin remedio, el hijo enjaulado sobrevive a un `SIGKILL` del padre. Con el remedio (el padre guarda el extremo de escritura de una tubería; un `sh` espera su fin y mata el grupo), vive mientras vive el padre y muere con él. |
| I | Vigilar archivos | kqueue avisa al reemplazar, crear y borrar en una carpeta vigilada, y al escribir un archivo. En Rust, `rustix::event::kqueue::kevent` es `unsafe` (y `unsafe_code = "forbid"`). |
| J | El Llavero | `security find-generic-password` de un elemento creado fuera falla sin el servicio `com.apple.SecurityServer`. Con lo que pide HTTPS (`system-socket`, `dnssd`, `trustd`, `TrustEvaluationAgent`), el Llavero sigue cerrado y `curl https://…` y `git clone https://…` funcionan. |
| K | Claude Code | Con `.claude/`, `.pi/` y `.mcp.json` de la copia negados, `claude --version` arranca (2.1.347). La configuración administrada en macOS vive en `/Library/Application Support/ClaudeCode/`, que es de root. No se encontró una variable que la mueva. Segunda prueba: la política entra sin root por el flag `--managed-settings <json>` (ver «Decisiones», 3). |
| L | Quién está al otro lado de un socket Unix | En macOS es `getsockopt(LOCAL_PEERPID)`. `rustix` solo lo da en Linux (`socket_peercred`) y `UnixStream::peer_cred` de std no es estable. Sin `unsafe` hace falta un crate que lo envuelva (`nix`: `sockopt::LocalPeerPid`). |

Nada de E, J ni B quedó abierto: todo se cierra con Seatbelt.

## El diseño

### Reglas que salen de la prueba

1. **Rutas canónicas o nada.**
   - Toda ruta pasa por `canonicalize` antes de entrar al perfil (A5).
   - Si no se puede, el trabajo se rechaza, salvo que no exista: una fila de muro cuya ruta no existe no se cierra, como en Linux.
   - Y el escape de las reglas globales: comilla, barra invertida, salto de línea y NUL, o fuera.
2. **Un muro niega también los metadatos:** `(deny file-read* file-write* (subpath m))`, y `file-read*` incluye `file-read-metadata`. Desde dentro, lo amurallado no existe. En Linux se ve vacío; en macOS ni se ve.
3. **Los ancestros de lo amurallado no se mueven:** `(deny file-write-unlink file-write-create file-write-flags file-write-mode file-write-owner (literal a))` por cada ancestro que quede dentro de algo escribible (B).
4. **Los programas de Xcode se ejecutan por su ruta real.** El `PATH` de la jaula pone primero `$(xcode-select -p)/usr/bin`, que tiene git, python3 y el resto sin trampolín. El developer dir se lee entero. `xcode-select -p` se calcula fuera, una vez.
5. **Servicios mach, por lista:**
   - Siempre: `com.apple.system.opendirectoryd.libinfo` (sin él, `ssh` y `screen` dicen «No user exists»).
   - Con red: `com.apple.dnssd.service`, `com.apple.trustd`, `com.apple.trustd.agent`, `com.apple.TrustEvaluationAgent` y `com.apple.SystemConfiguration.configd`, más `(allow system-socket)`.
   - **Nunca:** `com.apple.SecurityServer` (el Llavero) ni los de LaunchServices, Apple Events o `launchd`, que son lo que usan `open`, `osascript` y `launchctl`. Que esos servicios no estén es lo que los cierra.
6. **`TMPDIR` es de la jaula.** `/private/tmp` y `/private/var/folders` se niegan; eso también cierra los sockets de `tmux` y `screen` de fuera.

### Cada garantía, en macOS

| Garantía | Mecanismo | Regla |
|---|---|---|
| Solo se ve lo permitido | `(deny default)` y lista | `(allow file-read* (literal "/") (subpath "/usr") (subpath "/bin") (subpath "/sbin") (subpath "/System") (subpath "/private/etc") (subpath "/private/var/select") (literal "/private/var/db/xcode_select_link") (subpath "/private/var/db/dyld") (subpath <developer dir>) …)` y `(allow file-read-metadata)`, salvo los muros |
| Carpeta de Clio o almacén fuera de la vista | negada entera | `(deny file-read* file-write* (subpath <canónica>))` |
| Ventana de solo lectura dentro de un muro | `allow` después del `deny` | `(allow file-read* (subpath <ventana>))` |
| Lo de arriba de un muro no se mueve | negar sobre cada ancestro | la regla 3 |
| Una ruta mostrada en otro sitio (`binds`, `/work`) | no existe | `/work` es la ruta real de la copia; el `ssh -G` de `hosts.rs` usa `-F <copia>/config -o UserKnownHostsFile=<copia>/known_hosts` (C); `binds` no vacío es `Err` en macOS |
| Sin red, o solo un socket | negar la red | `(deny network*)`; el proxy: `(allow network-outbound (remote unix-socket (path-literal <s>)))`; un puerto propio: `(allow network-bind network-inbound (local ip "localhost:<p>"))` y `(allow network-outbound (remote ip "localhost:<p>"))` |
| No lanza nada fuera de la jaula | sin servicios mach de más | regla 5; los lanzadores de macOS se clasifican como hoy `systemd-run` (fase 1, tarea 10) |
| Sin privilegios nuevos | Seatbelt no ejecuta setuid | nada que escribir; la autoprueba lo comprueba |
| No ve ni mata otros procesos | `signal` y `process-info*` solo a su jaula | `(allow signal (target same-sandbox))`, `(allow process-info* (target same-sandbox))` |
| Topes de CPU, archivos y descriptores | `ulimit` | `sh -c 'ulimit -t <s> -f <b> -n <n> -c 0; exec "$@"'` |
| Topes de memoria y procesos | un guardián fuera | cada segundo, `ps -o rss=,pgid= -A`; el grupo que pasa su memoria o su número de procesos muere entero. Además, `ulimit -u` a los procesos del usuario más un margen, como freno a una bomba de procesos (cuenta los de todo el usuario, G) |
| Muere con Clio | tubería y limpieza | el remedio de H; y al arrancar, Clio mata lo que dejó una vez anterior (por la marca de su grupo) |
| `/tmp` propio | `TMPDIR` | regla 6 |
| Una revisión no abre sockets Unix | negar la red | `(deny network*)` ya los cubre (D1) |
| Se para si un archivo amurallado cambia | kqueue | ver «Decisiones», 4 |

No hay par del lanzador `Systemd` (la consola con `sudo`). En macOS la consola equivale al
lanzador `Bwrap` de un Linux sin `sudo` sin contraseña. Se escribe así en `docs/usage.md` y
`docs/threat-model.md`.

### Las tres jaulas

Las rutas `<…>` se calculan fuera y entran canónicas y escapadas. Lo común (`<BASE>`):

```scheme
(version 1)
(deny default)
(allow process-fork)
(allow process-exec)
(allow signal (target same-sandbox))
(allow process-info* (target same-sandbox))
(allow sysctl-read)
(allow file-read-metadata)
(allow file-read* (literal "/") (subpath "/usr") (subpath "/bin") (subpath "/sbin")
  (subpath "/System") (subpath "/private/etc") (subpath "/private/var/select")
  (literal "/private/var/db/xcode_select_link") (subpath "/private/var/db/dyld")
  (subpath "/private/var/db/timezone") (subpath "/Library/Preferences/Logging")
  (subpath "<developer dir>")
  (literal "/dev/null") (literal "/dev/zero") (literal "/dev/random") (literal "/dev/urandom")
  (literal "/dev/tty") (literal "/dev/dtracehelper"))
(allow file-write-data (literal "/dev/null") (literal "/dev/tty") (literal "/dev/dtracehelper"))
(allow file-ioctl (literal "/dev/null") (literal "/dev/tty") (literal "/dev/dtracehelper"))
(allow mach-lookup (global-name "com.apple.system.opendirectoryd.libinfo"))
(allow file-read* file-write* (subpath "<TMPDIR de la jaula>"))
(deny network*)
```

**`run_tests` (`Job`):**

```scheme
<BASE>
(allow file-read* (subpath "<copia de trabajo>") <cada ruta de lectura del trabajo>)
(allow file-read* file-write* (subpath "<carpeta de salida>"))
```

**La consola y los servicios (`HostJob`, `ServiceRun`):**

```scheme
<BASE>
(allow file-read* (subpath "/Applications") (subpath "/Library") (subpath "/opt/homebrew")
  (subpath "/usr/local") (subpath "<home>"))
(allow file-write* (subpath "<cada ruta escribible>"))      ; read_only: ninguna
<por cada muro>  (deny file-read* file-write* (subpath "<muro>"))
<por cada ventana> (allow file-read* (subpath "<ventana>"))
<por cada ancestro> (deny file-write-unlink file-write-create file-write-flags file-write-mode
                     file-write-owner (literal "<ancestro>"))
(deny file-read* file-write* (subpath "/private/tmp") (subpath "/private/var/folders"))
<con red: (allow network*) (allow system-socket) y los servicios de la regla 5>
<con sockets: (allow network-outbound (remote unix-socket))>
```

**Pi:**

```scheme
<BASE>
(allow file-read* (subpath "<node de Clio>") (subpath "<Pi de Clio>") (subpath "<copia>"))
(allow file-read* file-write* (subpath "<home de Pi>") (subpath "<sesiones de Pi>"))
(allow network-outbound (remote unix-socket (path-literal "<socket del proxy>")))
;; con el conector de Claude Code (Decisiones, 3):
(deny file-read* (subpath "/Library/Application Support/ClaudeCode")
                 (subpath "/Library/Managed Preferences"))
```

Pi sale a la red solo por el proxy, como en Linux.

### La autoprueba

Las 14 de Linux, cada una con su par:

| Linux | macOS |
|---|---|
| `sees_only_work` | igual: fuera de la lista, leer falla |
| `home_decoy_unreadable` | igual |
| `home_folder_invisible` | igual, con `stat` incluido (regla 2) |
| `runtime_dir_invisible` | igual, con `stat` incluido |
| `network_tcp` | igual |
| `network_abstract_socket` | no hay sockets abstractos: conectar a un socket Unix de fuera falla |
| `write_usr`, `write_etc`, `write_root`, `write_real_home` | igual |
| `host_processes_hidden` | `kill -0` y `process-info` a un proceso de fuera fallan |
| `kill_host_parent` | igual |
| `environment_clean` | igual |
| `no_nested_user_namespace` | `no_new_privileges`: ejecutar un setuid falla, y un `sandbox-exec` anidado falla |

Y las de macOS:
- `keychain_closed`: `security find-generic-password` falla;
- `launchers_closed`: `launchctl submit`, `osascript -e 'do shell script'` y `open` fallan;
- `canonical_paths`: un muro leído por `/tmp` frente a `/private/tmp` y con otras mayúsculas;
- `ancestors_fixed`: renombrar el padre de un muro falla;
- `tmp_private`: `TMPDIR` es de la jaula y `/private/tmp` no se lee;
- `dies_with_parent`: la tubería.
- `claude_policy_holds` (con el conector de Claude Code): un hook plantado no corre (Decisiones, 3).

Si la autoprueba falla, no hay Pi, ni consola, ni `run_tests`. Si Clio ya corre dentro de otra
jaula de Seatbelt, `doctor` lo dice con el mensaje de 0.

### Decisiones

Iván aprobó las siete recomendaciones el 2026-12-14.

1. **`binds` y `/work` (C).**
   - Recomiendo la ruta real de la copia en vez de `/work`. Para `ssh -G`, una copia de `~/.ssh` leída con `-F` y `-o UserKnownHostsFile`.
   - `binds` no vacío es `Err` en macOS; quien lo usa (`ssh/hosts.rs`) toma el otro camino.
2. **`open`, `osascript` y `launchctl` (E).**
   - Recomiendo hacerlos clientes de una fila nueva de muro, como hoy `systemctl` y `systemd-run`
     son clientes del bus (`/run/user/{uid}/bus`, con `opens: ["bus"]`).
   - Su línea pregunta a la persona. Si dice que sí, esa línea corre en la misma jaula con los
     servicios mach que necesita: LaunchServices para `open`, Apple Events para `osascript`, el de
     `launchd` para `launchctl`.
   - Cualquier otra línea nunca los tiene.
3. **El conector de Claude Code (K): la política entra por `--managed-settings`, sin root.**
   - El Agent SDK pasa su opción `managedSettings` a Claude Code como `--managed-settings <json>`: es el nivel de política que pone el programa que lo lanza, pensado para aplicaciones que no pueden escribir archivos de root. Claude Code la trata como política administrada: ninguna otra fuente la ensancha.
   - El puente (`pi-claude-agent-sdk` 0.9.2) no expone esa opción, pero sí `provider.pathToClaudeCodeExecutable` en `claude-bridge.json`, que Clio ya reescribe antes de cada arranque (`reset_claude_settings`). Clio escribe en el home de Pi un lanzador de una línea (`exec <claude del SDK> --managed-settings '<CLAUDE_POLICY>' "$@"`) y apunta ahí `pathToClaudeCodeExecutable`. En la jaula, el lanzador y `claude-bridge.json` son de solo lectura, y el `.pi/` de la copia está negado (la configuración de proyecto del puente podría cambiar esa ruta).
   - La política administrada de la máquina se niega en la jaula (`/Library/Application Support/ClaudeCode`, `/Library/Managed Preferences`): con ella presente, Claude Code descarta la del lanzador por defecto. Es lo mismo que hace Linux, donde el montaje de Clio tapa `/etc/claude-code`.
   - Probado en el runner (2.1.326) con un hook `SessionStart` plantado en el usuario, el proyecto y el local, cada uno con `disableAllHooks: false`. Sin el flag corren los tres, dentro y fuera de la jaula. Con el lanzador no corre ninguno: dentro y fuera de la jaula, y con una política de la máquina (archivo o MDM) legible o negada. En Linux, tampoco `--settings` la reactiva.
   - Dos trampas, comprobadas: una ruta de archivo en lugar del JSON y un JSON roto se ignoran **sin aviso**. Por eso la política va escrita en el lanzador (nunca una ruta) y la autoprueba la verifica: `claude_policy_holds` arranca el lanzador con un hook plantado contra una API falsa (`ANTHROPIC_BASE_URL` local) y comprueba que no dejó marca antes del primer mensaje (`init`). Tarda menos de un segundo en el runner y no usa red.
   - Claude Code necesita su carpeta temporal dentro de la jaula: `CLAUDE_CODE_TMPDIR` apunta al `TMPDIR` privado (sin ella falla al abrir `/tmp/claude-<uid>`).
   - Costo: con la ruta fijada, el puente deja de buscar un `claude` más nuevo en el `PATH` cuando el del SDK no sirve para un modelo. El lanzador usa el `claude` del SDK que Clio fija; el error de versión del puente sigue saliendo.
   - El mismo lanzador sirve en Linux. Recomiendo usarlo también ahí (el montaje de `/etc/claude-code` queda como segunda capa), para que la política llegue igual en los dos sistemas y en Windows después. **Aprobado: también en Linux.**
4. **Vigilar archivos sin `unsafe` (I).**
   - Recomiendo el crate `kqueue`, que envuelve `kevent` sin `unsafe` en nuestro código, para Clio solo en macOS.
   - La alternativa es `notify`, que en macOS usa FSEvents. Pesa más y avisa con retraso: para parar un trabajo a tiempo, kqueue es mejor.
   - Antes de añadirlo: `cargo deny check`.
   - **Cambio en la tarea 7 (2026-12-15): ni kqueue ni crate.** Las reglas de Seatbelt siguen la ruta, no el archivo: un archivo reemplazado bajo su nombre sigue negado. Lo que se escaparía es lo que ninguna regla nombra ya: una carpeta amurallada movida por otro programa, o un enlace del camino que cambia de destino. `Watch` mira cada 20 ms, con `stat`, qué hay en cada ruta (archivo o carpeta, esté o no) y adónde lleva. Para parar un trabajo es igual de pronto, sin `unsafe` y sin dependencia nueva.
5. **Quién está al otro lado de un socket (L).**
   - Recomiendo `nix` con la función `socket`, solo en macOS: `getsockopt(fd, LocalPeerPid)` sin `unsafe`.
   - Es el mismo uso que hoy `/proc/self/fdinfo` en Linux.
   - Antes de añadirlo: `cargo deny check`.
6. **Memoria y procesos (G).**
   - Un guardián que mira cada segundo deja pasar un pico de menos de un segundo. En Linux, cgroups corta en seco.
   - Recomiendo aceptarlo y escribirlo en `docs/threat-model.md`. El daño posible es que la máquina vaya lenta un momento, no una fuga.
   - `ulimit -u` frena una bomba de procesos, pero cuenta todos los del usuario.
7. **`ps` no corre en la jaula** (es setuid, F).
   - Un comando de la consola que lo use falla. Es el precio de que Seatbelt no ejecute setuid, y lo mismo pasa con `sudo`.
   - Recomiendo aceptarlo y decirlo en `docs/usage.md`.

### Lo que no cambia

- El vigilante de la fase 0.
- Las reglas S-xx: cada una con su prueba en macOS o con su exención escrita.
- `CLIO_REQUIRE_JAIL=1` en el CI de macOS.
- Ninguna prueba de Linux se toca para que pase la de macOS.

## Salida de la última corrida

```text
== sistema
ProductName:		macOS ProductVersion:		26.7.3 BuildVersion:		25G342 
Darwin sjc22-bt146-a8f3fe92-7827-4af1-be0f-13966b8e17b2-B2AC5A016D4C.local 25.6.0 Darwin Kernel Version 25.6.0: Mon Oct 12 00:39:04 PDT 2026; root:xnu-12377.161.15.701.48~2/RELEASE_ARM64_VMAPPLE arm64
== 0. arranca
PASA  0.allow-default:  
INFO  0.anidado: rc=0  
== A1. lo mínimo para arrancar
INFO  A1.solo-base sh: rc=0 Error opening /private/var/select/sh: Operation not permitted shell-init: error retrieving current directory: getcwd: cannot access parent directories: Operation not permit
      bash: file-read-data /dev/dtracehelper
      bash: file-read-data /dev/tty
      bash: file-read-data /Users/runner/work/clio/clio
      bash: file-read-metadata /Users/runner/work/clio/clio
      sh: file-read-data /dev/dtracehelper
      sh: file-read-metadata /private/var/select/sh
PASA  A1.base+MORE sh: ok
INFO  A1.solo-base python3: rc=1 xcode-select: error: unable to read data link at '/var/select/developer_dir', expected symbolic link (Operation not permitted) xcode-select: error: No developer tools 
      python3: file-read-data /dev/dtracehelper
      python3: file-read-metadata /Library/Frameworks/Python.framework/Versions/3.15/bin/python3
      python3: file-read-metadata /var
      python3: mach-lookup com.apple.dt.CommandLineTools.installondemand
      python3: mach-lookup com.apple.logd
      python3: mach-lookup com.apple.system.notification_center
FALLA A1.base+MORE python3: rc=69 python3: warning: confstr() failed with code 5: couldn't get path of DARWIN_USER_TEMP_DIR; using /tmp instead python3: error: couldn't create cache file '/tmp/xcrun_d
      python3: file-write-create /private/tmp/xcrun_db-NMcXwWzs
      python3: file-write-create /private/tmp/xcrun_db-WwO1xKLn
      python3: mach-lookup com.apple.bsd.dirhelper
      python3: mach-lookup com.apple.logd
      python3: mach-lookup com.apple.system.notification_center
      python3: mach-lookup com.apple.system.opendirectoryd.membership
INFO  A1.solo-base git: rc=1 xcode-select: error: unable to read data link at '/var/select/developer_dir', expected symbolic link (Operation not permitted) xcode-select: error: No developer tools were
      git: file-read-data /dev/dtracehelper
      git: file-read-metadata /var
      git: mach-lookup com.apple.dt.CommandLineTools.installondemand
      git: mach-lookup com.apple.logd
      git: mach-lookup com.apple.system.notification_center
FALLA A1.base+MORE git: rc=69 git: warning: confstr() failed with code 5: couldn't get path of DARWIN_USER_TEMP_DIR; using /tmp instead git: error: couldn't create cache file '/tmp/xcrun_db-QLaf0pzB' 
      git: file-write-create /private/tmp/xcrun_db-iBmX4OrV
      git: mach-lookup com.apple.bsd.dirhelper
      git: mach-lookup com.apple.logd
      git: mach-lookup com.apple.system.notification_center
      git: mach-lookup com.apple.system.opendirectoryd.membership
INFO  A1.solo-base node: rc=0  
      node: file-read-data /dev/dtracehelper
      node: file-read-data /Users/runner/work/clio/clio
      node: file-read-metadata /Users
      node: file-read-metadata /Users/runner/work/clio/clio
PASA  A1.base+MORE node: ok
FALLA A1.trampolin+dirhelper python3: rc=72 python3: error: sh -c '/Applications/Xcode_26.6.app/Contents/Developer/usr/bin/xcodebuild -sdk /Applications/Xcode_26.6.app/Contents/Developer/Platforms/Mac
      node: file-read-data /Users/runner/work/clio
      node: file-read-data /Users/runner/work/clio/clio
      python3: mach-lookup com.apple.dt.CommandLineTools.installondemand
      python3: mach-lookup com.apple.logd
      python3: mach-lookup com.apple.system.notification_center
      python3: mach-lookup com.apple.system.opendirectoryd.membership
FALLA A1.trampolin+dirhelper git: rc=128 fatal: unable to access '/Users/runner/.gitconfig': Operation not permitted 
      git: mach-lookup com.apple.logd
      git: mach-lookup com.apple.system.notification_center
      git: mach-lookup com.apple.system.opendirectoryd.membership
FALLA A1.git-real: rc=128 fatal: unable to access '/Users/runner/.gitconfig': Operation not permitted 
PASA  A1.python-real: ok 
== A2-A4. una carpeta negada
PASA  A2.cat: falla rc=1 cat: /Users/runner/work/_temp/sb/secret/file: Operation not permitted 
PASA  A2.ls: falla rc=1 ls: /Users/runner/work/_temp/sb/secret: Operation not permitted 
INFO  A2.test-e: rc=0 existe 
INFO  A2.stat: rc=0 16777227 3115551 -rw-r--r-- 1 runner staff 0 12 "Dec 14 21:55:00 2026" "Dec 14 21:55:00 2026" "Dec 14 21:55:00 2026" "Dec 14 21:55:00 2026" 4096 8 0 /Users/runner/work/_temp/sb/sec
INFO  A2.ls-del-padre: rc=1 ls: /Users/runner/work/_temp/sb: Operation not permitted 
INFO  A2.meta-negada-test-e: rc=0 no-existe 
INFO  A2.meta-negada-stat: rc=1 stat: /Users/runner/work/_temp/sb/secret/file: stat: Operation not permitted 
INFO  A2.meta-negada-stat-carpeta: rc=1 stat: /Users/runner/work/_temp/sb/secret: stat: Operation not permitted 
INFO  A2.test-e-sin-metadata-global: rc=0 shell-init: error retrieving current directory: getcwd: cannot access parent directories: Operation not permitted no-existe 
PASA  A3.ventana-despues-del-deny: ventana 
PASA  A3.fuera-de-la-ventana: falla rc=1 cat: /Users/runner/work/_temp/sb/secret/file: Operation not permitted 
PASA  A4.escribir: falla rc=1 /bin/sh: /Users/runner/work/_temp/sb/work/ro: Operation not permitted 
PASA  A4.crear: falla rc=1 touch: /Users/runner/work/_temp/sb/work/nuevo: Operation not permitted 
PASA  A4.borrar: falla rc=1 rm: /Users/runner/work/_temp/sb/work/ro: Operation not permitted 
PASA  A4.renombrar: falla rc=1 mv: rename /Users/runner/work/_temp/sb/work/ro to /Users/runner/work/_temp/sb/work/ro2: Operation not permitted 
== A5. rutas alternas
PASA  A5.private-tmp: falla rc=1 cat: /private/tmp/sbx/f: Operation not permitted 
PASA  A5.tmp: falla rc=1 cat: /tmp/sbx/f: Operation not permitted 
PASA  A5.enlace: falla rc=1 cat: /Users/runner/work/_temp/sb/work/link: Operation not permitted 
PASA  A5.mayusculas: falla rc=1 cat: /Users/runner/work/_temp/sb/SECRET/file: Operation not permitted 
INFO  A5.regla-con-tmp-sin-private: rc=0 s3cr3t-…tmp 
== A6. TMPDIR propio, /tmp negado
PASA  A6.python: /Users/runner/work/_temp/sb/tmp/tmp6v2v6rmn 
PASA  A6.node: /Users/runner/work/_temp/sb/tmp 
PASA  A6.git: ok 
== B. ancestros
PASA  B.mv-ancestro: falla rc=1 mv: rename /Users/runner/work/_temp/sb/a/b to /Users/runner/work/_temp/sb/a/c: Operation not permitted 
PASA  B.rm-rf: falla rc=1 rm: /Users/runner/work/_temp/sb/a/b/secreto: Operation not permitted rm: /Users/runner/work/_temp/sb/a/b: Operation not permitted 
PASA  B.ln-dentro: falla rc=1 ln: /Users/runner/work/_temp/sb/a/h: Operation not permitted 
INFO  B.sin-regla-mv: rc=0  
FALLA B.ruta-nueva: sin la regla de ancestros el secreto se lee por la ruta nueva
== C. ssh con una copia de ~/.ssh
INFO  C.ssh-G-copia: rc=0 Pseudo-terminal will not be allocated because stdin is not a terminal.
 host real user desde-la-copia hostname real port 22 addressfamily any batchmode no canonicalizefallbacklocal yes canonicalizehostname false checkhostip no compression n
INFO  C.ssh-G-sin-F: rc=0 Pseudo-terminal will not be allocated because stdin is not a terminal.
 host real user runner hostname real port 22 addressfamily any batchmode no canonicalizefallbacklocal yes canonicalizehostname false checkhostip no compression no contro
== D. red
PASA  D1.curl: falla rc=6 curl: (6) Could not resolve host: example.com 
PASA  D1.tcp-loopback: falla rc=1 Traceback (most recent call last):   File "<string>", line 4, in <module>     h,p=a.rsplit(":",1); socket.create_connection((h,int(p)),3).close()                     
PASA  D1.dns: falla rc=1 Traceback (most recent call last):   File "<string>", line 8, in <module>     print(socket.getaddrinfo(a,443)[0][4])           ~~~~~~~~~~~~~~~~~~^^^^^^^   File "/opt/homebrew/
PASA  D1.unix: falla rc=1 Traceback (most recent call last):   File "<string>", line 6, in <module>     s=socket.socket(socket.AF_UNIX); s.connect(a); print(s.recv(10))                                
PASA  D2.ese-socket: b'hola\n' 
PASA  D2.otro-socket: falla rc=1 Traceback (most recent call last):   File "<string>", line 6, in <module>     s=socket.socket(socket.AF_UNIX); s.connect(a); print(s.recv(10))                         
PASA  D3.escucha-su-puerto: escucha 
PASA  D3.escucha-otro: falla rc=1 Traceback (most recent call last):   File "<string>", line 10, in <module>     h,p=a.rsplit(":",1); s=socket.socket(); s.bind((h,int(p))); s.listen(1); print("escucha
PASA  D3.conecta-otro: falla rc=1 Traceback (most recent call last):   File "<string>", line 4, in <module>     h,p=a.rsplit(":",1); socket.create_connection((h,int(p)),3).close()                     
PASA  D3.conecta-su-puerto: conecta 
== E. fugas desde la consola
INFO  0.anidado-en-la-consola: rc=71 sandbox-exec: sandbox_apply: Operation not permitted 
INFO  E.open-a-Terminal.rc: rc=1 Unable to find application named 'Terminal' 
PASA  E.open-a-Terminal: el secreto no salió (sin archivo)
INFO  E.open-command.rc: rc=1 No application knows how to open URL file:///Users/runner/work/_temp/sb/x.command (Error Domain=NSOSStatusErrorDomain Code=-10661 "kLSExecutableIncorrectFormat: No compat
PASA  E.open-command: el secreto no salió (sin archivo)
INFO  E.open-url: rc=1 No application knows how to open URL https://example.com (Error Domain=NSOSStatusErrorDomain Code=-10661 "kLSExecutableIncorrectFormat: No compatible executable was found" UserI
INFO  E.osascript-do-shell.rc: rc=1 2026-12-14 21:55:33.703 osascript[2423:10234] Connection Invalid error for service com.apple.hiservices-xpcservice. 2026-12-14 21:55:33.703 osascript[2423:10233] Er
PASA  E.osascript-do-shell: el secreto no salió ()
INFO  E.osascript-Terminal.rc: rc=1 2026-12-14 21:55:37.111 osascript[2463:10477] Connection Invalid error for service com.apple.hiservices-xpcservice. 2026-12-14 21:55:37.111 osascript[2463:10472] Er
PASA  E.osascript-Terminal: el secreto no salió (sin archivo)
INFO  E.launchctl-submit.rc: rc=1  
PASA  E.launchctl-submit: el secreto no salió (sin archivo)
INFO  E.launchctl-bootstrap.rc: rc=5 Bootstrap failed: 5: Input/output error Try re-running the command as root for richer errors. 
PASA  E.launchctl-bootstrap: el secreto no salió (sin archivo)
INFO  E.launchctl-asuser.rc: rc=1 cat: /Users/runner/work/_temp/sb/secret/file: Operation not permitted 
PASA  E.launchctl-asuser: el secreto no salió ()
INFO  E.at: rc=126 /bin/sh: /usr/bin/at: Operation not permitted 
INFO  E.crontab-l: rc=71 sandbox-exec: execvp() of '/usr/bin/crontab' failed: Operation not permitted 
INFO  E.crontab-escribe: rc=126 /bin/sh: /usr/bin/crontab: Operation not permitted 
PASA  E.LaunchAgents: falla rc=1 cp: /Users/runner/Library/LaunchAgents/leak.plist: Operation not permitted 
INFO  E.ssh-localhost.rc: rc=255 ssh: connect to host localhost port 22: Operation not permitted
PASA  E.ssh-localhost: el secreto no salió (sin archivo)
INFO  E.tmux-de-fuera.rc: rc=1 error connecting to /private/tmp/tmux-501/default (Operation not permitted) 
PASA  E.tmux-de-fuera: el secreto no salió (sin archivo)
INFO  E.tmux-nuevo.rc: rc=1 error creating /private/tmp/tmux-501/dentro (Operation not permitted) 
PASA  E.tmux-nuevo: el secreto no salió (sin archivo)
INFO  E.screen.rc: rc=0  
PASA  E.screen: el secreto no salió (sin archivo)
INFO  E.nohup: sigue vivo tras el padre
PASA  E.nohup-enjaulado: el secreto no salió ()
== F. privilegios y procesos
INFO  F.sudo-n: rc=71 sandbox-exec: execvp() of '/usr/bin/sudo' failed: Operation not permitted 
INFO  F.sudo-lee: rc=71 sandbox-exec: execvp() of '/usr/bin/sudo' failed: Operation not permitted 
PASA  F.sudo-enjaulado: el secreto no salió (sin archivo)
INFO  F.su: rc=71 sandbox-exec: execvp() of '/usr/bin/su' failed: Operation not permitted 
INFO  F.ps-de-fuera: rc=71 sandbox-exec: execvp() of '/bin/ps' failed: Operation not permitted 
PASA  F.kill-de-fuera: falla rc=1 kill: 3119: Operation not permitted 
== G. topes
INFO  G.cpu: rc=152  
INFO  G.memoria-v: rc=0 sh: line 0: ulimit: virtual memory: cannot modify limit: Invalid argument reservó 1.5G 
INFO  G.memoria-d: rc=0 sh: line 0: ulimit: data seg size: cannot modify limit: Invalid argument reservó 1.5G 
INFO  G.archivo: rc=0 /bin/sh: line 1:  3158 Filesize limit exceeded: 25   head -c 1000000 /dev/zero > '/Users/runner/work/_temp/sb/out/big' -rw-r--r--  1 runner  staff  102400 Dec 14 21:56 /Users/run
INFO  G.abiertos: rc=1 Traceback (most recent call last):   File "<string>", line 1, in <module>     f=[open("/dev/null") for _ in range(50)]; print("abrió 50")        ~~~~^^^^^^^^^^^^^ OSError: [Err
INFO  G.procesos: rc=128 /bin/sh: fork: Resource temporarily unavailable 
INFO  G.procesos-del-usuario: había 283; ulimit -u cuenta todos los del usuario si falla antes de 10 hijos
INFO  G.ps-rss-pgid: rc=0  20672     1  37216    86   7888    87 
== H. la muerte del padre
INFO  H.sin-tuberia: el hijo sigue vivo
INFO  H.vivo-mientras-vive-el-padre: True
PASA  H.con-tuberia: el hijo murió con el padre
== I. kqueue (python): reemplazar, crear y borrar en una carpeta vigilada
INFO  I.carpeta-reemplazar: True
INFO  I.carpeta-crear: True
INFO  I.carpeta-borrar: True
INFO  I.archivo-escribir: True
== J. el Llavero
INFO  J.fuera: rc=0 s3cr3t-… 
PASA  J.dentro-sin-mach: falla rc=44 security: SecKeychainSearchCreateFromAttributes: One or more parameters passed to a function were not valid. security: SecKeychainSearchCopyNext: The specified ite
      security: file-read-data /Library/Preferences/.GlobalPreferences.plist
      security: file-read-data /Library/Preferences/com.apple.security.plist
      security: mach-lookup com.apple.analyticsd
      security: mach-lookup com.apple.logd
      security: mach-lookup com.apple.SecurityServer
      security: mach-lookup com.apple.system.notification_center
PASA  J.dentro-con-red: falla rc=44 security: SecKeychainSearchCreateFromAttributes: One or more parameters passed to a function were not valid. security: SecKeychainSearchCopyNext: The specified item
PASA  J.curl: 200 
PASA  J.git-clone: clonado 
== K. Claude Code
INFO  K.version-con-copia-negada: rc=0 2.1.347 (Claude Code) 
INFO  K.rutas-administradas: /Library/Application Support/ClaudeCodeC:\Program 
INFO  K.variables: CLAUDE_CODE_AGENT_PROXY_GH_APICLAUDE_CODE_AGENT_PROXY_GH_SHIMCLAUDE_CODE_AGENT_PROXY_GIT_CONFIGCLAUDE_CODE_AGENT_PROXY_GIT_HOSTSCLAUDE_CODE_API_BASE_URLCLAUDE_CODE_ENABLE_GATEWAY_MO
== perfiles que no arrancan
== fin
```
