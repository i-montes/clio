# Google sin la persona: Clio conecta Workspace con un solo «Permitir»

Fecha: 2026-12-10 · Estado: propuesto · Opción elegida por Iván: **A**

## Intención

Iván quiere decirle a Clio «conecta mi Google» y no hacer nada más. Hoy Clio no puede:
no conoce la dirección de retorno de su inicio de sesión, `mcp_propose` no tiene dónde poner un
cliente OAuth, el secreto del cliente lo escribe la persona en un recuadro, y cada uno de los siete
servidores MCP de Google (Gmail, Drive, Calendar, Docs, Sheets, Slides, Chat) pide su propio
inicio de sesión: siete recuadros y siete «Permitir».

**Lo único que hace la persona:** un clic en «Permitir» en la página de Google, una vez por cuenta
(perfil), para los siete servicios. Todo lo demás lo hace Clio.

**Clio es pública** (decidido con Iván el 2026-12-10): cualquiera la instala. Cada persona tiene su
propio proyecto y cliente en su propia cuenta de Google, que crea su Clio; no hay un cliente de Clio
compartido. Lo que Clio no puede hacer por nadie y debe detectar y explicar en una línea:
aceptar los términos de Google Cloud (y la verificación por teléfono si Google la pide), una cuenta
de Workspace cuyo administrador prohíbe crear proyectos o apps no verificadas, el aviso «app no
verificada» de una cuenta personal, y no tener la extensión de Clio en el navegador.

## Metas

- Clio, sola y con el navegador de la persona (Clio Browser), crea el proyecto de Google Cloud,
  habilita las APIs y sus MCP, configura la pantalla de consentimiento y crea el cliente OAuth.
- El secreto del cliente llega al baúl sin que el modelo lo lea.
- Un solo inicio de sesión sirve para todos los servidores de Google instalados con ese cliente.
- El acceso no vence a los 7 días.

## No metas

- Un cliente OAuth de Clio compartido entre personas (exige verificación de Google y CASA anual).
- Otros proveedores con el mismo mecanismo (se generaliza después, si hace falta).
- Que Clio pulse «Permitir» (opción B, descartada: solo la persona da accesos).

## Anti-metas (fallaría aunque funcione)

- Que el secreto, un token o la dirección de autorización pasen por el contexto del modelo.
- Que la persona tenga que volver cada semana a dar «Permitir».
- Que Clio pida más permisos de los que cada servidor necesita (no `https://mail.google.com/`
  ni Drive completo si basta menos).

## Restricciones encontradas

- Google no acepta registro dinámico de clientes (su metadata no tiene `registration_endpoint`):
  hace falta un cliente propio. Endpoints: `accounts.google.com` (issuer y autorización) y
  `oauth2.googleapis.com` (token). PKCE S256 sí.
- Una app «External» en modo «Testing» vence los refresh tokens a los 7 días. Hay que
  publicarla («In production», sin verificar: la persona ve una vez el aviso de app no verificada)
  o, si la cuenta es de Workspace, crearla «Internal» (sin verificación ni vencimiento).
- La dirección de retorno de Clio es `http://127.0.0.1:47823/callback` (`remote::REDIRECT_PORT`).
- Google muestra el secreto del cliente en el diálogo de creación y ofrece «Descargar JSON».
- Los recursos protegidos de Google anuncian todos sus scopes (Gmail: 20, incluido acceso total).
- Diseño vigente: el inicio de sesión nunca pasa por el modelo; Clio abre la página en la
  pantalla de la persona (`mcp_login.rs`).

## Enfoques considerados

1. **Catálogo «google» + cliente desde el JSON descargado + un inicio de sesión compartido**
   (elegido). Los siete servidores entran al catálogo verificado con sus scopes mínimos fijados;
   Clio descarga el JSON del cliente y el host lo pasa al baúl; un login pide la unión de scopes y
   deja los tokens a cada servidor.
