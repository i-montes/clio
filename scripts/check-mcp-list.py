#!/usr/bin/env python3
"""Checks the catalog's remote entries against the vendors, by hand before a release (never in CI).

For each remote entry: its address answers (any HTTP status); for an OAuth entry, the sign-in its
public metadata names now (read as Clio's bridge reads it) is on the hosts the entry pins, and it
still offers automatic client registration. Nothing signs in, nothing is registered: it only reads.
One line per entry, `ok <name>` or `CHANGED <name>: <what>`; exit 1 on any change.
`--self-test` checks the comparison on canned answers, with no network.
"""

import json
import pathlib
import sys
import urllib.error
import urllib.request
from urllib.parse import urlsplit

CATALOG = pathlib.Path(__file__).resolve().parent.parent / "mcp" / "catalog.json"
AGENT = "mcp-list-check"
# What the bridge sends first: an `initialize` with no credential.
INITIALIZE = json.dumps(
    {
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": AGENT, "version": "1"},
        },
    }
).encode()


def get(url, post=False):
    """(status, WWW-Authenticate, body) of one request; status None when nothing answers."""
    req = urllib.request.Request(
        url,
        data=INITIALIZE if post else None,
        headers={
            "User-Agent": AGENT,
            "Accept": "application/json, text/event-stream",
            **({"Content-Type": "application/json"} if post else {}),
        },
    )
    try:
        with urllib.request.urlopen(req, timeout=20) as r:
            return r.status, r.headers.get("WWW-Authenticate", ""), r.read(1 << 20)
    except urllib.error.HTTPError as e:
        return e.code, e.headers.get("WWW-Authenticate", ""), e.read(1 << 20)
    except (urllib.error.URLError, OSError):
        return None, "", b""


def json_of(fetch, url):
    status, _, body = fetch(url)
    if status != 200:
        return None
    try:
        v = json.loads(body)
    except ValueError:
        return None
    return v if isinstance(v, dict) else None


def resource_metadata(challenge):
    for part in challenge.split(","):
        k, _, v = part.strip().partition("=")
        if k.split()[-1:] == ["resource_metadata"]:
            return v.strip().strip('"')
    return None


def well_known(url, name):
    """The SDK's order: the name with the path inserted, then at the root."""
    u = urlsplit(url)
    path = u.path.rstrip("/")
    base = f"{u.scheme}://{u.netloc}"
    return [f"{base}/.well-known/{name}{path}"] + ([f"{base}/.well-known/{name}"] if path else [])


def auth_server_urls(url):
    u = urlsplit(url)
    path = u.path.rstrip("/")
    base = f"{u.scheme}://{u.netloc}"
    if not path:
        return [f"{base}/.well-known/oauth-authorization-server", f"{base}/.well-known/openid-configuration"]
    return [
        f"{base}/.well-known/oauth-authorization-server{path}",
        f"{base}/.well-known/openid-configuration{path}",
        f"{base}{path}/.well-known/openid-configuration",
    ]


def check(entry, fetch):
    """None when the entry still holds, else what changed."""
    r = entry["remote"]
    status, challenge, _ = fetch(r["url"], post=True)
    if status is None:
        return "its address does not answer"
    if r["auth"]["kind"] != "oauth":
        return None
    prm_url = resource_metadata(challenge)
    prm = None
    for u in ([prm_url] if prm_url else []) + well_known(r["url"], "oauth-protected-resource"):
        prm = json_of(fetch, u)
        if prm:
            break
    servers = (prm or {}).get("authorization_servers") or []
    issuer = servers[0] if servers else f"{urlsplit(r['url']).scheme}://{urlsplit(r['url']).netloc}/"
    md = None
    for u in auth_server_urls(issuer):
        md = json_of(fetch, u)
        if md:
            break
    if md is None:
        return f"no sign-in metadata for {issuer}"
    ends = [md.get(k) for k in ("issuer", "authorization_endpoint", "token_endpoint", "registration_endpoint")]
    hosts = sorted({urlsplit(e).hostname for e in ends if isinstance(e, str) and e})
    out = [h for h in hosts if h not in r["sign_in_hosts"]]
    if out:
        return "signs in at " + ", ".join(out) + " (pinned: " + ", ".join(r["sign_in_hosts"]) + ")"
    if not md.get("registration_endpoint"):
        return "no automatic client registration offered"
    return None


def run(entries, fetch):
    changed = 0
    for e in entries:
        if "remote" not in e:
            continue
        what = check(e, fetch)
        print(f"ok {e['name']}" if what is None else f"CHANGED {e['name']}: {what}")
        changed += what is not None
    return 1 if changed else 0


def self_test():
    md = {
        "issuer": "https://auth.example.com",
        "authorization_endpoint": "https://auth.example.com/authorize",
        "token_endpoint": "https://auth.example.com/token",
        "registration_endpoint": "https://auth.example.com/register",
    }
    pages = {
        "https://mcp.example.com/mcp": (401, 'Bearer resource_metadata="https://mcp.example.com/.well-known/oauth-protected-resource/mcp"', b""),
        "https://mcp.example.com/.well-known/oauth-protected-resource/mcp": (200, "", json.dumps({"authorization_servers": ["https://auth.example.com"]}).encode()),
        "https://auth.example.com/.well-known/oauth-authorization-server": (200, "", json.dumps(md).encode()),
        "https://keys.example.com/mcp": (401, "Bearer", b""),
    }

    def fetch_with(over):
        p = {**pages, **over}
        return lambda url, post=False: p.get(url, (404, "", b""))

    oauth = {"name": "notes", "remote": {"url": "https://mcp.example.com/mcp", "auth": {"kind": "oauth"}, "sign_in_hosts": ["auth.example.com"]}}
    key = {"name": "keys", "remote": {"url": "https://keys.example.com/mcp", "auth": {"kind": "bearer"}}}
    moved = {**md, "token_endpoint": "https://tokens.example.net/token"}
    no_reg = {k: v for k, v in md.items() if k != "registration_endpoint"}
    as_md = "https://auth.example.com/.well-known/oauth-authorization-server"
    cases = [
        ("pinned", oauth, {}, None),
        ("a key entry", key, {}, None),
        ("a moved host", oauth, {as_md: (200, "", json.dumps(moved).encode())}, "signs in at tokens.example.net"),
        ("no registration", oauth, {as_md: (200, "", json.dumps(no_reg).encode())}, "no automatic client registration"),
        ("gone", key, {"https://keys.example.com/mcp": (None, "", b"")}, "does not answer"),
    ]
    bad = 0
    for what, entry, over, want in cases:
        got = check(entry, fetch_with(over))
        if (want is None) != (got is None) or (want and want not in got):
            print(f"self-test {what}: got {got!r}, want {want!r}")
            bad += 1
    print("self-test ok" if not bad else f"self-test: {bad} failed")
    return 1 if bad else 0


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        sys.exit(self_test())
    sys.exit(run(json.loads(CATALOG.read_text())["servers"], get))
