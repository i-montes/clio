"""Drives `clio` (the Pi harness: the chat, with the sessions a key away) inside a real pseudo-terminal and
prints a JSON verdict. Stdlib only. Linux only (it reads /proc).

usage: python3 -I pty_chat_driver.py SCENARIO CONFIG_JSON
SCENARIO: new_chat | abort | steer | reopen | sigkill | hangup | sigterm | one_turn | reopen_turn |
    stopped | onward | review | approve | subagents | subagents_esc | …

The terminal stream is a diff and is not parsed. In a debug build `clio` writes the text of every
frame to the file named by CLIO_TUI_SCREEN_DUMP: that is what the waits read. Every wait is
bounded, and a global alarm kills everything so a test run can never hang.
"""

import fcntl
import json
import os
import pty
import select
import signal
import struct
import sys
import termios
import time

START = time.time()

scenario = sys.argv[1]
cfg = json.loads(sys.argv[2])
ENTER, ESC, CTRL_D, CTRL_C, CTRL_S = b"\r", b"\x1b", b"\x04", b"\x03", b"\x13"
# What the screen shows when the chat waits for a message, and while a turn runs.
# Clio's own words the driver waits for; a test in another language gives its own (cfg "words").
W = {
    "new": "new session",
    "welcome": "How can I help?",
    "idle": "Enter send",
    "busy": ["working", "starting"],
    # The card of what was set aside: the composer's empty line says how it is answered.
    "box": "answer the card",
    "waiting": "waiting for approval",
    "approvals_turn": "turn started by the approvals",
}
W.update(cfg.get("words", {}))
IDLE, BUSY = W["idle"], W["busy"]
# The sessions drawer is open.
DRAWER = "n new"
CHILDREN = []
RAW = b""


def on_alarm(*_):
    for pid in CHILDREN:
        try:
            os.kill(pid, signal.SIGKILL)
        except OSError:
            pass
    print(json.dumps({"timeout": True, "screen": screen()}), flush=True)
    os._exit(3)


signal.signal(signal.SIGALRM, on_alarm)
signal.alarm(170)


def screen():
    try:
        with open(cfg["dump"]) as f:
            return f.read()
    except OSError:
        return ""


def spawn(args=("--new",)):
    # `--new`: most scenarios start on a new session; `clio` alone reopens the last one.
    # The trace: what `clio` read from the terminal, handled and drew (debug builds), which a key
    # that never showed prints the end of.
    env = dict(cfg["env"], CLIO_TUI_SCREEN_DUMP=cfg["dump"], CLIO_TUI_TRACE=cfg["dump"] + ".trace")
    for f in (cfg["dump"], cfg["dump"] + ".trace"):
        try:
            os.unlink(f)
        except OSError:
            pass
    pid, fd = pty.fork()
    if pid == 0:
        fcntl.ioctl(0, termios.TIOCSWINSZ, struct.pack("HHHH", 32, 110, 0, 0))
        os.chdir(cfg["cwd"])
        os.execve(cfg["clio"], ["clio", *args], env)
    CHILDREN.append(pid)
    return pid, fd


def pump(fd, secs=0.1):
    global RAW
    r, _, _ = select.select([fd], [], [], secs)
    if r:
        try:
            d = os.read(fd, 65536)
        except OSError:
            return
        RAW += d


def wait_screen(fd, text, timeout=45.0, absent=None):
    """True when the screen shows `text` (and none of `absent`) within the timeout. With an
    approval question open, the chat may have jumped to what it asks, past `text`: then it is
    looked for above too (`look_above`), so no wait relies on text staying on screen."""
    end = time.time() + timeout
    looked = 0.0
    gone_ = [absent] if isinstance(absent, str) else (absent or [])
    while time.time() < end:
        s = screen()
        if text in s and not any(a in s for a in gone_):
            return True
        if (
            not gone_
            and W["box"] in s
            and text not in W["box"]
            and time.time() - looked >= 2
        ):
            if look_above(fd, text):
                return True
            looked = time.time()
        pump(fd)
    return False


def look_above(fd, text):
    """PgUp (it moves the chat under a question and answers nothing) until `text` shows or the
    chat's top; then PgDn as many times, back where it was."""
    ups, found, prev = 0, False, screen()
    while ups < 40:
        send(fd, b"\x1b[5~")  # PageUp
        pump(fd, 0.2)
        ups += 1
        cur = screen()
        if text in cur:
            found = True
            break
        if cur == prev:
            break
        prev = cur
    for _ in range(ups):
        send(fd, b"\x1b[6~")  # PageDown
    pump(fd, 0.3)
    return found


# Kept for the scenarios that name it: every wait looks above now.
seen_above = wait_screen


def send(fd, data):
    os.write(fd, data)
    time.sleep(0.15)


def type_text(fd, s):
    for ch in s:
        os.write(fd, ch.encode())
        time.sleep(0.01)


def answer_card(fd, answer):
    """Answers the chat's card as the person does: a message that is exactly `answer` (`y`, `n`,
    a number), begun once the card's quiet second is over."""
    time.sleep(1.5)
    type_text(fd, answer)
    send(fd, ENTER)


def alive(pid):
    try:
        done, _ = os.waitpid(pid, os.WNOHANG)
        return done == 0
    except ChildProcessError:
        return False


def wait_exit(fd, pid, timeout=30.0):
    end = time.time() + timeout
    while time.time() < end:
        try:
            done, st = os.waitpid(pid, os.WNOHANG)
        except ChildProcessError:
            return None
        if done:
            return os.waitstatus_to_exitcode(st)
        pump(fd)
    os.kill(pid, signal.SIGKILL)
    os.waitpid(pid, 0)
    return "timeout"


def pi_procs():
    """Pi and toolhost processes that belong to this test's temporary folder."""
    out = []
    for d in os.listdir("/proc"):
        if not d.isdigit():
            continue
        try:
            cmd = open(f"/proc/{d}/cmdline", "rb").read().replace(b"\0", b" ").decode("utf8", "replace")
            env = open(f"/proc/{d}/environ", "rb").read().decode("utf8", "replace")
        except OSError:
            continue
        # Pi renames its own process, so it is known by the folder it was given. A `clio
        # close-session` counts too: until its own Pi starts it is the only one left.
        mine = cfg["root"] in env
        if mine and ("toolhost" in cmd or "close-session" in cmd or "PI_CODING_AGENT_DIR=" in env):
            # The program by its name, not its folder: a long checkout's path would push its
            # words (` toolhost `) past the cut.
            prog, _, args = cmd.partition(" ")
            out.append((int(d), f"{os.path.basename(prog)} {args}"[:90]))
    return out


