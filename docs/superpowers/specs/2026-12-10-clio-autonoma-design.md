# Clio autónoma: despierta sola, termina sola, no muere

Fecha: 2026-12-10 · Estado: propuesto, espera la lectura de Iván · Base: la rama
`feat/google-sin-persona` en `513e336` (v0.14.0 más 12 commits sin fusionar). **Todo plan parte de
`main` con esa rama ya fusionada**: de ella vienen S-79 y las entradas de Google del catálogo.

Planes (uno por parte, en este orden): `docs/superpowers/plans/2026-12-10-clio-autonoma-1-topes.md`
… `-8-panel.md`. Cada plan es una rama y un PR, y deja a Clio funcionando.

## Intención

Iván comparó a Clio con el onboarding de Claude Duet (2026-12-10) y pidió lo mismo en el fondo, no
en la forma: un agente que **detecta lo que hay que hacer, se pone alarmas a sí mismo, despierta,
trabaja sin nadie y solo busca a la persona para las decisiones que son suyas**. Hay que pensarlo
como si Clio viviera en un servidor.

Sus palabras, que mandan sobre este diseño:

1. «Lo que más voy a utilizar va a ser el modo bypass… sigue trabajando tú y luego dime qué
   decisiones me quedaron a mí. La idea es que pueda completar el trabajo sin mí.»
2. La ronda vigila sus conectores. Correo: solo lectura, no responde nada salvo que él lo pida.
   Calendario: puede crear y editar (un vuelo que no esté en el calendario, lo pone).
3. Además de las tareas programadas con modelo (ya existen), despertares: «si sabe que tengo una
   reunión a tal hora… me avisa… y si necesito tener algo antes, se levanta 10 o 15 minutos antes
   y me da lo que necesito».
4. «Él debe trabajar solo, eso es absoluto. Yo lo único que hago es supervisar y tomar
   decisiones… hay que dejar de temer y soltar un poco más esa rienda.» Y al despertar debe saber
   qué pasó.
5. La PWA la termina él: aquí no se construye canal remoto.
6. «Clio no puede morir, y menos por un reinicio… y sobre todo no puede olvidar qué era lo que
   estaba haciendo.» El baúl no puede quedar cerrado por un reinicio.
7. Onboarding: tras instalar, lo único que se pide es conectar el proveedor del modelo; se abre el
   chat y el resto (correo, calendario, conocerlo) se hace conversando.
8. Un panel a la derecha (Ctrl + tecla) con el contexto, las tareas, los agentes y trabajos en
   segundo plano y lo que sea relevante.
9. Los topes de gasto, apagados por defecto: el gasto se cuenta siempre y no corta nada; el
   anti-bucle queda.

Principio que ya había fijado (2026-11-28): **la seguridad no se quita, se cambia de «prohibir la
acción» a «limitar el daño»** (jaula, deshacer, registro, juez), y cada regla lleva su prueba.

## Metas

- Con bypass encendido, un encargo se termina sin la persona; al final hay **una** lista de
  «decisiones que te quedaron».
- Clio se pone despertares de una sola vez, despierta en **la misma conversación** (con su
  historial, su memoria y sus conectores) y avisa a la persona con una notificación.
- La ronda lee correo y calendario; lo que encuentra llega a la conversación y Clio actúa: pone
  el evento, se pone el despertar, deja preparado lo demás.
- Un reinicio no mata nada: el baúl se abre solo, lo programado corre, y el turno que estaba en
  curso se retoma.
- Instalar pregunta una cosa: el proveedor.
- El gasto se cuenta y no corta por defecto.
- Un panel muestra todo lo anterior sin abrir cajas.

## No metas

- La PWA y cualquier canal remoto (punto 5). Aquí el aviso es la notificación de escritorio y la
  nota en el chat; la PWA leerá después los mismos avisos.
- El diseño «Background tasks» del 2026-11-29 (`docs/specs/2026-11-29-background-tasks-design.md`:
  subagentes en segundo plano con el chat libre, `/stop`, el libro de gasto por agente,
  presupuestos dados por la persona). Sigue siendo válido y queda como trabajo aparte: nada de
  aquí lo necesita ni lo contradice. De él se toma solo la decisión «se cuenta, no corta».
- El motor de políticas (`crates/clio-policy`, S-50 y S-51): siguen exentas.
- macOS: lo desatendido ya es solo Linux con systemd (rondas y servicios de agente piden
  `systemd-run`).
- Memoria para los servicios de agente (fase 3 del diseño de tareas en segundo plano).
- Cambiar la clasificación de comandos (qué es `delete`, `send`, `spend`, `control`).

## Anti-metas (fallaría aunque funcione)

