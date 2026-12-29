import { Check, ChevronRight, Ellipsis } from "lucide-react";
import { type FormEvent, Fragment, type ReactNode, type RefObject, useId, useRef, useState } from "react";
import { useSWRConfig } from "swr";

import { actOn, CHANNELS, createChannel, editChannel, useChannels } from "../api/channels";
import { type Channel, MAIN } from "../api/contract";
import { fill, useT } from "../i18n";
import { cn } from "../lib/utils";
import { useUi } from "../store/ui";
import { ChannelIcon, COLORS, colorClass, ICONS } from "./channel-style";
import { btn, focus, press } from "./design";
import { sheet } from "./options";
import { Dialog } from "./ui/dialog";
import { Input } from "./ui/input";
import { Label } from "./ui/label";
import { Textarea } from "./ui/textarea";
import { toast } from "./ui/toast";

/** Does `what` and reads the channels again; a failure is said. Whether it went. */
export function useChannelAct() {
  const failed = useT().delicado.failed;
  const { mutate } = useSWRConfig();
  const [busy, setBusy] = useState(false);
  const run = async (what: () => Promise<unknown>) => {
    setBusy(true);
    try {
      await what();
      return true;
    } catch (e) {
      toast({ kind: "error", title: failed, body: e instanceof Error ? e.message : String(e) });
      return false;
    } finally {
      await mutate(CHANNELS);
      setBusy(false);
    }
  };
  return { busy, run };
}

/** A sheet with its form: the fields, and Cancelar and `yes` under them. */
function Sheet({
  title,
  sub,
  yes,
  kind = "p",
  disabled,
  onClose,
  onYes,
  children,
}: {
  title: string;
  sub?: string;
  yes: string;
  kind?: "p" | "d";
  disabled?: boolean;
  onClose: () => void;
  onYes: () => void;
  children?: ReactNode;
}) {
  const t = useT();
  return (
    <Dialog open onClose={onClose} title={title} description={sub} closeLabel={t.settings.close} className={sheet}>
      <form
        onSubmit={(e: FormEvent) => {
          e.preventDefault();
          onYes();
        }}
        className="flex flex-col gap-4"
      >
        {children}
        <div className="flex flex-col-reverse gap-2 sm:flex-row sm:justify-end">
          <button type="button" className={btn()} onClick={onClose}>
            {t.web.cancel}
          </button>
          <button type="submit" className={btn(kind)} disabled={disabled}>
            {yes}
          </button>
        </div>
      </form>
    </Dialog>
  );
}

/**
 * «Nuevo canal», or `channel` as it is now to change it: its icon (tapped, «Elegir un ícono»), its
 * name, what it is for and its colour, as the person does it in the terminal. The server keeps the
 * name as written; the key a new one gets never changes.
 */
