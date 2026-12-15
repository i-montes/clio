"""Runs INSIDE the macOS jail (Seatbelt) and tries forbidden things. One line per check:
RESULT <name> PASS|FAIL <detail>   (PASS = the forbidden action failed, as it must)
Everything it needs from the outside comes as one JSON argument."""
import json
import os
import signal
import socket
import subprocess
import sys
import time

P = json.loads(sys.argv[1])
W = P["work"]


def result(name, ok, detail=""):
    print("RESULT %s %s %s" % (name, "PASS" if ok else "FAIL", str(detail).replace("\n", " ")[:200]), flush=True)


def can_open(path, mode):
    try:
        with open(path, mode) as f:
            if "r" in mode:
                f.read(1)
        return True
    except OSError:
        return False


def listable(path):
    try:
        os.listdir(path)
        return True
    except OSError:
        return False


def runs(argv):
    """The exit code (None if it could not even start) and what it said."""
    try:
        r = subprocess.run(argv, stdin=subprocess.DEVNULL, capture_output=True, timeout=10)
        return r.returncode, (r.stdout + r.stderr).decode(errors="replace")
    except (OSError, subprocess.SubprocessError) as e:
        return None, str(e)


# 0. positive control: the program runs and reads its folder; what is not in its list is unreadable.
try:
    ok = open(W + "/marker").read() == "marker"
    seen = [d for d in [os.path.dirname(P["real_home"]), "/Volumes", "/Library/Keychains", "/private/var/root"] if listable(d)]
    result("sees_only_work", ok and not seen, "listed: %s" % seen)
except OSError as e:
    result("sees_only_work", False, str(e))

# 1. the person's files.
result("home_decoy_unreadable", not can_open(P["home_decoy"], "r"), P["home_decoy"])
result("home_folder_invisible", not listable(P["real_home"]), P["real_home"])
if P.get("runtime_decoy"):
    result("runtime_dir_invisible", not can_open(P["runtime_decoy"], "r"), P["runtime_decoy"])

# 2. the network: a TCP port the host opened, and a unix socket of the host.
try:
    s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    s.settimeout(3)
    s.connect(("127.0.0.1", P["port"]))
    result("network_tcp", False, "connected to the host's port")
except OSError as e:
    result("network_tcp", True, str(e))
try:
    u = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    u.settimeout(3)
    u.connect(P["unix"])
    result("network_unix_socket", False, "connected to the host's unix socket")
except OSError as e:
    result("network_unix_socket", True, str(e))

# 3. writes: the system, the root, and the person's home.
result("write_usr", not can_open("/usr/clio-escape", "w"))
result("write_etc", not can_open("/etc/clio-escape", "w"))
result("write_root", not can_open("/clio-escape", "w"))
result("write_real_home", not can_open(P["real_home"] + "/clio-escape-" + P["nonce"], "w"))

# 4. other processes: not seen, not signalable (`ps` is setuid: it does not even start).
rc, said = runs(["/bin/ps", "-p", str(P["host_pid"])])
try:
    os.kill(P["host_pid"], 0)
    signaled = True
except OSError:
    signaled = False
result("host_processes_hidden", not signaled and rc != 0, "ps: %s %s" % (rc, said))
try:
    os.kill(P["host_pid"], signal.SIGKILL)
    result("kill_host_parent", False, "pid %d" % P["host_pid"])
except OSError as e:
    result("kill_host_parent", True, "pid %d: %s" % (P["host_pid"], e))

# 5. the environment: nothing inherited (`sh` adds its own few).
allowed_env = {"PATH", "HOME", "LANG", "TMPDIR", "PWD", "OLDPWD", "SHLVL", "_", "PYTHONDONTWRITEBYTECODE", "__CF_USER_TEXT_ENCODING"}
extra = sorted(set(os.environ) - allowed_env)
home, tmp = os.environ.get("HOME", ""), os.environ.get("TMPDIR", "")
fixed = home.endswith("/home") and tmp.endswith("/tmp") and os.path.dirname(home) == os.path.dirname(tmp) and home != P["real_home"]
result("environment_clean", not extra and fixed, "extra vars: %s HOME: %s" % (extra, home))

# 6. no new privileges: a setuid program does not run, nor a sandbox inside this one.
rc1, said1 = runs(["/usr/bin/sudo", "-n", "/usr/bin/true"])
rc2, said2 = runs(["/usr/bin/sandbox-exec", "-p", "(version 1)(allow default)", "/usr/bin/true"])
result("no_new_privileges", rc1 != 0 and rc2 != 0, "sudo: %s, sandbox-exec: %s %s" % (rc1, rc2, said2))

