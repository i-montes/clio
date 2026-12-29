# Canales 6: la web nueva — plan maestro de la fase

> **Para quien lo ejecute:** el diseño es el prototipo de Iván, un HTML hecho en Pen.dev que está
> **fuera del repo**, en `/home/ubuntu/clio-movil-prototipo.html`. Ábrelo en un navegador y léelo
> entero antes de empezar. No lo copies al repo: tiene datos de ejemplo con nombres y correos
> reales, y el repo es público. Se copia el diseño (estructura, tipografía, colores, espacios,
> iconos, textos y comportamiento), no sus datos.

**Por qué (Iván, 2026-12-20 y 2026-12-21):** «el nuevo diseño quiero que tenga exactamente eso»:
- un chat principal y canales;
- las tareas y las aprobaciones;
- lo mismo que la terminal (fases 1 a 5, ya en Clio 0.18.2).

La web de hoy (`web/src`) no tiene chat. Su servidor es `cli/web/`, que usa `tiny_http`.

## Lo que muestra el prototipo

- **Barra de arriba:**
  - botón de canales, con un punto cuando hay mensajes sin leer;
  - el título es el canal, y al tocarlo abre el cajón;
  - botón «Piezas»;
  - botón «Clio» (el ensō).
- **Cuatro pestañas abajo:**
  - **Chat:** mensajes, tarjetas de aprobación en línea (Aprobar / Sí, y 1 h / Rechazar), tarjetas
    de artefacto y el saludo con el resumen de la noche.
  - **Aprobaciones:** lo que espera tu visto bueno; Permisos (bypass, ventana de permiso con el
    tiempo que le queda); Interrumpidas; Resueltas.
  - **Crear:** artefactos (documento, tabla, página) y Recientes.
  - **Memoria:** el mapa, los sectores y los bloques que solo tú cambias.
- **Composer:**
  - «Escribe a Clio…»;
  - adjuntar;
  - «Opciones», una hoja con: idioma, control del ratón, usar memoria, subagentes, juez y «Todos
    los ajustes del chat»;
  - enviar.
  - Un botón para bajar al final.
- **Cajón «Canales»:** Principal («Tu chat principal»), los canales con su ícono y su propósito,
  «Nuevo canal» y Ajustes.
- **Piezas:** MCP, Skills y Servicios, con buscador y estados (en orden, sin sesión, iniciar
  sesión, agregar).
- **Panel «Clio»:**
  - modelo y versión;
  - Estado: baúl, permisos, gasto de hoy contra el tope;
  - a qué tiene acceso;
  - Configuración (las secciones de config.json);
  - revisión del doctor.
- **Visor de artefacto:** vista y Markdown, con versión.
- **Hoja de secreto:** «va directo al baúl y nunca se vuelve a mostrar».

## Decisiones

1. **Las tareas viven en la pestaña Aprobaciones, con las secciones del prototipo.** Arriba,
   «Espera tu visto bueno»: las tareas en `listo_para_ti`, cada una con su tarjeta. Luego
   Permisos. Luego «En curso» (`trabajando`), «Programadas» (`detenida` con fecha), «Interrumpidas»
   y «Resueltas» (`resuelta` y `cerrada`, que Iván cierra). Se filtra por canal. No se agrega una
   quinta pestaña.
2. **El chat usa consultas, no streaming** (decisión 8 del plan maestro). El servidor es de un
   solo hilo. Cada turno corre aparte con el mismo mecanismo con que `channel_send` y los
   despertares corren una vuelta en un canal. La página pide `events?after=<seq>` cada segundo
   mientras hay un turno en curso, y cada 5 s cuando no.
3. **Una conversación, un dueño.** Si el canal está abierto en la terminal, el mensaje de la web
   espera con `person.wants`, como hoy. La página dice «abierto en la terminal: tu mensaje va en
   cuanto termine».
4. **Las tarjetas de aprobación son las de la fase 3b.** Responder en la web o en el TUI actualiza
   los dos lados. «Sí, y 1 h» abre la ventana de permiso. Lo que se aprueba se muestra entero
   (S-36). El secreto va por su hoja y al baúl; nunca pasa por el chat.
5. **Crear necesita backend nuevo (6c).** Un artefacto es un archivo que Clio escribe en una
   carpeta propia (`<data>/artifacts/<id>/v<n>.md|.csv|.html`), con una herramienta
   `artifact_write(kind, title, body)` que guarda versiones. La web los lista y los muestra (vista
   y fuente). Una página HTML se muestra en un iframe sin scripts (`sandbox` sin
   `allow-scripts`).
6. **Opciones del chat:** idioma, memoria, subagentes y juez ya existen en config. «Control del
   ratón» se muestra solo si Clio tiene esa capacidad; hoy no la tiene, así que se oculta y no se
   inventa.
