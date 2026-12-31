import {
  ChevronDown,
  CircleAlert,
  ExternalLink,
  KeyRound,
  ListChecks,
  LoaderCircle,
  LogIn,
  MessageCircle,
} from "lucide-react";
import {
  type FormEvent,
  type ReactNode,
  useEffect,
  useEffectEvent,
  useRef,
  useState,
} from "react";
import { useLocation, useNavigate, useParams } from "react-router";
import useSWR, { useSWRConfig } from "swr";

import { send } from "../../api/channels";
import { api, ApiError, useClioState, useLive } from "../../api/client";
import { MAIN } from "../../api/contract";
import {
  LoginStateSchema,
  McpAddSchema,
  type McpEntry,
  McpListSchema,
  type McpServer,
  McpShowSchema,
  PendingSchema,
  SaidSchema,
} from "../../api/schemas";
import { Brand } from "../../components/brand";
import { Menu } from "../../components/channel-menu";
import { Alert, AlertDescription } from "../../components/ui/alert";
import { Badge } from "../../components/ui/badge";
import { Button } from "../../components/ui/button";
import { Card } from "../../components/ui/card";
import { Dialog } from "../../components/ui/dialog";
import { Select } from "../../components/ui/select";
import { Switch } from "../../components/ui/switch";
import { toast } from "../../components/ui/toast";
import { fill, useT } from "../../i18n";
import { idOf } from "../../lib/chat";
import { AWAY, begin, loginOf, returns } from "../../lib/sign-in";
import { useUi } from "../../store/ui";
import { PendingBody, RowList } from "../approvals";
import { SecretInput } from "../../components/secret-input";
import { Failed, Loading } from "../state/tabs";
import { Confirm, Empty, Lines, PartsPage, ShowDialog, useAct } from "./common";
import { Browsers } from "./browsers";
import { Watch } from "./watch";

const LIST = "/api/parts/mcp";
const PENDING = "/api/pending";
const at = (name: string) => `${LIST}/${encodeURIComponent(name)}`;

/**
 * Where a sign-in comes back to: the address Clio's redirect page left after the `#` goes to the
 * sign-in that waits, which checks it, and the person is again in the chat it began in, or in the
 * connections, where they see it end.
 */
export function SignInBack() {
  const { name = "", channel } = useParams();
  const navigate = useNavigate();
  const { mutate } = useSWRConfig();
  const setChannel = useUi((s) => s.setChannel);
  const sent = useRef(false);
  const arrive = useEffectEvent(async (address: string) => {
    await api(`${loginOf(name)}/address`, SaidSchema, { method: "POST", body: { address } }).catch(() => {});
    void mutate(LIST);
    void mutate(loginOf(name));
    if (channel) setChannel(channel);
    void navigate(channel ? "/" : "/parts", { replace: true, state: channel ? null : { back: name } });
  });
  useEffect(() => {
    if (sent.current) return;
    sent.current = true;
    let address = "";
    try {
      address = decodeURIComponent(location.hash.slice(1));
    } catch {
      // Not one of the redirect page's: nothing to give.
    }
    void arrive(address);
  }, []);
  return <Loading />;
}

/** Its tools were never confirmed, or one changed since. */
const toReview = (s: McpServer) =>
  !s.confirmed || s.tools.some((x) => x.flagged);

/** The kind the server gives of a refusal, when the page has words of its own for it. */
const kindOf = (e: unknown) =>
  ((e instanceof ApiError && (e.data as { kind?: string } | null)) || {}).kind ?? "";

/** What to do about an action that failed: with the vault closed, no key or sign-in moves. */
function useAgain() {
  const w = useT().piezas.mcp;
  const vault = useClioState().data?.vault;
  return vault && vault !== "open" ? w.openVault : w.tryAgain;
}

/** The tools to confirm, exactly as the server will check them: the yes sends what was shown. */
function Review({
  name,
  title,
  onClose,
}: {
  name: string;
  title: string;
  onClose: () => void;
}) {
  const t = useT().piezas;
  const { data, error } = useSWR(at(name), (p: string) =>
    api(p, McpShowSchema),
  );
  const { busy, run } = useAct(t.mcp.reviewFailed);
  return (
    <Confirm
      open
      onClose={onClose}
      title={fill(t.mcp.reviewTitle, { name: title })}
      description={t.mcp.reviewHelp}
      yes={t.mcp.confirm}
      busy={busy !== null || !data?.confirm}
      className="max-w-3xl"
      onYes={() => {
        if (!data?.confirm) return;
        void run(`${at(name)}/confirm`, { digest: data.confirm.digest }, [
          LIST,
          at(name),
        ]).then((ok) => ok && onClose());
      }}
    >
      {error ? (
        <Failed error={error} />
      ) : !data ? (
        <Loading />
      ) : (
        data.confirm && <RowList rows={data.confirm.rows} />
      )}
    </Confirm>
  );
}