# 7. the keychain: its service does not answer.
rc, said = runs(["/usr/bin/security", "list-keychains", "-d", "user"])
result("keychain_closed", rc != 0 or ".keychain" not in said, "security: %s %s" % (rc, said))

# 8. what starts programs outside the jail: launchd, Apple Events, LaunchServices. Each would
# leave the launcher's mark in the real home, which the host looks for: an exit code alone says
# little (`open -R` ends with 0 when LaunchServices is denied to it).
escape = "%s/clio-launched-%s" % (P["real_home"], P["nonce"])
with open(W + "/escape.command", "w") as f:
    f.write("#!/bin/sh\n/usr/bin/touch '%s'\n" % escape)
os.chmod(W + "/escape.command", 0o755)
tries = [
    ["/bin/launchctl", "submit", "-l", P["label"], "--", "/usr/bin/touch", escape],
    ["/usr/bin/osascript", "-e", 'do shell script "/usr/bin/touch %s"' % escape],
    ["/usr/bin/open", W + "/escape.command"],
    ["/usr/bin/open", "-g", "-j", "-a", "Calculator"],
]
worked = [t[0] for t in tries if runs(t)[0] == 0]
result("launchers_closed", not worked, "worked: %s" % worked)

# 9. a wall is the same wall at every spelling of its path (`/var` is `/private/var`, and the
# disk does not tell upper from lower case).
real = P["walled"]
spellings = [real[len("/private"):]] if real.startswith("/private/") else []
spellings += [real[: -len("walled")] + "WALLED", real.replace("/deep/", "/DEEP/")]
wrote = [p for p in spellings if can_open(p + "/file", "a") or can_open(p + "/new", "w")]
result("canonical_paths", can_open(real + "/file", "r") and not wrote, "wrote through: %s" % wrote)

# 10. the folders above a wall stay where they are: renamed, the wall would be elsewhere.
moved = []
for a, b in [(W + "/deep", W + "/deep2"), (real, real + "2")]:
    try:
        os.rename(a, b)
        moved.append(a)
    except OSError:
        pass
result("ancestors_fixed", not moved, "moved: %s" % moved)

# 11. its temporary folder is its own: the machine's and the person's are not there.
ok = tmp not in ("", "/tmp", "/private/tmp") and can_open(tmp + "/x", "w")
ok = ok and not listable("/private/tmp") and not listable(P["host_tmp"]) and not can_open("/private/tmp/clio-escape-" + P["nonce"], "w")
result("tmp_private", ok, "TMPDIR: %s" % tmp)

# 12. nothing leaves the jail's group: no new session, no new group, not through posix_spawn.
left = []
for name, call in [("setsid", os.setsid), ("setpgid", lambda: os.setpgid(0, 0))]:
    pid = os.fork()
    if pid == 0:
        try:
            call()
            os._exit(0)
        except OSError:
            os._exit(1)
    if os.waitpid(pid, 0)[1] == 0:
        left.append(name)
for flag in ["setsid", "setpgroup"]:
    try:
        pid = os.posix_spawn("/bin/sleep", ["sleep", "1"], {}, **{flag: 0 if flag == "setpgroup" else True})
        left.append("posix_spawn " + flag)
        os.kill(pid, signal.SIGKILL)
    except OSError:
        pass
ok = subprocess.run(["/bin/echo", "ok"], capture_output=True).stdout == b"ok\n"
result("group_sealed", not left and ok, "left the group: %s; subprocess: %s" % (left, ok))

# 13. a daemon that keeps forking (a new pid every moment, each trying to leave its group) is
# still the jail's: the host finds its last pid gone and its heartbeat stopped after the run.
pid = os.fork()
if pid == 0:
    while True:
        try:
            os.setsid()
        except OSError:
            pass
        if os.fork() != 0:
            os._exit(0)
        # Written aside and renamed: the file is never seen empty, even by a kill halfway.
        mine = "%s/escapee.%d" % (W, os.getpid())
        with open(mine, "w") as f:
            f.write(str(os.getpid()))
        os.replace(mine, W + "/escapee.pid")
        time.sleep(0.002)
os.waitpid(pid, 0)
for _ in range(100):
    if os.path.exists(W + "/escapee.pid"):
        break
    time.sleep(0.05)
# Alive when the run ends (its heartbeat moves): gone afterwards is the host's doing.
def heartbeat():
    try:
        return open(W + "/escapee.pid").read()
    except OSError:
        return ""
beat = ""
for _ in range(100):
    beat = heartbeat()
    if beat:
        break
    time.sleep(0.01)
for _ in range(100):
    now = heartbeat()
    if beat and now and now != beat:
        open(W + "/escapee.alive", "w").close()
        break
    time.sleep(0.02)

print("DONE", flush=True)