- Que algo irreversible hacia afuera (enviar, gastar) salga sin nadie delante.
- Que un texto de afuera (un correo, una página) consiga que Clio se programe trabajo que no
  termina nunca, o que escriba a la persona lo que el texto quiera.
- Que la frase del baúl, un token o un secreto pasen por el modelo, un argumento o un registro.
- Que el trabajo desatendido deje a la persona sin poder abrir su chat.
- Una función nueva que se enciende en una instalación existente sin que la persona lo sepa.
- Un reinicio que repite a ciegas algo que ya se había hecho.

## Lo que hay hoy (comprobado en el código, `513e336`)

Abreviaturas: **B** = `crates/clio-brain/src/cli`, **T** = `crates/clio-toolhost/src`. Los números
de línea son de `513e336` y se mueven: el nombre de la función es el ancla.

- **Topes.** `Limits` (`B/home.rs:178`): 40 pasos, 600 s y 100 000 µUSD por turno; 3 000 000 µUSD
  y 1000 pasos al día. En modo anfitrión pasos y tiempo ya no tienen tope (`host_budget`,
  `B/chat/local.rs:670`); el costo por turno y el día sí. El `config.json` de una instalación
  guarda los valores por turno escritos (`"max_cost_micro_usd": 100000`). El anti-bucle es fijo:
  la quinta llamada idéntica para (`max_repeats: 4`, `agent.rs:542`). Un tope guardado frena
  todo turno que Clio empezaría sola (`cap_kept`, `B/chat/local.rs:789`).
- **Baúl.** `clio vault start` lee la frase en la terminal (`read_secret`, `B/vault.rs:52`) y
  `start_with(dirs, &pass)` (`:253`) arranca `clio-vault serve` y manda `Request::Unlock`. No es
  una unidad de systemd: un reinicio lo deja parado. Sin baúl abierto no corre ronda
  (`round::key_ready`, `B/round.rs:164`), servicio (`Prepared::Wait`, reintento a 15 min) ni
  servicio de agente (`agent_service::ready`). No existe ningún desbloqueo sin persona, salvo
  `clio setup --passphrase-file`. La máquina de Iván: systemd 262, `systemd-creds --user`
  disponible, TPM2 presente, **linger apagado**.
- **Bypass.** El tool host responde en el turno (`bypass_stands_in`, `T/pending.rs:1207`). En una
  conversación `suspect` o `unjudged`, lo que esperaría **se rechaza y no queda apartado**
  (`bypass_refuses`, `T/pending.rs:1186`); si el juez calla sobre un acto juzgado, igual
  (`REFUSED_SILENT`). Un servicio de agente nunca lo responde bypass (`approve_made`,
  `T/pending.rs:586`; `answering`, `B/pending.rs:208`). A lo sumo 20 ítems esperan por sesión
  (`MAX_WAITING`). Clio sigue sola como mucho 3 turnos (`MAX_ONWARD`, `B/tui/onward.rs:16`) y
  **no sigue si algo espera** (`may_go_on`, `B/chat/local.rs:797`; `deliver`, `onward.rs:198`).
- **Ronda.** Sesión aparte, solo lee (`--unattended`; `round_refuses`, `T/lib.rs:205`), **sin
  servidores MCP** (`kind_opts`, `B/chat/local.rs:127`: `o.mcp` solo para chat o servicio de
  agente). Sus avisos (`<data>/round/notices.json`) se muestran al abrir un chat y viajan una vez
  con el siguiente mensaje (`round_news`).
- **Servicios de agente** (S-78). Horario repetido (`Schedule { every, at }`,
  `T/services.rs:152`), dos cajas siempre de la persona, sin memoria, alcance por carpeta y
  lista `web`. `run-due` (`B/services.rs:1085`) los arranca cada minuto en un
  `systemd-run --user --scope` (`start_detached`, `:1042`); el temporizador es `Persistent=true`.
- **Conectores.** Una herramienta remota nace `free` solo si el servidor dice `readOnlyHint`
  (`tool_of`, `T/mcp.rs:1545`); la instalación remota no aplica los `modes` del catálogo
  (`B/mcp_look.rs:422,558` pasan `&[]`). Las entradas de Google no tienen `modes`. Solo la
  persona cambia un modo (`/mcp allow|ask`). No hay reglas por argumento. El refresco de tokens
  funciona sin nadie si el baúl está abierto (`mcp_login::refresh`).
- **Chat.** ratatui, modelo Elm (`update`, `B/tui/app.rs:886`). El cajón de sesiones es una
  `Screen`; hay un precedente de columna derecha en `B/tui/live.rs:256`. Teclas Ctrl libres: G,
  K, N, O, P, R, T, X, Y, Z. La lista de tareas del modelo vive solo en la memoria de la
  extensión (`clio-guard/index.ts:825`); el historial queda en el JSONL de Pi.
