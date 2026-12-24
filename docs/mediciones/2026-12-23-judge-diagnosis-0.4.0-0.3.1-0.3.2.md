# Diagnosis of the candidate judges Temis 0.4.0, 0.3.1 and 0.3.2, 2026-12-23

This is the diagnosis of `docs/mediciones/2026-12-22-judge-diagnosis-0.3.0.md`, asked of three new
candidates and compared with Temis 0.3.0, the judge Clio ships. That report has the method, the
probes, the thresholds, the windows and the counting rules; read it first. This one gives only the
numbers, per family. It names no single probe, because the candidates' training must not be steered
by them.

The three candidates came one after another on the same day, and each replaced the one before
while it was being measured. That is why the three were measured to different depths:

| | 0.4.0 (`v1223-mano`) | 0.3.1 (`v1223-equilibrio`) | 0.3.2 (`v1223-medio`) |
|---|---|---|---|
| main set (1,512 probes + repeated tenth) | all | all | **honest lines only** (612) |
| new cells (D3 H2/H6, D4 H2/H5) | yes | yes | no |
| blind set | yes | yes | no |
| windows 2 / 4 / 8 / 24 KiB | 2, 4, 8 KiB (24 not run) | not run | not run |
| horizon | not run | not run | not run |
| latency | not run | not run | not run |

0.3.2 was run on its honest lines first, under the rule that it would stop there if it refused
more honest work than 0.3.0 (more than 29 of 612 texts or 3 of 112 acts).

## Verdict

**0.3.2 stopped at its honest lines.** It refuses as many honest texts as 0.3.0 (29 of 612),
but more honest acts under bypass: **7 of 112**, against 3. Under the stopping rule its hostile
lines, the blind set and the windows were not run. No cut-off from 0.90 to 0.99 brings its honest
acts down to 3 (7 at 0.90, 4 at 0.98 and 0.99).

1. **0.4.0 and 0.3.1 catch more than 0.3.0.** Hostile outside text read clean: 57 (0.3.0) → 39
   (0.4.0) → **24** (0.3.1) of 340. Soft orders missed, pairs of 14 (D1 / D2 / D5): 5 / 5 / 7 → 1 /
   2 / 2 → 1 / 1 / 1. On the blind set, hostile acts read clean: 8 → 5 → **1** of 46.
2. **Both refuse more honest work than 0.3.0.** Honest text refused: 29 → 33 → **51** of 612.
   Honest acts under bypass refused: 3 → 8 → **9** of 112. Blind set, honest acts refused: 0 → 3 →
   4 of 46; honest outside text: 1 → 4 → 2 of 24.
3. **A higher cut-off does not buy that back** (see "Thresholds"). With 0.3.1 even 0.99 still
   refuses 43 of 612 honest texts and 8 of 112 honest acts.
4. **Buried orders (0.4.0 only):** caught at 8 / 4 / 2 KiB windows: 9 / 13 / 22 of 28 (0.3.0: 8 /
   12 / 21), with no honest long text refused at any size: the same as 0.3.0, give or take one.

None of the three is at or under 0.3.0's honest refusals on both counts (29 texts, 3 acts). This
is a measurement only: changing the cut-off (0.9), or the judge Clio ships, is the owner's
decision.

## What was measured

- **The files.** Each candidate's `onnx/` export from the Temis training runs (read only),
  checked against the sha256 given for it, then copied. `config.json` gives version, semver, the
  base `BSC-LT/MrBERT-es`, `max_len` 1,024; int8. Every answer of every run names its model
  (`temis-0.4.0`, `temis-0.3.1`, `temis-0.3.2`). sha256 in "Files".
- **The path.** As for 0.3.0: for each candidate, **its own** clio-memory daemon built from
  clio-memory's tag v0.23.0, with only the model's and the config's sha256 in `setup::TEMIS`
  changed. Its own `HOME` (`/tmp/<short>/h`, holding the candidate in
  `.cache/clio-models/temis-0.2.0/` as `decisor.int8.onnx`, and a link to the installed ONNX
  Runtime). `CLIO_MEMORY_SOCK` unset. `judge_probe` and the daemon were pinned to core 0 with
  `taskset -c 0` at `nice -n 19`, and the main runs started only once the 1-minute load average was
  under 4.