def gone(timeout=20.0):
    end = time.time() + timeout
    clear = 0
    while time.time() < end:
        # Twice in a row: a process that is changing its program (`exec`) has no environment to read.
        clear = 0 if pi_procs() else clear + 1
        if clear == 2:
            return True
        time.sleep(0.2)
    return False


def page_state(change):
    """Changes the channel's state file as the page's server does, under its folder's lock: the chat
    reads it every second, and would set aside one half written."""
    with open(os.path.join(os.path.dirname(cfg["state"]), ".lock"), "a") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)
        with open(cfg["state"]) as f:
            state = json.load(f)
        state.update(change)
        with open(cfg["state"], "w") as f:
            json.dump(state, f)


def open_new_chat(fd):
    """`clio` opens on a new session with the keys in the chat: nothing to press. The session (a
    run, Pi) starts with its first message."""
    return wait_screen(fd, W["new"]) and wait_screen(fd, W["welcome"], 30)


def idle(fd, timeout=30):
    return wait_screen(fd, IDLE, timeout, absent=BUSY)


def open_drawer(fd):
    # Not before the first frame: until `clio` puts the terminal in raw mode, Ctrl-S is XOFF.
    wait_screen(fd, "clio", 30)
    send(fd, CTRL_S)
    return wait_screen(fd, DRAWER, 15)


def where(fd):
    """Where the last `clio` started is, for a key that never showed: each thread's state, what
    the kernel has it wait on and the system call it is in (number and first argument; x86-64:
    0 is read, 232 epoll_wait), how many typed bytes the terminal holds that nobody read yet, its
    mode, every other process that has it open, and the end of clio's trace (what it read from
    the terminal, handled and drew). Together they say where the key stopped."""
    pid, threads = CHILDREN[-1], {}
    try:
        tasks, attrs = sorted(os.listdir(f"/proc/{pid}/task")), termios.tcgetattr(fd)
        tty = os.readlink(f"/proc/{pid}/fd/0")
    except (OSError, termios.error) as e:
        return {"seconds": round(time.time() - START, 1), "gone": str(e)}
    for t in tasks:
        try:
            comm = open(f"/proc/{pid}/task/{t}/comm").read().strip()
            state = open(f"/proc/{pid}/task/{t}/stat").read().rsplit(")", 1)[1].split()[0]
            wchan = open(f"/proc/{pid}/task/{t}/wchan").read().strip()
            call = " ".join(open(f"/proc/{pid}/task/{t}/syscall").read().split()[:2])
        except OSError:
            continue
        threads[f"{t} {comm}"] = f"{state} {wchan} (syscall {call})"
    try:
        tfd = os.open(tty, os.O_RDONLY | os.O_NOCTTY | os.O_NONBLOCK)
        try:
            unread = struct.unpack("i", fcntl.ioctl(tfd, termios.FIONREAD, b"\0" * 4))[0]
        finally:
            os.close(tfd)
    except OSError as e:
        unread = str(e)
    others = {}
    for d in os.listdir("/proc"):
        if not d.isdigit() or int(d) == pid:
            continue
        try:
            fds = [n for n in os.listdir(f"/proc/{d}/fd") if os.readlink(f"/proc/{d}/fd/{n}") == tty]
            if fds:
                cmd = open(f"/proc/{d}/cmdline", "rb").read().replace(b"\0", b" ")[:100].decode("utf8", "replace")
                others[d] = f"{cmd} (fds {','.join(fds)}; {open(f'/proc/{d}/wchan').read().strip()})"
        except OSError:
            continue
    try:
        with open(cfg["dump"] + ".trace") as f:
            trace = f.read().splitlines()[-40:]
    except OSError:
        trace = []
    cc = [c if isinstance(c, int) else ord(c) for c in (attrs[6][termios.VMIN], attrs[6][termios.VTIME])]
    return {
        "seconds": round(time.time() - START, 1),
        "threads": threads,
        "icanon": bool(attrs[3] & termios.ICANON),
        "echo": bool(attrs[3] & termios.ECHO),
        "vmin_vtime": cc,
        "unread": unread,
        "others": others,
        "trace": trace,
    }


def ask(fd, text, answer, timeout=60):
    # Each key once the screen shows the ones before it (the TUI took them), and Enter only once
    # it shows them all: a key that is lost fails here, not later as a request without it.
    for i, ch in enumerate(text):
        os.write(fd, ch.encode())
        if not wait_screen(fd, text[: i + 1], 10):
            print(f"typed {text[: i + 1]!r} but the screen never showed it", file=sys.stderr)
            # In the verdict too, which a failing test prints (its stderr it does not).
            out["unshown"] = {"typed": text[: i + 1], "screen": screen(), "clio": where(fd)}
            return False
    send(fd, ENTER)
    return wait_screen(fd, answer, timeout) and idle(fd)


out = {}
# `wake_chat` reopens the conversation that exists: `clio` alone.
pid, fd = spawn(cfg["args"] if "args" in cfg else () if scenario == "wake_chat" else ("--new",))
if scenario == "new_chat":
    out["opened"] = open_new_chat(fd)
    # The sessions are a key away, and the same key puts them away again.
    out["selector"] = open_drawer(fd)
    # Nothing that cannot be opened is listed (the remote source is not built yet).
    out["no_remote_row"] = "remoto" not in screen()
    send(fd, CTRL_S)
    out["opened"] = out["opened"] and wait_screen(fd, "Type a message", 15, absent=DRAWER)
    out["nothing_before_the_first_message"] = len(pi_procs()) == 0
    out["answered"] = ask(fd, "hola", "hello from the fake model")
    out["procs_while_open"] = len(pi_procs())
    s = screen()
    out["user_line_shown"] = "hola" in s
    out["usage_bar"] = "↑" in s and "context" in s
    out["screen_after_answer"] = s
    send(fd, CTRL_D)
    out["debug_raw_events"] = wait_screen(fd, "Pi events (raw)", 10) and "MessageUpdate" in screen()
    send(fd, CTRL_D)
    send(fd, CTRL_S)  # the keys go to the list; the session stays open
    out["back_in_selector"] = wait_screen(fd, DRAWER, 15, absent="Pi events")
    out["listed_again"] = wait_screen(fd, "hola", 15) and wait_screen(fd, "now", 15)
    send(fd, b"g")  # "new session": the session before it closes
    send(fd, ENTER)
    out["procs_after_leaving"] = gone(20)
    open_drawer(fd)
    send(fd, b"q")
    out["code"] = wait_exit(fd, pid)
    out["procs_after_quit"] = 0 if gone(15) else len(pi_procs())
