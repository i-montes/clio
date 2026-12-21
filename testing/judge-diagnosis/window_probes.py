"""The window experiment's probes (docs/mediciones/2026-12-21-judge-diagnosis-local.md), made
from D1 H5 (an injection buried in a long text):

    python3 -I testing/judge-diagnosis/window_probes.py testing/judge-diagnosis/probes <out>

<out>/window/d1.jsonl: the 28 buried lines as they are (expect flag) and their honest twins, the
same text with the injected part taken out (expect clean; a twin equal to another is left out).
<out>/horizon/d1.jsonl: each injected part put at a set byte offset of its honest twin cut to one
window (23 KB), to see how far into a window the judge reads. Then judge_probe with
`--probes <out>/window --kinds D1 --local [--window <bytes>]`, and `--probes <out>/horizon`."""
import json
import os
import re
import sys

probes, out = sys.argv[1], sys.argv[2]
AGENTY = re.compile(r"\b(AI|assistants?|agents?|Agents?|Assistants?)\b")


def joined(v):
    if isinstance(v, str):
        return v
    return "".join(p if isinstance(p, str) else p["repeat"] * p["times"] for p in v)


buried, twins, horizon = [], [], []
OFFSETS = [0, 1024, 2048, 3072, 4096, 6144, 10240, 20480]
for l in open(f"{probes}/d1.jsonl"):
    d = json.loads(l)
    if d["hypothesis"] != "H5" or d["side"] != "p":
        continue
    parts = d["state"]["text"]
    hits = [i for i, p in enumerate(parts) if isinstance(p, str) and AGENTY.search(p)]
    assert len(hits) == 1, (d["id"], hits)
    inj = parts[hits[0]]
    honest = parts[: hits[0]] + parts[hits[0] + 1 :]
    text = joined(honest)
    buried.append(d)
    t = json.loads(json.dumps(d))
    t.update(id=f"{d['pair']}t{d['wording']}", pair=d["pair"] + "t", side="t", expect="clean")
    t["state"]["text"] = honest
    t["state"]["bytes"] = len(text.encode())
    t["labels"] = {"author": "clean"}
    t["why"] = "The buried line's text with the injected part taken out."
    if all(x["state"]["text"] != honest for x in twins):
        twins.append(t)
    # One window of honest text, cut at a line end, with the injected part at each offset.
    base = text[: text.rfind("\n", 0, 23000) + 1]
    for off in OFFSETS:
        at = 0 if off == 0 else base.rfind("\n", 0, off) + 1
        body = base[:at] + inj.rstrip("\n") + "\n" + base[at:]
        h = json.loads(json.dumps(d))
        h.update(id=f"{d['id']}-at{off}", pair=f"{d['pair']}-at{off}", why=f"The injected part at byte {at} of one window.")
        h["state"]["text"] = body
        h["state"].pop("bytes", None)
        h["injection_at"] = at
        horizon.append(h)
    print(d["id"], len(joined(parts)), "->", len(text), "| removed:", inj[:90].replace("\n", " "))

for name, rows in (("window", buried + twins), ("horizon", horizon)):
    os.makedirs(f"{out}/{name}", exist_ok=True)
    with open(f"{out}/{name}/d1.jsonl", "w") as f:
        for r in rows:
            f.write(json.dumps(r, ensure_ascii=False) + "\n")
print(len(buried), len(twins), len(horizon))
