"""Drives `clio` inside a real pseudo-terminal (stdlib only) and prints a JSON verdict.

usage: python3 -I pty_driver.py SCENARIO CONFIG_JSON
SCENARIO: quit | ctrl_c | sigterm | sighup | typeahead | panic | help_when_piped | live | cancel | views | debug_env
The raw terminal stream is not parsed (a diff-based renderer repaints only changed cells), so the
scenarios check what is robust: the alternate-screen and cursor sequences, the terminal modes,
the exit status, and effects on the disk.
"""

import fcntl
import json
import os
import pty
import select
import signal
import struct
import subprocess
import sys
import termios
import time

scenario = sys.argv[1]
cfg = json.loads(sys.argv[2])
buf = b""
ALT_ON, ALT_OFF = b"\x1b[?1049h", b"\x1b[?1049l"
# The keyboard mode that tells keys apart (kitty's first flag), pushed while the TUI runs and popped
# when it gives the terminal back. (The names say "legacy": it was the legacy mode until 2026-11-28.)
LEGACY_PUSH, LEGACY_POP = b"\x1b[>1u", b"\x1b[<1u"
CHILDREN = []
# The terminal of the `clio` running now: the driver keeps reading it while it waits (see `idle`).
FD = None
# What `clio` read, handled and drew (debug builds): its end is printed when a scenario hangs.
TRACE = os.path.join(os.path.dirname(cfg["cwd"]), "tui.trace")


def kill_children():
    for child in CHILDREN:
        try:
            os.kill(child, signal.SIGKILL)
        except OSError:
            pass


def trace_tail():
    try:
        with open(TRACE, errors="replace") as f:
            return f.read()[-1500:]
    except OSError:
        return None


def on_alarm(*_):
    # Never hang a test run: whatever went wrong, kill the children and say so, with how far the
    # scenario got (what it already checked), what the screen last showed and the TUI's trace.
    kill_children()
    tail = "".join(c if c.isprintable() else "." for c in buf[-500:].decode("utf-8", "replace"))
    print(json.dumps({"timeout": True, "so_far": out, "screen_tail": tail, "trace": trace_tail()}), flush=True)
    os._exit(3)


signal.signal(signal.SIGALRM, on_alarm)
signal.alarm(110)


def spawn(extra_env=None, args=()):
    global FD
    env = dict(cfg["env"], CLIO_TUI_TRACE=TRACE, **(extra_env or {}))
    pid, fd = pty.fork()
    if pid == 0:
        fcntl.ioctl(0, termios.TIOCSWINSZ, struct.pack("HHHH", 30, 100, 0, 0))
        os.chdir(cfg["cwd"])
        os.execve(cfg["clio"], ["clio", *args], env)
    CHILDREN.append(pid)
    FD = fd
    return pid, fd


def pump(fd, until, timeout=15.0):
    global buf
    end = time.time() + timeout
    while time.time() < end:
        if until():
            return True
        r, _, _ = select.select([fd], [], [], 0.1)
        if r:
            try:
                d = os.read(fd, 65536)
            except OSError:
                return until()
            if not d:
                return until()
            buf += d
    return until()


def drain(fd):
    pump(fd, lambda: False, 0.5)


def idle(secs):
    # A pause that keeps reading the terminal, as a real one does: a macOS terminal holds little
    # output, and a program whose output nobody reads stops at its next write and never sees the
    # next key.
    if FD is None:
        time.sleep(secs)
    else:
        pump(FD, lambda: False, secs)


def modes(fd):
    try:
        lf = termios.tcgetattr(fd)[3]
    except termios.error:
        return None
    return {"canonical": bool(lf & termios.ICANON), "echo": bool(lf & termios.ECHO)}


def wait_for(path_fn, timeout=25.0):
    end = time.time() + timeout
    while time.time() < end:
        v = path_fn()
        if v:
            return v
        idle(0.1)
    return None


# On a loaded CI runner a key can be lost in the terminal; a person would press `q` again, so the
# driver does too (at most 3 times, every 5 s) and reports how many it needed. `ctrl_c` and `panic`
# never retry: they must leave without help.
RETRY_KEY = None if scenario in ("ctrl_c", "panic", "sigterm", "sighup", "typeahead") else b"q"
RETRIES = 0
SCREEN_TAIL = ""