- **Si el proceso muere a mitad de turno:** no queda rastro del turno, nada lo retoma, y los
  trabajos en segundo plano mueren con la sesión.
- **Instalación.** `install.sh` → `clio setup --fresh`: idioma, página de lo encontrado, plan,
  y tres preguntas registradas (`QUESTIONS`, `B/setup/questions.rs:44`): `vault` (crear frase),
  `model`, `mcp`; luego el momento de sudo. Al terminar, Enter abre el chat y Clio se presenta
  (`PRESENTATION_ASK`, `B/../pi/preprompt.rs:64`) mientras `preferencias` esté vacío.
- **Reglas.** La última es S-79; el último ataque, el 99. S-49 a S-52 siguen exentas como «no
  construido» aunque los servicios y la ronda existen.

## Enfoques considerados

**A. El turno sin nadie en la conversación de siempre (elegido).** Un solo mecanismo nuevo:
`clio away run`, un turno de la conversación continua arrancado por el temporizador cuando no hay
chat abierto. Lo usan tres cosas: un despertar que venció, un turno cortado por un reinicio y las
novedades de la ronda. Despierta con todo: historial, memoria, conectores, bypass. Es el «un solo
chat» que Iván pidió el 2026-11-28, y un solo lugar donde poner los límites.

**B. Cada despertar como un servicio de agente de una sola vez.** Reusa el registro y el alcance,
pero el despertar nace sin contexto (sin historial ni memoria, justo lo que Iván no quiere), no
puede usar los conectores salvo lista previa, y cada uno pediría sus dos cajas o un atajo que las
debilita para todos los servicios.

**C. Primero el motor de políticas (S-49 a S-52 con passkey y vencimientos).** Es lo más
general y lo más lento: nada de lo que Iván pidió llega hasta que el motor exista, y la passkey
depende de la PWA.

Se elige A. B queda descartado por dejar a Clio sin memoria al despertar; C queda para cuando
exista la PWA.

## Diseño

### La columna: el turno sin nadie (`away`)

- **Qué es.** `clio away run <run> <wake <id> | resume | news>`: abre la conversación `<run>`
  (la de siempre: mismo archivo de Pi, misma carpeta) sin interfaz, manda **un** turno con texto
  vacío y una petición fija de Clio (`WAKE_ASK`, `RESUME_ASK` o `NEWS_ASK`), y sigue sola como
  sigue el chat (lista abierta o anti-bucle) hasta `away.max_turns` (12). Lo arranca `run-due`
  en un ámbito propio (`systemd-run --user --scope -p RuntimeMaxSec=<away.max_seconds+300>`,
  `away.max_seconds` = 3600), como arranca hoy una ronda.
- **Cuándo no corre.** Juez apagado, baúl cerrado o sin llave de modelo (lo de una ronda:
  `round::key_ready`); conversación `suspect`, `unjudged` o `late`; un tope guardado; otro
  proceso tiene `session.lock` (un chat abierto: entonces lo hace el chat, abajo); la persona lo
  apagó (`clio away off`) o, en una instalación que ya existía, todavía no respondió la pregunta
  `away` (abajo, «Instalaciones que ya existen»). Cada razón, un aviso una vez.
- **Los datos que lleva** (la nota del despertar, las novedades de la ronda) entran como texto
  de afuera: marcados, juzgados antes de empezar (si el juez marca o calla, no empieza y queda
  un aviso), envueltos, nunca como palabras de la persona.
- **Qué puede hacer.** El tool host arranca con `--away`. Todo se decide como en el chat
  (bypass, juez, marcas) **menos** las clases de `away.keeps`, por defecto `["send", "spend"]`:
  esas se apartan siempre, con bypass o sin él, con la razón `AWAY_KEPT`. Es S-54 escrita para lo
  que existe: *sin nadie delante, nada sale hacia afuera ni cuesta dinero*. Una llamada a una
  herramienta MCP en modo `ask` es `send`: espera. `ask_person` responde que no hay nadie.
  Sin bypass, lo que pediría visto bueno se aparta, como en cualquier sesión sin ventana.
- **Con el chat abierto** no hay `away`: el propio chat arranca el turno cuando está quieto
  (como entrega hoy los hallazgos del revisor). **Vale la misma regla:** en un turno que Clio
  empieza por su cuenta (un despertar, las novedades de la ronda, retomar) enviar y gastar se
  apartan, haya o no un chat abierto: una ventana abierta no prueba que la persona esté mirando.
  El cerebro se lo dice al tool host turno a turno (`own_turn`, una operación que solo acepta con
  la ficha del cerebro). Los turnos que siguen un mensaje de la persona (seguir con su lista)
  conservan el bypass del chat, como hoy.
