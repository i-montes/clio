# Clio en el navegador de la persona (S-102)

**Pedido (Iván, 2026-12-31):** una extensión con la que Clio controle el navegador donde esté
instalada, que se descargue desde la página de Clio, que se apoye en `clio-extension`, que cumpla el
estándar de seguridad y que le dé autonomía.

## Qué había y por qué no alcanza

`i-montes/clio-extension` (2026-12-10) lee y maneja Chrome bien, pero habla con Clio por
*native messaging*: solo sirve si Clio corre en el mismo equipo. Clio vive en el servidor.

## Cómo queda

```
Clio (tool host) ─ socket 0600 ─▶ página (clio web) ◀─ la extensión pregunta (POST que espera) ─ navegador
```

- La extensión sale a buscar trabajo a la página de Clio, por el mismo camino por el que la persona
  la abre (127.0.0.1 o su tailnet). Ningún puerto nuevo, nada escucha en el equipo de la persona.
- **Conectar:** con la página de Clio abierta, el botón de la extensión. Sin códigos.
- **Una herramienta, `browser`**, con acciones: `tabs open see text screenshot click fill press scroll
  back wait dialog close`.

## Revisión de seguridad de lo reutilizado

| En `clio-extension` | Aquí |
|---|---|
| `evaluate`: cualquier JavaScript en la página | no existe |
| `nativeMessaging`, `downloads`, `webNavigation` | permisos fuera |
| script en todas las páginas, siempre | entra solo en la pestaña que Clio usa |
| podía abrir cualquier dirección, también la página de Clio | solo http(s), y nunca la página de Clio: ahí se aprueba |
| escribía en campos de contraseña | contraseñas, tarjetas y códigos los escribe la persona |
| un clic tapado por otro elemento se hacía con un aviso | no se hace |
| teclas y atajos libres | una lista corta, sin atajos |
| cerraba cualquier pestaña | solo las que abrió Clio |
| texto invisible llegaba al modelo | no llega |

## Autonomía

- Leer, abrir, llenar, desplazarse y hacer clic no preguntan con bypass encendido, también en un turno
  que Clio empieza sola.
- Un clic que envía, paga, publica, borra, comparte o autoriza espera el sí de la persona, siempre.
  La tarjeta muestra el botón, el sitio y lo que va escrito. Al aprobar se vuelve a mirar: si Clio tocó
  la pestaña después o cambió lo escrito, no se hace.
- Se reconoce por el nombre del botón. Es una lista, no una garantía.

## Pasos

1. `apps/extension/`: la extensión, con sus pruebas en un Chrome de verdad.
2. `clio web`: conectar, esperar trabajo, responder, olvidar; el zip; el socket.
3. Tool host: `browser`, sus reglas y su aprobación.
4. Pi: la herramienta y el prompt `clio-host@46`.
5. Página: «Tu navegador» en Conexiones.
6. Documentos: S-102, uso, modelo de amenazas, `self-guide`.
7. De punta a punta: Chrome, página, tool host. PR.

## Fuera

Subir y descargar archivos, clic por coordenadas, consola y red, Firefox, Chrome Web Store.
