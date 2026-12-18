import { useUi } from "../store/ui";

// The page's words, in the language of `ui.language` (as the chat's). Spanish is the model: the
// English table must have every key.

const es = {
  nav: {
    state: "Estado",
    settings: "Ajustes",
    parts: "Piezas",
    approvals: "Aprobaciones",
    keys: "Llaves y baúl",
    memory: "Memoria",
    menu: "Menú",
  },
  theme: { system: "Tema del sistema", light: "Tema claro", dark: "Tema oscuro" },
  stop: "Apagar la página",
  soon: {
    title: "Próximamente",
    settings: "Cada ajuste de config.json, con su ayuda, su rango y su valor de fábrica.",
    parts: "Los servidores MCP, las skills, los servicios, los despertares, la ronda y la ausencia.",
    approvals: "Lo que espera tu visto bueno, con su detalle entero, para aprobarlo o rechazarlo.",
    keys: "El modelo y su llave, y el baúl: abrirlo, sellarlo y guardar secretos que nunca vuelven a mostrarse.",
    memory: "El mapa de lo que Clio recuerda, con sus conexiones, para leerlo, corregirlo y ordenarlo.",
  },
  closed: {
    title: "Abre clio web en la terminal",
    body: "Esta página es de Clio y solo funciona mientras clio web corre en tu máquina. Ejecútalo y entra con la dirección que imprime.",
    session: "Tu sesión terminó o se cerró.",
    stopped: "Apagaste la página. Vuelve a abrirla cuando quieras.",
    retry: "Reintentar",
  },
  login: {
    entering: "Entrando…",
    refused: "Ese código ya no sirve: se usa una vez y durante 2 minutos. Vuelve a ejecutar clio web.",
  },
  error: { title: "Algo no cuadra", body: "La respuesta de Clio no es la esperada:" },
  state: {
    title: "Estado",
    subtitle: "Cómo está Clio ahora. Se actualiza cada 5 segundos.",
    configError: "No se pudo leer la configuración",
    model: "Modelo",
    noModel: "sin configurar",
    mode: "Modo",
    host: "Anfitrión",
    hostHelp: "Las herramientas actúan sobre la máquina real.",
    copy: "Copia",
    copyHelp: "Trabaja sobre una copia del proyecto.",
    vault: "Baúl",
    vaultStates: {
      open: "Abierto",
      locked: "Cerrado con llave",
      stopped: "Detenido",
      missing: "Sin crear",
    },
    vaultHelp: {
      open: "Las llaves están a mano para Clio.",
      locked: "Ábrelo con clio vault start.",
      stopped: "Arráncalo con clio vault start.",
      missing: "Créalo con clio setup.",
    },
    permissions: "Permisos",
    bypassOn: "Bypass encendido",
    bypassSince: "Desde las {time}: su juez decide por ti. clio bypass off lo apaga.",
    windowOpen: "Ventana abierta",
    windowUntil: "Hasta las {time}, Clio aprueba sola lo que tu sí cubrió.",
    asks: "Te pregunta",
    asksHelp: "Sin bypass ni ventana: lo delicado espera tu visto bueno.",
    waiting: "Esperan tu visto bueno",
    waitingNone: "Nada pendiente.",
    waitingSome: "Se aprueban con clio pending o en el chat.",
    version: "Versión",
    doctor: "Revisión",
    doctorHelp: "El resumen de clio doctor (sin la autoprueba de la consola).",
    checking: "Revisando…",
    ok: "bien",
    warn: "avisos",
    fail: "fallos",
    allGood: "Todo en orden.",
  },
};

type Words = typeof es;

const en: Words = {
  nav: {
    state: "Status",
    settings: "Settings",
    parts: "Parts",
    approvals: "Approvals",
    keys: "Keys and vault",
    memory: "Memory",
    menu: "Menu",
  },
  theme: { system: "System theme", light: "Light theme", dark: "Dark theme" },
  stop: "Stop the page",
  soon: {
    title: "Coming soon",
    settings: "Every setting of config.json, with its help, its range and its factory value.",
    parts: "MCP servers, skills, services, wakes, the round and away.",
    approvals: "What waits for your yes, in full, to approve or reject it.",
    keys: "The model and its key, and the vault: open it, seal it and store secrets that are never shown again.",
    memory: "The map of what Clio remembers and how it connects, to read it, correct it and sort it.",
  },
  closed: {
    title: "Run clio web in the terminal",
    body: "This page is Clio's and works only while clio web runs on your machine. Run it and come in with the address it prints.",
    session: "Your session ended or was closed.",
    stopped: "You stopped the page. Open it again whenever you like.",
    retry: "Try again",
  },
  login: {
    entering: "Coming in…",
    refused: "That code no longer works: it is good once and for 2 minutes. Run clio web again.",
  },
  error: { title: "Something does not fit", body: "Clio's answer is not what the page expects:" },
  state: {
    title: "Status",
    subtitle: "How Clio stands now. Refreshed every 5 seconds.",
    configError: "The configuration could not be read",
    model: "Model",
    noModel: "not set",
    mode: "Mode",
    host: "Host",
    hostHelp: "The tools act on the real machine.",
    copy: "Copy",
    copyHelp: "She works on a copy of the project.",
    vault: "Vault",
    vaultStates: { open: "Open", locked: "Locked", stopped: "Stopped", missing: "Not created" },
    vaultHelp: {
      open: "Clio's keys are at hand.",
      locked: "Open it with clio vault start.",
      stopped: "Start it with clio vault start.",
      missing: "Create it with clio setup.",
    },
    permissions: "Permissions",
    bypassOn: "Bypass is on",
    bypassSince: "Since {time}: her judge decides for you. clio bypass off turns it off.",
    windowOpen: "Window open",
    windowUntil: "Until {time}, Clio approves by herself what your yes covered.",
    asks: "She asks you",
    asksHelp: "No bypass and no window: what is delicate waits for your yes.",
    waiting: "Waiting for your yes",
    waitingNone: "Nothing waits.",
    waitingSome: "Approve them with clio pending or in the chat.",
    version: "Version",
    doctor: "Checks",
    doctorHelp: "The summary of clio doctor (without the console's self-test).",
    checking: "Checking…",
    ok: "ok",
    warn: "warnings",
    fail: "failures",
    allGood: "All in order.",
  },
};

const words = { es, en };

/** The page's words in the current language. */
export function useT(): Words {
  return words[useUi((s) => s.lang)];
}

/** `text` with `{name}` replaced by `values.name`. */
export function fill(text: string, values: Record<string, string>): string {
  return text.replace(/\{(\w+)\}/g, (_, k: string) => values[k] ?? "");
}