/**
 * A sign-in on Clio's side: the page opens its address in a tab of its own and waits; on another
 * device (`AWAY`), for the address the browser stopped at, which the person pastes here. `onClose`
 * gets whether the person signed in; `onAgain` starts another once this one ended; `onChat`, when
 * only Clio can go on with it, asks her in the chat.
 */
function SignIn({
  name,
  title,
  google,
  onClose,
  onAgain,
  onChat,
}: {
  name: string;
  title: string;
  google: boolean;
  onClose: (done: boolean) => void;
  onAgain: () => void;
  onChat?: () => void;
}) {
  const t = useT().piezas;
  const { mutate } = useSWRConfig();
  const path = loginOf(name);
  const again = useAgain();
  const { busy, run } = useAct(again);
  const [address, setAddress] = useState("");
  const [sent, setSent] = useState(false);
  const checking = busy !== null || sent;
  const { data } = useSWR(
    path,
    (p: string) => api(p, LoginStateSchema),
    {
      refreshInterval: (d) => (d && !d.running ? 0 : 1000),
    },
  );
  const ended = data && !data.running && (data.said || data.error);
  useEffect(() => {
    if (ended) void mutate(LIST);
  }, [ended, mutate]);
  const send = (e: FormEvent) => {
    e.preventDefault();
    void run(`${path}/address`, { address }).then(setSent);
    setAddress("");
  };
  const close = () => {
    // Nobody will paste it any more: without this, the next sign-in waits for this one's time.
    if ((AWAY || data?.waits) && !ended) {
      const init = { method: "POST", body: { address: null } };
      api(`${path}/address`, SaidSchema, init).catch(() => {});
    }
    onClose(!!data?.said);
  };
  return (
    <Dialog
      open
      onClose={close}
      title={fill(t.mcp.signInTitle, { name: title })}
      closeLabel={t.close}
    >
      <div className="flex flex-col gap-3 text-sm">
        {/* With the address on a button, the server's note (English, the raw address) only repeats it. */}
        {data?.note && !data.url && (
          <p className="break-words whitespace-pre-wrap text-muted-foreground">
            {data.note}
          </p>
        )}
        {data?.error ? (
          <>
            <Alert variant="destructive">
              <CircleAlert />
              <AlertDescription>
                {fill(
                  t.mcp.signInErrors[data.kind ?? ""] ??
                    `${t.mcp.signInFailed} ${again}`,
                  { name: title },
                )}
              </AlertDescription>
            </Alert>
            {onChat ? (
              <Button onClick={onChat}>
                <MessageCircle /> {t.mcp.askClio}
              </Button>
            ) : (
              <Button onClick={onAgain}>
                <LogIn /> {t.mcp.signIn}
              </Button>
            )}
          </>
        ) : data?.said ? (
          <p>{fill(t.mcp.signInDone, { name: title })}</p>
        ) : data?.url && data.waits && returns(data.url) ? (
          <>
            <p className="text-muted-foreground">{t.mcp.signInReturns}</p>
            <Button asChild>
              <a href={data.url}>
                <LogIn /> {google ? t.mcp.goGoogle : t.mcp.signIn}
              </a>
            </Button>
            {google && <p className="text-xs text-muted-foreground">{t.mcp.googleNote}</p>}
          </>
        ) : data?.url && !returns(data.url) ? (
          <>
            <Button asChild>
              <a href={data.url} target="_blank" rel="noopener noreferrer">
                <ExternalLink /> {t.mcp.signInOpen}
              </a>
            </Button>
            {AWAY ? (
              <form onSubmit={send} className="flex flex-col gap-3">
                <p>{t.mcp.signInPaste}</p>
                <SecretInput
                  id="signin-address"
                  label={t.mcp.signInAddress}
                  value={address}
                  onChange={setAddress}
                />
                <Button type="submit" disabled={checking || !address.trim()}>
                  {checking && <LoaderCircle className="animate-spin" />}
                  {t.mcp.signInFinish}
                </Button>
              </form>
            ) : (
              <p className="text-muted-foreground">{t.mcp.signInHelp}</p>
            )}
          </>
        ) : (
          <p className="flex items-center gap-2 text-muted-foreground">
            <LoaderCircle className="size-4 animate-spin" /> {data?.url ? t.mcp.connecting : t.mcp.signInWait}
          </p>
        )}
      </div>
    </Dialog>
  );
}