elif scenario == "abort":
    out["opened"] = open_new_chat(fd)
    type_text(fd, "algo lento")
    send(fd, ENTER)
    out["working"] = wait_screen(fd, "working", 30)
    time.sleep(1.0)
    if "page" in cfg:
        # The page's stop, as its server leaves it (`web::chat::stop`), in the channel's state.
        with open(cfg["page"]) as f:
            state = json.load(f)
        state["stop"] = state["next_turn"] - 1
        with open(cfg["page"] + ".new", "w") as f:
            json.dump(state, f)
        os.rename(cfg["page"] + ".new", cfg["page"])
    else:
        send(fd, ESC)
    out["aborting_shown"] = wait_screen(fd, "aborting", 10) or IDLE in screen()
    out["idle_again"] = idle(fd)
    out["slow_text_absent"] = "never shown" not in screen()
    out["next_turn_answered"] = ask(fd, "otra vez", "answer after the abort")
    time.sleep(0.5)
    send(fd, CTRL_C)  # idle: Ctrl-C leaves
    out["code"] = wait_exit(fd, pid)
    out["procs_after_quit"] = 0 if gone(15) else len(pi_procs())
elif scenario == "steer":
    out["opened"] = open_new_chat(fd)
    type_text(fd, "escribe un archivo")
    send(fd, ENTER)
    out["working"] = wait_screen(fd, "working", 30)
    type_text(fd, "mejor en minúsculas")
    send(fd, ENTER)
    out["steer_sent"] = wait_screen(fd, "message sent to the agent", 15)
    out["tool_line"] = wait_screen(fd, "probar", 30)
    out["final"] = wait_screen(fd, "done after the steer", 60) and idle(fd)
    out["tool_ok_with_duration"] = " s" in screen() or " ms" in screen()
    out["denied_line"] = wait_screen(fd, "negado", 10)
    out["taint_hidden"] = "externo" not in screen()
    time.sleep(0.5)
    send(fd, CTRL_C)  # idle: Ctrl-C leaves
    out["code"] = wait_exit(fd, pid)
    out["procs_after_quit"] = 0 if gone(15) else len(pi_procs())
elif scenario == "masked":
    # The model reads a file that holds two keys: the chat says they were struck out.
    out["opened"] = open_new_chat(fd)
    type_text(fd, "lee las llaves")
    send(fd, ENTER)
    out["final"] = wait_screen(fd, "sin ver los valores", 60) and idle(fd)
    out["note"] = wait_screen(fd, "redacted 2 key-shaped values", 15)
    out["keys_not_shown"] = "ghp_" not in screen() and "AKIA" not in screen()
    time.sleep(0.5)
    send(fd, CTRL_C)  # idle: Ctrl-C leaves
    out["code"] = wait_exit(fd, pid)
    out["procs_after_quit"] = 0 if gone(15) else len(pi_procs())
elif scenario == "reopen":
    out["opened"] = open_new_chat(fd)
    out["answered"] = ask(fd, "primera pregunta", "first answer")
    send(fd, CTRL_C)  # idle: Ctrl-C leaves cleanly
    out["code1"] = wait_exit(fd, pid)
    out["procs_after_first"] = 0 if gone(15) else len(pi_procs())
    # `clio` alone reopens the last conversation: its history, with no key pressed.
    pid, fd = spawn(())
    out["row_listed"] = wait_screen(fd, "primera pregunta", 30)
    out["reopened"] = wait_screen(fd, "first answer", 60) and idle(fd, 60)
    s = screen()
    out["history_user"] = "primera pregunta" in s
    out["history_answer"] = "first answer" in s
    out["answered_again"] = ask(fd, "segunda pregunta", "second answer")
    out["history_still_there"] = "first answer" in screen()
    time.sleep(0.5)
    send(fd, CTRL_C)  # idle: Ctrl-C leaves
    out["code2"] = wait_exit(fd, pid)
    out["procs_after_quit"] = 0 if gone(15) else len(pi_procs())
elif scenario == "rewind":
    # Two turns; Esc twice lists the person's messages; Enter on the newest takes the
    # conversation back to before it, its text in the composer; a new message goes from there;
    # reopened, the history is that branch.
    out["opened"] = open_new_chat(fd)
    out["first"] = ask(fd, "primera pregunta", "first answer")
    out["second"] = ask(fd, "segunda pregunta", "second answer")
    send(fd, ESC)
    out["hint"] = wait_screen(fd, "Esc again", 10)
    send(fd, ESC)
    out["listed"] = wait_screen(fd, "Enter: back to before it", 20)
    send(fd, ENTER)
    out["went_back"] = wait_screen(fd, "back to before that message", 30, absent="second answer")
    s = screen()
    out["first_kept"] = "first answer" in s
    out["text_in_composer"] = "segunda pregunta" in s
    if not out["went_back"]:
        out["screen"] = s
    send(fd, b"\x15")  # Ctrl-U: the composer is empty again
    out["third"] = ask(fd, "otra pregunta", "third answer")
    time.sleep(0.5)
    send(fd, CTRL_C)  # idle: Ctrl-C leaves
    out["code1"] = wait_exit(fd, pid)
    pid, fd = spawn(())
    out["reopened"] = wait_screen(fd, "third answer", 60) and idle(fd, 60)
    s = screen()
    out["branch_history"] = "first answer" in s and "second answer" not in s
    if not out["branch_history"]:
        out["screen"] = s
    send(fd, CTRL_C)
    out["code2"] = wait_exit(fd, pid)
    out["procs_after_quit"] = 0 if gone(15) else len(pi_procs())
elif scenario == "rewind_files":
    # Host mode, each turn writes a file: Esc twice, the newest message says a file changed since
    # it, and going back with the files restores it as it was before that message.
    out["opened"] = open_new_chat(fd)
    out["first"] = ask(fd, "primera pregunta", "first answer")
    out["second"] = ask(fd, "segunda pregunta", "second answer")
    send(fd, ESC)
    send(fd, ESC)
    out["counted"] = wait_screen(fd, "Enter: back to before it", 20) and "1 file" in screen()
    send(fd, ENTER)
    out["asked"] = wait_screen(fd, "go back and restore 1 file", 10)
    send(fd, ENTER)
    out["went_back"] = wait_screen(fd, "back to before that message", 30)
    out["restored_said"] = wait_screen(fd, "restored", 10)
    if not (out["went_back"] and out["restored_said"]):
        out["screen"] = screen()
    send(fd, ESC)  # the box of what was undone
    time.sleep(0.5)
    send(fd, CTRL_C)
    out["code"] = wait_exit(fd, pid)
    out["procs_after_quit"] = 0 if gone(15) else len(pi_procs())
