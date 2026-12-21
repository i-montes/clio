# Bypass por defecto — plan de implementación

> Un solo PR, rama `feat/bypass-por-defecto` desde `main` (v0.18.0).

**Por qué (Iván, 2026-12-20):** «Haz que el bypass sea el estado por defecto». Sigue a la decisión
del 2026-12-10 (bypass será su modo habitual) y a la fase 2 de canales (bajo bypass Clio no
pregunta nada).

**Hoy (S-72):** bypass solo se enciende con el sí de la persona en la caja de `/bypass on` (o la de
la página, S-88): `grant::bypass_on`, con un solo llamador (`pending::bypass_on`). Se guarda en
`<data>/host/bypass.json` con su registro `<data>/host/bypass/<id>.jsonl`, que empieza con el mismo
bypass marcado `asks_nothing`. Se apaga con `/bypass off`, `clio bypass off`, el interruptor de la
página, la primera marca del juez en cualquier conversación, o un acto que encuentra el juez
apagado. Al final del primer día de una instalación nueva se ofrece la caja una vez.

## Decisiones (del coordinador, 2026-12-20)

1. **Encendido por defecto, escrito, no escondido.** Si la persona no eligió, bypass cuenta como
   encendido. No es un interruptor oculto en la lectura: el código de Clio escribe un bypass normal
   (mismo archivo, mismo registro, `asks_nothing`) cuyo origen es `Clio's default` (`BY_DEFAULT`),
   distinto del de la caja (`BY_BOX`). Lo escribe un segundo llamador, estrecho, del mismo escritor
   (`grant::bypass_default` → `pending::bypass_default`), y solo desde dos sitios del código de
   Clio:
   - al instalar y al actualizar (`setup::mark_version`, que corre al final de cada instalación o
     actualización que no falló);
   - al abrir un chat y cuando Clio renueva la sesión (`tui::mod`, `Cmd::OpenChat` y
     `rotate_session`), si la conversación no está marcada.
   La regla «un solo llamador» de S-72 pasa a ser «la caja o el valor por defecto, los dos en el
   código de Clio; nunca una herramienta, una llamada MCP, una clave de configuración ni el
   modelo». La prueba que recorre el código lo comprueba para los dos.
2. **El apagado de la persona gana y se queda.** `/bypass off`, `clio bypass off` y el interruptor
   de la página escriben su elección (`<data>/host/bypass/off`, 0600) además de cerrar el bypass
   encendido; también cuando ya estaba apagado (por el juez, o nunca encendido). Con esa elección el
   valor por defecto no vuelve a encenderlo, tras reinicios y actualizaciones. Un bypass que la
   persona apagó antes de este cambio (registro más nuevo cerrado `closed by you`) cuenta igual. Su
   sí en la caja de `/bypass on` borra la elección y lo enciende, como hoy.
3. **La seguridad sigue.** La marca del juez sigue apagando bypass en todas las conversaciones. La
   conversación marcada (`suspect`, `unjudged`, `late`) no lo vuelve a encender; una sesión nueva
   (la renovación automática tras una marca tardía, que empieza sin marcas) u otra conversación
   limpia que se abre sí recibe el valor por defecto, salvo que la persona lo haya apagado. Si otra
   conversación lo enciende, en la marcada bypass sigue sin actuar: lo que pediría se aparta para
   la persona (`HELD_SUSPECT`, `HELD_UNJUDGED`), como hoy. Nunca con el juez apagado: el valor por
   defecto no se escribe, y un bypass encontrado con el juez apagado se cierra (`JUDGE_OFF`). Nunca
   en rondas, revisiones, subagentes ni servicios de agente (no cambia: el tool host lo decide).
4. **La oferta del primer día ya no hace falta.** Con bypass encendido se anota `already-on` (como
   hoy); con la elección de apagado de la persona se anota `opted-out` y nunca se ofrece.
5. **Qué se dice.** `/bypass`, `clio bypass`, la página y `clio doctor` dicen
   «encendido (por defecto)» / «encendido (tú lo encendiste)» / «apagado (tú lo apagaste)» /
   «apagado (el juez está apagado)» / «apagado (se apagó …: el juez marcó …)». La línea de estado
   del chat dice `bypass activo (por defecto)` o `bypass activo`. Al abrir un chat donde el valor
   por defecto lo acaba de encender, una nota de una línea lo dice y cómo apagarlo.

## Qué protege todavía

El juez (lee lo de fuera antes que el modelo; su marca apaga bypass y aparta lo de esa
conversación), las clases que bypass nunca responde (`KEPT_REASONS`: un secreto, los bloques desde
una conversación marcada, las órdenes propias de la persona, un MCP fuera del catálogo, lo de una
ronda…), las marcas, la jaula, el registro de cada acto y `/bypass`. Lo nuevo y aceptado: quien no
lea la nota ni la línea de estado tiene bypass sin haber dicho sí; la decisión es de Iván.

## Tareas (TDD con mutación)

1. `grant.rs`: `BY_DEFAULT`, `opted_out`, `opt_out`, `bypass_default`; `bypass_on` borra la
   elección. Pruebas: sin estado → encendido por defecto; el apagado de la persona se queda (sin
   archivo de elección también, por el registro); la caja lo vuelve a encender; tras la marca del
   juez el valor por defecto vuelve.
2. `pending.rs`: `bypass_default(dirs, marks)` (juez encendido, conversación sin `suspect` ni
   `unjudged`), `bypass_off` registra la elección siempre, `bypass_line` dice el origen,
   `bypass_notes` enciende y lo dice al abrir, la oferta anota `opted-out`. Pruebas: el apagado se
   queda tras «reinicio» y «actualización» (`mark_version`); la marca del juez lo apaga y una
   conversación limpia lo vuelve a encender, la marcada no; juez apagado → apagado; la prueba de
   llamadores incluye `bypass_default`.
3. TUI: `Bg::Grant` lleva `bypass_default`; la línea de estado lo dice. Web y doctor: `bypass_line`.
4. Documentos: `security.md` (S-72, S-87 si lo nombra), `threat-model.md`, `usage.md`.