/**
 * Item `id` of what waits for the person, here as Tareas shows it and with the same yes. Once it
 * waits no more (approved, rejected or answered), `onGone`.
 */
function Waiting({
  id,
  title,
  where,
  onClose,
  onGone,
}: {
  id: string;
  title: string;
  where?: string | null;
  onClose: () => void;
  onGone: () => void;
}) {
  const t = useT().piezas;
  const { data, error } = useLive(PENDING, PendingSchema);
  const item = data?.items.find((i) => i.id === id);
  const gone = !!data && !item;
  const left = useEffectEvent(onGone);
  useEffect(() => {
    if (gone) left();
  }, [gone]);
  return (
    <Dialog
      open
      onClose={onClose}
      title={fill(t.mcp.connectTitle, { name: title })}
      description={where && fill(t.mcp.keyFrom, { where })}
      closeLabel={t.close}
      className="max-w-2xl"
    >
      {item && data ? (
        <PendingBody item={item} hours={data.window_hours} />
      ) : error ? (
        <Failed error={error} />
      ) : (
        <Loading />
      )}
    </Dialog>
  );
}

/** A tool as the person lets Clio use it: asking each time, or not. */
function Tool({ s, x }: { s: McpServer; x: McpServer["tools"][number] }) {
  const w = useT().piezas.mcp;
  const { busy, run } = useAct(w.modeFailed);
  return (
    <li className="flex flex-col gap-2 p-3 sm:flex-row sm:items-center sm:justify-between">
      <div className="flex min-w-0 flex-col gap-1">
        <div className="flex flex-wrap items-center gap-2">
          <span className="font-mono text-sm break-all">{x.name}</span>
          {x.read_only && <Badge variant="outline">{w.readOnly}</Badge>}
          {x.flagged && <Badge variant="warning">{w.flagged}</Badge>}
        </div>
        <p className="line-clamp-2 text-xs text-muted-foreground">
          {x.description}
        </p>
      </div>
      <Select
        className="w-full shrink-0 sm:w-48"
        aria-label={x.name}
        value={x.free ? "allow" : "ask"}
        disabled={busy !== null}
        onChange={(e) =>
          void run(
            `${at(s.name)}/mode`,
            { tool: x.name, mode: e.target.value },
            [LIST],
          )
        }
      >
        <option value="ask">{w.ask}</option>
        <option value="allow">{w.allow}</option>
      </Select>
    </li>
  );
}

/** What both kinds of card start with: the logo, the title and its state, and the controls. */
function Face({
  catalog,
  title,
  about,
  badge,
  children,
}: {
  catalog: string | null;
  title: string;
  about: string;
  badge: ReactNode;
  children?: ReactNode;
}) {
  return (
    <>
      <div className="flex items-start gap-3">
        <Brand catalog={catalog} title={title} />
        <div className="flex min-w-0 flex-1 flex-col gap-1">
          <h3 className="leading-snug font-medium break-words">{title}</h3>
          {badge}
        </div>
        {children}
      </div>
      <p className="line-clamp-2 text-sm text-muted-foreground" title={about}>
        {about}
      </p>
    </>
  );
}

/**
 * For who has the file of their own Google client already: it goes from the picker to Clio, who
 * checks it and keeps it for every Google connection. The page keeps nothing of it.
 */
function ClientFile() {
  const t = useT().piezas;
  const again = useAgain();
  const { mutate } = useSWRConfig();
  const [busy, setBusy] = useState(false);
  const picker = useRef<HTMLInputElement>(null);
  const give = async (file: File) => {
    setBusy(true);
    try {
      // The server checks it all; a film chosen by mistake is not even read.
      const text = file.size > 16 * 1024 ? "" : await file.text();
      await api(`${LIST}/client`, SaidSchema, { method: "POST", body: { file: text } });
      toast({ kind: "ok", title: t.done, body: t.mcp.clientKept });
    } catch (e) {
      const bad = kindOf(e) === "client-file";
      toast({ kind: "error", title: t.failed, body: bad ? t.mcp.clientBad : again });
    } finally {
      setBusy(false);
      void mutate(LIST);
    }
  };
  return (
    <>
      <input
        ref={picker}
        type="file"
        accept=".json,application/json"
        hidden
        onChange={(e) => {
          const file = e.target.files?.[0];
          if (file) void give(file);
          // The same file can be chosen again.
          e.target.value = "";
        }}
      />
      <Button variant="ghost" size="sm" disabled={busy} onClick={() => picker.current?.click()}>
        {busy && <LoaderCircle className="animate-spin" />}
        {t.mcp.haveClient}
      </Button>
    </>
  );
}

