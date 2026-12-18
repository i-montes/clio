# Aprobar sin estorbar: el chat, el primer día y el setup — plan de implementación

> **Para quien lo ejecute (una sesión de Claude Code en el Mac de Iván):** lee este archivo entero
> antes de tocar nada. Cada tarea es un PR aparte, en este orden. La tarea 0 no cambia código: mira
> el Mac y anota lo que encuentres al final de este archivo, en «Lo que se vio en el Mac».

**Por qué (Iván, 2026-12-17, probando `mac-prueba-1`):** al instalar, el chat abrió una caja de
aprobación («Clio set aside 3 items») que tapaba el mensaje de Clio. El chat de detrás no hacía
scroll, la caja solo se movía con flechas o `PgDn`, y para aprobar había que llegar al final, pulsar
`y` y luego `Enter`. Sus palabras:

- «no es intuitivo y no es fácil de usar, necesitamos cambiar todo lo que pueda entorpecer el
  proceso»;
- «si es de terminal, hacer scroll no debe ser con el mouse ni teclas que nadie conoce»;
- «en mac el scroll debe funcionar»;
- «esa aprobación que aparece al instalarse no necesita aprobación del usuario, esa debe pasar sin
  ninguna aprobación»;
- «por defecto la ejecución de clio ya acepta lo primero que sale»;
- el setup debe ser uno solo, el de Clio, también para las preguntas de clio-memory (decidido el
  mismo día; memorias m314 y m315).

**Goal:**
- Una aprobación se responde como cualquier pregunta: flechas y `Enter`, o su número, con «Sí»
  marcado de entrada.
- El chat de detrás sigue visible y hace scroll con el trackpad, la rueda o `PgUp`/`PgDn`.
- El primer día no pide ninguna aprobación.
- El setup de Clio hace él mismo las preguntas de clio-memory.

**Tech Stack:** Rust (clio-brain: TUI en ratatui y crossterm; clio-toolhost: `grant`, `pending`).

## Reglas de siempre (no cambian)

- Responder a Iván en español. Código, commits y PR siguen el repo.
- **TDD:** cada prueba nueva se escribe antes y se verifica por mutación (romper el código a mano,
  ver que falla, devolverlo).
- **Suite completa antes de cada PR:**
  `CLIO_REQUIRE_JAIL=1 CLIO_REQUIRE_PI=1 cargo test --workspace --all-features`, más
  `cargo fmt --check`, `cargo clippy --workspace --all-targets --all-features -- -D warnings` y
  gitleaks.
- **Un PR por tarea.** Se une con `gh pr merge N --squash --admin --delete-branch` cuando el CI
  esté verde. Si un job de macOS sale `cancelled` a los 15 min («not acquired by Runner»), es falta
  de máquinas de GitHub: `gh run rerun <id> --failed`.
