# Fase 4 en clio: el canal en la memoria

Paso 4 de la fase 4 del plan maestro (`2026-12-20-canales-y-tareas.md`). clio-memory ya guarda el
canal de cada memoria (esquema 3, i-montes/clio-memory#50, commit `99a1eb61`). Aquí clio lo usa.
Hasta la fase 5 no hay canales: toda sesión es `principal`.

## Qué cambia

- **La versión fijada.** `crates/clio-brain/Cargo.toml` apunta a `99a1eb61`. El commit sigue
  diciendo `0.22.0`, así que `LIBRARY` (`memory_daemon.rs`) y `MEMORY_VERSION` (`setup/fetch.rs`)
  no cambian: sus pruebas comparan con `Cargo.lock` y con el binario publicado, y no hay versión
  nueva. Sacarla es decisión de Iván.
- **De dónde sale el canal.** `memory_link::session_channel()` dice el de la sesión (hoy siempre
  `principal`; la fase 5 lo cambia ahí).
  - `chat/local.rs` lo pone en `CLIO_MEMORY_CHANNEL` junto a `CLIO_MEMORY_PROJECT`.
  - `main.rs` (servicio `toolhost`) lo lee y se lo pasa a `LinkPort::in_channel`.
  - `MemoryRecall` (`cli/jev.rs`) lo toma de `session_channel()`.
- **`MemoryLink`** no usa `clio_memory::agent::Memory`, así que repite sus reglas con
  `MemoryRow::owner()` y `MAIN_CHANNEL`, sin comparar `channel` a mano:
  - `with_channel`: el nombre se limpia con `clio_memory::agent::channel_name`.
  - Lo que guarda el agente (y el cierre de una corrida) lleva el canal de la sesión. Lo de la
    persona va sin canal, que cuenta como `principal`.
  - Corregir conserva el canal de la memoria original (agente y persona).
  - `may_change`: un canal que no es `principal` no corrige, ni olvida, ni une lo de otro canal.
    Se revisa en `update_as_agent`, `forget_as_agent` y, en `LinkPort::consolidate`, antes de
    guardar la unión.
  - `search_all` pone primero lo del propio canal (`prefer_channel`).
  - `LinkPort::context`: el último resumen es el del canal (para `principal`, también uno sin
    canal), buscado en las últimas 300 memorias y no solo en 30.
- **El esquema 3.** Un archivo de esquema 2 lo sube el primer escritor; `open_read_in` ya abre una
  vez para escribir cuando el lector recibe `SchemaTooOld`. Prueba con un archivo de esquema 2.
  Las pruebas de esquema 1 quitan también la columna nueva.
- **Documentos:** `usage.md`, `security.md` y `threat-model.md`, donde se cuenta la memoria.

## Fuera

- Canales de verdad, su lista y sus herramientas (fase 5).
- Fijar por canal; mostrar o filtrar el canal en la web, la TUI o `clio memory list`.

## Riesgo

Al instalar este clio, el primer uso de la memoria sube `memory.db` al esquema 3. Un binario de
clio-memory anterior (el `0.22.0` publicado, el de Claude Code) ya no la abre (`SchemaTooNew`)
hasta que se instale uno con #50. clio y clio-memory deben salir juntos.

## Pruebas (cada una vista fallar antes)

- `tests/memory_port.rs`:
  - un archivo de esquema 2 pasa al 3 al primer uso y conserva lo que tenía, sin canal;
  - lo guardado desde un canal lo lleva; una corrección conserva el de la original;
  - desde otro canal, corregir, olvidar o unir lo de `principal` (o lo sin canal) se rechaza y no
    cambia nada; desde `principal` se puede;
  - la búsqueda pone primero lo del canal propio;
  - el resumen del contexto es el del canal, y para `principal` también uno sin canal;
  - el servicio real (`clio toolhost`) guarda en el canal que le llega en `CLIO_MEMORY_CHANNEL`.
- `cli/jev.rs`: lo que el chat recuerda para un mensaje pone primero lo del canal de la sesión.
- Lo que `chat/local.rs` pone en el entorno no tiene prueba propia: es una línea, y el servicio
  que la lee sí la tiene.