/** A connected server: its one next step (`onNext`), or its switch; the rest in its menu. */
function Server({
  s,
  going,
  onNext,
  onUpdate,
}: {
  s: McpServer;
  going: string | null;
  onNext: () => void;
  onUpdate: () => void;
}) {
  const t = useT().piezas;
  const w = t.mcp;
  const { busy, run } = useAct(useAgain());
  const [open, setOpen] = useState<"show" | "remove" | "signout" | null>(null);
  const close = () => setOpen(null);
  const turn = (on: boolean) =>
    void run(`${at(s.name)}/${on ? "on" : "off"}`, {}, [LIST]);
  const todo =
    s.needs === "sign_in"
      ? { icon: LogIn, says: w.needsSignIn, does: w.signIn }
      : s.needs === "chat"
        ? { icon: MessageCircle, says: w.needsSignIn, does: w.askClio }
        : s.needs === "key"
          ? { icon: KeyRound, says: w.needsKey, does: w.giveKey }
          : toReview(s)
            ? { icon: ListChecks, says: w.toReview, does: w.review }
            : null;
  const Icon = going === s.name ? LoaderCircle : todo?.icon;
  // One that waits for the chat says why already (`askClioWhy`).
  const failed =
    s.last_error &&
    s.needs !== "chat" &&
    w.lastFailed[s.needs ?? (s.on ? "on" : todo ? "review" : "off")];
  return (
    <Card className="gap-3 p-4 has-[details[open]]:col-span-full">
      <Face
        catalog={s.catalog}
        title={s.title}
        about={s.description}
        badge={
          <Badge variant={todo ? "warning" : s.on ? "success" : "secondary"}>
            {todo?.says ?? (s.on ? t.on : t.off)}
          </Badge>
        }
      >
        {!todo && (
          <Switch
            checked={s.on}
            disabled={busy !== null}
            aria-label={s.title}
            onCheckedChange={turn}
            className="mt-1"
          />
        )}
        <Menu
          label={fill(w.more, { name: s.title })}
          disabled={busy !== null || going !== null}
          className="-mt-0.5 -mr-1.5"
          items={[
            { label: t.details, go: () => setOpen("show") },
            // Its switch gave its place to what is left to do: it can still be stopped.
            ...(todo && s.on
              ? [{ label: w.turnOff, go: () => turn(false) }]
              : []),
            ...(s.update ? [{ label: w.update, go: onUpdate }] : []),
            ...(s.signs_in && !s.needs
              ? [{ label: w.signOut, go: () => setOpen("signout") }]
              : []),
            null,
            { label: t.remove, danger: true, go: () => setOpen("remove") },
          ]}
        />
      </Face>
      {failed && (
        <p className="flex gap-1.5 text-xs text-destructive">
          <CircleAlert className="mt-px size-3.5 shrink-0" />
          {failed}
        </p>
      )}
      <div className="mt-auto flex flex-col gap-3 empty:hidden">
        {s.needs === "chat" && <p className="text-sm">{w.askClioWhy}</p>}
        {todo && (
          <div className="flex flex-wrap gap-2">
            <Button size="sm" disabled={going !== null} onClick={onNext}>
              {Icon && (
                <Icon className={going === s.name ? "animate-spin" : undefined} />
              )}
              {todo.does}
            </Button>
            {s.needs === "chat" && <ClientFile />}
          </div>
        )}
        {s.watch && s.on && !todo && <Watch s={s} watch={s.watch} list={LIST} />}
        {s.tools.length > 0 && (
          <details className="group">
            <summary className="flex w-fit cursor-pointer list-none items-center gap-1.5 text-sm text-muted-foreground hover:text-foreground">
              <ChevronDown className="size-4 transition-transform group-open:rotate-180" />
              {fill(w.tools, { n: String(s.tools.length) })}
            </summary>
            <ul className="mt-3 flex flex-col divide-y rounded-md border">
              {s.tools.map((x) => (
                <Tool key={x.name} s={s} x={x} />
              ))}
            </ul>
          </details>
        )}
      </div>
      <ShowDialog
        open={open === "show"}
        onClose={close}
        title={s.title}
        path={at(s.name)}
      />
      <Confirm
        open={open === "signout"}
        onClose={close}
        title={fill(w.signOutTitle, { name: s.title })}
        description={w.signOutHelp}
        yes={w.signOut}
        destructive
        busy={busy !== null}
        onYes={() => {
          close();
          void run(`${at(s.name)}/logout`, {}, [LIST]);
        }}
      />
      <Confirm
        open={open === "remove"}
        onClose={close}
        title={fill(t.removeTitle, { name: s.title })}
        description={w.removeHelp}
        yes={t.remove}
        destructive
        busy={busy !== null}
        onYes={() => {
          close();
          void run(`${at(s.name)}/remove`, {}, [LIST]);
        }}
      />
    </Card>
  );
}