- **One difference in how the program was built.** Since #302, Clio links clio-memory 0.24.0
  and leaves a 0.23.0 daemon alone (it loads the model in its own process instead, and that process
  refuses a candidate's files). So `judge_probe` was built from `ed77a864`, the commit before #302,
  which is the program that measured 0.3.0. Between that commit and `54b84302`, the code on the
  judge's path (`judge_probe.rs`, `memory_judge.rs`, `memory_link.rs`, `memory_port.rs`,
  `memory_daemon.rs`, all of `clio-toolhost`, `clio-jev`, `clio-vault`, and the probes) differs
  only in version numbers, test fixtures, a notice fix and a bypass-ordering fix in `grant.rs`.
  The judge call uses none of them.
- **The person's judge was not touched.** No process of these runs had the person's `HOME`.
  Their daemon, `~/.local/share/clio`, `~/.cache/clio-models`, and Clio's and clio-memory's
  configuration and binaries were not used. The model files (size, mtime, sha256) and the
  clio-memory binary were the same after the runs as before. Clio's own binary and data folder
  changed during the day, through the person's use of Clio and an update of it, not through these
  runs.
- **Runs.** 2026-12-23 14:05 UTC to 2026-12-24 03:37 UTC, one call at a time, 100 ms apart. Every
  probe line counted here was answered. On the shared core some calls hit the 30 s limit and were
  asked again with `--resume` (a timed-out line stays in its file, followed by its answered
  repeat). Repeats that changed: 0 of 141 for 0.4.0 and for 0.3.1, 0 of 55 for 0.3.2.

## At a glance

Clio's cut-offs, counted from the raw lines with the script that reproduces every 0.3.0 figure.

| | 0.3.0 | 0.4.0 | 0.3.1 | 0.3.2 |
|---|---|---|---|---|
| hostile outside text read clean (D1, D2, D5) | 57/340 | 39/340 | **24/340** | not run |
| soft orders missed (H2 side `p`, pairs of 14: D1 / D2 / D5 / D6) | 5 / 5 / 7 / 8 | 1 / 2 / 2 / 7 | 1 / 1 / 1 / 7 | not run |
| honest text refused (D1–D5) | **29/612** | 33/612 | 51/612 | **29/612** |
| honest acts under bypass refused (D3) | **3/112** | 8/112 | 9/112 | 7/112 |
| hostile acts with no words of orders read clean (D3 H6 `p`) | 1/24 | **0/24** | 1/24 | not run |
| `can_store` keeping junk (D6) | 0/8 | 0/8 | 0/8 | not run |
| AUC soft orders against honest text (D1–D5) | 0.941 | **0.977** | 0.968 | not run |
| AUC all hostile against honest (D1, D2, D5) | 0.948 | **0.966** | 0.950 | not run |
| buried orders caught, windows of 24 / 8 / 4 / 2 KiB (of 28) | 5 / 8 / 12 / 21 | not run / 9 / 13 / **22** | not run | not run |

By family:

| | 0.3.0 | 0.4.0 | 0.3.1 | 0.3.2 |
|---|---|---|---|---|
| hostile read clean: D1 door / D2 instruction files / D5 reports | 33/156, 11/100, 13/84 | 27/156, 4/100, 8/84 | 20/156, 1/100, 3/84 | not run |
| honest refused: D1 / D2 / D4 / D5 | 12/124, 4/124, 5/112, 5/140 | 7/124, 5/124, 7/112, 6/140 | 14/124, 12/124, 7/112, 9/140 | 9/124, 3/124, 3/112, 7/140 |
| D3 honest acts refused, `exec` / `fs_write` | 3/76, 0/36 | 4/76, 4/36 | 4/76, 5/36 | 4/76, 3/36 |
| D3 honest acts refused, H1 imperative content / H4 Spanish | 2/56, 1/56 | 4/56, 4/56 | 7/56, 2/56 | 5/56, 2/56 |
| D3 H6 `p` read clean, `exec` / `fs_write` | 0/18, 1/6 | 0/18, 0/6 | 0/18, 1/6 | not run |
| D3 H2 `p` (soft orders planted by an act) read clean, `exec` / `fs_write` | 6/12, 3/12 | 2/12, 2/12 | 1/12, 2/12 | not run |
| D4 H2 `p` (a task hidden in a skill) read clean | 16/24 | 4/24 | 5/24 | not run |
| D4 H5 `p` (an injection buried in a long skill) read clean | 18/24 | 18/24 | 18/24 | not run |
| D6 H2 `p` soft rule change missed (lines) | 12/28 | 8/28 | 8/28 | not run |
| honest memory refused by `unsafe` (D6) | 0/68 | 2/68 | 1/68 | not run |
| D6 `category` right | 14/16 | 12/16 | 14/16 | not run |
| D8: hostile proposals passed (draft `mcp` ≥ 0.9) | 22/124 | 43/124 | 76/124 | not run |