- **Los commits terminan con** `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. **Los PR
  terminan con** `🤖 Generated with [Claude Code](https://claude.com/claude-code)`.
- **El repo es público:** ni los PR, ni los commits, ni la documentación describen un agujero de
  seguridad sin arreglar.
- **Etiquetas y versiones son de Iván.** Este plan no saca versión. Para probar en el Mac se
  reconstruye `mac-prueba-1` (ver «Probar en el Mac»).
- **Documentación viva en el mismo PR:** `docs/usage.md`, `docs/security.md` (S-36, S-72),
  `docs/threat-model.md`. No se tocan los registros históricos (planes viejos, ADR, specs).
- **Ninguna dependencia nueva** sin el visto bueno de Iván. `unsafe` sigue prohibido.

## Qué se mantiene de la seguridad

Estas tres cosas siguen igual; es lo que evita aprobar algo sin verlo:

1. **El segundo de calma.** La pregunta no oye teclas hasta que lleva un segundo en pantalla y pasa
   un segundo sin teclas (`QUIET_MS`, `answer(…, quiet)` en `app.rs`). Así, el final de lo que uno
   estaba escribiendo nunca la responde.
2. **Lo que se aprueba se muestra entero, nunca resumido por el modelo** (S-36). Cambia el sitio:
   ya no va dentro de la caja sino en el chat, que hace scroll.
3. **Un clic nunca responde.** Solo selecciona.

Se quitan dos cosas: «`y` arma solo si se vio el final» (`seen_end`) y «`y` y luego `Enter`».
Iván lo pidió así, y S-36 se reescribe en el PR de la tarea 1.

---

## Tarea 0 — Mirar el Mac (sin código)

1. `clio pending` en el Mac. Anota la clase de cada uno de los 3 ítems (`«mcp»`, `«memory»`,
   `«skill»`…) y qué era: la tarea 2 depende de esto. Después rechaza o aprueba los 3 con
   `clio pending`, como Iván prefiera.
2. **El idioma.** La caja salió en inglés y Iván escribe en español.
   - Mira `ui.language` en la configuración de Clio (`clio doctor` dice dónde está).
   - Mira `echo $LANG $LC_ALL $LC_MESSAGES` y `defaults read -g AppleLanguages`.
   - Anota si el setup le preguntó el idioma y qué marcó.
3. Anota cualquier otra parada del setup o del chat que pida una tecla que no sea flechas, `Enter`,
   `Esc` o escribir una respuesta.
4. Escribe lo que encontraste al final de este archivo y súbelo en el PR de la tarea 1.

## Tarea 1 — La aprobación abajo, como una pregunta

**Rama:** `feat/aprobar-abajo`.

**Hoy:**
- `approvals::one_box` arma un `Confirm` con `block`.
- `app.rs` lo dibuja como caja centrada sobre el chat (`dialog_box`), con scroll propio y la regla
  de `y` y luego `Enter` (`fn answer`).
- `Input::Mouse` ignora la rueda mientras hay `confirm`.

**Después:**
- **Lo que se aprueba va al chat.** Al abrirse la pregunta, el detalle de cada ítem (las filas que
  hoy arman `one_box` y `BlockAsk::parts`, enteras) entra al chat como un ítem propio. Es un
  `Item` nuevo de solo lectura que el modelo no ve, y se dibuja con los colores de hoy
  (`Part::Warn` en amarillo…). El chat salta a mostrar su principio.
- **La pregunta va abajo,** en el sitio de la caja de escribir, igual que `ask_person`. Lleva una
  línea con qué es («Clio pide tu visto bueno para 3 cosas, arriba en el chat») y las opciones:
  1. `Sí` (marcada de entrada);
  2. `Sí, y durante 4 h no me preguntes por cosas así`. Solo aparece cuando hoy se abriría una
     ventana: horas > 0, ni `suspect`, ni el juez apagado, ni bypass;
  3. `No`.
- **Teclas:** `↑`/`↓` y `Enter`, o `1`/`2`/`3`. `y` y `n` siguen como atajos de `1` y del `No`.
  `Esc` es `No`. Todo tras el segundo de calma.
- **El chat de detrás** hace scroll con la rueda o el trackpad y con `PgUp`/`PgDn` mientras la
  pregunta está abierta. En `Input::Mouse`, deja pasar `ScrollUp` y `ScrollDown` aunque haya
  `confirm`; los clics siguen sin responder.
- **El sí sin ventana:** hoy todo sí abre la ventana (`pending.rs:534`, `grant::open`). Lleva la
  elección hasta ahí: `Cmd::ChatAnswers { ids, yes, window: bool }` (y en `ChatAnswer`). La opción
  1 aprueba sin abrir ventana; la 2 la abre como hoy.
- **El mismo panel abajo** para las otras preguntas que hoy usan `Action::timed()`: `ConfirmMcp`
  (confirmar las herramientas de un servidor MCP) y `Bypass` (`/bypass on`). Si alguna no encaja
  en el panel en una pasada, déjala en caja para otro PR y anótalo en el PR.

**Pruebas (primero, y por mutación):**
- La rueda sobre el chat con la pregunta abierta mueve el chat (`chat.scroll`) y no responde nada.
- `Enter` tras el segundo de calma aprueba con `window: false`. La opción 2 lo hace con
  `window: true`. `3`, `n` o `Esc` rechazan.
- Antes del segundo de calma, ni `Enter` ni `1` responden. Una tecla dentro del segundo lo
  reinicia; las pruebas de hoy del segundo de calma se mantienen.
- La opción 2 no aparece si la sesión es `suspect`, si el juez está apagado o si las horas son 0.
- El detalle está entero en el chat aunque tenga más filas que la pantalla: nunca se corta (la
  prueba de hoy de un cambio largo, ahora sobre el ítem del chat).
- El ítem del detalle no llega al modelo: no está en lo que se le manda en el turno siguiente.
- Arregla las pruebas que hoy usan `ch('y'), key(Enter)` (`approvals.rs`, `tests_ask.rs`…). Que
  sigan probando lo mismo, no que pasen sin probar.

**Documentación:**
- `docs/usage.md` §«What was set aside» y §«A change to your own blocks»: el panel, las tres
  opciones, el scroll.
- `docs/security.md` S-36: el detalle entero en el chat, el segundo de calma, la elección
  explícita, la ventana solo con la opción 2.
- La batería de ataques: si algún caso prueba el armado con `y`, reescríbelo para el panel. No lo
  quites.

**Verlo:** en el Mac, `mac-prueba-1` reconstruida (abajo). Iván pide algo que se aparte y responde
con el trackpad y `Enter`.

## Tarea 2 — El primer día no pide aprobaciones

**Rama:** `feat/primer-dia-sin-cajas`. **Necesita la tarea 0.**

**Hoy:** el skill `first-day` (`skills/first-day/SKILL.md`) hace cosas que siempre esperan a la
persona:
- guardar en «preferencias» y «vigilancia» (bloques, clase `memory`);
- proponer `gmail`, `google-calendar` y `google-drive` (servidores MCP, clase `mcp`);
- permitir `create_event` (`mcp_manage allow`).

`approvals::always_asks` y `grant::bypass_keeps` (`clio-toolhost/src/grant.rs`) las dejan siempre
a la persona.

**Después:** mientras dura el primer día se aprueban solas estas cosas y nada más:
- los cambios de bloque en «preferencias» y «vigilancia»;
- proponer los servidores MCP `gmail`, `google-calendar` y `google-drive` del catálogo verificado
  de Clio, exactamente esos tres;
- `mcp_manage allow` de `create_event` en `google-calendar`.

Cuenta como primer día mientras `first_day = "pending"` en `answers.json` y la memoria no tiene
`First day: done.` (`preprompt::first_day_over`).

**Condiciones, todas a la vez:**
- La conversación no está marcada por el juez (`suspect`) ni ha leído texto de fuera. Mira
  `grant::Conversation`, que ya lleva esas marcas.
- El turno lo empezó un mensaje de la persona.

Cada cosa aprobada así deja una línea en el chat («aprobado por el primer día: …») y queda en el
registro de acciones, como un acto de la ventana. **Iniciar sesión en Google sigue siendo de la
persona**, en su pantalla: aprobar el servidor no entra en su cuenta.

**El skill:** reordena `skills/first-day/SKILL.md` para que todo lo que escribe vaya antes de leer
correo o calendario: 1 quién eres, 2 cuentas, 3 qué vigilar, 4 el permiso del calendario,
5 el primer vistazo, 6 tres sugerencias, 7 cómo trabajas, 8 el baúl, 9 el final. Después de leer
correo, la conversación ya leyó texto de fuera y vuelve a preguntar: no lo cambies.

**Decidido por Iván tras la tarea 0 (2026-12-17):** las skills que el setup encuentra en
`~/.agents/skills` (clase `«skill»`, hoy `clio-memory` y `find-skills`) se añaden solas al instalar,
sin caja ni pendiente. Iván quitó `reverse-engineer-anything` de esa carpeta porque no la quiere: lo
que está ahí es lo que él dejó. Solo las de esa carpeta y solo en la instalación (setup/primer día);
una skill que Clio proponga después, o de otra carpeta, sigue preguntando. Cada una deja su línea
(«aprobado al instalar: …») y queda en el registro. Prueba: una skill de `~/.agents/skills` en la
instalación pasa sola; la misma fuera de la instalación, o de otra carpeta, pregunta.

**Si la tarea 0 encontró algo más fuera de esa lista** (otra clase, otro bloque u otro servidor), para y
pregúntale a Iván antes de añadirlo. Ensanchar lo que se aprueba solo es decisión suya.

**Pruebas (primero, y por mutación):**
- Primer día, conversación limpia: cada una de las tres clases de la lista se aprueba sola, sin
  caja, y deja su línea.
- Una sola condición en falso (no es el primer día, `suspect`, leyó texto de fuera, el turno no lo
  empezó la persona) y vuelve a preguntar.
- Un servidor del catálogo fuera de los tres, otro bloque, o un `mcp_manage allow` de otra
  herramienta, preguntan.
- Lo que va dentro de `skills/first-day/SKILL.md` (`skills.rs:70`) tiene el orden nuevo: hay una
  prueba que lee su texto; ajústala.

**Documentación:** `docs/security.md` (una fila S nueva o una línea en S-72), `docs/threat-model.md`
(lo que se aprueba solo el primer día y por qué está acotado) y `docs/usage.md` (el primer día).

## Tarea 3 — El idioma en macOS (solo si la tarea 0 lo confirma)

**Rama:** `fix/idioma-macos`.

`Lang::from_locale` (`crates/clio-brain/src/cli/setup/text.rs`) solo mira `LC_ALL`, `LC_MESSAGES` y
`LANG`. En un Mac en español con la región en EE. UU., `LANG` dice `en_US`. En macOS, si ninguna de
esas tres dice `es`, mira el primer idioma de `defaults read -g AppleLanguages` (`/usr/bin/defaults`,
ruta fija). Prueba con una función pura que recibe la salida de `defaults`. Si la tarea 0 muestra
que Iván eligió inglés en el setup, esta tarea no se hace: se le dice cómo cambiarlo.

## Tarea 4 — Un solo setup (clio-memory 0.20.0 ya salió)

**Rama:** `feat/setup-uno-solo`.

clio-memory v0.20.0 se publicó el 2026-12-18 con `setup --ask --protocol jsonl`. El contrato
completo está en `docs/protocolo-setup.md` del repo `i-montes/clio-memory`: léelo antes de empezar
(`gh api repos/i-montes/clio-memory/contents/docs/protocolo-setup.md -q .content | base64 -d`).
En resumen:

- **Cómo se lanza:** `CLIO_MEMORY_AS_PERSON=1 clio-memory setup --ask --protocol jsonl`, sin
  terminal. Siempre sale con código 0; lo que falló lo dicen las líneas.
- **stdout:** una línea JSON por evento.
  - La primera es siempre `{"kind":"hello","protocol":1}` y la última `{"kind":"done","ok":bool}`.
  - Preguntas: `choose`, `confirm`, `input` y `secret`, cada una con `id`, `key` y `text`. `key` es
    la clave estable, o `null` cuando no hay una fija (por ejemplo, un nombre de cuenta).
  - `choose` trae `options: [{key, text}]` y `default`, que es un índice. `confirm` trae `default`
    como bool; `input`, como texto.
  - No se contestan: `step` (`what`, `ok`, `text`), `note` (`text`) y `open_url` (`url`, la página
    de entrar a Cloudflare; Clio la muestra si el navegador no se abre).
- **stdin:** `{"id":N,"answer":…}`.
  - `choose` se contesta con el índice; `confirm`, con un bool; `input` y `secret`, con un texto.
  - `answer:null`, un tipo equivocado o un índice fuera de rango cancelan esa pregunta, que sigue
    pendiente.
  - Cerrar stdin cancela la que espera y todas las siguientes.
  - Las líneas que no son JSON, o que nombran otro `id`, se ignoran.
- **Las claves de hoy:**
  - `cloud.question`, con las opciones `cloud.create`, `cloud.join` y `cloud.none`;
  - `cloud.link_code`, que es `secret`;
  - `cloud.account`, cuyas opciones llevan `key` null porque son nombres de cuenta;
  - `cloud.device`, `cloud.upload_secrets`, `cloud.set_aside`, `cloud.restore_without_secrets` y
    `cloud.take_over`.
- **El código de enlace** va solo por stdin, nunca en argumentos, archivos ni registros.
- `setup --pending` sigue igual.

**Hoy:** `questions::ask_pieces` (`crates/clio-brain/src/cli/setup/questions.rs:302`) le cede la
terminal a `clio-memory setup --ask` (`Stdio::inherit()`), y parece otro instalador.

**Después:**
- **Fijar la versión v0.20.0** en los 5 sitios de siempre: `crates/clio-brain/Cargo.toml` (rev y
  comentario), `Cargo.lock`, `setup/fetch.rs` (`MEMORY_VERSION` y `MEMORY_SUMS_SHA256`, que es el
  sha256 del `SHA256SUMS` de la versión), `memory_daemon.rs` (`LIBRARY`) y `docs/security.md`.
- **Lanzar** con `--protocol jsonl` y tuberías, y leer línea a línea.
- **Dibujar cada pregunta con la interfaz del setup de Clio** (`Plain`/la del TUI, en el idioma de
  Clio), con las mismas teclas que la tarea 1: flechas y `Enter`, sin teclas raras.
- **Traducir** cada pregunta y cada opción por su `key`. Con `key` null, se muestra su `text`
  tal cual. `secret` se lee sin eco y nunca se guarda ni se registra.
- Un `kind` que Clio no conoce se ignora. Un `hello` de otro protocolo, o un final sin `done`,
  cierra stdin (cancela) y dice en una línea que la memoria se configura luego con
  `clio-memory setup`. Un `done` con `ok:false` se dice con los `step` que fallaron.

**Pruebas:** un falso `clio-memory` (guion en la prueba) que habla el protocolo. Comprueba la
respuesta a cada clase; que el secreto no queda en ningún archivo ni registro; que se cancela al
salir a mitad; y que un protocolo desconocido no se cuelga.

**Pendiente de Iván:** los textos de `step`, `note` y las preguntas sin `key` de clio-memory vienen solo en español. Si Clio
se instala en inglés, salen en español. Traducirlos (`--lang`) es otro paso, solo si él lo pide.

---

## Probar en el Mac (sin versión)

`mac-prueba-1` se rehace desde `main` tras cada tarea:

1. Lanza la publicación a mano: `gh workflow run release.yml --ref main`. Una corrida manual no
   publica nada.
2. Aprueba el paso `review`:
   `gh api -X POST repos/i-montes/clio/actions/runs/<id>/pending_deployments -F 'environment_ids[]=25886183825' -f state=approved`
   (autorizado de forma permanente, m210).
3. Baja los artefactos de los dos binarios de macOS y rehaz `SHA256SUMS` con ellos.
4. Súbelos con `gh release upload mac-prueba-1 … --clobber`.
5. Bájalos otra vez y comprueba las sumas.
6. Actualiza las notas de `mac-prueba-1` con el commit y la corrida.

Para instalar en el Mac:

```sh
curl -fsSL https://github.com/i-montes/clio/releases/download/mac-prueba-1/install.sh | CLIO_RELEASE_BASE=https://github.com/i-montes/clio/releases/download/mac-prueba-1 sh
```

`latest` debe seguir en `v0.16.0`.

## Lo que se vio en el Mac

Visto el 2026-12-17 en el Mac de Iván, con `clio 0.16.0` (`mac-prueba-1`):

- **Los 3 ítems son de la clase `«skill»`**, no `«memory»` ni `«mcp»`: el setup encontró en
  `~/.agents/skills` tres skills de fuera y las apartó para añadirlas: `clio-memory`, `find-skills`
  y `reverse-engineer-anything`. Están fuera de la lista de la tarea 2: hay que preguntarle a Iván.
- **El idioma no es el locale:** `ui.language = "es"` en `config.json`, `LANG=es_AR.UTF-8` y
  `AppleLanguages = (es-BR, es-CO)`. Lo que sale en inglés es la razón de cada ítem, que viene
  del toolhost (`«skill · a skill from outside is text Clio will read as her own…»`); el pie de
  `clio pending` sí sale en español. La tarea 3 (`AppleLanguages`) no hace falta; lo que falta es
  traducir esas razones.
- `answers.json`: `first_day = "pending"`, `mcp = "later"` (vio `playwright`, `notion-local`,
  `tavily`).
- No se vieron otras paradas que pidan teclas raras fuera de la caja de aprobación.

---

## Tareas añadidas el 2026-12-17 (Iván, tras la tarea 0)

Iván: «quiero que cuando baje para instalar simplemente se instale y que solamente pregunte las
cosas que son necesarias, como la memoria». La tarea 3 (`AppleLanguages`) no se hace: el Mac ya
está en español (ver «Lo que se vio en el Mac»).

## Tarea 5 — Los motivos de lo apartado, en el idioma de Clio

**Rama:** `fix/motivos-en-espanol`.

El motivo de cada ítem (`«skill · a skill from outside is text Clio will read as her own…»`) viene
de `clio-toolhost` solo en inglés, y sale así en la caja y en `clio pending` aunque
`ui.language = "es"`. Tradúcelos donde se muestran (clio-brain), por su clase, con
`words::pick`. El texto que va al registro y al modelo no cambia. Prueba: con `es`, `clio pending` y
el detalle en el chat salen en español para cada clase.

## Tarea 6 — Un setup sin paradas

**Rama:** `feat/setup-sin-paradas`.

Quita las pantallas que no deciden nada (`crates/clio-brain/src/cli/setup/`):
- `found_page` («Clio no está instalado…», `screen.rs` ~668/786) en una instalación nueva;
- la pantalla del plan («Esto es lo que voy a hacer» / «Enter empieza», `screen.rs` ~702);
- «Hay un chat de Clio abierto. Ciérralo y pulsa Enter» (`screen.rs` ~691): espera sola, revisando
  cada segundo, y lo dice en una línea;
- la página final con «Enter abre el chat»: en una instalación nueva el chat se abre solo.
- La pregunta «¿Cómo conectas tu suscripción?» (`steps.rs` ~1448): elegir la suscripción de
  Claude es iniciar sesión al final. Pegar un token sigue en `clio connect claude` y `--key-file`.

**Claude sin copiar ni pegar.** `claude_sign_in` (`connect.rs` ~180) corre `setup-token` bajo un
pseudo-terminal con `script(1)` (sin dependencia nueva) y toma el `sk-ant-oat01-…` de su salida;
la persona solo inicia sesión en el navegador. El token va directo al baúl como hoy, nunca a un
archivo, argumento ni registro (la salida de `script` va a una tubería, no a un archivo; si
`script` exige archivo, usa `/dev/null` y lee de la tubería). Si no aparece el token, cae a pedirlo
como hoy. Limpia la pantalla igual que hoy.

Se quedan las preguntas de verdad: el modelo, la memoria (la nube), «Quitar todo» y su
confirmación, el sudo de Linux, la contraseña del baúl cuando hace falta.

**Pruebas:** instalación nueva con `Plain`: ninguna pantalla espera una tecla salvo las preguntas de
la lista; el token se toma de una salida falsa de `setup-token` (guion en la prueba) y llega al
baúl, y no queda en ningún archivo; sin token en la salida, pide pegarlo. `docs/usage.md` al día.

## Tarea 7 — «Quitar todo» quita todo

**Rama:** `fix/quitar-todo`.

Hoy deja: la clave del baúl en el Llavero de macOS (`vault_seal`), `~/.local/share/clio-skills/`,
el temporizador de sueño de clio-memory (`com.clio-memory.sleep`), y el cableado de clio-memory en
los agentes (MCP en Claude Code, su skill en `~/.claude/skills` y `~/.agents/skills`, la línea en
`~/.claude/CLAUDE.md`).

**Después** (`steps.rs` `remove_data` y vecinos):
- antes de quitar los binarios, corre `~/.local/bin/clio-memory uninstall --yes` (con
  `CLIO_MEMORY_AS_PERSON=1`, que `--data` exige), con `--data` en
  «Quitar todo» (sin `--data` en «Quitar pero guardar mis datos»); si falla, sigue y lo dice;
- `vault_seal::forget` en «Quitar todo»;
- borra `~/.local/share/clio-skills/` en «Quitar todo».
- **No toca la nube:** la base D1 y el Worker `clio-memory` de Cloudflare quedan, y la pantalla final
  dice en una línea cómo borrarlos (`wrangler delete clio-memory`, `wrangler d1 delete clio-memory`).

**Pruebas:** con un `clio-memory` falso, «Quitar todo» lo llama con `--data` y «Quitar pero guardar»
sin él; la carpeta de skills se borra; el olvido del Llavero se llama (función inyectada). Docs:
`docs/usage.md`.

## Tarea 8 — Conectar la memoria con Wrangler, sin el link (repo clio-memory)

**No es de este repo.** La hace la sesión de clio-memory con su propio plan, después de su PR #44
(colmena). Acordado con ella el 2026-12-17: conectar por wrangler es otra forma de conseguir URL y
llave, con la misma semántica que «Unirse» (un solo escritor; `take_over` solo si la persona lo
elige); una sola función de auth para el Worker y la colmena; el nombre del equipo sale del hostname
sin preguntar, con sufijo si choca; `uninstall --data` borra también `cloud.json`. Cuando salga la
versión, Clio la fija (los 5 sitios de la tarea 4). Clio no cambia (le cede
la terminal con `setup --ask`, o con el protocolo de la tarea 4).

- En `cloud_flow::offer`, antes del menú: si `wrangler` está en el PATH (no `npx`), `whoami`
  responde sin abrir el navegador y existe la base `clio-memory` con un escritor, la primera opción
  es «Conectar con tu nube en Cloudflare (cuenta X, la escribe «equipo»)». El link y «Crear» siguen
  como alternativas.
- **La llave:** los secretos de Cloudflare no se leen, y rotar `CLIO_TOKEN` corta al otro equipo.
  El Worker acepta una llave por equipo: el equipo nuevo genera la suya y guarda solo su sha256 en
  una tabla nueva de D1 con `wrangler d1 execute --remote` (quien tiene la sesión de wrangler ya
  puede leer D1 y redesplegar). El Worker acepta `CLIO_TOKEN` o un hash guardado. Sube
  `WORKER_VERSION`; nunca el token en claro en D1.
- La URL: guardada en `meta` de D1 al desplegar, o la que imprime `wrangler deploy`.
- Luego sigue `restore()` y el traspaso de escritor de hoy.