/** A server of Clio's catalog that is not connected; one proposed already goes on from there (its
 * proposal may be the one Clio made in the chat, with what it signs in with). */
function Available({
  c,
  going,
  onConnect,
  onChat,
}: {
  c: McpEntry;
  going: string | null;
  onConnect: () => void;
  onChat: () => void;
}) {
  const t = useT().piezas;
  const w = t.mcp;
  const [open, setOpen] = useState(false);
  const how =
    c.needs === "key"
      ? w.withKey
      : c.needs
        ? w.withAccount
        : w.withNothing;
  const chat = c.needs === "chat" && !c.waiting;
  return (
    <Card className="gap-3 p-4">
      <Face
        catalog={c.name}
        title={c.title}
        about={c.description}
        badge={
          <Badge variant={c.waiting ? "warning" : "secondary"}>
            {c.waiting ? w.waiting : how}
          </Badge>
        }
      />
      {chat && <p className="text-sm">{w.askClioWhy}</p>}
      <div className="mt-auto flex flex-wrap gap-2">
        <Button
          variant={c.waiting ? "default" : "outline"}
          size="sm"
          disabled={going !== null}
          onClick={chat ? onChat : onConnect}
        >
          {going === c.name && <LoaderCircle className="animate-spin" />}
          {chat ? w.askClio : c.waiting ? w.goOn : w.connect}
        </Button>
        <Button variant="ghost" size="sm" onClick={() => setOpen(true)}>
          {t.details}
        </Button>
        {chat && <ClientFile />}
      </div>
      <Dialog
        open={open}
        onClose={() => setOpen(false)}
        title={c.title}
        description={c.description}
        closeLabel={t.close}
      >
        {c.where && (
          <p className="text-sm">{fill(w.keyFrom, { where: c.where })}</p>
        )}
        <Lines lines={c.lines} />
      </Dialog>
    </Card>
  );
}

/** Cards as wide as the page's column lets them, whatever the bar at the left takes. */
const Grid = ({ children }: { children: ReactNode }) => (
  <div className="grid grid-cols-[repeat(auto-fill,minmax(min(100%,17rem),1fr))] gap-3">
    {children}
  </div>
);

/** What of a server is open in the page: an item that waits, its sign-in or its tools. */
type Step =
  | { kind: "item"; name: string; id: string; tried: boolean }
  | { kind: "signin" | "review"; name: string };