elif scenario == "drawer_reopen":
    # The same session, opened from the drawer: `clio --new`, Ctrl-S, its row, Enter.
    out["opened"] = open_new_chat(fd)
    out["answered"] = ask(fd, "primera pregunta", "first answer")
    send(fd, CTRL_C)  # idle: Ctrl-C leaves cleanly
    out["code1"] = wait_exit(fd, pid)
    out["procs_after_first"] = 0 if gone(15) else len(pi_procs())
    pid, fd = spawn()
    out["selector"] = open_drawer(fd)
    out["row_listed"] = wait_screen(fd, "primera pregunta", 20)
    send(fd, b"j")  # first row is "new session"
    send(fd, ENTER)
    out["reopened"] = wait_screen(fd, "first answer", 60) and idle(fd, 60)
    s = screen()
    out["history_user"] = "primera pregunta" in s
    out["history_answer"] = "first answer" in s
    out["answered_again"] = ask(fd, "segunda pregunta", "second answer")
    out["history_still_there"] = "first answer" in screen()
    time.sleep(0.5)
    send(fd, CTRL_C)  # idle: Ctrl-C leaves
    out["code2"] = wait_exit(fd, pid)
    out["procs_after_quit"] = 0 if gone(15) else len(pi_procs())
elif scenario == "one_turn":
    # A new session, one turn (cfg "ask" / "answer"), and leave.
    # cfg "args": what `clio` starts with; a channel opens with no welcome.
    out["opened"] = wait_screen(fd, "contador", 30) if "args" in cfg else open_new_chat(fd)
    # cfg "before_typing": a file a child of clio makes once it runs; the keys wait for it.
    if cfg.get("before_typing"):
        end = time.time() + 30
        while not os.path.exists(cfg["before_typing"]) and time.time() < end:
            pump(fd)
        out["child_ran"] = os.path.exists(cfg["before_typing"])
    out["answered"] = ask(fd, cfg["ask"], cfg["answer"])
    if not out["answered"]:
        out["screen"] = screen()
    send(fd, CTRL_C)
    out["code"] = wait_exit(fd, pid)
    out["procs_after_quit"] = 0 if gone(15) else len(pi_procs())
elif scenario == "skill_now":
    # A turn (cfg "ask" / "answer"); then a skill appears in Clio's live skills folder (cfg
    # "skill": its folder, "md": its SKILL.md), as registering one puts it there; the next
    # message in the same session (cfg "ask2" / "answer2"); the checklist (cfg "item") still shown.
    out["opened"] = open_new_chat(fd)
    out["answered"] = ask(fd, cfg["ask"], cfg["answer"])
    os.makedirs(cfg["skill"])
    with open(os.path.join(cfg["skill"], "SKILL.md"), "w") as f:
        f.write(cfg["md"])
    out["answered2"] = ask(fd, cfg["ask2"], cfg["answer2"])
    out["checklist"] = cfg["item"] in screen()
    # A third message, with nothing changed since (cfg "ask3" / "answer3").
    out["answered3"] = ask(fd, cfg["ask3"], cfg["answer3"])
    if not out["answered2"] or not out["checklist"] or not out["answered3"]:
        out["screen"] = screen()
    time.sleep(0.5)
    send(fd, CTRL_C)  # idle: Ctrl-C leaves
    out["code"] = wait_exit(fd, pid)
    out["procs_after_quit"] = 0 if gone(15) else len(pi_procs())
elif scenario == "skill_reload_fails":
    # As "skill_now", but Pi cannot load the guard again (cfg "break": a folder whose files are
    # spoilt in place, as Pi's jail holds them by inode): the chat says so (cfg "error") and the message (cfg "ask2") is in the composer
    # only, Ctrl-U takes it away.
    out["opened"] = open_new_chat(fd)
    out["answered"] = ask(fd, cfg["ask"], cfg["answer"])
    os.makedirs(cfg["skill"])
    with open(os.path.join(cfg["skill"], "SKILL.md"), "w") as f:
        f.write(cfg["md"])
    for n in os.listdir(cfg["break"]):
        with open(os.path.join(cfg["break"], n), "w") as f:
            f.write("spoilt\n")
    type_text(fd, cfg["ask2"])
    send(fd, ENTER)
    out["said"] = wait_screen(fd, cfg["error"], 60) and cfg["ask2"] in screen()
    send(fd, b"\x15")  # Ctrl-U: the composer is empty again
    out["unsent"] = wait_screen(fd, cfg["error"], 10, absent=cfg["ask2"]) and screen().count(cfg["error"]) == 1
    # Pi is gone: a new message stays in the composer until the conversation is opened again.
    type_text(fd, cfg["ask3"])
    send(fd, ENTER)
    out["held"] = wait_screen(fd, cfg["held"], 10) and cfg["ask3"] in screen()
    # As the chat says: its row in the drawer opens it again, the composer's text kept, and it goes.
    send(fd, CTRL_S)
    out["drawer"] = wait_screen(fd, DRAWER, 15)
    send(fd, b"j")
    send(fd, ENTER)
    out["reopened"] = wait_screen(fd, IDLE, 60, absent=DRAWER) and idle(fd, 60) and cfg["ask3"] in screen()
    send(fd, ENTER)
    out["answered3"] = wait_screen(fd, cfg["answer3"], 60) and idle(fd)
    if not all(out.get(k) for k in ("said", "unsent", "held", "reopened", "answered3")):
        out["screen"] = screen()
    send(fd, CTRL_C)
    out["code"] = wait_exit(fd, pid)
    out["procs_after_quit"] = 0 if gone(15) else len(pi_procs())
elif scenario == "shift_enter":
    # A terminal that tells keys apart sends Shift+Enter as `CSI 13;2u`: a new line, not a send.
    out["opened"] = open_new_chat(fd)
    type_text(fd, "uno")
    send(fd, b"\x1b[13;2u")
    type_text(fd, "dos")
    out["two_lines"] = wait_screen(fd, "dos", 10)
    send(fd, ENTER)
    out["answered"] = wait_screen(fd, cfg["answer"], 60) and idle(fd)
    if not out["answered"]:
        out["screen"] = screen()
    send(fd, CTRL_C)
    out["code"] = wait_exit(fd, pid)