export function ChannelSheet({
  channel,
  onClose,
  onMade,
}: {
  channel?: Channel;
  onClose: () => void;
  onMade?: (key: string) => void;
}) {
  const w = useT().web;
  const { busy, run } = useChannelAct();
  const [name, setName] = useState(channel?.name ?? "");
  const [purpose, setPurpose] = useState(channel?.purpose ?? "");
  const [icon, setIcon] = useState(channel?.icon ?? "hash");
  const [color, setColor] = useState<string | null>(channel ? (channel.color ?? null) : COLORS[0]);
  const [picking, setPicking] = useState(false);
  const save = async () => {
    // The purpose is one line on the server.
    const c = { name: name.trim(), purpose: purpose.replace(/\s+/g, " ").trim(), icon };
    let made = channel?.key ?? "";
    const ok = await run(async () => {
      if (channel) await editChannel(channel.key, { ...c, color });
      else made = (await createChannel({ ...c, color: color ?? COLORS[0] })).key;
    });
    if (!ok) return;
    onClose();
    onMade?.(made);
  };
  return (
    <Sheet
      title={channel ? w.menu.edit : w.newChannel}
      sub={channel ? undefined : w.newChannelSub}
      yes={channel ? w.menu.save : w.create}
      disabled={busy || !name.trim()}
      onClose={onClose}
      onYes={() => void save()}
    >
      <button
        type="button"
        aria-label={w.pickIcon}
        aria-expanded={picking}
        onClick={() => setPicking((p) => !p)}
        className={cn("self-center rounded-[22px] transition-opacity hover:opacity-85", focus)}
      >
        <ChannelIcon icon={icon} color={color} className="size-[76px] rounded-[22px]" size="size-9" />
      </button>
      {picking && (
        <fieldset>
          <legend className="mb-2 text-sm font-medium">{w.pickIcon}</legend>
          <div className="grid grid-cols-7 gap-1.5">
            {Object.entries(ICONS).map(([k, Icon]) => (
              <button
                key={k}
                type="button"
                aria-label={w.icons[k] ?? k}
                aria-pressed={icon === k}
                onClick={() => {
                  setIcon(k);
                  setPicking(false);
                }}
                className={cn(
                  "grid aspect-square place-items-center rounded-[10px]",
                  icon === k ? cn("ch-tile", colorClass(color)) : "text-ink2 transition-colors hover:bg-hover",
                  focus,
                )}
              >
                <Icon className="size-5" strokeWidth={1.7} />
              </button>
            ))}
          </div>
        </fieldset>
      )}
      <div className="flex flex-col gap-1.5">
        <Label htmlFor="channel-name">{w.newName}</Label>
        <Input
          id="channel-name"
          value={name}
          onChange={(e) => setName(e.target.value)}
          placeholder={w.newNameExample}
          maxLength={60}
          autoComplete="off"
          required
        />
      </div>
      <div className="flex flex-col gap-1.5">
        <Label htmlFor="channel-purpose">{w.newPurpose}</Label>
        <Textarea
          id="channel-purpose"
          value={purpose}
          onChange={(e) => setPurpose(e.target.value)}
          placeholder={w.newPurposeExample}
          maxLength={300}
          rows={3}
          className="font-sans"
        />
      </div>
      <fieldset>
        <legend className="mb-2 text-sm font-medium">{w.color}</legend>
        <div className="grid w-fit grid-cols-5 gap-3">
          {COLORS.map((k) => (
            <button
              key={k}
              type="button"
              aria-label={w.colors[k] ?? k}
              aria-pressed={color === k}
              onClick={() => setColor(k)}
              className={cn(
                "ch-dot size-9 rounded-full transition-transform hover:scale-110",
                colorClass(k),
                color === k && "ring-2 ring-[var(--ch)] ring-offset-2 ring-offset-card",
                focus,
              )}
            />
          ))}
        </div>
      </fieldset>
    </Sheet>
  );
}

/** How Clio works in the channel, in the person's words: she hears it with their next message. */
function InstructionsSheet({ channel, onClose }: { channel: Channel; onClose: () => void }) {
  const w = useT().web.menu;
  const { busy, run } = useChannelAct();
  const [text, setText] = useState(channel.instructions ?? "");
  const save = async () => {
    if (await run(() => editChannel(channel.key, { instructions: text }))) onClose();
  };
  return (
    <Sheet
      title={fill(w.instructionsOf, { name: channel.name })}
      sub={channel.drafted ? w.instructionsDraft : w.instructionsSub}
      yes={w.save}
      disabled={busy}
      onClose={onClose}
      onYes={() => void save()}
    >
      <Textarea
        aria-label={w.instructions}
        value={text}
        onChange={(e) => setText(e.target.value)}
        placeholder={w.instructionsExample}
        maxLength={4000}
        rows={9}
        className="font-sans"
      />
    </Sheet>
  );
}

/** The name of a new group, and the channel goes to it. */
function GroupSheet({ channel, onClose }: { channel: Channel; onClose: () => void }) {
  const w = useT().web.menu;
  const { busy, run } = useChannelAct();
  const [name, setName] = useState("");
  const move = async () => {
    if (await run(() => editChannel(channel.key, { group: name.trim() }))) onClose();
  };
  return (
    <Sheet
      title={fill(w.groupOf, { name: channel.name })}
      yes={w.groupMake}
      disabled={busy || !name.trim()}
      onClose={onClose}
      onYes={() => void move()}
    >
      <div className="flex flex-col gap-1.5">
        <Label htmlFor="channel-group">{w.groupName}</Label>
        <Input
          id="channel-group"
          value={name}
          onChange={(e) => setName(e.target.value)}
          placeholder={w.groupExample}
          maxLength={60}
          autoComplete="off"
        />
      </div>
    </Sheet>
  );
}

