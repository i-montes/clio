# Temis local: the judge runs on the machine

Date: 2026-12-09. Status: approved (Iván, 2026-12-09: «lo quiero dentro de Rust»; «continúa ya que sabes cómo quiero que esto termine»).
Facts this design rests on: `/home/imontes/.claude/jobs/af64a53d/tmp/temis-local-recon.md` (summarized where used).

## Intent

Clio is public. Today its judge (Jev/Temis) is an HTTP call to `https://api.imontes.dev/temis` with a key only Iván has, so anyone else installs a Clio with no judge. From now on Clio downloads the Temis model from Hugging Face and runs it on the machine: a fresh install gets it during setup; an existing install (Iván's) gets it at its next `clio update`. No key, nothing sent out, no Python, no question asked: Clio is autonomous. The judge of clio-memory's sleep (`/v1/decide`) runs on the same local model.

## Goals

- `clio setup` (install) and `clio update` download Temis pinned to HF `imontes/temis` commit `23fd289bc372ca24d676257194d1924013a2809a` — `decisor.int8.onnx` (168,701,606 B, sha256 `8fc29cb129100f8fc6e7e43a4998bbdb84dc45e961ff728f8be65ad7ba32dfe1`), `tokenizer.json` (`86c1dfbab59efebe083ddf7dfcec3c869f8315f3e6102c3bb7335f65fca7356f`), `config.json` (`86f89f1587082dd34cb8bef92e4b1477a58cbb284fc6dabe389ad5083d7486cb`) — with the downloader that already fetches the embedding model (kept when right, swapped in only when every file verifies), into `~/.cache/clio-models/temis-0.2.0/`.
- A Rust port of Temis' `Decider` (Python `temis/runtime.py`, `encoding.py`, `schema.py`, `calibration.py`, the answer shape of `api.py`) in the clio-memory library, on the `ort` + `tokenizers` it already uses for embeddings. It answers the same JSON the remote API answers (`{"model","answers","usage"}`, answers rounded to 2 decimals as `api.py` does), so every caller and threshold keeps its meaning.
- The judge is on, local, after setup or update, without asking. Iván's config (`jev.base_url = https://api.imontes.dev/temis`) becomes local on his next update.
- `clio doctor` says the judge is local and which Temis, or why it is not.

## Non-goals

- Changing Temis' model, questions, thresholds or callers. (The HF model is Temis 0.2.0; production serves 2.4.1. Iván chose the HF commit; the bench says 0.2.0 is at least as good on Clio's cases.)
- GPU, batching, a Python fallback, `score` questions beyond what the port gets for free.
- Removing the remote path: an explicit remote judge (TypeSafe, or a Temis URL other than Iván's public one) keeps working as today.
- The automatic new session when the judge marks a conversation (separate, pending design).

## Anti-goals

- A judge that answers differently from Temis' own `Decider` on the same input and machine. Parity is tested, not assumed.
- A Clio that stops working because the model is missing, the download failed, or this platform has no ONNX Runtime (macOS x86_64): then the judge is off (or stays remote if configured), Clio goes on, doctor says why, the next update retries.
- Several copies of a ~600 MB model in RAM when one would do.
- Anything that sends a question or its text off the machine when the judge is local.

## Constraints

- Inference must run one question per `session.run`, batch 1, unpadded (int8 dynamic quantization takes one scale per tensor, so padding or other questions change the answer). Same tokenization as Python: `add_special_tokens=false`, no truncation, the sequence `[bos] + "{kind} question: {instructions}"[:160] + per option (marker + " " + option_text[:80]) + eos + state[:budget] + eos`, special ids by name (`<s>`=0, `</s>`=2, `<pad>`=1, `<|reserved_token_1|>`=4). State rendering as `schema.render_state`, including Python `str()` spellings (`True`, `False`, `None`, floats) and the 40,000 code-point cut. Calibration `accuracy` (`temperatures_accuracy`), softmax in f32, answers rounded to 2 decimals.
- Key and option order: the port takes the JSON value it is given, in the order it is given (today Clio's values are key-sorted, clio-memory binary's are in written order); it does not reorder.
- ONNX Runtime: the one clio-memory already installs (1.31.1 CPU, `load-dynamic`, telemetry off), initialized once per process — the Temis session must share clio-memory's runtime environment, not start a second one.
- No new crates. Clippy rules of each repo (Clio forbids `std::process::Command::new`).
- clio-memory runs the judge in up to four Clio processes (chat, tool host, MCP, sleep). The model loads lazily, unloads after idle like the embedding model, and Clio asks clio-memory's daemon for decisions (one copy) where it already asks it for vectors; a process that must not start the daemon (the tool host: its environment holds secrets) uses a running daemon if there is one, else loads its own.
- Threads: 4 intra-op (Temis' default).

## Approaches

- **A. Port `Decider` to Rust inside the clio-memory library (chosen by Iván).** No Python, no service to install; reuses ort/tokenizers/runtime/downloader/daemon. Cost: two implementations of the decider → a parity test against Python goldens.
- **B. Run `temis.server`/`api.py` as a local Python service.** Needs Python + onnxruntime on every machine and a service to keep alive; rejected.
- **C. Keep the remote API, give everyone a key.** Not local, not autonomous; rejected.

## Design

### clio-memory (library, feature `granite`; release v0.17.0)

1. **`temis_local` module**: `LocalTemis::load(dir) -> Result<LocalTemis>` (reads `config.json`, `tokenizer.json`, checks `decisor.int8.onnx` looks like ONNX; session created lazily on the shared runtime environment, unloaded after idle) and `decide(&self, body: &serde_json::Value) -> Result<serde_json::Value>`, where `body` is exactly what the remote API takes (`{"model"?, "state", "questions", "context"?}`) and the result exactly what `api.py` returns (`model: "temis-0.2.0"`, `answers`, `usage.input_tokens`). Validation as `api.py` where it decides behavior (≤12 options, non-empty instructions; a question that cannot be encoded is an error, never an out-of-range gather). No 20-question cap (a local judge has no reason to refuse Clio's preprompt).
2. **Model spec** next to the embedding model's (`ModelSpec` with repo `imontes/temis`, the rev, dir `temis-0.2.0`, the three files with size and sha256), exposed like `model_pin()` so Clio's downloader uses it; and the path where it lands.
3. **Daemon op `decide`** (body in, answer out) served by the daemon that holds the embedding model, with the same lazy load/idle unload; a client (`RemoteTemis`-like) that Clio uses through its existing daemon connection rules.
4. **clio-memory's own judge** (`temis::from_data` used by the sleep's `PairJudge`): when the local model is installed and the runtime loads, use it (no URL, no token, no curl); else the current HTTP config as today.
5. The clio-memory binary's own `setup model` installs Temis too (same installer), so a standalone clio-memory gets the local judge.
6. Parity: a script (kept in clio-memory, run with temis' venv) writes goldens for a fixed set of cases (from temis `data/cliolike.jsonl`, `templates.py`, plus edge cases: sorted vs written key order, bools/None/floats, >40k chars, non-ASCII, literal special-token text, a long state hitting the budget); the fixture (ids, opt_pos, logits, final answers) is committed; a Rust test compares ids exactly, logits within 1e-4, and the 2-decimal answers equal. It runs when `CLIO_MEMORY_TEMIS_DIR` points at the model (ignored otherwise; CI does not download 169 MB).

### Clio (release v0.13.0, pinning clio-memory v0.17.0)

1. **Download**: the setup's Memory step (install and update) installs the Temis pin after the embedding model through `fetch::install_model` (a second pin; a failure is a Warn "the judge later", retried next update; on a platform without the runtime, skipped with a reason).
2. **Config**: `JevCfg` gets `local: bool` (serde default false). The Judge step, now run at install and at every update (no question), turns the local judge on when the model is installed: `jev.enabled = true`, `jev.local = true`, unless the person has an explicit remote judge (`jev.enabled` and `base_url` set to something other than Iván's public Temis URL, or `jev.enabled` with no `base_url`, i.e. TypeSafe), which it leaves alone. Iván's `base_url = https://api.imontes.dev/temis` is switched to local. The `judge` setup question (remote URL + key) is removed from the wizard and from pending questions; `--temis-url`/`--temis-key-file` still set a remote one (and `local = false`).
3. **Transport**: the Jev client gets a local transport beside the Python adapter: same request body, same response parsing, same timeouts (the call runs on a worker thread; past the timeout the answer is dropped as today), same breaker; no key, no budget spend. Built where the client is built today (chat, tool host, MCP, sleep, `clio memory sleep`). It uses clio-memory's daemon where Clio already uses it for vectors, else loads the model in-process. Model name `temis-0.2.0` in traces.
4. **Doctor**: `Jev: on, local (Temis 0.2.0)`; Warn `the judge's model is not installed: clio update installs it` / `no ONNX Runtime for this platform: the judge is off`; the python3 and vault-key checks only for a remote judge.
5. **Docs**: usage (Jev section, setup/update lines), security (S-62's fixed destinations apply only to a remote judge; a local judge sends nothing), README.

## What changes for an install

- Iván: next `clio update` downloads Temis 0.2.0 (169 MB + 7 MB), switches `jev` to local, prints one line («The judge is now local: Temis 0.2.0»); his `temis` vault secret stays (unused); clio-memory's sleep uses the local model too.
- Fresh install: the judge is on and local after setup, with no question.
- macOS x86_64: no runtime → no local judge; doctor says so.

## Left to the builder

File layout inside each crate, names of private helpers, how the worker-thread timeout is wired, how the goldens script picks its cases (within the list above), test names.

## Known, out of scope

- Literal special-token strings in a state (`<|reserved_token_1|>`) are matched as tokens, so text can plant an option marker: the remote Temis does the same; parity keeps it. Follow-up: escape them in both.