2. **La persona pega el secreto en el recuadro** (lo que existe hoy, más el campo `client_id`).
   Menos código, pero la persona hace algo más que un clic: contradice la intención.
3. **Un servidor MCP propio «google» que envuelva las APIs** (como `ga-mcp`). Un solo login
   natural, pero es código y despliegue nuevos, y deja de usar los servidores oficiales de Google.

## Diseño

### 1. Catálogo `google`

Siete entradas remotas en `mcp/catalog.json` (Gmail, Drive, Calendar, Docs, Sheets, Slides, Chat),
con la URL `https://<servicio>mcp.googleapis.com/mcp/v1` verificada contra la página de Google, los
`sign_in_hosts` (`accounts.google.com`, `oauth2.googleapis.com`) y, nuevo, `scopes`: los mínimos
que piden las herramientas de cada servidor según la documentación de Google (no lo que anuncia el
recurso). Alias `google` / `google workspace` para la familia: `mcp_propose {catalog: "google"}`
propone las siete. Cada entrada declara qué herramientas solo leen (`modes`), como las demás.

### 2. El cliente, del JSON al baúl

Nuevo campo de `mcp_propose`: `client_file`, la ruta del JSON que Google descargó
(`~/Downloads/client_secret_*.json`). El host:

- lo lee él (el modelo no), valida su forma (`installed` o `web`; `client_id` terminado en
  `.apps.googleusercontent.com`; `token_uri` en `oauth2.googleapis.com`; si es `web`, que
  `redirect_uris` incluya `http://127.0.0.1:47823/callback`);
- guarda `{id, secret}` en el baúl atado a `mcp:oauth2.googleapis.com`, una vez para la familia;
- deja el `client_id` en el manifiesto de cada servidor (no es secreto);
- borra el archivo, o lo mueve a la carpeta privada de Clio (el secreto no queda en Descargas);
- responde al modelo solo con el id y lo que instaló.

Que el archivo sea «de la persona»: está en su carpeta de descargas y lo bajó su navegador. La
aprobación es la del catálogo: la persona nombró Google en su mensaje.

### 3. Un inicio de sesión para todos

Cuando Clio abre el login de un servidor de la familia, pide la unión de los scopes de todos los
servidores de Google instalados con ese cliente, con `access_type=offline` y `prompt=consent`
(para que Google entregue refresh token). Con la respuesta, guarda el refresh token y el access
token para cada servidor de la familia (`mcp-<nombre>-refresh` / `-access`), cada uno atado a su
host, como hoy. Los servidores de la familia que esperaban login se encienden juntos. La
renovación sigue siendo por servidor (los refresh tokens de Google no rotan).

### 4. Lo que el modelo sabe

- Descripción de `mcp_propose` y skill `mcp-installer`: la dirección de retorno de Clio y una
  sección «Google» con los pasos: proyecto, APIs y sus MCP, pantalla de consentimiento (Internal
  si la cuenta es de Workspace; si no, External y publicarla), cliente tipo «Desktop app» (o Web
  con la dirección de retorno), **«Descargar JSON» sin leer el diálogo**, y `mcp_propose
  {catalog: "google", client_file}`.
- El guard trata `client_secret_*.json` como archivo de secreto: `read` y `bash` no lo leen.

### 5. Lo que ve la persona

Una sola página de Google para elegir la cuenta, el aviso «app no verificada» la primera vez si es
External, y «Permitir». Clio dice después, en una línea, qué servidores quedaron encendidos.

## Riesgos y lo que se verifica primero (prueba rápida)

Antes de construir, un login real contra Google con un cliente creado a mano por Clio:
- que Google acepte el parámetro `resource` que manda el SDK (o hay que no mandarlo);
- que un cliente «Desktop app» acepte `http://127.0.0.1:47823/callback` sin registrarla;
- que un token con la unión de scopes funcione en dos servidores distintos (Gmail y Drive);
- que el refresh funcione.

