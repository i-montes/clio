# Canales y tareas: un chat que nunca se acaba — plan maestro

> **Para quien lo ejecute:** este es el plan maestro. Cada fase es un PR aparte (o varios, si se
> indica), en este orden. Antes de empezar una fase se escribe su plan exacto
> (`2026-12-xx-canales-N-<nombre>.md`) con las pruebas, a partir de lo que aquí se decide. El modelo
> principal planea y revisa; el código lo escriben subagentes (Opus, o Sonnet si la tarea lo permite).

**Por qué (Iván, 2026-12-20):**

- «el chat o mi historial se arruina muy fácil»; el juez le pide crear una sesión nueva: «eso no
  debe de pasar más».
- Al llegar al tope de contexto, Clio compacta en segundo plano. Él sigue viendo todos los mensajes,
  con solo una línea corta que diga qué compactó.
- Habrá un **chat principal** que orquesta y **canales especializados** (p. ej. «contador», para
  sus facturas y gastos). El principal recomienda crear un canal cuando ya entendió un proyecto
  nuevo, o lo crea cuando él lo pide. Esto vale para la terminal y para la web.
- Todo lo que pida en cualquier canal queda como **tarea** en un tablero único (como Trello o
  Notion): estado, si necesita aprobación, recordatorios («avísame el martes»). Hoy no es fiable.
- **Memoria:** una sola base. Cada memoria guarda qué canal la escribió y se puede filtrar por canal.
  Las memorias núcleo (quién es, sus gustos, sus reglas) llegan siempre a todos los canales.
  Corregir u olvidar algo de otro canal se pide en el principal.
- **Bypass:** «no me haga absolutamente ninguna pregunta».
- **Web:** Iván trae el diseño nuevo (HTML hecho en Pen.dev). La web nueva tiene canales y tareas.

## Lo que hay hoy (revisado el 2026-12-20)

- **Compactación:** ya es automática y sigue en la misma conversación, pero no es silenciosa y solo
  la hace el TUI. El tope es fijo, `context_cap_tokens = 200_000` (`cli/home.rs:678-704`), y se
  revisa en `over_cap()` (`cli/tui/app.rs:1449-1473`). Deja dos o tres notas por compactación
  (`app.rs:1466`, `app.rs:2020`, `tui/mod.rs:2645`) y bloquea el chat mientras compacta. Las vueltas
  `away`, las rondas y `clio run` no compactan. Pi compacta por su cuenta cerca de la ventana
  (`reserveTokens` 16384), y eso queda como respaldo.
- **«/new»:** no lo pide el contexto, lo pide la **marca `late` del juez**. Cuando el juez marca
  texto que Clio ya leyó, la conversación queda marcada «hasta /new» y bypass no se enciende desde
  ella. Los textos están en `chat/local.rs:853`, `cli/pending.rs:316-321`,
  `clio-toolhost/src/late.rs:429` y `clio-toolhost/src/memory.rs:94` (`BLOCK_TAINTED`). Además,
  cambiar de conector dice «/new la empieza» (`tui/mod.rs:1441`). Las pruebas afirman
  `contains("/new")`: `pending.rs:3072`, `chat/local.rs:6454`, `toolhost/tests/late.rs:532,832` y
  `toolhost/tests/memory.rs:1783`.
- **Tareas:** no existen. `todo_write` (`adapters/pi/extensions/clio-guard/index.ts:830-879`) es una
  lista de pasos que vive en la memoria de un solo proceso. El prompt dice «sáltala en trabajos
  cortos» (`clio-host@30.md:23`), así que «avísame el martes» nunca la usa. Además, una lista
  abierta hace que el chat siga solo (`tui/onward.rs:165-191`). Los despertares (`wake_set`,
  `<data>/wakes/`) y lo apartado (`<data>/host/pending/`) son almacenes separados, cada uno de una
  sola conversación.
- **Memoria:** ningún campo lleva el canal. Los bloques núcleo (`identidad`, `reglas`,
  `preferencias`) y los fijados se leen por pertenencia, no por búsqueda, así que un filtro por
  canal no los toca. Toda la búsqueda pasa por `visibility()` (`clio-memory/src/sql.rs:41-58`). El
  proyecto viaja por `CLIO_MEMORY_PROJECT` → `in_project` → `open_*_in` → `MemoryRecall`, y el
  canal irá por el mismo camino. Los sectores (0.22.0) son de la persona y no se usan para esto.