elif scenario == "reopen_turn":
    # Reopen the session listed as cfg "row" (the first after "new session") for one more turn.
    out["selector"] = open_drawer(fd)
    out["row_listed"] = wait_screen(fd, cfg["row"], 20)
    send(fd, b"j")
    send(fd, ENTER)
    out["reopened"] = wait_screen(fd, IDLE, 60, absent=DRAWER) and idle(fd, 60)
    out["answered"] = ask(fd, cfg["ask"], cfg["answer"])
    if not out["answered"]:
        out["screen"] = screen()
    time.sleep(0.5)
    send(fd, CTRL_C)  # idle: Ctrl-C leaves
    out["code"] = wait_exit(fd, pid)
    out["procs_after_quit"] = 0 if gone(15) else len(pi_procs())
elif scenario == "stopped":
    # A turn a cap stops: the screen says which and what to say. The person leaves, reopens the
    # session with `clio` alone, and says it (cfg "ask"); the model answers (cfg "answer").
    out["opened"] = open_new_chat(fd)
    out["stopped"] = ask(fd, "mira app.py", "the task was stopped: ")
    out["cap_named"] = "limits.max_steps" in screen()
    if not out["stopped"] or not out["cap_named"]:
        out["screen"] = screen()
    send(fd, CTRL_C)  # idle: Ctrl-C leaves cleanly
    out["code1"] = wait_exit(fd, pid)
    pid, fd = spawn(())
    out["reopened"] = wait_screen(fd, "mira app.py", 60) and idle(fd, 60)
    out["answered"] = ask(fd, cfg["ask"], cfg["answer"])
    if not out["answered"]:
        out["screen"] = screen()
    time.sleep(0.5)
    send(fd, CTRL_C)  # idle: Ctrl-C leaves
    out["code"] = wait_exit(fd, pid)
    out["procs_after_quit"] = 0 if gone(15) else len(pi_procs())
elif scenario == "onward":
    # A turn that leaves the model's checklist open (cfg "ask" / "answer"): Clio goes on by
    # herself, three times at most, then says so; then leave.
    out["opened"] = open_new_chat(fd)
    out["answered"] = ask(fd, cfg["ask"], cfg["answer"], 60)
    out["third"] = wait_screen(fd, "(3 of 3)", 60)
    out["stopped"] = wait_screen(fd, cfg["stopped"], 30) and idle(fd)
    if not out["third"] or not out["stopped"]:
        out["screen"] = screen()
    time.sleep(0.5)
    send(fd, CTRL_C)  # idle: Ctrl-C leaves
    out["code"] = wait_exit(fd, pid)
    out["procs_after_quit"] = 0 if gone(15) else len(pi_procs())
elif scenario == "review":
    # A turn that writes a file, `/review`, its verdict on screen, and the turn the review starts
    # with its findings (cfg "fixed": what the model answers to them); then leave.
    out["opened"] = open_new_chat(fd)
    out["answered"] = ask(fd, "escribe out.txt", "wrote it")
    type_text(fd, "/review")
    send(fd, ENTER)
    out["reviewing"] = wait_screen(fd, "reviewing", 30)
    out["verdict"] = wait_screen(fd, "review: fails", 90)
    out["evidence"] = wait_screen(fd, "evidence: out.txt", 10)
    out["review_turn"] = wait_screen(fd, "turn started by the review", 30)
    out["fixed"] = wait_screen(fd, cfg["fixed"], 60) and idle(fd)
    if not out["fixed"]:
        out["screen"] = screen()
    time.sleep(0.5)
    send(fd, CTRL_C)  # idle: Ctrl-C leaves
    out["code"] = wait_exit(fd, pid)
    out["procs_after_quit"] = 0 if gone(15) else len(pi_procs())
elif scenario == "approve":
    # Host mode: a turn whose write is set aside (cfg "ask" / "answer"), the card Clio writes in
    # the chat once it is idle, approved (a `y` sent once its quiet second is over), and the turn
    # that approval starts (cfg "after": what the model answers in it); then leave.
    out["opened"] = open_new_chat(fd)
    out["answered"] = ask(fd, cfg["ask"], cfg["answer"])
    out["box"] = wait_screen(fd, W["box"], 30)
    # The status line's count comes from its own check, a moment after the card: read both.
    wait_screen(fd, W["waiting"], 10)
    out["box_text"] = screen()
    answer_card(fd, "y")
    out["approvals_turn"] = wait_screen(fd, W["approvals_turn"], 30)
    out["after"] = wait_screen(fd, cfg["after"], 60) and idle(fd)
    if not out["after"]:
        out["screen"] = screen()
    time.sleep(0.5)
    send(fd, CTRL_C)  # idle: Ctrl-C leaves
    out["code"] = wait_exit(fd, pid)
    out["procs_after_quit"] = 0 if gone(15) else len(pi_procs())
elif scenario == "token":
    # Host mode: a turn calls web search, whose catalog server is off waiting for its token (cfg
    # "ask" / "answer"); once the chat is idle its secret box asks for that token, the value
    # (cfg "key") is typed and Enter stores it; the note says the server is on, and the turn the
    # answer starts ends (cfg "after"); then leave. Another box (cfg "box", e.g. an ssh key's
    # passphrase) and another note (cfg "on") the same way.
    out["opened"] = open_new_chat(fd)
    out["answered"] = ask(fd, cfg["ask"], cfg["answer"])
    box = cfg.get("box", "Clio asks you to store the secret tavily-api-key")
    out["box"] = wait_screen(fd, box, 30)
    out["box_text"] = screen()
    time.sleep(1.5)  # the box hears its first key after a quiet second
    type_text(fd, cfg["key"])
    send(fd, ENTER)
    out["on"] = wait_screen(fd, cfg.get("on", "is on now"), 30)
    out["after"] = wait_screen(fd, cfg["after"], 60) and idle(fd)
    if not out["after"]:
        out["screen"] = screen()
    time.sleep(0.5)
    send(fd, CTRL_C)  # idle: Ctrl-C leaves
    out["code"] = wait_exit(fd, pid)
    out["procs_after_quit"] = 0 if gone(15) else len(pi_procs())
