import { KeyRound, Lock, LockOpen, Plus, RotateCw, ShieldCheck, Trash2, Vault as VaultIcon } from "lucide-react";
import { type FormEvent, type ReactNode, useState } from "react";
import { useSWRConfig } from "swr";

import { api, useLive } from "../api/client";
import { KeySavedSchema, type Keys, KeysSchema, SaidSchema, type Vault, VaultSchema } from "../api/schemas";
import { Badge } from "../components/ui/badge";
import { Button } from "../components/ui/button";
import { Card, CardContent, CardDescription, CardHeader, CardTitle } from "../components/ui/card";
import { Input } from "../components/ui/input";
import { Label } from "../components/ui/label";
import { Select } from "../components/ui/select";
import { toast } from "../components/ui/toast";
import { fill, useT } from "../i18n";
import { Confirm } from "./parts/common";
import { Failed, Loading } from "./state/tabs";

const message = (e: unknown) => (e instanceof Error ? e.message : String(e));

/** A field that only goes in: never filled from Clio, emptied once sent. */
export function SecretInput(props: { id: string; label: string; value: string; onChange: (v: string) => void; hint?: ReactNode }) {
  return (
    <div className="flex min-w-0 flex-col gap-1.5">
      <Label htmlFor={props.id}>{props.label}</Label>
      <Input
        id={props.id}
        type="password"
        autoComplete="off"
        spellCheck={false}
        value={props.value}
        onChange={(e) => props.onChange(e.target.value)}
      />
      {props.hint && <p className="text-xs text-muted-foreground">{props.hint}</p>}
    </div>
  );
}

/** Each POST says what it did in a notice; the lists are read again whatever came of it. */
function usePost() {
  const w = useT().delicado;
  const { mutate } = useSWRConfig();
  const [busy, setBusy] = useState(false);
  const post = async (path: string, body: unknown) => {
    setBusy(true);
    try {
      const r = await api(path, SaidSchema, { method: "POST", body });
      toast({ kind: "ok", title: w.done, body: r.said });
      return true;
    } catch (e) {
      toast({ kind: "error", title: w.failed, body: message(e) });
      return false;
    } finally {
      setBusy(false);
      for (const k of ["/api/vault", "/api/keys", "/api/state"]) void mutate(k);
    }
  };
  return { busy, post };
}