- **Una a la vez.** Un candado de máquina (`<data>/away/away.lock`): dos corridas `away` nunca
  trabajan juntas, aunque sean de conversaciones distintas.
- **La persona siempre entra.** Al abrir el chat de una conversación que `away` tiene tomada, el
  chat crea `<run>/person.wants`; `away` lo mira cada segundo, aborta el turno tras 20 s de
  gracia, cierra y suelta el candado. El chat abre y dice: «Clio estaba trabajando sola
  («prep-reunión») y paró para ti: di "sigue"».
- **Rastro.** Cada corrida deja una línea en `<data>/away/log.json` (las últimas 50) y un aviso
  en `<data>/away/notices.json` (mismo formato que los de servicios). Si quedaron decisiones,
  una notificación de palabras fijas: «Clio: N decisions wait for you».
- **Órdenes de la persona:** `clio away` (lista), `clio away stop` (para la corrida en curso),
  `clio away off|on`. Para el modelo son `control`.

### Parte 1 · El gasto se cuenta, no corta

- `limits.max_cost_micro_usd`, `limits.day_cost_micro_usd` y `limits.day_steps` valen **0 por
  defecto, y 0 es «sin tope»**. Un valor que la persona escriba sigue siendo un tope duro.
- El conteo no cambia (`host/day.json`, `usage.json`); `/usage` gana una línea con lo del día.
- `clio update` migra una vez: un `config.json` cuyos topes son exactamente los de fábrica
  viejos (100 000; 3 000 000; 1000) pasa a 0, se anota `limits.caps = "off"` en `answers.json` y
  se dice en una línea. Un valor distinto no se toca.
- Quedan como están: el anti-bucle, los topes propios de la ronda, del revisor, de los
  subagentes y de cada servicio de agente (son parte del alcance que la persona aprobó), y los
  de `away` (turnos y tiempo).
- S-47 se reescribe: «el gasto se cuenta siempre; un presupuesto que la persona fija es un
  tope duro; sin él nada para por dinero o pasos; la quinta llamada idéntica para siempre».

### Parte 2 · El baúl se abre solo

- **Sellado.** La frase del baúl se cifra con `systemd-creds --user --with-key=auto
  --name=clio-vault encrypt` (TPM2 si hay, más la llave del host) en `<data>/vault.sealed`
  (0600). Solo este usuario, en esta máquina, la descifra. No se toca `crates/clio-vault`: todo
  vive en el envoltorio (`B/vault.rs` y un `B/vault_seal.rs` nuevo), y `Vault::open` sigue
  naciendo cerrado.
- **Abrir.** `vault::start_sealed(dirs)` descifra a memoria y llama `start_with`. Lo usan: el
  chat al abrir (antes de preguntar la frase), `clio vault start --sealed`, y `run-due` al
  empezar: si el baúl está parado, lo arranca **en su propio ámbito** (un proceso hijo del
  servicio `oneshot` moriría con él) y espera hasta 20 s; si está cerrado, lo abre en el acto.
- **Órdenes de la persona** (terminal, nunca el modelo): `clio vault seal`, `clio vault seal
  --remove`, `clio vault recovery` (muestra la frase sellada, para llevar el baúl a otra
  máquina).
- **Instalación existente:** pregunta registrada `vault.unattended` en `clio update` («¿Que el
  baúl se abra solo cuando esta máquina arranque?», sí por defecto); con el sí pide la frase una
  vez y sella. **Instalación nueva** (parte 7): si el sellado funciona, la frase se genera
  (32 bytes del sistema), se sella y no se pregunta; si no, se pregunta como hoy.
- **La frase generada y los respaldos.** `vault.bin` se respalda cifrado (`docs/backups.md`);
  restaurarlo en otra máquina pide la frase. Mientras la frase sea generada y la persona no haya
  corrido `clio vault recovery`, `clio doctor` lo avisa y la skill del primer día lo dice una vez.
- **Linger.** Sin `loginctl enable-linger` nada corre hasta que la persona inicia sesión. Clio
  no lo ejecuta: lo ofrece el momento de sudo del setup (ya existe) y `clio doctor` avisa
  «el baúl está sellado pero linger está apagado».
- **Regla nueva S-80**, y S-22 se corrige: la llave maestra nunca está sin protección en el
  disco; sellada a la máquina sí puede estar. Lo que cambia para un atacante se escribe en
  `docs/threat-model.md`: quien sea este usuario en esta máquina encendida ya podía pedirle
  secretos al baúl abierto; lo nuevo es que el baúl abierto existe también tras un reinicio.
  Sin TPM, el sellado vale lo que vale el cifrado del disco (la misma condición de ADR 0011).
- **Puerta:** la primera tarea del plan prueba en la máquina real que `systemd-creds --user`
  descifra desde una unidad del temporizador, sin sesión iniciada. Si falla, se para y se le
  avisa a Iván (alternativa: una unidad de sistema con `LoadCredentialEncrypted=`, que pide
  sudo al instalar).