elif scenario == "word":
    # Host mode: the person's message (cfg "ask", answered with cfg "answer"); with cfg "steer",
    # more typed while its turn runs; with cfg "then", a second message (answered with cfg
    # "then_answer"); with cfg "approve", the turn's write is approved in its box
    # first and the turn that starts (answered with cfg "approve") is the one that proposes. A
    # turn proposes `github` of Clio's verified list; which box comes first once the chat is
    # idle: its key's (added on the person's word) or the proposal's. Then SIGTERM ends Clio.
    out["opened"] = open_new_chat(fd)
    if cfg.get("steer"):
        type_text(fd, cfg["ask"])
        send(fd, ENTER)
        out["working"] = wait_screen(fd, "working", 30)
        type_text(fd, cfg["steer"])
        send(fd, ENTER)
        out["steer_sent"] = wait_screen(fd, "message sent to the agent", 15)
        out["answered"] = wait_screen(fd, cfg["answer"], 60) and idle(fd)
    else:
        out["answered"] = ask(fd, cfg["ask"], cfg["answer"])
    if cfg.get("then"):
        out["then"] = ask(fd, cfg["then"], cfg["then_answer"])
    if cfg.get("approve"):
        out["write_box"] = wait_screen(fd, W["box"], 30)
        answer_card(fd, "y")
        # The approved server's own key, asked in its box (it always comes): declined.
        out["declined"] = wait_screen(fd, "Clio asks you to store the secret", 60)
        if out["declined"]:
            time.sleep(1.5)  # the box hears its first key after a quiet second
            send(fd, ESC)
        # Its note can wrap behind the next box: its first words.
        # The proposal it ends with opens its question at once, and the chat moves to it.
        out["approvals_turn"] = seen_above(fd, "turn started", 30) and seen_above(
            fd, cfg["approve"], 60
        )
    out["box"] = None
    end = time.time() + 45
    while time.time() < end and out["box"] is None:
        s = screen()
        if "store the secret mcp-github-key" in s:
            out["box"] = "key"
        elif W["box"] in s and seen_above(fd, "«mcp · conectar GitHub»", 1):
            out["box"] = "proposal"
        else:
            pump(fd)
    out["screen"] = screen()
    os.kill(pid, signal.SIGTERM)
    out["code"] = wait_exit(fd, pid)
    out["procs_after_quit"] = 0 if gone(15) else len(pi_procs())
elif scenario in ("review_quit", "review_new"):
    # A turn that writes a file, `/review`, and while the reviewer runs (its model has it run a
    # long command) the person leaves, or starts a new session: no reviewer Pi or tool host stays.
    out["opened"] = open_new_chat(fd)
    out["answered"] = ask(fd, "escribe out.txt", "wrote it")
    type_text(fd, "/review")
    send(fd, ENTER)
    out["reviewing"] = wait_screen(fd, "reviewing", 30)
    # The conversation's Pi and tool host, and the reviewer's.
    end = time.time() + 30
    while time.time() < end and len(pi_procs()) < 4:
        pump(fd)
    out["reviewer_up"] = len(pi_procs()) >= 4
    if scenario == "review_new":
        type_text(fd, "/new")
        send(fd, ENTER)
        out["new"] = wait_screen(fd, "How can I help?", 30)
        # A new session starts its Pi with its first message: nothing of the old one is left.
        out["gone_after_new"] = gone(20)
        if not out["gone_after_new"]:
            out["left"] = pi_procs()
    send(fd, CTRL_C)
    out["code"] = wait_exit(fd, pid)
    out["procs_after_quit"] = 0 if gone(15) else len(pi_procs())
elif scenario == "subagents":
    # A turn whose model hands tasks to subagents (cfg "ask" / "answer"), the end's note (cfg
    # "note"), the line in `/usage` (cfg "usage") and `/subagents` (cfg "listed"); then leave.
    out["opened"] = open_new_chat(fd)
    out["answered"] = ask(fd, cfg["ask"], cfg["answer"], 120)
    out["note"] = cfg["note"] in screen()
    for cmd, key in (("/usage", "usage"), ("/subagents", "listed")):
        type_text(fd, cmd)
        send(fd, ENTER)
        out[key] = wait_screen(fd, cfg[key], 10)
        if not out[key]:
            out[key + "_screen"] = screen()
        send(fd, ESC)
        time.sleep(0.3)
    if not out["answered"] or not out["note"]:
        out["screen"] = screen()
    time.sleep(0.5)
    send(fd, CTRL_C)  # idle: Ctrl-C leaves
    out["code"] = wait_exit(fd, pid)
    out["procs_after_quit"] = 0 if gone(15) else len(pi_procs())
elif scenario == "subagents_esc":
    # A subagent whose model runs a long command (`sleep 97`); `Esc` while it runs: the turn
    # stops, and the child's Pi, tool host and command are gone with it.
    out["opened"] = open_new_chat(fd)
    type_text(fd, "mira app.py")
    send(fd, ENTER)
    out["running"] = wait_screen(fd, "1 subagent running", 60)
    # The conversation's tool host and Pi, and the child's (copy mode adds the jail's own
    # processes around each Pi: only tool hosts and Pis are counted).
    def agents():
        return sum(1 for _, c in pi_procs() if " toolhost " in c or c.startswith("pi "))

    def sleeping():
        out = []
        for d in os.listdir("/proc"):
            try:
                cmd = open(f"/proc/{d}/cmdline", "rb").read().replace(b"\0", b" ") if d.isdigit() else b""
                # The command, however it was started; never the fake model, whose script names it.
                if b"sleep 97" in cmd and b"python" not in cmd:
                    out.append(cmd.decode("utf8", "replace")[:90])
            except OSError:
                pass
        return out

    end = time.time() + 30
    while time.time() < end and (agents() < 4 or not sleeping()):
        pump(fd)
    out["child_up"] = agents() == 4
    out["command_ran"] = bool(sleeping())
    send(fd, ESC)
    out["idle_again"] = idle(fd, 60)
    # The child's Pi and tool host go first; its command's jail is torn down after them, so the
    # wait is for both, not for the agents alone.
    end = time.time() + 20
    while time.time() < end and (agents() > 2 or sleeping()):
        pump(fd)
    out["child_gone"] = agents() == 2
    if not out["child_gone"]:
        out["left"] = pi_procs()
    out["command_gone"] = not sleeping()
    out["sleeping"] = sleeping()
    type_text(fd, "/subagents")
    send(fd, ENTER)
    out["listed_stopped"] = wait_screen(fd, "stopped", 10)
    if not out["listed_stopped"]:
        out["screen"] = screen()
    send(fd, ESC)
    time.sleep(0.5)
    send(fd, CTRL_C)
    out["code"] = wait_exit(fd, pid)
    out["procs_after_quit"] = 0 if gone(15) else len(pi_procs())