- **Bypass:** hay nueve caminos por los que Clio todavía pregunta. El peor es `ask_person`, que
  bypass nunca revisa. Además, el propio texto de bypass dice que «una pregunta» sigue siendo de la
  persona (`pi/envelope.rs:43`, `clio-host@30.md:31`, `cli/pending.rs:300,304`). Eso contradice la
  caja de bypass («Clio no te pregunta nada»). Otros caminos: la habilidad del primer día, que
  pregunta sin mirar bypass, y la caja de lo apartado que queda al final del turno.
- **Web:** no tiene chat ni streaming. El servidor es un bucle `tiny_http` de un solo hilo que
  consulta cada segundo. Las páginas consultan cada 5 s con SWR. Cada sesión de Pi tiene un candado
  y solo se puede abrir en un sitio a la vez.

## Decisiones de diseño

1. **Un canal es lo que la persona ve; las sesiones de Pi son lo de debajo.** Un canal tiene nombre,
   propósito y una cadena de sesiones de Pi. La persona ve un solo historial continuo, y Clio puede
   cambiar de sesión por debajo sin avisar. Así se acaba «/new»: lo que antes pedía una sesión
   nueva ahora la abre Clio sola, en el mismo canal.
2. **La marca del juez no se debilita, se rota.** Cuando el juez marca texto ya leído, Clio abre por
   debajo una sesión limpia en el mismo canal. La nueva sesión recibe solo los mensajes de la
   persona de ese tramo, `memory_context` y la lista de tareas abiertas del canal; el texto marcado y
   los resúmenes hechos a partir de él no pasan. La sesión vieja queda marcada como siempre. Las
   reglas S-72 y S-05 siguen valiendo; solo cambia quién abre la sesión nueva.
3. **El tope es una fracción de la ventana del modelo:** `context_cap_ratio`, por defecto `0.5` y
   ajustable entre `0.3` y `0.8`. Reemplaza a `context_cap_tokens`; si la configuración vieja tiene
   un número, se convierte una sola vez.
   - **Al pasar el tope, se rota en vez de compactar**, con el mismo mecanismo de la decisión 2. La
     sesión nueva recibe los mensajes recientes del canal, sus tareas abiertas y `memory_context`.
     Se rota cuando el chat está quieto (sin turno en curso) o cuando pasan unas horas.
   - La persona ve una línea: «Sesión renovada: <qué se llevó>».
   - La compactación de Pi queda solo como respaldo, a mitad de un turno largo.
   - Así hay un solo mecanismo para el tope, la marca del juez y el cambio de conector.
   - Antes de rotar, Clio guarda en memoria lo importante (`COMPACTED_ASK` pasa a ser `ROTATE_ASK`).
4. **Las tareas son de la plataforma, no del modelo.** El almacén vive en el toolhost, con el mismo
   patrón que los despertares (un JSON por tarea y su candado). No se depende de que el modelo se
   acuerde, por tres vías:
   - Las herramientas las crean solas: `wake_set` crea o enlaza una tarea «programada», y lo que se
     aparta crea una tarea «necesita aprobación».
   - La regla del prompt: todo pedido de la persona es una tarea.
   - Una red al final del turno: si la persona pidió algo y el turno no tocó ninguna tarea, Clio
     recibe un único aviso para que la registre, con el mismo mecanismo de `onward`.

   `todo_write` sigue siendo la lista de pasos de un trabajo y no se mezcla con las tareas.
5. **La memoria lleva el canal en una columna de verdad** (clio-memory, esquema 3), no en una tabla
   aparte. Así se guarda en el registro y sobrevive a una reconstrucción.
   - Se lee de todos los canales, con el propio primero (como hoy con el proyecto), y se puede
     filtrar con `channel`.
   - Los bloques núcleo y los fijados no se filtran nunca.
   - El último resumen de sesión que recibe cada canal es el suyo.
   - Corregir u olvidar una memoria de otro canal solo se puede desde el principal.