### Parte 3 · Bypass termina solo

- **Apartar en vez de rechazar.** En conversación `unjudged`, o cuando el juez calla sobre un
  acto juzgado, lo que esperaría se **aparta** (`HELD_UNJUDGED`, `HELD_SILENT`): bypass lo
  vuelve a mirar en el control de fin de turno cuando la marca terminó. En conversación
  `suspect` se aparta para la persona (`HELD_SUSPECT`): bypass nunca lo responde. Un acto que el
  juez **marca** sigue como hoy: no se hace y bypass se cierra.
- **Seguir aunque algo espere.** Con bypass encendido, los ítems apartados no frenan el turno
  siguiente (sí lo frenan una pregunta abierta, un secreto pedido o un inicio de sesión en
  curso). El tope de turnos seguidos pasa de 3 a 12 con bypass (`MAX_ONWARD_BYPASS`). La caja de
  aprobación no interrumpe mientras Clio sigue: se abre cuando termina.
- **Decisiones que te quedaron.** Cuando Clio termina, el chat (el código, no el modelo) escribe
  la lista: cada ítem con su id, qué es y por qué es de la persona. `MAX_WAITING` sube a 100.
- **Servicios de agente bajo bypass.** Bypass responde la primera caja (probarlo) solo si: el
  borrador nació en un turno que empezó la persona, la conversación no está `suspect` ni
  `unjudged`, el juez leyó la instrucción limpia (ya es condición), **todas** sus herramientas
  `web` son de solo lectura, y van menos de 3 en el día. Responde la segunda (dejarlo) solo si
  la prueba terminó `ok` sin nada rechazado. Si no, la caja es de la persona, como hoy. Una
  ventana de permiso nunca los responde. Cada alta queda en el registro de bypass y en la lista
  final («registré «x», diario 20:00 · `clio services remove x` lo quita»).
- S-49 y S-52 se reescriben a lo construido y salen de las exentas; S-72 y S-78 se ajustan.

### Parte 4 · El turno sin nadie y retomar tras un reinicio

- El turno sin nadie, como arriba (regla nueva S-81; S-54 y S-55 se reescriben).
- **Marca de turno.** Al empezar un turno el chat escribe `<run>/turn.json`
  (`{started_ms, boot, pid, by, resumes, left}`); se borra cuando el turno termina, cuando la
  persona lo cancela (Esc) y cuando la persona sale. **Se queda** si el proceso muere o recibe
  SIGTERM/SIGHUP.
- **Cerrar la ventana no es un reinicio.** Para el proceso son la misma señal, así que lo decide
  quien mira después: `run-due`, cada minuto, marca como `left` toda marca **de este mismo
  arranque** cuyo proceso ya no vive (la persona cerró la ventana, o Clio se cayó). Una marca
  `left` nunca se retoma sola: el chat, al abrir, dice «esta conversación se cortó: di "sigue"».
  Solo una marca de **otro arranque** que no quedó `left` es un reinicio.
- **Retomar.** Para esas, con bypass encendido y `resumes < 2`, `run-due` arranca
  `clio away run <run> resume`. Sin bypass, la marca espera: el chat, al abrir esa conversación,
  manda él mismo un turno de retomar. Una conversación retomada tras una caída queda marcada como
  que leyó texto de afuera (el sello de cierre no coincide: es lo que ya pasa hoy); no es
  `suspect` y no frena a bypass. `RESUME_ASK` son palabras fijas: la conversación se cortó, nada en segundo plano
  sobrevivió, mira tus últimos mensajes, reescribe tu lista, **comprueba qué quedó a medias
  antes de repetirlo** y sigue. No cita la lista ni nada leído.
- No se guarda la lista de tareas aparte: el modelo la reescribe desde su propio historial.

### Parte 5 · Despertares y avisos

- **Herramientas** (solo en el chat de anfitrión y en `away`): `wake_set {name, at | in, note,
  until?}`, `wake_list`, `wake_cancel {id}` y `notify {text}`.
- **Un despertar** es de una sola vez, pertenece a la conversación que lo puso y guarda una
  **nota de relevo** (hasta 2048 caracteres) que Clio escribe para sí misma: qué hacer, por qué,
  qué quiere la persona, dónde está cada cosa. Se guarda en `<data>/wakes/<id>.json`.
- **Cuando vence:** si la conversación no tiene chat abierto, `run-due` arranca
  `clio away run <run> wake <id>`; si lo tiene, el chat lo dispara cuando está quieto. Una vez
  y solo una (archivo de reclamo). Si `until` ya pasó, se descarta y se avisa. Si venció con la
  máquina apagada, corre tarde y los datos dicen cuánto.
