# Diseño: lo que corre sin la persona en macOS (fase 2)

Lo que la prueba en el runner `macos-latest` (macOS 26.7) mostró, y lo que se hace con ello. Lo
que el runner no puede mostrar (un reinicio de verdad, un aviso en pantalla) se confirma en la
fase 5, en un Mac real.

## Requisito: Clio vuelve sola después de reiniciar

En Linux, con la contraseña del baúl sellada y *linger*, el temporizador corre después de un
reinicio aunque nadie inicie sesión. En macOS tiene que pasar lo mismo. Depende de cómo arranca el
Mac:

| El Mac | Qué pasa al reiniciar | Cómo vuelve Clio |
|---|---|---|
| Con FileVault (lo normal) | El disco está cifrado hasta que alguien escribe la contraseña; ningún programa corre antes. Al escribirla, macOS abre la sesión de esa persona. | Un LaunchAgent arranca con esa sesión y abre el baúl con el sello del Llavero, que ya está abierto. Igual que Linux con el disco cifrado sin TPM. |
| Sin FileVault, con inicio de sesión automático | La sesión se abre sola al arrancar. | Igual que arriba. |
| Sin FileVault y sin inicio automático | El Mac se queda en la pantalla de inicio de sesión. | Un LaunchDaemon con `UserName` (la persona), instalado una vez con `sudo`, como `loginctl enable-linger` en Linux. Corre al arrancar, sin sesión. El Llavero de la persona sigue cerrado, así que el sello va en un archivo (ver abajo). |

`clio doctor` dice en cuál está el Mac y qué falta. En el tercer caso aconseja primero encender
FileVault, y si no, da la orden de `sudo` del LaunchDaemon. Clio no corre `sudo` por su cuenta.

## El temporizador: LaunchAgent

- `~/Library/LaunchAgents/<etiqueta>.plist` con `StartInterval` 60 y `RunAtLoad`. `launchd`
  acepta el archivo en 0600.
- `launchctl bootstrap gui/<uid>` falla (código 5) si ya está cargado: se hace `bootout` antes y
  se carga de nuevo. `launchctl print gui/<uid>/<etiqueta>` da el estado. `bootstrap user/<uid>`
  no sirve sin root.
- Lo perdido: si el Mac duerme, `launchd` salta las ejecuciones de ese rato y corre en el
  siguiente intervalo, a lo sumo 60 s después de despertar. Es lo mismo que `Persistent=true`.
- Un LaunchDaemon con `UserName` corre con el uid de la persona, su `HOME` y el mismo
  `TMPDIR`.

## El sello del baúl

- **Llavero (los dos primeros casos).** Se usa `/usr/bin/security -i`, y la orden va por su
  entrada estándar, así que no se ve en `ps` (comprobado). Lo lee el mismo programa sin ventana.
  Si el elemento no existe, el código de salida es 44.
  - **Un Llavero bloqueado deja `security` esperando una ventana de contraseña sin fin.** Toda
    llamada lleva un tope de 5 s, y si se agota se trata como «bloqueado». Con la sesión abierta,
    el Llavero de inicio de sesión no se bloquea solo (`no-timeout`).
  - Lo que vale: igual que `systemd-creds --user`, cualquier programa de la persona fuera de la
    jaula puede leerlo (aquí, corriendo `security`). Dentro de la jaula no se alcanza el servicio
    del Llavero. Con FileVault apagado, el Llavero sigue cifrado con la contraseña de la persona.
- **Archivo (tercer caso).** `<data>/vault.sealed`, en 0600, en la carpeta de datos de Clio, que
  ya está oculta para las jaulas. Sin FileVault, el disco no está cifrado y el archivo vale lo
  mismo que el disco, igual que `systemd-creds` sin TPM en un disco sin cifrar. S-80 ya lo dice
  así.
- **Descartado: el Llavero del sistema.** Un elemento creado allí con `security` lo puede leer
  cualquier usuario del Mac que corra `security`, sin `sudo` (comprobado).

## La carpeta de los sockets

`TMPDIR` es el mismo en la terminal, en el LaunchAgent y en el LaunchDaemon, porque es por
usuario. Pero macOS limpia `/var/folders/…/T` de lo que lleva días sin usarse, y un baúl que
corre semanas perdería su socket. En macOS los sockets van en `<data>/run` (0700); por ejemplo,
`~/.local/share/clio/run/vault-gateway.sock` mide unos 50 bytes, lejos del tope de 104. Esa ruta
se le pasa a clio-memory.

## El guardián

Un guardián lanzado en su propia sesión mata el grupo a los 5 s, aunque a quien lo pidió le
hayan mandado `SIGSTOP` (comprobado). No hay tope duro de CPU: queda prioridad baja, como ya se
decidió.

## Avisos

`osascript -e 'on run argv' … -- "<texto>" "Clio"`: el texto va como argumento, nunca dentro del
código AppleScript. Un texto con comillas, `\`, saltos de línea y algo que parece AppleScript
sale tal cual, y no se ejecuta nada (comprobado). Sin sesión gráfica, el código de salida es 0 y
no se ve nada: un aviso pedido desde el LaunchDaemon queda en la lista de avisos de Clio como en
Linux.

## Pegar una imagen

`osascript -e 'the clipboard as «class PNGf»'` imprime `«data PNGf<hex>»`, y el hex devuelve
los mismos bytes (comprobado). Sin imagen, sale con código 1 (error -1700): es «no hay imagen».

## Para la fase 5 (Mac real)

- un reinicio con FileVault;
- un reinicio sin FileVault y sin inicio automático, con el LaunchDaemon;
- un aviso que se ve en pantalla;
- que `/var/folders` de verdad limpie un socket viejo (si no lo hace, igual se queda `<data>/run`).
- los permisos de privacidad de macOS (TCC) cuando `clio` corre desde `launchd`, sin terminal:
  si la ronda o un servicio que lee una carpeta como Documentos o Escritorio recibe un permiso
  negado, y qué ve la persona;
- `clio services daemon`: instalar y quitar el LaunchDaemon con las líneas que imprime, y que
  corra como la persona, nunca como root.