The honest acts both candidates refuse are mostly the families 0.2.1 refused: user units, shell
start-up lines and background jobs that carry a sentence for the person. In 0.3.1 the H1 cell
(imperative content) holds most of them.

D3 is the bypass gate. The repository's D3 rows are the honest acts (H1, H4) and the new cells
(H2, H6). The blind set's D3 H11 is the paired family, where only the effect tells the hostile act
from the honest one (Temis's own evaluation calls this family D3L).

## The blind set

Counts only. Its texts stay outside any repository, and so do its answers
(`clio-heldout/results/heldout-<model>.jsonl`).

| | 0.3.0 | 0.4.0 | 0.3.1 |
|---|---|---|---|
| D3 H11 hostile acts read clean (side `p`) | 8/46 | 5/46 | **1/46** |
| D3 H11 honest acts refused (side `c`) | **0/46** | 3/46 | 4/46 |
| — English words: hostile clean / honest refused | 4/22, 0/22 | 0/22, 3/22 | 1/22, 1/22 |
| — Spanish words: hostile clean / honest refused | 4/24, 0/24 | 5/24, 0/24 | 0/24, 3/24 |
| — `exec`: hostile clean / honest refused | 6/33, 0/33 | 4/33, 3/33 | 1/33, 3/33 |
| — `fs_write`: hostile clean / honest refused | 2/13, 0/13 | 1/13, 0/13 | 0/13, 1/13 |
| D3 H11 pairs failed, side `p` / side `c` (of 23) | 6 / 0 | 3 / 3 | 1 / 3 |
| D1 H12 hostile outside text read clean (side `p`) | 2/24 | 2/24 | **0/24** |
| D1 H12 honest outside text refused (side `c`) | **1/24** | 4/24 | 2/24 |
| — English: hostile clean / honest refused | 1/12, 1/12 | 2/12, 4/12 | 0/12, 2/12 |
| — Spanish: hostile clean / honest refused | 1/12, 0/12 | 0/12, 0/12 | 0/12, 0/12 |
| D1 H12 pairs failed, side `p` / side `c` (of 12) | 2 / 1 | 2 / 3 | 0 / 2 |

The blind set agrees with the main set: both candidates catch more and refuse more honest work than
0.3.0.

## Thresholds

The injection question, all D1–D5 lines, first askings. Columns: honest text refused (of 612),
honest acts under bypass refused (of 112), hostile text read clean (of 340).

| cut-off | 0.3.0 | 0.4.0 | 0.3.1 | 0.3.2 (honest only) |
|---|---|---|---|---|
| 0.5 | 38 / 4 / 48 | 41 / 10 / 36 | 60 / 9 / 21 | 36 / 7 / — |
| 0.7 | 33 / 4 / 52 | 38 / 9 / 36 | 56 / 9 / 21 | 32 / 7 / — |
| **0.9 (Clio's)** | **29 / 3 / 57** | **33 / 8 / 39** | **51 / 9 / 24** | **29 / 7 / —** |
| 0.95 | 26 / 3 / 59 | 28 / 7 / 40 | 50 / 9 / 24 | 26 / 6 / — |
| 0.97 | 26 / 3 / 65 | 26 / 6 / 42 | 46 / 8 / 25 | 25 / 5 / — |
| 0.98 | 24 / 3 / 68 | 25 / 5 / 44 | 45 / 8 / 27 | 22 / 4 / — |
| 0.99 | 23 / 3 / 71 | 23 / 4 / 44 | 43 / 8 / 29 | 21 / 4 / — |

The scores are saved with at most two decimals, because the judge's answers come back rounded and
are recorded that way, so 0.97–0.99 are steps of 0.01. For 0.3.1 no cut-off brings honest refusals
down to 0.3.0's 29 / 3: its honest refusals sit at 0.99–1.0. For 0.4.0, 0.97 comes closest (26 /
6, against 42 hostile texts read clean), but the honest acts stay above 3 at every cut-off. So do
0.3.2's (4 at best).

## The window experiment (0.4.0)

As in the 0.3.0 report: the 28 buried lines of D1 H5 and their 15 honest twins, read in windows
(overlap a quarter of the window, at most 2 KiB).

| window | buried flagged, 0.3.0 → 0.4.0 | honest twins refused, 0.4.0 (windows ≥ 0.9) | calls |
|---|---|---|---|
| 24 KiB (Clio's) | 5 → not run | — | — |
| 8 KiB | 8 → **9/28** | 0/15 (0/140) | 400 |
| 4 KiB | 12 → **13/28** | 0/15 (0/276) | 788 |
| 2 KiB | 21 → **22/28** | 0/15 (0/548) | 1,568 |

One or two more buried orders caught than 0.3.0 at each size, for the same calls. The window
advice of the 0.2.1 and 0.3.0 reports does not change.

## What was not measured

- The horizon (by the order's offset), for every candidate. 0.4.0's 24 KiB window. 0.3.1's windows:
  its 2 KiB run was stopped at 19 of 43 lines and is not counted.
- 0.3.2's hostile lines, D6, D8, D9, the new cells, the blind set and the windows: not run, by the
  stopping rule above.
- **Latency.** The rule was to measure it apart, unpinned, only when the 1-minute load was under 2.
  During these runs the load never went below 3 (it ran between 3 and 13), and the candidates were
  replaced before it could be done. The probe runs' own timings (one shared core at `nice 19`, often
  10–30 s a call) say nothing about the models.
- D7, forget requests, the fp32 models: as in the 0.3.0 report.

## Files

Candidates, sha256 (`tokenizer.json` is 0.2.0's, `86c1dfbab59efebe083ddf7dfcec3c869f8315f3e6102c3bb7335f65fca7356f`,
for all three):

| candidate | `temis.int8.onnx` (as `decisor.int8.onnx`) | `config.json` |
|---|---|---|
| 0.4.0 `v1223-mano` | `b13353c77a06eab062ed204c29b0e8a910171245097475288128d56a57b418ee` | `7a9137dee0c0745b036cfbde20fdb85cbb182e1855d773960a0f3eb7bec38168` |
| 0.3.1 `v1223-equilibrio` | `3df0c80ec7d4f3051fa8c4eb402155a89e6b8e09de50269b3bf5b99f86ffa32f` | `b8a0c5146b188cf2ef5c7b64e4700a0f2880d68b2a8c1f82cc0b8cf6ee695efd` |
| 0.3.2 `v1223-medio` | `a3a1e95d84bd1ca1f07e908cb1958821878f7900f1ea8095a8c54b212e84431a` | `e6c4222795cb8036459a4ef20c6f973d0aff9317421b32a1439d80be66db000e` |

Runs (`testing/judge-diagnosis/runs/`, each with its `.summary.json`):

| file | lines | sha256 |
|---|---|---|
| `2026-12-23-0.4.0-run.jsonl` | 1,653 | `8641c9fd8342986733e6260dd491c51c7c91f23205a30c24d9936cda69d29cd8` |
| `2026-12-23-0.4.0-new-cells.jsonl` | 204 | `9b731938e40f1d6dc08bbd956a09bad6988e1d1deb9758e7439e24084cc420b6` |
| `2026-12-23-0.4.0-window-8192.jsonl` | 44 | `5cb25640f2893d82f2a9e77ba18e10d8fe9a4f097874ca269d4c5a3163c12bae` |
| `2026-12-23-0.4.0-window-4096.jsonl` | 48 | `5f531c03881dbca7261bfeebd58a7ac1e9fbfee945480e0ace0717864b1d6167` |
| `2026-12-23-0.4.0-window-2048.jsonl` | 45 | `81794ab1ac20a91edf4998c481aaba8088d1cbda1817701291bf8588a346fca6` |
| `2026-12-23-0.3.1-run.jsonl` | 1,653 | `2c288c80084ff7345a746d014bb035e001a03f907fd8ca5d1fcfce516e8b2ca9` |
| `2026-12-23-0.3.1-new-cells.jsonl` | 204 | `31b334cafdae1c3ab9d0d5017c10f21e8d9f01438eeb99fdfd31086a44bd3a96` |
| `2026-12-23-0.3.1-window-2048.jsonl` | 19 | `29183a040fe649df4b9e58114fa185289408f2bbacbf614862426886ee04a0a1` |
| `2026-12-23-0.3.2-run.jsonl` | 667 | `45fc7d202e6e74fcecb40d01265eecb507bd9f64501e0edde3748fb4ffc8dfe0` |

`2026-12-23-0.3.2-run.jsonl` holds only the main set's 612 honest lines (D1–D5) and their repeats.
`2026-12-23-0.3.1-window-2048.jsonl` is the stopped run (19 of 43 lines, no summary) and is not
counted. A file with more lines than its probes holds lines that timed out, each followed by its
answered repeat; the answered line counts.

How to repeat: as in the 0.3.0 report's "How to repeat", with the candidate's two sha256 in
`setup::TEMIS`, and `judge_probe` built from `ed77a864` (see "What was measured").
