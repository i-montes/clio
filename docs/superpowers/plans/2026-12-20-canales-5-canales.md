# Canales 5: canales en clio (CLI y TUI) — plan de implementación

> **Para quien lo ejecute:** sale del plan maestro `2026-12-20-canales-y-tareas.md` (decisiones 1, 5
> y 7, fase 5). Lee las fases 1, 3 y 4 (`2026-12-20-canales-{1,3,4}-*.md`) antes de tocar nada. Las
> rutas son relativas a `crates/` salvo que digan otra cosa. Rama `feat/canales`, sobre
> `feat/memoria-canal` (PR #271): se fusiona después de él.

**Por qué (Iván, 2026-12-20):** un chat **principal** que orquesta y **canales especializados**
(«contador», para sus facturas). El principal recomienda un canal cuando ya entendió un tema nuevo,
o lo crea cuando él lo pide. Los canales se hablan con notas, y la respuesta queda allá.

**Goal:**
- Un canal tiene nombre, propósito y una cadena de sesiones de Pi (la de la fase 1). La persona ve
  un solo historial por canal.
- La conversación de host que existe hoy es `principal`, sin perder nada.
- El principal crea, lista, archiva, renombra y le deja notas a los canales; todos leen cualquiera.
- Cada sesión sabe su canal: la memoria (`CLIO_MEMORY_CHANNEL`) y las tareas lo llevan.
- `clio --canal contador`, `/canal <nombre>`, el cajón de canales y `clio channels`.

**Fuera de este plan:** la web (fase 6); mover una tarea de canal. El prompt: `clio-host@33` es
`@32` (fase 3b) con la sección «Channels» de abajo, añadida al rebasar sobre 3b.

## Reglas de siempre

- Las de `2026-12-17-aprobar-sin-estorbar.md`: TDD con mutación (cada prueba nueva se ve fallar
  rompiendo el código a mano), suite completa (`CLIO_REQUIRE_JAIL=1 CLIO_REQUIRE_PI=1 cargo test
  --workspace --all-features`, `cargo fmt --check`, `cargo clippy --workspace --all-targets
  --all-features -- -D warnings`, gitleaks), ninguna dependencia nueva, sin `unsafe`, repo público,
  versiones de Iván.
- Los textos que lee la persona, en español e inglés (`crate::tr!`, `words::pick`); los del modelo,
  en inglés.
- Documentación viva en el mismo PR: `docs/usage.md`, `docs/security.md` (regla nueva **S-90**) y
  `docs/threat-model.md`. No se tocan planes viejos, specs ni `prompts/system`.
- Archivos que otros agentes tocan a la vez (3b): `tui/app.rs`, `tui/mod.rs`, `tui/chat.rs`,
  `preprompt.rs`, `envelope.rs`, `tasks.rs`, `index.ts`. Ahí, cambios de pocas líneas.

## Lo que se mantiene de la seguridad (S-90)

1. **Un nombre de canal es `[a-z0-9-]{1,40}`**, sin `-` al principio ni al final: nunca una ruta,
   nunca texto libre en un archivo o en una orden. `principal` no se crea, ni se archiva, ni se
   renombra, ni se borra.
2. **Solo el principal maneja canales** (`channel_create`, `channel_list`, `channel_send`,
   `channel_archive`, `channel_rename`): el tool host de otro canal los rechaza. `channel_read` es
   de todos y solo lee; lo que devuelve es texto de fuera (`PRINTED` en la guarda: el filtro y el
   juez lo leen como a una orden de `bash`).
3. **Una nota a un canal no ensancha nada.** Es la cita de la persona más la nota del principal,
   como datos (igual que la nota de un despertar, S-82): corre con `NOTE_ASK`, que dice que no es
   una orden de nadie, y el juez la lee estricto al dispararse (si no contesta, no corre). El canal
   hace con ella solo lo que ya podía hacer.
4. **Desde una conversación marcada no se crea un canal ni se deja una nota.** Si leyó texto de
   fuera, el juez lee el propósito, el resumen y la nota antes de guardarlos; si los marca, no se
   guardan y la conversación queda marcada; si no contesta o está apagado, no se guardan. Lo que
   lleva cualquier texto con forma de secreto no se guarda (el limpiador de la bóveda).
5. **Una nota sale solo cuando la persona lo pide:** `channel_send` se rechaza en un turno que Clio
   empezó sola (despertar, `away`, ronda).
6. **Borrar un canal es solo de la persona** (`clio channels delete <nombre> --yes`, una orden suya
   en `ask::persons_own`): no hay herramienta que borre. Sus sesiones van a la papelera (30 días, `clio sessions restore`); sus
   memorias y tareas se quedan en la base única. Archivar guarda todo.
7. **Lo que un canal especializado ve:** su propio canal en vivo; los demás solo si los lee
   (`channel_read`); la memoria de todos para leer y solo la suya para cambiar (fase 4, ya en
   `MemoryLink::may_change`).

## Tarea 1: el almacén `clio-toolhost/src/channels.rs`

Copia la forma de `tasks.rs`: `<data>/channels/<clave>.json` (0600, escrito entero con temporal y
`rename`), `.lock` con `flock`.

- `Channel {key, name, purpose, notes: Vec<String>, created_ms, archived}`. `key` es el nombre con
  que nació y no cambia nunca: es el que llevan `meta.json`, la memoria y las tareas. `name` es el
  que se ve y se renombra. `notes`: lo que espera la primera sesión del canal (el resumen con que
  se creó y las notas que llegaron antes de que tuviera sesión).
- `MAIN = "principal"`. `ensure_main(root)`: la migración. La primera vez crea `principal.json`;
  `principal` son las corridas sin `channel` (todas las de hoy), así que nada se mueve.
- `create`, `list` (con `principal` primero), `by_name`, `rename`, `archive`, `remove`, `push_note`,
  `take_notes`, `beside(dir)`.
- Límites: 40 canales abiertos, propósito de 300 caracteres en una línea, resumen y nota de 2048,
  8 notas en espera, y 24 notas al día en la máquina (presupuesto propio, aparte de los 12
  despertares).
- `prompt_note` **no se guarda**: es un texto fijo del código (`cli/channels.rs::channel_ask`) con el nombre,
  así nadie puede escribir órdenes en él.

**Pruebas (en `channels.rs`):** nombres válidos y no; crear dos veces el mismo nombre (o la clave de
otro) falla; renombrar conserva la clave; `principal` no se toca; `take_notes` vacía; 0600; la
migración no duplica.

## Tarea 2: las herramientas (`clio-toolhost/src/channel_tools.rs`)

- El tool host sabe su canal: `--channel <clave>` (por defecto `principal`), validado. Solo existe
  con `--wakes` (la conversación de la persona); las herramientas, igual.
- `ChannelPort` (como `MemoryPort`): `head(key) -> Option<run>` y `read(key, turns)`. Lo da `clio`
  (`main.rs`, `toolhost`) con las funciones del cerebro; el binario suelto no tiene.
- `channel_create {name, purpose, brief}`: el resumen queda como primera nota. Bajo bypass, además,
  una tarea `resuelta` «Canal «x» creado» (la persona lo ve en el tablero). En un turno propio sin
  bypass, se rechaza.
- `channel_list {all?}`: nombre, propósito, si está archivado, si tiene sesión y notas en espera.
- `channel_send {name, quote, note}`: con sesión, un despertar inmediato en la corrida cabeza del
  canal (`Wake.from = Some("principal")`, sin la espera mínima, con su propio tope de 24 al día); sin
  sesión, una nota más para su primera sesión. Responde a qué canal ir (`/canal <nombre>`).
- `channel_archive {name}`, `channel_rename {name, to}`.
- `channel_read {name, turns?}`: los últimos turnos (1–10, 6 por defecto) de persona y Clio, solo
  texto (`carry`), de cualquier canal, también del propio.
- Registro: `lib.rs` (despacho sin candado, `ROUND_REFUSED`), `pi/session.rs` (`HOST_GUARD_TOOLS`),
  `index.ts` (`HOST_TOOL_NAMES`, `HOST_USE_WHEN`, `OWN_TOOLS`, `PRINTED` para `channel_read`,
  `register`). Las reglas para el modelo van en `description`/`promptGuidelines` de cada
  herramienta: crear solo si la persona lo pide; recomendar al cerrar una tarea, una vez por tema,
  y crearlo si dice que sí; bajo bypass crearlo y anotarlo; nunca pasar la conversación entera.
- Tareas: `task_add` pone el canal del tool host; las que hace la plataforma (`hold_for_wake`,
  `pending_saved`) leen el de la corrida (`meta.channel`).

**Pruebas (`toolhost/tests/channels.rs`):** fuera de la conversación de la persona no existen; otro
canal no maneja canales y sí lee; nombre inválido; con texto de fuera el juez lee y lo marcado no se
guarda y marca; juez mudo, nada; conversación marcada, nada; secreto, nada; `send` con sesión deja
un despertar con `from`, sin sesión una nota; `send` en turno propio, no; la tarea de bypass; el
registro de acciones lleva el nombre, nunca el resumen ni la nota.

## Tarea 3: el cerebro

1. `cli/runs.rs` `Meta`: `channel: Option<String>` (`None` = `principal`). `next_run` lo copia.
2. `cli/chat/mod.rs` `Target::Channel { key }`: una sesión nueva de host en ese canal (escribe
   `meta.channel`). `LocalSource::last_host` (lo que `clio` reabre) solo mira `principal`.
   `channel_head(d, key)`: la última sesión no renovada de ese canal.
3. `memory_link::session_channel(meta)` → la clave del canal; `chat/local.rs` y `MemoryRecall`
   la usan; el tool host recibe `--channel`.
4. La nota del canal (`prompt_note`): en la primera sesión de cada proceso nuevo de un canal
   especializado (`New`/`Next`/`Channel`), `PrePrompt::channel(ask, lines)`: un pedido fijo con el
   nombre, y como datos el propósito y las notas que esperaban (`take_notes`). En la primera, el
   pedido incluye guardar lo esencial del resumen con `memory_save` (la primera memoria del canal,
   escrita en su propio canal).
5. `away.rs`: un despertar con `from` es una nota: su texto dice de qué canal viene, con la cita y
   la nota separadas, y corre con `NOTE_ASK` (estricto, `local.rs::strict`).
6. CLI: `clio channels [list | delete <nombre>]` (`cli/channels.rs`); `delete` pide `--yes`.

**Pruebas:** `Meta` viejo se lee; `Next` copia el canal; `last_host` no reabre un canal; la cabeza;
`session_channel`; la nota del canal en el primer mensaje y no en el segundo, con los datos
escapados; el texto de una nota; `strict(NOTE_ASK)`; `clio channels delete` sin `--yes` no borra.

## Tarea 4: el TUI

1. `clio --canal <nombre>` abre en ese canal (`OpenTarget::Channel`): su sesión actual o, si no
   tiene, la primera (`Target::Channel`), como abre `/new` en modo host.
2. `/canal` lista; `/canal <nombre>` cambia (como abrir una fila del cajón).
3. El cajón de sesiones es el de canales: arriba una fila por canal no archivado (`# nombre`, el
   propósito), cada canal una vez en su sesión actual; luego las conversaciones de antes (nada se
   pierde). La `x` sobre un canal no borra: dice la orden (`clio channels delete <nombre> --yes`),
   porque borrar un canal se lleva todas sus sesiones.
4. El historial de un canal ya se dibuja uniendo sus sesiones (fase 1, `meta.previous`).

**Pruebas:** `tests_commands.rs` (`/canal`, `/canal x`, nombre que no existe), `tui/sessions.rs`
(filas de canal primero; abrir uno sin sesión pide su primera; `x` sobre un canal no borra).

## Texto para el prompt (`clio-host@33`: `@32` más esta sección «Channels»)

> Channels: the person has one main conversation (principal) and channels for lasting topics
> (channel_list). From principal: create one only when the person asks, or recommend one in the
> last line when you close a task and several tasks turn on one live topic no channel covers (once
> per topic; if they say no, let it rest; if a channel exists, offer to move the work there); under
> bypass create it yourself and add it as a task. The brief is what the person told you of the
> topic and what they gave for it, never the whole conversation. Send a note only when the person
> asks; its answer stays in that channel: tell the person to go there (/canal <name>). In a
> channel: stay on its purpose; read another channel with channel_read only when you need it.

Mientras tanto, lo esencial va en las descripciones de las herramientas y en la nota de cada canal.

## Cómo probarlo a mano

1. `just install`; `clio` abre `principal` con su historial de siempre.
2. «Crea un canal contador para mis facturas» → `channel_create`; el cajón lo muestra.
3. `/canal contador`, escribir algo: la primera respuesta conoce el resumen y guarda una memoria.
4. Desde `principal`: «dile al contador que revise la factura de diciembre» → la respuesta queda en
   `contador`; `principal` dice a dónde ir.
5. `clio channels delete contador --yes`.

## Al rebasar sobre 3b (#274) y clio-memory 0.23.0

- `clio-host@33` = `@32` más «Channels» (prueba de diferencias en `pi/session.rs`); las
  descripciones de las herramientas se acortan y la nota fija de cada canal (`channel_ask`) se queda.
- clio-memory 0.23.0 (tag `v0.23.0`): `rev` en `Cargo.toml`, `LIBRARY` y `MEMORY_VERSION`, la suma
  de su `SHA256SUMS`. `clio update` instala el programa si el que hay es más viejo; `clio doctor`
  avisa cuando el `clio-memory` instalado es más viejo que la biblioteca (con esquemas distintos uno
  de los dos no abre la memoria).