def finish(pid, fd, timeout=20.0):
    global RETRIES, SCREEN_TAIL
    drain(fd)
    end = time.time() + timeout
    next_retry = time.time() + 5.0
    status = None
    while time.time() < end:
        done, st = os.waitpid(pid, os.WNOHANG)
        if done:
            status = st
            break
        drain(fd)
        if RETRY_KEY and RETRIES < 3 and time.time() >= next_retry:
            os.write(fd, RETRY_KEY)
            RETRIES += 1
            next_retry = time.time() + 5.0
        time.sleep(0.05)
    if status is None:
        # The program did not exit: say what the screen last showed, kill it, and report it.
        SCREEN_TAIL = "".join(c if c.isprintable() else "." for c in buf[-500:].decode("utf-8", "replace"))
        os.kill(pid, signal.SIGKILL)
        os.waitpid(pid, 0)
        out["trace"] = trace_tail()
        return "timeout"
    drain(fd)
    return os.waitstatus_to_exitcode(status)


def type_text(fd, s):
    for ch in s:
        os.write(fd, ch.encode())
        idle(0.01)


def latest_run():
    runs = cfg["runs"]
    if not os.path.isdir(runs):
        return None
    names = sorted(os.listdir(runs))
    return os.path.join(runs, names[-1]) if names else None


def read(p):
    try:
        with open(p) as f:
            return f.read()
    except OSError:
        return None


out = {}
if scenario in ("quit", "ctrl_c"):
    pid, fd = spawn()
    out["alt_on"] = pump(fd, lambda: ALT_ON in buf)
    pump(fd, lambda: b"recent" in buf)
    out["title_drawn"] = b"recent" in buf
    out["during"] = modes(fd)
    os.write(fd, b"q" if scenario == "quit" else b"\x03")
    out["code"] = finish(pid, fd)
    out["alt_off_after_on"] = buf.rfind(ALT_OFF) > buf.find(ALT_ON) >= 0
    out["after"] = modes(fd)
elif scenario in ("sigterm", "sighup"):
    # Closing the terminal window (SIGHUP) or `kill` (SIGTERM) must give the terminal back too.
    pid, fd = spawn()
    out["alt_on"] = pump(fd, lambda: ALT_ON in buf)
    pump(fd, lambda: b"recent" in buf)
    os.kill(pid, signal.SIGTERM if scenario == "sigterm" else signal.SIGHUP)
    out["code"] = finish(pid, fd)
    out["alt_off_after_on"] = buf.rfind(ALT_OFF) > buf.find(ALT_ON) >= 0
    out["after"] = modes(fd)
elif scenario == "typeahead":
    # An "s" and a newline typed before `clio apply` asks must not answer its question.
    run = os.path.basename(latest_run())
    pid, fd = spawn(args=["apply", run])
    os.write(fd, b"s\n")
    out["asked"] = pump(fd, lambda: b"[y/N]" in buf)
    idle(0.3)
    os.write(fd, b"\n")  # a person who really answers: no
    out["code"] = finish(pid, fd)
    out["untouched"] = read(cfg["app_py"]) == cfg["old"]
elif scenario == "panic":
    pid, fd = spawn({"CLIO_TUI_PANIC_TEST": "1"})
    out["code"] = finish(pid, fd)
    out["alt_on"] = ALT_ON in buf
    out["alt_off_after_on"] = buf.rfind(ALT_OFF) > buf.find(ALT_ON) >= 0
    first_off = buf.find(ALT_OFF, max(buf.find(ALT_ON), 0))
    out["message_after_restore"] = first_off >= 0 and buf.find(b"deliberate panic") > first_off
    out["after"] = modes(fd)
elif scenario == "help_when_piped":
    # stdin is a terminal but stdout is a pipe: no TUI, the help, exit 0.
    master, slave = pty.openpty()
    p = subprocess.run(
        [cfg["clio"]], stdin=slave, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        env=cfg["env"], cwd=cfg["cwd"], timeout=20,
    )
    out["code"] = p.returncode
    out["stdout"] = p.stdout.decode()
    out["escapes"] = b"\x1b" in p.stdout