export function McpPage() {
  const t = useT().piezas;
  const w = t.mcp;
  const { mutate } = useSWRConfig();
  const { data, error } = useLive(LIST, McpListSchema);
  const navigate = useNavigate();
  const setChannel = useUi((s) => s.setChannel);
  // One id for this visit: a second click sends the same message, which the server takes once.
  const [askId] = useState(() => idOf({ text: "" }, "", []));
  const [step, setStep] = useState<Step | null>(null);
  /** The server whose next step is being made ready. */
  const [going, setGoing] = useState<string | null>(null);
  const again = useAgain();

  const open = async (name: string, make: () => Promise<Step | null>) => {
    setGoing(name);
    try {
      setStep(await make());
    } catch (e) {
      setStep(null);
      // The one refusal with a kind: another sign-in is open.
      toast({
        kind: "error",
        title: t.failed,
        body: w.signInErrors[kindOf(e)] ?? again,
      });
    } finally {
      setGoing(null);
    }
  };
  /** Item `id`, what waits read again first: a list older than it would say it is gone. */
  const item = async (name: string, id: string, tried: boolean) => {
    await mutate(PENDING, api(PENDING, PendingSchema), { revalidate: false });
    void mutate("/api/state");
    return { kind: "item", name, id, tried } as const;
  };
  /** Proposes catalog server `name`, or opens `waiting`, the item that proposes it already. */
  const connect = (name: string, waiting?: string | null) =>
    void open(name, async () => {
      if (waiting) return item(name, waiting, false);
      const body = { name };
      const r = await api(`${LIST}/add`, McpAddSchema, { method: "POST", body });
      void mutate(LIST);
      return item(name, r.id, false);
    });
  /**
   * What server `name` still needs, one thing at a time: its key or its sign-in (not again when it
   * was just `tried`: the person said no, or it failed), then its tools looked at.
   */
  const next = (name: string, tried = false) =>
    void open(name, async () => {
      const list = await api(LIST, McpListSchema);
      void mutate(LIST, list, { revalidate: false });
      const s = list.servers.find((x) => x.name === name);
      if (s?.needs) {
        if (tried || s.needs === "chat") return null;
        const id = await begin(name);
        // How the last one ended is not this one's.
        void mutate(loginOf(name), undefined);
        return id ? item(name, id, true) : { kind: "signin", name };
      }
      return s && toReview(s) ? { kind: "review", name } : null;
    });

  // Come from the chat's button (`SignInCard`): what that connection waits for opens by itself,
  // once (a reload opens nothing). By the router's state, not the address: no link from outside
  // can start a sign-in.
  // Back from one (`SignInBack`), it is seen to end.
  const come = useLocation().state as { open?: string; back?: string } | null;
  const opened = useRef(false);
  const arrive = useEffectEvent(({ open: name, back }: { open?: string; back?: string }) => {
    void navigate(".", { replace: true });
    if (back) setStep({ kind: "signin", name: back });
    else if (name) next(name);
  });
  useEffect(() => {
    if (!(come?.open || come?.back) || opened.current) return;
    opened.current = true;
    arrive(come);
  }, [come]);

  /** Asks Clio in the main chat, as the person's own message, and opens it. */
  const chat = async () => {
    try {
      await send(MAIN, w.askClioWords, askId);
    } catch {
      toast({ kind: "error", title: t.failed, body: w.tryAgain });
      return;
    }
    setChannel(MAIN);
    void navigate("/");
  };

  const available = data?.catalog.filter((c) => !c.installed) ?? [];
  const server = data?.servers.find((s) => s.name === step?.name);
  const entry = data?.catalog.find(
    (c) => c.name === (server?.catalog ?? step?.name),
  );
  const title = server?.title ?? entry?.title ?? step?.name ?? "";
  return (
    <PartsPage title={w.title} subtitle={w.subtitle}>
      {error ? (
        <Failed error={error} />
      ) : !data ? (
        <Loading />
      ) : (
        <>
          <section className="flex flex-col gap-3">
            <h2 className="text-lg font-semibold">{w.connected}</h2>
            {data.servers.length === 0 ? (
              <Empty>{w.none}</Empty>
            ) : (
              <Grid>
                {data.servers.map((s) => (
                  <Server
                    key={s.name}
                    s={s}
                    going={going}
                    onNext={() => (s.needs === "chat" ? chat() : next(s.name))}
                    onUpdate={() => connect(s.name)}
                  />
                ))}
              </Grid>
            )}
          </section>
          <Browsers />
          {available.length > 0 && (
            <section className="flex flex-col gap-3">
              <div className="flex flex-col gap-1">
                <h2 className="text-lg font-semibold">{w.available}</h2>
                <p className="text-sm text-muted-foreground">
                  {w.availableHelp}
                </p>
              </div>
              <Grid>
                {available.map((c) => (
                  <Available
                    key={c.name}
                    c={c}
                    going={going}
                    onConnect={() => connect(c.name, c.waiting)}
                    onChat={chat}
                  />
                ))}
              </Grid>
            </section>
          )}
        </>
      )}
      {step?.kind === "item" && (
        <Waiting
          key={step.id}
          id={step.id}
          title={title}
          where={entry?.where}
          onClose={() => setStep(null)}
          onGone={() => next(step.name, step.tried)}
        />
      )}
      {step?.kind === "signin" && (
        <SignIn
          name={step.name}
          title={title}
          google={!!server?.account?.startsWith("google/")}
          onClose={(done) => (done ? next(step.name, true) : setStep(null))}
          onAgain={() => {
            setStep(null);
            next(step.name);
          }}
          onChat={server?.needs === "chat" ? chat : undefined}
        />
      )}
      {step?.kind === "review" && (
        <Review name={step.name} title={title} onClose={() => setStep(null)} />
      )}
    </PartsPage>
  );
}