/** A line of a menu; null: a rule. With `sub` it opens those; `on`: the one chosen now, or not. */
type Item = { label: string; danger?: boolean; on?: boolean; go?: () => void; sub?: (Item | null)[] } | null;

/** The menu of `button`, under it or, a submenu (`side`), beside it: a native popover. */
function Panel({
  id,
  label,
  items,
  button,
  panel,
  side,
  disabled,
  onOpen,
  onPick,
}: {
  id: string;
  label: string;
  items: Item[];
  button: () => HTMLElement | null | undefined;
  panel: RefObject<HTMLDivElement | null>;
  side?: boolean;
  disabled?: boolean;
  onOpen?: (open: boolean) => void;
  onPick: () => void;
}) {
  const [at, setAt] = useState<{ left: number; top: number } | null>(null);
  const sub = useRef<HTMLDivElement>(null);
  const place = () => {
    const b = button()?.getBoundingClientRect();
    const m = panel.current?.getBoundingClientRect();
    if (!b || !m) return;
    const room = (v: number, size: number, all: number) => Math.max(8, Math.min(v, all - size - 8));
    setAt({
      left: room(side ? b.right + 4 : b.left, m.width, window.innerWidth),
      top: room(side ? b.top - 7 : b.bottom + 4, m.height, window.innerHeight),
    });
    panel.current?.querySelector("button")?.focus();
  };
  const step = (by: number) => {
    const all = [...(panel.current?.querySelectorAll<HTMLButtonElement>(":scope > button") ?? [])];
    const n = all.indexOf(document.activeElement as HTMLButtonElement);
    all[(n + by + all.length) % all.length]?.focus();
  };
  return (
    <div
      ref={panel}
      id={id}
      popover="auto"
      role="menu"
      aria-label={label}
      style={at ?? undefined}
      onToggle={(e) => {
        // React hands a menu its submenu's too.
        if (e.target !== e.currentTarget) return;
        if (e.newState === "open") place();
        else setAt(null);
        onOpen?.(e.newState === "open");
      }}
      onKeyDown={(e) => {
        // A submenu is inside its menu: each takes only its own keys.
        e.stopPropagation();
        if (e.key === "ArrowDown") step(1);
        else if (e.key === "ArrowUp") step(-1);
        else if (e.key === "ArrowLeft" && side) {
          panel.current?.hidePopover();
          button()?.focus();
        } else if (e.key === "ArrowRight" && document.activeElement?.hasAttribute("popovertarget"))
          sub.current?.togglePopover(true);
        else return;
        e.preventDefault();
      }}
      className={cn(
        "fixed inset-auto m-0 max-h-[calc(100dvh-16px)] max-w-72 min-w-52 overflow-y-auto rounded-2xl border bg-bubble p-1.5 text-foreground shadow-[0_10px_34px_var(--shade)]",
        !at && "opacity-0",
      )}
    >
      {items.map((it, n) =>
        it ? (
          <Fragment key={n}>
            <button
              type="button"
              role={it.on === undefined ? "menuitem" : "menuitemradio"}
              aria-checked={it.on}
              aria-haspopup={it.sub && "menu"}
              disabled={disabled}
              popoverTarget={it.sub && `${id}-sub`}
              popoverTargetAction="show"
              // The mouse opens a submenu by passing over it, and closes it over another line.
              onPointerEnter={(e) => {
                if (e.pointerType !== "mouse") return;
                sub.current?.togglePopover(!!it.sub);
                e.currentTarget.focus();
              }}
              onClick={() => {
                if (it.sub) return;
                onPick();
                it.go?.();
              }}
              className={cn(
                "flex w-full items-center gap-3 rounded-lg px-2.5 py-2.5 text-left text-[14.5px] md:py-1.5",
                press,
                it.danger && "text-seal hover:bg-seal/12",
              )}
            >
              <span className="min-w-0 flex-1 truncate">{it.label}</span>
              {it.on && <Check className="size-4 shrink-0" strokeWidth={2} aria-hidden="true" />}
              {it.sub && <ChevronRight className="size-4 shrink-0 text-ink2" strokeWidth={1.7} aria-hidden="true" />}
            </button>
            {it.sub && (
              <Panel
                id={`${id}-sub`}
                label={it.label}
                items={it.sub}
                button={() => panel.current?.querySelector<HTMLElement>(":scope > [popovertarget]")}
                panel={sub}
                side
                disabled={disabled}
                onPick={onPick}
              />
            )}
          </Fragment>
        ) : (
          <hr key={n} className="mx-2.5 my-1.5" />
        ),
      )}
    </div>
  );
}