6. **Bypass = cero preguntas.**
   - `ask_person` responde «decide tú» (igual que cuando no hay nadie) y lo revisa en cada llamada,
     porque bypass puede cambiar a mitad de sesión.
   - Lo que de verdad necesita a la persona (un secreto, un inicio de sesión, enviar o gastar en su
     nombre) no abre ninguna caja: queda como tarea «necesita aprobación» en el tablero y Clio sigue
     con lo demás.
   - Las decisiones que Clio toma sola quedan anotadas en la tarea, para que Iván las revise.
   - **Fuera de bypass**, lo que necesita a la persona tampoco abre una caja que tape el chat:
     - queda en la tarea como `listo_para_ti`, con la pregunta, las opciones y la recomendación de
       Clio;
     - en el chat sale una tarjeta corta que se responde ahí mismo (Iván, 2026-12-20: «si
       aparece en el chat, para que las apruebe o no»). La tarjeta tiene la pregunta, las opciones y
       los botones «Aprobar» y «Rechazar» (en el TUI: el número o `s`/`n`).
       - Va en línea con los mensajes: no tapa el chat ni obliga a responder para seguir
         escribiendo.
       - Es la misma aprobación que en el tablero: se responde en cualquiera de los dos sitios y el
         otro se actualiza;
     - si no contesta, se toma como «todavía no»;
     - no se insiste por lo mismo.
7. **Los canales se hablan con notas, y la respuesta queda allá.** Esto se tomó del bot de
   referencia, 2026-12-20.
   - **Solo cuando la persona lo pide**, el principal deja una nota al canal, con las palabras de la
     persona citadas.
   - La nota corre una vuelta en ese canal con el mecanismo de `away`, como un despertar. Si el
     canal está abierto en una terminal, espera con `person.wants`.
   - La respuesta queda en ese canal, y el principal le dice a la persona a cuál canal ir.
   - Si la persona pregunta desde el principal, este lee el canal y le cuenta qué dijo.
   - No hay `channel_reply`, ni proceso nuevo, ni bus.
8. **La web nueva usa consultas, no streaming.** Los eventos de un canal se piden con
   `GET /api/channels/:c/events?after=<seq>` cada segundo. Cada turno corre aparte, como una vuelta
   de `away`, y el servidor solo lee y escribe archivos. No hay hilos nuevos, ni WebSocket, ni
   dependencias nuevas.

## Fases

### Fase 1: Compactar sin que se note y no pedir nunca «/new» (clio)

1. Agregar `context_cap_ratio` en `home.rs` y en la página de ajustes (`web/config.rs:286`), con la
   conversión del valor viejo. `/compact N` pasa a recibir un porcentaje.
2. Sacar la revisión del tope de `tui/app.rs` a un lugar común del final de turno
   (`chat/local.rs`), para que compacten también el TUI, `away`, las rondas y `clio run`.
3. Que no se note: quitar las notas de antes y de «sigue sobre el tope», y dejar la línea única de
   la decisión 3. Lo que la persona escriba mientras tanto ya se encola y se envía después.
4. Rotación silenciosa (decisiones 2 y 3). Se dispara por:
   - el tope, cuando el chat está quieto, o cuando pasan unas horas;
   - la marca `late`;
   - el cambio de conector o de modelo;
   - `BLOCK_TAINTED`, cuando no hay camino de aprobación.

   Mientras los canales no existan (fase 5), la cadena de sesiones vive en el `meta.json` de la
   conversación.

   Las tres terminan en «abrí una sesión limpia en este canal», nunca en «/new». Se reescriben los
   textos y las pruebas que afirman `/new`: deben afirmar que se rotó y que el texto marcado no pasó.
5. `/new` sigue existiendo para quien lo quiera escribir, pero nada lo recomienda.
6. Documentación: `docs/usage.md:814`, `docs/security.md` (S-72, S-05) y `docs/threat-model.md`.

### Fase 2: Bypass sin preguntas (clio)

1. `ask_person` le pregunta al toolhost en cada llamada si bypass está encendido. Si lo está,
   responde el texto `NOBODY` («decide tú y anota por qué»).
2. Un prompt nuevo, `clio-host@31` (y `clio-agent@33`, si aplica), con su prueba de diferencias.
   También se cambia la línea de `envelope.rs:43`:
   - en bypass no se pregunta;
   - una duda se resuelve con lo más razonable y queda anotada en la tarea.