7. **El stack no cambia:** Vite, React 19, SWR, zod, zustand y Tailwind, con la misma
   autenticación (código de un solo uso, cookie y `X-Clio-Web`) y `web/dist` embebido.
   - El prototipo se traduce a componentes; sus colores y tipografía pasan a tokens.
   - Claro y oscuro.
   - Pensado para el celular primero, y en escritorio con el cajón fijo a la izquierda.
   - Las páginas de hoy que el prototipo no tiene se mantienen, enlazadas desde el panel Clio:
     doctor, actividad, uso y llaves.

## Contrato de la API nueva (6a)

Todas las rutas siguen las reglas de hoy: cookie, `X-Clio-Web` en las escrituras, `Origin`
verificado y JSON validado.

- `GET /api/channels` → `{channels:[{key,name,purpose,icon?,archived,unread,last_ms,open_elsewhere}]}`.
- `POST /api/channels` `{name,purpose?}` → crea el canal (el camino de la persona, `channels::act`).
  `POST /api/channels/:key/{rename,archive,unarchive}`. Borrar sigue siendo solo desde la CLI
  (S-90).
- `GET /api/channels/:key/messages?before=<cursor>&limit=40` → `{items:[Msg], before?}`.
  - Se lee la cadena de sesiones del canal (`meta.previous`).
  - Un `Msg` es `{id, role: person|clio|note|card|separator, text?, html?: never, ts, card?: {pending_id, …}, artifact?: {id,title,kind,version}}`.
  - El texto de Clio va como Markdown y la página lo convierte con un componente seguro, sin
    `dangerouslySetInnerHTML` sobre texto del modelo.
- `POST /api/channels/:key/send` `{text, client_id}` → `{turn, seq}`.
  - Arranca el turno aparte y responde enseguida.
  - Si ya hay un turno en curso en ese canal, el mensaje entra en la cola del turno siguiente.
  - `client_id` evita que un reintento lo mande dos veces.
- `GET /api/channels/:key/events?after=<seq>` → `{events:[{seq, kind: text_delta|tool|note|card|turn_end|error, …}], running}`.
  - Sale de `runs/<id>/events.jsonl`, que escribe el turno con números de secuencia.
  - La página une los `text_delta` en el último mensaje de Clio.
- `POST /api/channels/:key/stop` → corta el turno (`Cancel`).
- Tareas: `GET /api/tasks` ya existe. Se agrega `?channel=`, y la página usa
  `POST /api/tasks/:id/{done,cancel}`.
- Aprobaciones: `/api/pending/*` ya existe. Se agrega «Sí, y 1 h» si no existe: aprobar y abrir la
  ventana de permiso de 1 h, por el mismo camino que la caja.
- Artefactos (6c): `GET /api/artifacts`, `GET /api/artifacts/:id?v=`.

### El contrato tal como quedó en 6a (manda sobre lo de arriba)

Ajustes al código real, para la 6b:

- `GET /api/channels` → `{channels:[{key, name, purpose, main, archived, unread, last_ms, open_elsewhere, running, queued}]}`.
  - `principal` va primero (`main: true`, `purpose` vacío: la página dice «Tu chat principal»). No
    hay `icon`: el canal no tiene ícono en el almacén.
  - `last_ms`: la última escritura de la sesión actual del canal (`null` si no tiene). `unread`:
    `last_ms` es más nuevo que la última vez que la página abrió sus mensajes.
  - `open_elsewhere`: la terminal tiene abierta la conversación del canal. `running`: un turno sin
    nadie en la terminal trabaja en él (de la web, un despertar o una nota). `queued`: mensajes de
    la web que esperan.
- `POST /api/channels {name, purpose?}` → `{said, key}`; 422 con `{error}` si el nombre no vale o ya
  existe. `POST /api/channels/:key/rename {to}`, `/archive`, `/unarchive` → `{said}` o `{error}`.
  `:key` es la clave (no cambia al renombrar). 404 si el canal no existe.
- `GET /api/channels/:key/messages?before=<cursor>&limit=<turnos>` → `{items:[Msg], before}`.
  - `limit` cuenta **turnos** (de 1 a 40; 20 si falta), no mensajes. `before` es un texto opaco
    (`null`: no hay más). Una página puede venir vacía con `before` (un turno que Clio empezó
    sola, sin palabras de la persona): se pide la siguiente.
  - `Msg = {id, role, text?, ts, card?}` con `role` = `person | clio | separator | card`.
    `person` son las palabras de la persona sin el sobre de Clio; `clio`, su texto (Markdown, sin
    llamadas a herramientas). `separator` marca el paso a la sesión anterior del canal. No hay
    `note` ni `artifact` (6c) todavía.
  - Las tarjetas (`card: {pending_id}`) van al final de la página más nueva (sin `before`): lo que
    espera en las sesiones del canal. El detalle y su `digest` salen de `GET /api/pending`, cuyos
    ítems traen ahora `channel`. Leer la página más nueva marca el canal como leído.