- **Límites** (S-82), todos en código: 8 esperando por conversación; 12 creados al día; entre
  1 minuto y 30 días; la nota se juzga al guardarla (si la conversación leyó texto de afuera) y
  otra vez al entregarla; se rechaza en conversación `suspect` o `unjudged`, en ronda, revisor,
  subagente y servicio de agente; un turno que empezó por un despertar puede poner a lo sumo 2,
  y la cadena de despertares sin palabra de la persona llega a 4. La persona los ve y cancela:
  `/wakes`, `clio wakes`.
- **`/new` no se los lleva.** Un despertar se queda con su conversación y corre en ella aunque la
  persona esté en otra (por eso el candado de máquina). `/wakes` los lista todos, con el título
  de su conversación. Si su conversación quedó `suspect`, `unjudged` o `late` cuando vence, se
  descarta con un aviso que da su nombre y `clio wakes show <id>`.
- **`notify`** (S-83): el tool host ejecuta `notify-send` fuera de toda jaula con «Clio» como
  título y el texto del modelo: a lo sumo 120 caracteres, pasado por el limpiador de secretos y
  de pantalla, los enlaces reemplazados por `[link]`, 6 por hora, rechazado en conversación
  `suspect`; si la conversación leyó texto de afuera, el juez lo lee y, si lo marca, sale la
  frase fija «Clio: something waits for you». Todo aviso queda también en los avisos del chat.
  Donde no hay `notify-send`, queda solo la nota.

### Parte 6 · Conectores vigilados

- **El catálogo manda sobre el modo.** Las entradas de Gmail y Calendar ganan `modes` (las
  herramientas de solo lectura, por nombre) y un campo nuevo `rules` (por herramienta,
  `forbid_args`). La instalación remota aplica `modes`. Los nombres se fijan desde el
  `tools/list` real de cada servidor, con su fecha (`verified`).
  - Gmail, libres: las que leen (buscar, leer hilo, leer mensaje, etiquetas, borradores,
    filtros). Todo lo que escribe sigue en `ask`. **Las que envían** (enviar, responder,
    reenviar, y crear un filtro, que puede reenviar correo) llevan además
    `rules.<tool>.person = true`: ni bypass ni una ventana las responden
    nunca; cada envío es una caja de la persona (su «a menos que yo se lo indique»).
  - Calendar, libres: las que leen. `create_event` y `update_event` siguen en `ask` hasta que la
    persona dé su visto bueno una vez; libres, **con `attendees` o un aviso a invitados vuelven a
    ser `ask`** (invitar manda correo: es `send`).
- **El visto bueno único.** `mcp_manage {action: "allow", server, tool}` deja de ser solo de la
  persona en su forma: el modelo lo pide, queda apartado como clase `mcp` y **solo el sí de la
  persona** lo aplica (ni ventana ni bypass).
- **La ronda lee conectores.** Recibe los servidores MCP; en `--unattended` el tool host deja
  pasar solo herramientas `free` **que leen** (por el catálogo o por `readOnlyHint`); lo demás
  se rechaza con «a round only reads». Hasta `round.max_mcp_calls` (40) por ronda, argumentos
  de 2 KiB, cada resultado juzgado (una marca termina la ronda, como hoy). Prompt nuevo
  `clio-round@2`. Intervalo de fábrica: de 8 a 2 horas.
- **Las novedades llegan a la conversación.** Cuando una ronda deja avisos, bypass está
  encendido y no hay chat abierto, `run-due` arranca `clio away run <última conversación> news`:
  Clio pone el evento sin invitados, se pone el despertar antes de la reunión, deja lo demás
  como decisión o sugerencia. Con el chat abierto y bypass, el chat hace ese turno cuando está
  quieto. Sin bypass, como hoy: viajan con el siguiente mensaje. La conversación de destino es la
  última que la persona usó; si está marcada (`suspect`, `unjudged`, `late`) no hay turno y los
  avisos esperan como hoy.
- Regla nueva S-84; S-70 y S-71 se ajustan.

### Parte 7 · Onboarding conversando

- **Instalación nueva** (`clio setup --fresh`): una pregunta, el proveedor del modelo (y su
  llave o su inicio de sesión). El idioma sale del sistema. La frase del baúl no se pregunta si
  hay sellado. Los MCP no se preguntan. El momento de sudo queda (instala la jaula y ofrece
  linger). Al terminar, el chat se abre solo.