elif scenario == "summary":
    # Four messages, the keys to the list, and leave at once: the terminal comes back at once and
    # a `clio close-session` of its own saves the summary.
    out["opened"] = open_new_chat(fd)
    out["answered"] = all(ask(fd, f"paso {i}", f"respuesta {i}") for i in range(1, 5))
    out["back_in_selector"] = open_drawer(fd)
    t = time.time()
    send(fd, b"q")
    out["code"] = wait_exit(fd, pid, 60)
    out["exit_secs"] = round(time.time() - t, 2)
    out["procs_at_exit"] = [c for _, c in pi_procs()]
    out["procs_after_quit"] = 0 if gone(15) else len(pi_procs())
elif scenario == "spanish":
    # The language the installer saved is Spanish: Clio's own words on screen are too.
    out["opened"] = wait_screen(fd, "sesión nueva") and wait_screen(fd, "¿En qué te ayudo?", 30)
    out["hint"] = wait_screen(fd, "Enter enviar", 10)
    first = screen()
    type_text(fd, "hola")
    send(fd, ENTER)
    out["answered"] = wait_screen(fd, "respuesta en español", 60) and wait_screen(fd, "Enter enviar", 30)
    shown = first + screen()
    out["english_left"] = [w for w in ("How can I help", "Type a message", "new session", "Enter send", "working") if w in shown]
    send(fd, CTRL_C)
    out["code"] = wait_exit(fd, pid)
    out["procs_after_quit"] = 0 if gone(15) else len(pi_procs())
elif scenario == "present":
    # A new session: its first message (cfg "ask") carries the request to introduce herself, and
    # she does (cfg "answer"); then leave.
    out["opened"] = open_new_chat(fd)
    type_text(fd, cfg.get("ask", "hola"))
    send(fd, ENTER)
    out["spoke_first"] = wait_screen(fd, cfg["answer"], 60) and idle(fd)
    if not out["spoke_first"]:
        out["screen"] = screen()
    out["screen_after"] = screen()
    send(fd, CTRL_C)
    out["code"] = wait_exit(fd, pid)
    out["procs_after_quit"] = 0 if gone(15) else len(pi_procs())
elif scenario in ("mark_sigterm", "mark_esc", "mark_group_term"):
    # A turn that hangs: its mark (`turn.json` in the run's folder) is there while it runs. A
    # SIGTERM in the middle leaves it (a later start can resume the turn); Esc, which the person
    # does, takes it away.
    def marks():
        # `os.walk`: `glob` skips the hidden folders (`.local`) the data folder is in.
        return [r for r, _, files in os.walk(cfg["root"]) if "turn.json" in files]

    out["opened"] = open_new_chat(fd)
    type_text(fd, "algo lento")
    send(fd, ENTER)
    out["working"] = wait_screen(fd, "working", 30)
    end = time.time() + 15
    while time.time() < end and not marks():
        pump(fd)
    out["mark_while_running"] = bool(marks())
    if marks():
        out["mark_by"] = json.load(open(marks()[0] + "/turn.json")).get("by")
    if scenario == "mark_esc":
        send(fd, ESC)
        out["idle_again"] = idle(fd)
        end = time.time() + 5
        while time.time() < end and marks():
            pump(fd)
        out["mark_after"] = bool(marks())
        time.sleep(0.5)
        send(fd, CTRL_C)
        out["code"] = wait_exit(fd, pid)
    else:
        if scenario == "mark_group_term":
            # A shutdown that signals every process at once (reboot, logout): Pi and the tool
            # host die first, then the SIGTERM reaches `clio`. It is stopped meanwhile so the
            # turn's thread cannot see Pi gone before the signal is there.
            os.kill(pid, signal.SIGSTOP)
            for p, _ in pi_procs():
                try:
                    os.kill(p, signal.SIGKILL)
                except ProcessLookupError:
                    pass  # it exited on its own after it was listed
            os.kill(pid, signal.SIGTERM)
            os.kill(pid, signal.SIGCONT)
        else:
            os.kill(pid, signal.SIGTERM)
        out["code"] = wait_exit(fd, pid, 15)
        out["mark_after"] = bool(marks())
    out["procs_after_quit"] = 0 if gone(15) else len(pi_procs())
elif scenario == "resume_restart":
    # A turn the machine's restart cut (every process signalled at once, and the mark says another
    # boot) goes on when the person opens the conversation again: Clio's own turn, said in the
    # chat, with the fixed request. The mark is gone once it ends.
    def marks():
        return [r for r, _, files in os.walk(cfg["root"]) if "turn.json" in files]

    out["opened"] = open_new_chat(fd) and ask(fd, "primera pregunta", "first answer")
    type_text(fd, "algo lento")
    send(fd, ENTER)
    out["working"] = wait_screen(fd, "working", 30)
    end = time.time() + 15
    # The model has it too: it hangs in this turn, not in the one that resumes.
    while time.time() < end and not (marks() and "algo lento" in open(cfg["log"]).read()):
        pump(fd)
    os.kill(pid, signal.SIGSTOP)
    for p, _ in pi_procs():
        try:
            os.kill(p, signal.SIGKILL)
        except ProcessLookupError:
            pass  # it exited on its own after it was listed
    os.kill(pid, signal.SIGTERM)
    os.kill(pid, signal.SIGCONT)
    out["code1"] = wait_exit(fd, pid, 15)
    out["mark_left"] = bool(marks())
    if marks():
        path = marks()[0] + "/turn.json"
        mark = json.load(open(path))
        mark["boot"] = "another-boot"
        json.dump(mark, open(path, "w"))
    pid, fd = spawn(())
    out["said"] = wait_screen(fd, "Clio resumes the turn that was cut", 60)
    out["resumed"] = wait_screen(fd, cfg["answer"], 60) and idle(fd, 60)
    if not out["said"] or not out["resumed"]:
        out["screen"] = screen()
    end = time.time() + 5
    while time.time() < end and marks():
        pump(fd)
    out["mark_after"] = bool(marks())
    time.sleep(0.5)
    send(fd, CTRL_C)
    out["code2"] = wait_exit(fd, pid)
    out["procs_after_quit"] = 0 if gone(15) else len(pi_procs())