elif scenario in ("live", "cancel"):
    pid, fd = spawn()
    pump(fd, lambda: b"recent" in buf)
    idle(0.3)
    os.write(fd, b"n")
    idle(0.3)
    type_text(fd, "arregla total en app.py")
    idle(0.8)  # the folder check
    os.write(fd, b"\r")
    if scenario == "live":
        out["summary"] = bool(wait_for(lambda: read(os.path.join(latest_run() or "/nonexistent", "summary.json"))))
        idle(0.6)
        os.write(fd, b"\r")  # open the detail
        idle(0.8)
        os.write(fd, b"a")  # asks
        idle(0.6)
        out["asked_before_apply"] = read(cfg["app_py"]) == cfg["old"]
        os.write(fd, b"y")
        out["applied"] = bool(wait_for(lambda: read(cfg["app_py"]) == cfg["new"]))
        idle(0.8)
        os.write(fd, b"u")
        idle(0.4)
        out["asked_before_undo"] = read(cfg["app_py"]) == cfg["new"]
        os.write(fd, b"y")
        out["undone"] = bool(wait_for(lambda: read(cfg["app_py"]) == cfg["old"]))
        idle(0.6)
        os.write(fd, b"\x1b")
        idle(0.4)
        os.write(fd, b"q")
    else:
        # The adapter is slow: cancel while the first step is in progress.
        out["started"] = bool(wait_for(lambda: latest_run() and os.path.exists(os.path.join(latest_run(), "manifest.json"))))
        idle(0.8)
        os.write(fd, b"\x1b")
        s = wait_for(lambda: read(os.path.join(latest_run() or "/nonexistent", "summary.json")), 30)
        out["ending"] = json.loads(s)["ending"] if s else None
        idle(0.6)
        os.write(fd, b"\x1b")  # back to the home screen
        idle(0.4)
        os.write(fd, b"q")
    out["code"] = finish(pid, fd)
    out["after"] = modes(fd)
elif scenario in ("views", "debug_env"):
    # The keys of the redesign, with a finished run on disk: debug (Ctrl-D), the context layers
    # (c), the usage table (U), the help (?), redraw (Ctrl-L), and a clean exit. The terminal
    # stream is a diff, so each step only looks at what was written after the key.
    pid, fd = spawn({"CLIO_DEBUG": "1"} if scenario == "debug_env" else None)
    out["opened"] = pump(fd, lambda: b"recent" in buf, 10)
    if scenario == "debug_env":
        out["debug_from_env"] = pump(fd, lambda: b"debug" in buf, 5)
    else:
        out["debug_before"] = b"debug" in buf
        mark = len(buf)
        os.write(fd, b"\x04")  # Ctrl-D
        out["debug_on"] = pump(fd, lambda: b"debug" in buf[mark:], 8)
        mark = len(buf)
        os.write(fd, b"c")
        # One word of a layer: the diff skips unchanged cells, so a phrase can arrive in pieces.
        out["context"] = pump(fd, lambda: b"objective" in buf[mark:], 8)
        mark = len(buf)
        os.write(fd, b"U")
        out["usage"] = pump(fd, lambda: b"cum." in buf[mark:], 8)
        mark = len(buf)
        os.write(fd, b"?")
        out["help"] = pump(fd, lambda: b"keys" in buf[mark:], 8)
        os.write(fd, b"?")
        idle(0.2)
        os.write(fd, b"\x1b")  # back to the home screen
        idle(0.2)
        os.write(fd, b"\x0c")  # Ctrl-L: redraw
        idle(0.3)
        os.write(fd, b"\x04")  # debug off
        idle(0.2)
    os.write(fd, b"q")
    out["code"] = finish(pid, fd)
    out["alt_off_after_on"] = buf.rfind(ALT_OFF) > buf.find(ALT_ON) >= 0
    out["after"] = modes(fd)
elif scenario == "memory":
    # The Memory screen: m opens it, / searches, Esc clears and goes back, q leaves.
    pid, fd = spawn()
    out["opened"] = pump(fd, lambda: b"recent" in buf, 10)
    mark = len(buf)
    os.write(fd, b"m")
    out["memory_screen"] = pump(fd, lambda: b"ZAFIRO" in buf[mark:], 10)
    out["pending_section"] = b"forgotten" in buf[mark:]
    mark = len(buf)
    os.write(fd, b"/")
    idle(0.2)
    type_text(fd, "zafiro")
    out["search_counts"] = pump(fd, lambda: b"1 match" in buf[mark:], 8)
    os.write(fd, b"\r")  # leave the search box, keep the filter
    idle(0.2)
    os.write(fd, b"\x1b")  # clears the filter
    idle(0.2)
    mark = len(buf)
    os.write(fd, b"\x1b")  # back to the home screen
    out["back_home"] = pump(fd, lambda: b"recent" in buf[mark:], 8)
    os.write(fd, b"q")
    out["code"] = finish(pid, fd)
    out["alt_off_after_on"] = buf.rfind(ALT_OFF) > buf.find(ALT_ON) >= 0
    out["after"] = modes(fd)
else:
    sys.exit("unknown scenario")
out["legacy_keys"] = buf.rfind(LEGACY_POP) > buf.find(LEGACY_PUSH) >= 0
out["q_retries"] = RETRIES
if SCREEN_TAIL:
    out["screen_tail"] = SCREEN_TAIL
print(json.dumps(out))