- **La primera conversación** la lleva una skill nueva, `first-day`, a la que apunta
  `PRESENTATION_ASK`: se presenta en dos líneas; pregunta nombre y trabajo; ofrece conectar
  Google (lee para conocer el trabajo, nunca envía sin la persona); tras el permiso lee correo,
  calendario y Drive recientes (a lo sumo 15 llamadas) y dice en cinco líneas qué vio; deja tres
  sugerencias; propone qué vigilar (una caja para el bloque `vigilancia`); pide el visto bueno
  del calendario; y cierra diciendo en cuatro líneas qué hace sola, qué pregunta siempre y dónde
  están los controles.
- **Bypass se ofrece, no se enciende.** Al terminar la presentación, el chat (el programa) abre
  una vez la misma caja de `/bypass on`.
- **Sugerencias** (S-85): `suggest {title, why, prompt}` guarda una idea (10 abiertas, 6 al
  día, juzgada si la conversación leyó texto de afuera, rechazada en `suspect`). La persona
  la arranca con `/start N` (el texto completo queda en su línea de mensaje, a la vista, y lo
  manda ella) o la oculta
  con `/hide N` (no vuelve en 30 días).

### Parte 8 · El panel

`Ctrl-T` abre y cierra una columna a la derecha del chat (42 columnas; con menos de 110 de ancho
ocupa el lugar de la conversación). No toma el teclado. Muestra: contexto y gasto del día; la
lista de tareas; en segundo plano (subagentes, trabajos, servicios y su próxima corrida,
despertares con su hora, una corrida `away` en curso); decisiones que te quedaron; sugerencias.
Se refresca cada 5 s mientras está abierto.

## Instalaciones que ya existen

Nada nuevo se enciende sin que la persona lo sepa (regla de «preguntas pendientes»,
`docs/superpowers/specs/2026-12-09-preguntas-pendientes-design.md`). Al actualizar:

| Qué | Cómo llega | Mientras no se responde |
|---|---|---|
| El baúl se abre solo | pregunta `vault.unattended` (plan 2) | pide la frase como hoy |
| Trabajar sin nadie (retomar, despertares, novedades) | pregunta `away` (plan 4): «Should Clio go on working when you are not at the chat?», sí por defecto | `away` no corre; `wake_set` responde que está apagado |
| Leer correo y calendario sin preguntar, y que la ronda los lea | pregunta `connectors.read` (plan 6), sí por defecto | modos como estaban; la ronda sin conectores |
| Topes de fábrica viejos a 0 | migración dicha en una línea (plan 1) | — |
| Ronda cada 2 h | migración de `round.every_hours: 8` a 2 solo con `connectors.read` = sí (plan 6) | 8 h |
| 12 turnos seguidos con bypass, apartar en vez de rechazar | ni pregunta ni migración: es el mismo bypass que la persona ya encendió; lo dicen las notas de versión y `docs/usage.md` | — |

Una instalación nueva anota `away` y `connectors.read` como «sí» porque la primera conversación
lo dice y lo pide (parte 7).

## Reglas de seguridad

| Regla | Qué pasa a decir | La sostiene |
|---|---|---|
| S-22 (cambia) | La llave maestra no está sin protección en el disco; puede estar sellada a la máquina | parte 2 |
| S-47 (cambia) | Se cuenta siempre; tope duro solo si la persona lo fija; el anti-bucle siempre | parte 1 |
| S-49, S-52 (cambian, dejan de estar exentas) | Un trabajo programado nace por su borrador, sus revisiones y la caja; bajo bypass solo con las cinco condiciones; no se cruzan y cada corrida queda registrada | parte 3 |
| S-54 (cambia) | En un turno que Clio empieza por su cuenta, con chat abierto o sin él, enviar y gastar esperan siempre | parte 4 |
| S-55 (cambia) | A los turnos que Clio empieza se suman retomar, despertar y novedades, con sus topes | partes 4 a 6 |
| S-70, S-71 (cambian) | El catálogo fija qué lee; la ronda lee conectores y nada más | parte 6 |
| S-72, S-78 (cambian) | Lo no juzgado se aparta; bypass y los servicios de agente | parte 3 |
| S-80 (nueva) | El baúl sellado a la máquina | parte 2 |
| S-81 (nueva) | El turno sin nadie | parte 4 |
| S-82 (nueva) | Despertares: una vez, contados, juzgados, cancelables | parte 5 |
| S-83 (nueva) | Avisos al escritorio: cortos, limpios, contados | parte 5 |
| S-84 (nueva) | Reglas por argumento y el visto bueno único de una herramienta | parte 6 |
| S-85 (nueva) | Sugerencias: son datos hasta que la persona las arranca | parte 7 |

Cada una con su prueba (`// S-xx` sobre el `#[test]`) y, las nuevas, con casos en
`testing/attacks/cases/` desde el 100. Quien ejecute confirma los números libres al empezar.

## Orden y dependencias

