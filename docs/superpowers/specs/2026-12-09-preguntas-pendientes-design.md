# Preguntas pendientes: lo nuevo del setup se pregunta al actualizar

Aprobado por Iván el 2026-12-09.

## Por qué

`clio update` no pregunta nada. Cuando una versión trae algo nuevo que el setup de instalación sí preguntaría (la copia en Cloudflare de clio-memory, un juez, un modelo, una opción del baúl), quien actualiza nunca se entera: lo nuevo queda con su valor por defecto. Iván quiere que actualizar sea natural: lo ya respondido no se repite, y lo nuevo se pregunta una vez.

Esto vale para Clio, el baúl, clio-memory y cualquier pieza futura, no solo para la nube.

## Objetivos

- Cada pregunta del setup tiene un **nombre fijo** y vive con la pieza que la usa. Por ejemplo, `memory.cloud` es de clio-memory, y `vault`, `model`, `judge` y `mcp` son de Clio.
- **Una pregunta es pendiente si nunca se respondió.** Mientras siga pendiente, lo nuevo queda apagado: nada se activa por defecto.
- **`clio update` en una terminal:** después de actualizar, hace solo las preguntas pendientes de Clio y de cada pieza, una vez cada una. La respuesta queda anotada (sí, no, cuál o «después»), y una pregunta respondida no se repite. `clio setup` sigue siendo el lugar para cambiar una respuesta.
- **Sin terminal** (un timer, un script o un agente): no pregunta ni activa nada. Dice «hay N preguntas nuevas: corre `clio update` en una terminal», y `clio doctor` lo dice también.
- **Una versión futura** agrega su pregunta registrándola. `clio update` no necesita código especial para cada una.

## Lo que no se busca

- Volver a correr el setup entero en cada actualización.
- Repetir preguntas ya respondidas.
- Un agente que responda por la persona.

Un fracaso, aunque funcione: una actualización desatendida que se queda esperando una respuesta, o una función nueva que se enciende sin que la persona lo sepa.

## Enfoques

1. **Preguntas registradas con respuesta anotada (elegido).** Cada pieza declara sus preguntas y sabe si cada una está pendiente. `clio update` pregunta lo pendiente.
2. **Correr el setup completo al actualizar.** Descartado: repite lo que ya respondiste.
3. **Notas de versión que avisan.** Descartado: lo nuevo seguiría encendido o apagado por defecto sin una decisión.

## Diseño

### Clio (dueña de `vault`, `model`, `judge` y `mcp`, y de las que vengan)

- **Respuestas anotadas.** Van en `<data>/answers.json` (0600): `{ "<id>": { "answer": "yes" | "no" | "later" | "<valor>", "version": "<versión de Clio que preguntó>" } }`. Solo guarda la decisión, nunca un secreto (la clave sigue en el baúl).
- **Cuándo una pregunta está pendiente:** no está en `answers.json` **y** lo que la pregunta configura tampoco está ya hecho. Por ejemplo, un baúl abierto, un modelo con su clave o el juez encendido cuentan como respondidos. Así, quien ya tenía todo configurado no ve ninguna pregunta.
- **Registro de preguntas.** Es una lista en el código del setup: `id`, `pending(dirs) -> bool` y `ask(run)`, que usa los `ask_*` que ya existen. Agregar una pregunta es agregar una entrada.
- **`clio update` con terminal** (stdin y stderr): después de los pasos, hace las preguntas pendientes con la misma pantalla de preguntas del setup. Luego aplica lo respondido con los pasos que ya existen (bóveda, modelo, juez o MCP) y anota cada respuesta. Una cancelación (Ctrl-C o Esc) no anota nada: se vuelve a preguntar la próxima vez.
- **Sin terminal:** no pregunta. Imprime la línea con el número de preguntas pendientes, de Clio y de las piezas juntas, y sale con el mismo código de siempre: una pregunta pendiente no es un fallo.
- **`clio doctor`** muestra la línea «preguntas pendientes: N (corre `clio update` en una terminal)» cuando N > 0.

### Las piezas aparte (clio-memory hoy; otras después)

- **Contrato de dos órdenes en el binario de cada pieza:**
  - `<pieza> setup --pending`: imprime los ids pendientes, uno por línea, sin preguntar ni escribir nada, y sale 0.
  - `<pieza> setup --ask`: hace sus preguntas pendientes (una vez cada una, solo con terminal) y anota las respuestas a su manera. Sin terminal no hace nada. No hace fallar a quien la llama.
- **clio-memory:** su registro hoy tiene `memory.cloud`, que es la pregunta de la nube (pendiente mientras `cloud.json` no tenga respuesta). `setup cloud --ask`, de la v0.15.0, queda como el caso de una sola pregunta. Sus órdenes de persona pasan por `write::persons_only`, como las demás de `setup`.
- **Clio llama a las piezas.** Usa el binario que instaló (`~/.local/bin/clio-memory`) con `CLIO_MEMORY_DATA` apuntando a la memoria que comparte. Llama `--pending` para contar y `--ask` para preguntar, con la terminal heredada. Si el binario no está o es de una versión sin `--pending`, la pieza cuenta 0 y no se le pregunta.
- **El baúl** es parte de Clio (`clio-vault`): sus preguntas van en el registro de Clio.

### Orden en `clio update`

1. Los pasos de siempre: binarios (con su re-ejecución), Node, Pi, clio-memory, skills, MCP y lo demás.
2. Con terminal: las preguntas pendientes de Clio, luego las de cada pieza.
3. Sin terminal, o si alguna quedó cancelada: la línea con las que quedan.

## Restricciones

- Ninguna pregunta se hace sin terminal, y ninguna se hace a un agente.
- `--yes` en `clio setup` no cambia: no pregunta y aplica lo que se le dio por opciones.
- Ninguna dependencia nueva.
- Textos en español e inglés, como los del setup (`text.rs`).

## Lo que queda al constructor

- La forma exacta del registro y cómo cada `pending` lee el estado que ya existe.
- Los textos.
- Cómo se ve la pantalla de preguntas en `clio update`: hoy usa `Plain`, sin las pantallas del asistente.

## Decisiones mías (para revisar)

- Lo que ya está configurado cuenta como respondido; no se anota nada por eso.
- «Después» cuenta como respuesta: no se repite en cada actualización. Se cambia con `clio setup`.
- La pregunta del catálogo de MCP (`mcp`) entra como pendiente solo cuando el catálogo trae servidores que la persona nunca vio, no cada vez.
- El cambio que ya estaba hecho en `update.rs` (que llama a `clio-memory setup cloud --ask`) se reemplaza por el registro general.