function ModelCard({ keys }: { keys: Keys }) {
  const w = useT().delicado.keys;
  const { mutate } = useSWRConfig();
  const usable = keys.connectors.filter((c) => !c.terminal);
  const [name, setName] = useState(
    usable.find((c) => c.provider === keys.provider)?.name ?? usable[0]?.name ?? "",
  );
  const c = usable.find((x) => x.name === name);
  const [model, setModel] = useState(c?.chosen ?? "");
  const [key, setKey] = useState("");
  const [busy, setBusy] = useState(false);
  const pick = (n: string) => {
    setName(n);
    setModel(usable.find((x) => x.name === n)?.chosen ?? "");
  };
  const save = async (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    try {
      const body = key ? { connector: name, model, key } : { connector: name, model };
      const r = await api("/api/keys", KeySavedSchema, { method: "POST", body });
      toast({ kind: r.answered ? "ok" : "error", title: r.answered ? w.answered : w.notAnswered, body: r.said });
    } catch (err) {
      toast({ kind: "error", title: w.notAnswered, body: message(err) });
    } finally {
      setKey("");
      setBusy(false);
      for (const k of ["/api/keys", "/api/state", "/api/config"]) void mutate(k);
    }
  };
  const models = c ? (c.models.includes(model) || !model ? c.models : [model, ...c.models]) : [];
  return (
    <Card>
      <CardHeader>
        <div className="flex flex-col gap-1.5">
          <CardTitle>{w.model}</CardTitle>
          <CardDescription>{w.modelHelp}</CardDescription>
        </div>
        <KeyRound className="size-4 shrink-0 text-muted-foreground" />
      </CardHeader>
      <CardContent className="flex flex-col gap-4">
        {keys.provider && (
          <p className="text-sm text-muted-foreground">
            {fill(w.now, { provider: keys.provider, model: keys.model ?? "" })}
          </p>
        )}
        <form onSubmit={(e) => void save(e)} className="grid gap-3 sm:grid-cols-2">
          <div className="flex min-w-0 flex-col gap-1.5">
            <Label htmlFor="key-connector">{w.connector}</Label>
            <Select id="key-connector" value={name} onChange={(e) => pick(e.target.value)}>
              {usable.map((x) => (
                <option key={x.name} value={x.name}>
                  {x.name}
                </option>
              ))}
            </Select>
          </div>
          <div className="flex min-w-0 flex-col gap-1.5">
            <Label htmlFor="key-model">{w.modelField}</Label>
            <Select id="key-model" value={model} onChange={(e) => setModel(e.target.value)}>
              {models.map((m) => (
                <option key={m} value={m}>
                  {m}
                </option>
              ))}
            </Select>
          </div>
          <div className="sm:col-span-2">
            <SecretInput
              id="key-value"
              label={w.key}
              value={key}
              onChange={setKey}
              hint={
                <>
                  {c?.key ? w.keyHas : w.keyNone}
                  {c?.prefix ? ` · ${fill(w.keyPrefix, { prefix: c.prefix })}` : ""}
                </>
              }
            />
          </div>
          <div className="flex flex-col gap-2 sm:col-span-2 sm:flex-row sm:items-center sm:justify-between">
            <p className="text-xs text-muted-foreground">{keys.vault ? w.claude : w.vaultNeeded}</p>
            <Button type="submit" disabled={busy || !keys.vault || !model || (!key && !c?.key)}>
              <ShieldCheck /> {busy ? w.saving : w.save}
            </Button>
          </div>
        </form>
      </CardContent>
    </Card>
  );
}