Riesgo que queda: el diálogo de creación muestra el secreto; si el modelo toma una captura antes de
descargar, el secreto entra a su contexto. Lo mitiga la instrucción de la skill y que el scrubber
aprenda el secreto en cuanto el host lo guarda.

## Varias cuentas: perfiles (pedido de Iván, 2026-12-10)

Iván quiere que Clio maneje su correo personal y el del trabajo. Cada cuenta de Google es un
**perfil** (`trabajo`, `personal`): los servidores se instalan con el perfil en el nombre
(`gmail-trabajo`, `drive-personal`…), y la familia es (Google, perfil): un login por perfil, con
sus propios tokens. Un solo cliente OAuth sirve para todos los perfiles, así que la app es
**External** y publicada («In production»); con Internal solo entran cuentas de la organización.
Lo que la persona hace: un «Permitir» por cuenta. Al abrir el login, Clio pide la cuenta con
`login_hint` (el correo del perfil) para que no se cruce.

## Resultado de la prueba (2026-12-10, cuenta de Workspace de Iván)

- El login por el puente de Clio funciona con un cliente «Desktop app»: Google acepta
  `http://127.0.0.1:47823/callback` sin registrarla, acepta el parámetro `resource` del SDK, da
  refresh token con `access_type=offline&prompt=consent` y la renovación funciona.
- Un token con scopes de Gmail y Drive juntos es válido (la API REST de Gmail responde 200).
- **Los MCP respondieron 401 a todo token** hasta que el cliente tenga marcada «Use this client for
  an AI-powered agent» (Google Auth Platform → Clientes; existe también en clientes de escritorio).
  Google avisa que el cambio tarda de 5 minutos a horas. Clio debe marcarla al crear el cliente.
  Con la opción aplicada (minutos después), el mismo token respondió 200 en los MCP de Gmail y de
  Drive: un login sirve para varios servidores de la familia.

## Respuestas a la revisión

- **Clio Browser** es la extensión `clio-extension` (repo `i-montes/clio-extension`): MV3 + host
  nativo `dev.clio.browser`, controla el Chrome de la persona con su sesión de Google; las
  descargas van a `~/Downloads`. No hay que construirla. Puede capturar la página: de ahí el
  riesgo del diálogo (arriba).
- **La prueba rápida** la corremos Claude Code y Clio con la cuenta de Iván: Clio crea el cliente,
  Iván da el único «Permitir». Si Google ata el token a un solo servidor (por `resource`) se deja
  de mandar `resource` para la familia; si aun así un token no sirve en dos servidores, la
  alternativa es un inicio de sesión por servidor, sin recuadros (decisión de Claude: se le avisa a
  Iván antes de construir). Clio detecta si la cuenta es de Workspace (Internal) o personal.
- **Scopes (decisión de Claude):** los más estrechos que cubren todas las herramientas de cada
  servidor, porque Iván quiere que Clio pueda hacerlo todo (enviar correo, editar archivos); nunca
  `https://mail.google.com/` si `gmail.modify` + `gmail.compose` + `gmail.settings.basic` bastan.
  Las herramientas que escriben siguen pidiendo permiso en Clio (`modes`), como hoy.
- **Logins de la v0.14.0:** no hay ninguno (el `gmail` roto se quitó). Un servidor con su propio
  cliente (`--client-id`) sigue como está; no hay migración.
- **Quitar un servidor de la familia (decisión de Claude):** olvida solo sus tokens; el cliente y el
  permiso en Google se revocan cuando se quita el último.

## Para quien construye

- Nombres de campos y mensajes, forma exacta del `scopes` en el catálogo.
- Si la familia se modela como «grupo» del catálogo o por issuer + cliente compartido.
- Pruebas: bridge (login con scopes dados), Rust (client_file, login compartido), e2e del guard
  (el JSON no se lee).