3. `BYPASS_KEEPS` (`cli/pending.rs:300,304`) deja de decir «las preguntas de Clio». La caja de lo
   apartado no se abre en bypass; esas cosas van al tablero (fase 3). Mientras la fase 3 no esté,
   se muestran como una nota de una línea, no como una caja.
4. La habilidad `first-day`: en bypass no pregunta nada, toma los valores por defecto y lo anota.

### Fase 3: Tareas (clio)

1. Almacén `<data>/tasks/t<n>.json`, en un módulo nuevo `clio-toolhost/src/tasks.rs` que copia la
   forma de `wakes.rs`:
   - Campos: `{id, title, note, channel, state, created_ms, updated_ms, due_ms?, by: person|clio,
     wake?, pending[], ask?: {question, options[], recommended}, run, log[]}`.
   - Estados (tomados del bot de referencia):
     - `trabajando`: Clio está en eso;
     - `listo_para_ti`: espera algo de la persona (revisar, aprobar o contestar);
     - `detenida`: bloqueada, o esperando a otra persona o a una fecha;
     - `siguiente`: le toca hacerla a la persona;
     - `resuelta`: Clio la deja así y la persona la cierra;
     - `cerrada`.
   - Las tareas cerradas se borran a los 90 días.
   - Lo que se vuelve tarea es lo que toma tiempo o a lo que hay que volver. Una respuesta rápida no
     se vuelve tarea.
   - Las sugerencias (`suggest.rs`) aparecen en la lista y solo se vuelven tarea si la persona las
     agrega.
2. Herramientas: `task_add`, `task_update` y `task_list`. `task_list` ve todos los canales, con
   filtros por canal y por estado. Se registran en `clio-guard/index.ts` como `wake_*`.
3. Enlaces automáticos:
   - `wake_set` crea o actualiza la tarea a `detenida`, con su `due_ms`, y al dispararse la pasa a
     `trabajando`.
   - Si la persona no da hora, Clio escoge una y se la dice.
   - Al despertar, Clio revisa lo original por si algo cambió.
   - Un pendiente apartado pasa su tarea a `listo_para_ti`, y al aprobarse o rechazarse la tarea
     vuelve a avanzar.
4. Regla en `clio-host@31`: todo pedido de la persona es una tarea; los pasos del trabajo van en
   `todo_write`.
5. Red de final de turno: en `onward.rs`, `Why::TaskMissing` se dispara como máximo una vez por
   turno.
6. Dónde se ven:
   - CLI: `clio tasks [list|show|done|cancel]`.
   - TUI: `/tareas` y una sección «Tareas» en el panel.
   - API: `GET /api/tasks` y `POST /api/tasks/:id/{done,cancel}`, que la web nueva usará.

### Fase 4: El canal en la memoria (clio-memory, luego clio)

1. clio-memory, esquema 3:
   - `channel TEXT` en `memories`, con índice, `V2_TO_V3`, `VERSION = 3` y `#[serde(default)]` en
     `MemoryRow` y `Proposal`.
   - `fold.rs`, los decodificadores de `sqlite`/`sqlhost`, `cloud/schema.sql` y la versión de
     exportación.
   - `Memory::update` conserva el canal de la memoria original.
2. Búsqueda: `channel` en `SearchOpts`, con su condición en `visibility()`. Por defecto se lee todo,
   con el canal propio primero; `memory_search` acepta `channel` opcional. `block_current` y
   `pinned` no cambian.
3. Contexto: el «último resumen» se elige por canal. Corregir u olvidar en otro canal se rechaza,
   salvo desde `principal`.
4. clio: `CLIO_MEMORY_CHANNEL` sigue el camino de `CLIO_MEMORY_PROJECT` (`chat/local.rs:486-495` →
   `main.rs:193-198` → `LinkPort` → `MemoryRecall`). Se sube la versión fijada de clio-memory.
5. Riesgo: el esquema 3 hace fallar a los motores viejos (`SchemaTooNew`), así que clio y
   clio-memory deben salir juntos. Sacar la versión es decisión de Iván.

### Fase 5: Canales (clio: CLI y TUI)

1. Almacén `<data>/channels/<nombre>.json`, con `{name, purpose, prompt_note, sessions[],
   created_ms}`. La sesión de host que existe hoy pasa a ser `principal`, sin perder nada.