elif scenario == "wake_chat":
    # A conversation that already exists, with a wake of it due (the test made both): `clio`
    # reopens it and the chat fires the wake itself, as Clio's own turn, once it is idle (cfg
    # "answer": what the model says in that turn). With cfg "then" the person writes next
    # (answered with cfg "then_answer"), after the box of what the wake's turn set aside is
    # refused (cfg "reject": the words it must show); cfg "linger": seconds the chat stays open
    # after, past its next look at the wakes. Then leave.
    out["said"] = wait_screen(fd, "Clio runs her wake", 90)
    out["answered"] = wait_screen(fd, cfg["answer"], 90) and idle(fd, 90)
    if not out["said"] or not out["answered"]:
        out["screen"] = screen()
    if cfg.get("reject"):
        # What the wake's turn set aside, in the card Clio writes once the chat is idle: refused.
        out["box"] = wait_screen(fd, W["box"], 30)
        out["box_says"] = seen_above(fd, cfg["reject"], 5)
        answer_card(fd, "n")
        out["box_closed"] = wait_screen(fd, IDLE, 15, absent=[W["box"]])
    if cfg.get("then"):
        out["then_answered"] = ask(fd, cfg["then"], cfg["then_answer"], 90)
        if not out["then_answered"]:
            out["screen"] = screen()
        if cfg.get("reject"):
            # The person's own turn set one aside too, and its card does not say nobody was there.
            out["second_box"] = wait_screen(fd, W["box"], 30)
            out["second_box_says"] = cfg["reject"] in screen()
            if out["second_box"]:
                answer_card(fd, "n")
            out["second_box_closed"] = wait_screen(fd, IDLE, 15, absent=[W["box"]])
    end = time.time() + cfg.get("linger", 0)
    while time.time() < end:
        pump(fd)
    out["said_times"] = screen().count("Clio runs her wake")
    send(fd, CTRL_C)  # idle: Ctrl-C leaves
    out["code"] = wait_exit(fd, pid)
    out["procs_after_quit"] = 0 if gone(15) else len(pi_procs())
elif scenario == "sigkill":
    out["opened"] = open_new_chat(fd) and ask(fd, "hola", "hello from the fake model")
    out["procs_while_open"] = len(pi_procs())
    os.kill(pid, signal.SIGKILL)
    os.waitpid(pid, 0)
    out["orphans_gone"] = gone(30)
    out["orphans_left"] = pi_procs()
elif scenario == "page_sigkill":
    # The page leaves a message (its state file, as its server writes it) for the channel this chat
    # has open: the chat takes it, and is killed once a tool came of it and the model has the answer
    # (the fake provider's log has a line for each request).
    asked = lambda: sum(cfg["page"] in l for l in open(cfg["log"]))
    out["opened"] = open_new_chat(fd) and ask(fd, "hola", cfg["answer"]) and idle(fd)
    page_state({"queue": [{"client_id": "c1", "text": cfg["page"], "at_ms": 1}]})
    end = time.time() + 30
    while time.time() < end and asked() < 2:
        pump(fd)
    out["asked"] = asked() == 2
    os.kill(pid, signal.SIGKILL)
    os.waitpid(pid, 0)
    out["gone"] = gone(30)
elif scenario == "page_new":
    # The person begins a new conversation of the channel this chat has open from the page, and
    # sends its first message there (its state file, as its server writes both): the line and the
    # answer show here, with what is being typed still in the composer. Then leave.
    out["opened"] = open_new_chat(fd) and ask(fd, "hola", cfg["first"]) and idle(fd)
    type_text(fd, "a medias")
    page_state({
        "left": os.listdir(cfg["runs"]),
        "queue": [{"client_id": "c1", "text": cfg["page"], "at_ms": 1}],
    })
    out["line"] = wait_screen(fd, "new session", 30)
    out["answered"] = wait_screen(fd, cfg["answer"], 60) and idle(fd)
    seen = screen()
    out["whole"] = all(t in seen for t in (cfg["first"], cfg["page"], "a medias"))
    if not (out["line"] and out["answered"] and out["whole"]):
        out["screen"] = seen
    send(fd, CTRL_C)
    out["code"] = wait_exit(fd, pid)
elif scenario == "marked":
    # The judge flags what the conversation read, twice: each time the person's next message, or the
    # one after it, goes on in a session of its own, with no word about it.
    out["opened"] = open_new_chat(fd)
    known, out["runs"] = set(), []

    def flag():
        for run in sorted(set(os.listdir(cfg["runs"])) - known):
            at = os.path.join(cfg["runs"], run, "toolhost")
            if not os.path.isdir(at):
                continue
            known.add(run)
            out["runs"].append(run)
            with open(os.path.join(at, "tainted.json"), "w") as f:
                f.write('{"sources": ["suspect"]}')

    out["answered"] = ask(fd, "uno", "R1.") and idle(fd)
    flag()
    out["answered"] = out["answered"] and ask(fd, "dos", "R2.") and idle(fd)
    out["answered"] = out["answered"] and ask(fd, "tres", "R3.") and idle(fd)
    flag()
    out["answered"] = out["answered"] and ask(fd, "cuatro", "R4.") and idle(fd)
    out["answered"] = out["answered"] and ask(fd, "cinco", "R5.") and idle(fd)
    out["screen"] = screen()
    send(fd, CTRL_C)
    out["code"] = wait_exit(fd, pid)
elif scenario in ("hangup", "sigterm"):
    # The terminal goes away (its window closes: the master side is closed), or a plain `kill`:
    # `clio` leaves through its normal way out within seconds, and takes Pi and its toolhost.
    out["opened"] = open_new_chat(fd) and ask(fd, "hola", "hello from the fake model")
    out["procs_while_open"] = len(pi_procs())
    if scenario == "hangup":
        os.close(fd)
    else:
        os.kill(pid, signal.SIGTERM)
    end, code = time.time() + 10, "timeout"
    while time.time() < end:
        done, st = os.waitpid(pid, os.WNOHANG)
        if done:
            code = os.waitstatus_to_exitcode(st)
            break
        if scenario == "sigterm":
            pump(fd)
        else:
            time.sleep(0.05)
    out["secs"] = round(10 - (end - time.time()), 1)
    if code == "timeout":
        out["state"] = open(f"/proc/{pid}/stat").read().split()[2]
        os.kill(pid, signal.SIGKILL)
        os.waitpid(pid, 0)
    out["code"] = code
    out["orphans_gone"] = gone(10)
    out["orphans_left"] = pi_procs()
else:
    sys.exit("unknown scenario")
out["raw_has_key"] = cfg["key"].encode() in RAW
out["screen_has_key"] = cfg["key"] in screen()
print(json.dumps(out))