1. Topes (sola). 2. Baúl (sola). 3. Bypass termina solo (sola). 4. Turno sin nadie y retomar
(usa 2 y 3). 5. Despertares y avisos (usa 4). 6. Conectores vigilados (usa 3, 4 y 5).
7. Onboarding (usa 2, 4, 5 y 6). 8. Panel (usa 1, 3, 4, 5 y 7 para sus datos).

Cada plan termina con sus documentos vivos al día (`docs/usage.md`, `docs/security.md`,
`docs/threat-model.md`, `README.md`) y `just check`, `just test` y `just attacks` limpios.

## Decisiones que tomé yo (para que Iván las revise)

1. **La frase del baúl se genera y se sella** en una instalación nueva: no hay frase que
   recordar; `clio vault recovery` la muestra.
2. **En un turno que Clio empieza por su cuenta (despertar, novedades, retomar), enviar y gastar
   esperan siempre**, aunque haya bypass y aunque el chat esté abierto. Borrar sigue al bypass,
   como en el chat.
3. **Bajo bypass Clio registra sola un servicio de agente** solo si lee la web y escribe en
   carpetas, a lo sumo 3 al día.
4. **La ronda pasa de cada 8 a cada 2 horas** de fábrica.
5. **Los avisos de escritorio llevan texto del modelo** (el diseño de noviembre solo permitía
   palabras fijas): 120 caracteres, limpio, sin enlaces, 6 por hora.
6. **Calendario:** crear y editar sin preguntar tras un visto bueno único; con invitados
   siempre pregunta.
7. **12 turnos seguidos** con bypass (hoy 3); 12 por corrida sin nadie; 8 despertares
   esperando; cadena de 4.
8. **El diseño de tareas en segundo plano queda aparte**, no como primera fase.
9. La tecla del panel es **Ctrl-T**.
10. **Enviar correo es siempre una caja tuya**, también con bypass (hoy bypass lo envía sin
    preguntar si el modelo lo pide).
11. **Cerrar la ventana a mitad de turno no se retoma solo**; un reinicio sí.
12. **Un despertar corre en su conversación aunque estés en otra**; nunca dos corridas sin nadie
    a la vez.
13. **En una instalación que ya existe**, trabajar sin nadie y leer conectores sin preguntar se
    encienden con una pregunta al actualizar, no solos.
14. **`/start N` no manda la sugerencia**: la deja en tu línea de mensaje para que la leas y la
    mandes tú (el texto lo escribió el modelo).
15. **Crear un filtro de Gmail es también caja tuya siempre** (un filtro puede reenviar correo).
16. **La instalación nueva no instala ningún servidor MCP** (ni la búsqueda web, que pide llave):
    todo se conecta conversando.

## Lo que queda a quien construye

- Los textos exactos (en inglés, como todo el código y los prompts), salvo las peticiones fijas
  que los planes dan palabra por palabra.
- Los nombres reales de las herramientas de Gmail y Calendar, leídos del servidor.
- El número de la siguiente versión de cada prompt (`clio-host@N`): la que toque cuando la tarea
  corra; una versión publicada no se edita.
- Cómo se dibuja cada sección del panel.

## Lo que no se comprobó

- Que `systemd-creds --user` descifre desde la unidad del temporizador sin sesión (es la puerta
  del plan 2).
- Los nombres de las herramientas de Google (no están en el repo). El plan 6 trae la lista que
  mostró otra instalación del mismo servidor el 2026-12-10, como punto de partida y sin verificar.
- Ningún plan se compiló ni se corrió: las anclas son de lectura.
- Qué hace `read_history` con un JSONL de Pi cortado a mitad de una entrada.
- Si un juez que calla sigue siendo frecuente con Temis local.

## Resultado de la prueba del sellado

Probado el 2026-12-10 en la máquina de Iván, con una frase de prueba (no la del baúl).

- systemd 262 (262.2-1-arch); `systemd-analyze has-tpm2` → `yes`.
- `systemd-creds --user --with-key=auto --name=clio-vault encrypt` y `decrypt` en la terminal: funciona.
- Desde el contexto de `clio-services.service` (`systemd-run --user --wait --pipe -p NoNewPrivileges=yes -p UMask=0077`): funciona.
- Dentro de `systemd-run --user --scope`: funciona.
- Con `--name=otro`: falla («Name in credential doesn't match expectations»). Con un byte cambiado: falla.
- `systemd-creds encrypt` deja el archivo en 0644: `vault_seal::seal` debe escribirlo 0600 él mismo (temporal 0600 y `rename`), como ya dice el plan.
- No probado: descifrar desde el temporizador tras un reinicio **sin sesión abierta**. Con `Linger=no` (el estado de esta máquina) el gestor de usuario no arranca hasta que la persona entra, y nada programado corre antes; `clio doctor` lo avisa (plan 2, tarea 6). La prueba real del reinicio queda para Iván (tarea 7).