2. Herramientas solo del principal: `channel_create(name, purpose, brief)`, `channel_list`,
   `channel_send(name, quote, note)`, `channel_archive` y `channel_rename`. `channel_read(name, n)`
   la tienen todos los canales, solo para leer.
   - `channel_send` corre una vuelta en ese canal, y la respuesta queda allá (decisión 7).
3. Crear un canal:
   - Si la persona lo pide, se crea enseguida.
   - Si es idea de Clio, el principal lo recomienda cuando varias tareas giran sobre un mismo tema
     vivo que ningún canal cubre.
     - Lo hace al cerrar una tarea, en la última línea del resultado.
     - Lo ofrece una sola vez por tema y, si la persona dice que no, deja pasar un tiempo.
     - Si ya existe un canal para ese tema, ofrece mover la tarea allá en vez de crear otro.
     - Lo crea cuando la persona dice que sí; en bypass lo crea sola y lo anota como tarea.
   - El `brief` es un resumen de lo que la persona contó del tema, más lo que entregó para eso.
     - Va como contexto, no como órdenes.
     - Se convierte en la primera nota del canal y en su primera memoria.
     - No se le pasa la conversación completa.
4. Lo que ve un canal especializado:
   - Las memorias núcleo, las suyas y las de los demás (para leer).
   - El historial del principal, solo si lo busca (`channel_read` en modo lectura).
   - No ve en vivo lo que pasa en el principal.
   - No puede cambiar memorias que no son suyas.
5. Archivar y renombrar los puede hacer Clio, y archivar guarda todo. Borrar lo hace solo la
   persona, desde el menú del canal, y no se deshace.
4. TUI:
   - El cajón de sesiones pasa a ser el cajón de canales.
   - `/canal <nombre>` cambia de canal, y `clio --canal contador` abre en ese canal.
   - El historial de un canal se dibuja uniendo sus sesiones.
5. Las fases 1 a 4 funcionan por canal: tope, rotación, tareas con `channel` y memoria con
   `channel`.

### Fase 6: La web nueva (clio, cuando llegue el HTML de Iván)

1. Se espera a que salga la versión web que está haciendo el otro agente (PR #266, el servicio).
2. Se pasa el HTML de Pen.dev a componentes en `web/src`, conservando la autenticación, las
   llamadas con zod y SWR, y el idioma.
3. API nueva:
   - `GET /api/channels` y `POST /api/channels`;
   - `GET /api/channels/:c/messages?before=`;
   - `POST /api/channels/:c/send`, que corre la vuelta aparte;
   - `GET /api/channels/:c/events?after=<seq>`.

   Los eventos de Pi de cada vuelta se escriben en `runs/<id>/events.jsonl`, con número de secuencia.
4. Página de tareas:
   - Un tablero por estado, con filtro por canal.
   - Aprobar o rechazar dentro de la tarjeta (usa `/api/pending/:id/*`).
   - Contestar con un toque las preguntas de `listo_para_ti`.
   - Los mensajes para otra persona llegan como borrador en una tarjeta: la persona lo edita y lo
     envía con su botón «Enviar».
5. Menú del canal: renombrar, archivar y borrar (borrar solo aquí).
6. El candado de sesión: si el canal está abierto en la terminal, la web manda su mensaje como una
   vuelta con `person.wants`; no hay dos dueños.

## Decisiones que son de Iván

Iván aprobó las tres el 2026-12-20.

1. **La rotación por la marca del juez** (decisión 2) cambia cómo termina una marca `late`.
   Seguridad no pierde nada, pero es una decisión suya.
2. **Lo que bypass no puede hacer solo** (secretos, inicios de sesión, enviar o gastar en su nombre)
   queda esperando en el tablero, sin preguntar. Si tampoco quiere eso, hay que decir qué pasa con
   esas cosas.
3. El tope por defecto es el 50 % de la ventana.

## Reglas de siempre

Son las de `2026-12-17-aprobar-sin-estorbar.md`:

- TDD con mutación y la suite completa antes de cada PR.
- Un PR por tarea.
- Ninguna dependencia nueva sin el visto bueno de Iván.
- La documentación viva se actualiza en el mismo PR.
- El repo es público: no se describe ningún agujero sin arreglar.
- Las versiones las decide Iván.