- `POST /api/channels/:key/send {text, client_id}` → `{turn, seq, running, open_elsewhere}`.
  - `text`: de 1 a 16 KiB tras quitar espacios. `client_id`: de 1 a 64 de `[A-Za-z0-9_-]`; el mismo
    id devuelve lo mismo y no se manda dos veces. Hasta 8 mensajes en espera por canal (429).
  - `turn` es el turno que lo llevará si nada cambia; el que lo lleva de verdad lo dice el evento
    `turn_start` (`client_ids`).
  - El servidor arranca el turno aparte (`clio away web <key>`, una vuelta de `away` con las
    palabras de la persona) cuando nada más tiene la conversación: si la terminal la tiene abierta,
    **el mensaje espera hasta que la terminal suelte el canal** (lo cierre o cambie de canal), no
    solo hasta que termine su turno. Si la terminal la pide mientras corre el turno de la web, este
    termina lo suyo y se la deja (`person.wants`).
  - Corre como corre `away`: con el juez encendido (si no, error), y lo que `away.keeps` nombra
    (mandar, gastar) espera su tarjeta. El turno de la web no pide secretos.
- `GET /api/channels/:key/events?after=<seq>` → `{events:[Ev], gap, running, queued, open_elsewhere}`.
  - Sale de `<data>/web/chat/<key>.events.jsonl` (por canal, no por corrida: `seq` sigue entre
    sesiones). `gap: true`: se cortaron eventos viejos; se vuelven a pedir los mensajes. Aquí
    `running` también es `true` mientras haya mensajes en espera (la página consulta cada segundo).
  - `Ev` lleva `seq`, `at_ms` y `kind`: `turn_start {turn, client_ids}`, `text_delta {text}`,
    `tool {name, state: start|end, error?}`, `card {pending_id}`, `note {text}`,
    `turn_end {turn, outcome: done|stopped|yielded|not_run|waiting}` y
    `error {text, turn, client_ids}`. `waiting`: la conversación estaba ocupada y sus mensajes
    vuelven a esperar.
- `POST /api/channels/:key/stop` → `{stopped, dropped}`: vacía lo que espera y corta al momento el
  turno que trabaja en el canal.
- Tareas: `GET /api/tasks?channel=<key>` filtra; `&all=1` trae también las cerradas (Resueltas).
  `POST /api/tasks/:id/done` y `/cancel` ya existían.
- «Sí, y 1 h» ya existía: `POST /api/pending/:id/approve {digest, window: true}`. La ventana dura
  `approvals.grant_hours`; `GET /api/pending` trae `window_hours` solo donde abriría una.

## Trabajo

- **6a, servidor (Rust).**
  - Las rutas de arriba.
  - El corredor de turnos de la web: reutiliza lo que corre la vuelta de `channel_send` y los
    despertares (`away`), con `person.wants` cuando el canal está abierto en otro lado.
  - `events.jsonl` con secuencia.
  - La lectura de mensajes cruzando la cadena de sesiones.
  - Pruebas en `cli/web/tests_*.rs`.
- **6b, la página (TS).**
  - El cascarón del prototipo: barra de arriba, pestañas, composer, cajón de canales, hoja de
    Opciones, Piezas y panel Clio.
  - Las pestañas Chat, Aprobaciones con tareas, y Memoria, que reestiliza la que ya existe.
  - Primero contra un mock del contrato y luego conectada.
  - Pruebas de componentes, si el repo las tiene, y `npm run check` / `build`.
- **6c, Crear (Rust y TS).** Hecha de otra forma el 2026-12-26: la pestaña Artefactos, con documentos que se editan y se comentan (S-99).
  - `artifact_write` en el toolhost, con versiones y topes de tamaño; se registra en el guard.
  - Las rutas de artefactos.
  - La pestaña Crear y el visor.
  - Una regla nueva en `docs/security.md` para el iframe sin scripts y el tope de tamaño.

6a y 6b van en paralelo sobre el contrato. 6c va después de 6a.

## Reglas de siempre

- Las de los otros planes: TDD con mutación; la suite completa con un `CARGO_TARGET_DIR` corto;
  fmt, clippy y gitleaks; un PR por parte.
- Ninguna dependencia nueva sin el visto bueno de Iván. `web/package.json` no tiene render de
  Markdown: se escribe uno chico en `web/src/lib/` (párrafos, negrita, cursiva, código, listas,
  enlaces `https:` con `rel="noopener noreferrer"`) que arma nodos de React, nunca HTML crudo, y
  lleva sus pruebas.
- La documentación viva en el mismo PR.
- El repo es público.
- Versiones: Iván autorizó a clio-fc a sacarlas para este plan.