function VaultCard({ vault }: { vault: Vault }) {
  const w = useT().delicado.keys;
  const { busy, post } = usePost();
  const [pass, setPass] = useState("");
  const [put, setPut] = useState({ name: "", dest: "", value: "" });
  const [forget, setForget] = useState<string | null>(null);
  const open = vault.state === "open";
  const send = async (verb: "open" | "restart" | "seal") => {
    await post(`/api/vault/${verb}`, { passphrase: pass });
    setPass("");
  };
  const store = async (e: FormEvent) => {
    e.preventDefault();
    const ok = await post("/api/vault/put", put);
    setPut(ok ? { name: "", dest: "", value: "" } : { ...put, value: "" });
  };
  return (
    <Card>
      <CardHeader>
        <div className="flex flex-col gap-1.5">
          <CardTitle>{w.vault}</CardTitle>
          <CardDescription>{w.vaultHelp}</CardDescription>
        </div>
        <VaultIcon className="size-4 shrink-0 text-muted-foreground" />
      </CardHeader>
      <CardContent className="flex flex-col gap-5">
        <div className="flex flex-wrap gap-2">
          <Badge variant={open ? "success" : "warning"}>
            {open ? <LockOpen /> : <Lock />} {w.states[vault.state]}
          </Badge>
          <Badge variant="outline">{vault.sealed ? w.sealed : w.notSealed}</Badge>
        </div>
        {open && vault.outdated && <p className="text-sm text-warning">{w.outdated}</p>}
        <form
          onSubmit={(e) => {
            e.preventDefault();
            void send("open");
          }}
          className="flex flex-col gap-2"
        >
          <SecretInput id="vault-pass" label={w.passphrase} value={pass} onChange={setPass} />
          <div className="flex flex-col gap-2 sm:flex-row sm:justify-end">
            {vault.state !== "missing" && (
              <Button
                type="button"
                variant="outline"
                disabled={busy || !pass || !vault.can_seal}
                onClick={() => void send("seal")}
              >
                <ShieldCheck /> {w.seal}
              </Button>
            )}
            {open ? (
              <Button type="button" disabled={busy || !pass} onClick={() => void send("restart")}>
                <RotateCw /> {w.restart}
              </Button>
            ) : (
              <Button type="submit" disabled={busy || !pass}>
                <LockOpen /> {vault.state === "missing" ? w.create : w.open}
              </Button>
            )}
          </div>
          {open && <p className="text-xs text-muted-foreground">{w.restartHelp}</p>}
          <p className="text-xs text-muted-foreground">{vault.can_seal ? w.sealHelp : w.cannotSeal}</p>
        </form>
        <div className="flex flex-col gap-2">
          <h3 className="text-sm font-medium">{w.secrets}</h3>
          {!vault.secrets ? (
            <p className="text-sm text-muted-foreground">{w.locked}</p>
          ) : vault.secrets.length === 0 ? (
            <p className="text-sm text-muted-foreground">{w.noSecrets}</p>
          ) : (
            <ul className="flex flex-col divide-y rounded-md border">
              {vault.secrets.map((s) => (
                <li key={s.name} className="flex items-center gap-3 px-3 py-2">
                  <div className="flex min-w-0 flex-1 flex-col">
                    <span className="font-mono text-sm break-all">
                      {s.name} {!s.active && <Badge variant="secondary">{w.revoked}</Badge>}
                    </span>
                    <span className="font-mono text-xs break-all text-muted-foreground">{s.dest.join(", ")}</span>
                  </div>
                  {s.active && (
                    <Button variant="ghost" size="sm" disabled={busy} onClick={() => setForget(s.name)}>
                      <Trash2 /> {w.forget}
                    </Button>
                  )}
                </li>
              ))}
            </ul>
          )}
        </div>
        {open && (
          <form onSubmit={(e) => void store(e)} className="grid gap-3 sm:grid-cols-2 sm:items-end">
            <h3 className="text-sm font-medium sm:col-span-2">{w.put}</h3>
            <div className="flex min-w-0 flex-col gap-1.5">
              <Label htmlFor="put-name">{w.name}</Label>
              <Input
                id="put-name"
                autoComplete="off"
                spellCheck={false}
                value={put.name}
                onChange={(e) => setPut({ ...put, name: e.target.value })}
              />
            </div>
            <div className="flex min-w-0 flex-col gap-1.5">
              <Label htmlFor="put-dest">{w.dest}</Label>
              <Input
                id="put-dest"
                autoComplete="off"
                spellCheck={false}
                placeholder="http_fetch:api.example.com"
                value={put.dest}
                onChange={(e) => setPut({ ...put, dest: e.target.value })}
              />
            </div>
            <div className="sm:col-span-2">
              <SecretInput id="put-value" label={w.value} value={put.value} onChange={(v) => setPut({ ...put, value: v })} />
            </div>
            <div className="flex justify-end sm:col-span-2">
              <Button type="submit" disabled={busy || !put.name || !put.dest || !put.value}>
                <Plus /> {w.store}
              </Button>
            </div>
          </form>
        )}
        <Confirm
          open={forget !== null}
          onClose={() => setForget(null)}
          title={fill(w.forgetTitle, { name: forget ?? "" })}
          description={w.forgetHelp}
          yes={w.forget}
          destructive
          busy={busy}
          onYes={() => {
            void post("/api/vault/forget", { name: forget }).then(() => setForget(null));
          }}
        />
      </CardContent>
    </Card>
  );
}

/** The model and its key, and the vault: what is typed here only goes in. */
export function KeysPage() {
  const w = useT().delicado.keys;
  const keys = useLive("/api/keys", KeysSchema);
  const vault = useLive("/api/vault", VaultSchema);
  return (
    <div className="flex flex-col gap-6">
      <div className="flex flex-col gap-1">
        <h1 className="text-2xl font-semibold tracking-tight">{w.title}</h1>
        <p className="text-sm text-muted-foreground">{w.subtitle}</p>
      </div>
      {keys.error || vault.error ? (
        <Failed error={keys.error ?? vault.error} />
      ) : !keys.data || !vault.data ? (
        <Loading />
      ) : (
        <div className="flex flex-col gap-4">
          <ModelCard keys={keys.data} />
          <VaultCard vault={vault.data} />
        </div>
      )}
    </div>
  );
}