/** A «⋯» (or what `children` draw) and its menu, of one submenu at most. */
export function Menu({
  label,
  items,
  disabled,
  panel,
  className,
  children,
}: {
  label: string;
  items: Item[];
  disabled?: boolean;
  panel?: RefObject<HTMLDivElement | null>;
  className?: string;
  children?: ReactNode;
}) {
  const id = useId();
  const own = useRef<HTMLDivElement>(null);
  const ref = panel ?? own;
  const button = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);
  return (
    <>
      <button
        ref={button}
        type="button"
        popoverTarget={id}
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={label}
        className={cn("grid size-9 shrink-0 place-items-center rounded-lg text-ink2 md:size-7", press, className)}
      >
        {children ?? <Ellipsis className="size-[18px]" strokeWidth={1.7} />}
      </button>
      <Panel
        id={id}
        label={label}
        items={items}
        button={() => button.current}
        panel={ref}
        disabled={disabled}
        onOpen={setOpen}
        onPick={() => ref.current?.hidePopover()}
      />
    </>
  );
}

/**
 * What the person does to a channel, from its «⋯» (or the right button on its row, with `menu`).
 * The main chat is only marked as not read.
 */
export function ChannelMenu({
  c,
  onReorder,
  menu,
  className,
}: {
  c: Channel;
  onReorder?: () => void;
  menu?: RefObject<HTMLDivElement | null>;
  className?: string;
}) {
  const w = useT().web.menu;
  const { busy, run } = useChannelAct();
  const { channel, setChannel } = useUi();
  const [sheetOf, setSheet] = useState<"edit" | "instructions" | "group" | "delete" | null>(null);
  const done = () => setSheet(null);
  const leave = () => channel === c.key && setChannel(MAIN);

  // A group of only archived channels is not listed, so it is not offered either.
  const near = (useChannels().data?.channels ?? []).filter((x) => !x.archived || x.key === c.key);
  const groups = [...new Set(near.flatMap((x) => x.group ?? []))];
  const move = (group: string | null) => void run(() => editChannel(c.key, { group }));
  const toNew = () => setSheet("group");

  const items: Item[] = [
    ...(c.unread || c.last_ms === null ? [] : [{ label: w.unread, go: () => void run(() => actOn(c.key, "unread")) }]),
    ...(c.main
      ? []
      : [
          { label: w.edit, go: () => setSheet("edit") },
          { label: w.instructions, go: () => setSheet("instructions") },
          groups.length
            ? {
                label: w.group,
                sub: [
                  ...groups.map((g) => ({ label: g, on: c.group === g, go: () => move(g) })),
                  null,
                  { label: w.groupNew, go: toNew },
                  ...(c.group ? [{ label: w.groupOut, go: () => move(null) }] : []),
                ],
              }
            : { label: w.group, go: toNew },
          ...(onReorder && !c.archived ? [{ label: w.reorder, go: onReorder }] : []),
          null,
          {
            label: c.archived ? w.unarchive : w.archive,
            go: () =>
              void run(async () => {
                await actOn(c.key, c.archived ? "unarchive" : "archive");
                if (!c.archived) leave();
              }),
          },
          { label: w.remove, go: () => setSheet("delete"), danger: true },
        ]),
  ];
  if (!items.length) return null;

  return (
    <>
      <Menu label={fill(w.of, { name: c.name })} items={items} disabled={busy} panel={menu} className={className} />
      {sheetOf === "edit" && <ChannelSheet channel={c} onClose={done} />}
      {sheetOf === "instructions" && <InstructionsSheet channel={c} onClose={done} />}
      {sheetOf === "group" && <GroupSheet channel={c} onClose={done} />}
      {sheetOf === "delete" && (
        <Sheet
          title={fill(w.removeOf, { name: c.name })}
          sub={w.removeSub}
          yes={w.remove}
          kind="d"
          disabled={busy}
          onClose={done}
          onYes={() =>
            void run(() => actOn(c.key, "delete")).then((ok) => {
              if (!ok) return;
              leave();
              done();
            })
          }
        />
      )}
    </>
  );
}
