# La terminal por canales — anexo al plan de canales

> Sale de `2026-12-20-canales-5-canales.md` (tarea 4, el TUI) y de lo que pidió Iván el
> 2026-12-21: «la terminal tiene que funcionar como la app que voy a diseñar». Rama
> `feat/terminal-canales`, un PR. Las reglas de siempre: TDD con mutación, suite completa, fmt,
> clippy `-D warnings`, gitleaks, sin dependencias nuevas, sin `unsafe`.

**Por qué:** hoy el cajón se ve por sesiones («+ sesión nueva» arriba, luego los canales, luego
las sesiones sueltas) y un canal solo se crea pidiéndoselo a Clio. Al abrir `clio`, la persona
tiene que ver su chat principal y sus canales, y crear uno ella misma.

## Qué cambia

1. **El cajón es «Canales»** (modo host). Filas: `# principal`, los demás canales
   (`# nombre · propósito`, el abierto marcado), `+ canal nuevo`, `archivados (N)` (se abre con
   Enter) y al fondo `sesiones sueltas (N)` (cerrada): las sesiones que no son la actual de ningún
   canal (las de antes de los canales, las de un `/new` viejo). Nada se pierde: se abren igual. En
   modo copia el cajón sigue siendo de sesiones.
   - La fuente (`chat/local.rs::channel_rows`) marca `principal` como canal (su sesión actual) y
     los archivados con `RowKind::Archived`; el TUI arma las entradas (`Sessions::entries`).
2. **La persona crea un canal.** `+ canal nuevo` (o `n`) pone `/canal nuevo ` en la línea de
   mensaje; `/canal nuevo <nombre> [propósito]` y `clio channels new <nombre> [--purpose …]` lo
   crean con `clio_toolhost::channels::create` (el mismo almacén, la misma validación y los mismos
   límites que `channel_create`), sin juez (es un acto suyo) y sin resumen, y el chat va a él. El
   propósito es opcional en el almacén; la herramienta del modelo lo sigue exigiendo.
   - Desde la fila: `e` pone `/canal renombrar <nombre> ` en la línea de mensaje, `a` archiva o
     desarchiva, `x` dice `clio channels delete <nombre> --yes` (S-90, borrar sigue siendo solo esa
     orden). El pie del cajón muestra las teclas de la fila elegida.
   - Todo pasa por una función: `cli/channels.rs::act` (TUI y CLI).
3. **`/new` empieza una sesión nueva en el canal abierto.** El borrador recuerda su canal; con el
   primer mensaje se abre `OpenTarget::Fresh`: si el canal tiene sesión, `Target::Next` sobre ella
   con `clean: true` (la cadena sigue, no lleva nada: la persona pidió empezar limpio, así que
   tampoco lleva marcas); si no, `Target::Channel`. Lo que estaba en pantalla se queda, con una
   línea fina «sesión nueva». Ayuda: «empezar una sesión nueva en este canal».
4. **La barra de arriba dice el canal** (`#principal · título`). `clio` abre `principal` (ya lo
   hacía: `last_host` = cabeza de `principal`); `clio --canal X`, X.
5. Se queda todo lo demás: `/canal [nombre]`, las herramientas, S-90, la memoria y las tareas por
   canal.

## Pruebas

- `local.rs`: `principal` es la primera fila y canal; un archivado sale como `Archived`; lo demás
  queda suelto.
- `tui/sessions.rs`: el orden de las entradas, abrir y cerrar `archivados`/`sueltas`, `n` y la
  fila nueva ponen `/canal nuevo `, `a` pide archivar, `x` en un canal no borra.
- `tests_commands.rs`: `/canal nuevo x propósito` pide crear; un nombre malo no; el resultado abre
  el canal. `/new` en un canal: borrador con su canal, la línea «sesión nueva», y el primer
  mensaje abre `Fresh`.
- `cli/channels.rs`: crear, renombrar, archivar con `act`; nombre inválido y repetido fallan;
  `clio channels new … --purpose …`.
- Galería: el cajón de canales en `tests_gallery.rs`.

## Fuera

- Marca de «sin leer»: no hay dónde saberlo barato; queda para la app.
- Mover una sesión suelta a un canal.
