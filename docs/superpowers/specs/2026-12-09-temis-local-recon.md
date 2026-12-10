# Temis local in Clio: recon (read-only, 2026-12-09)

Repos as read: temis `main` @ 90dc82b (runtime/encoding/calibration/schema/api identical on `feat/numeracion-0.2` @ 4d2cae6; only naming.py and export_onnx.py's `assign()` call differ). clio-memory `main` @ 886e11f (v0.16.0). Clio @ fe41295 (pins clio-memory rev 886e11f).
Paths below: `T/` = temis, `CM/` = clio-memory, `C/` = clio.

## 0. The artifact (HF imontes/temis @ 23fd289bc372ca24d676257194d1924013a2809a)

Verified against public HF metadata (`/api/models/imontes/temis/revision/<sha>?blobs=true`) and a local copy already on disk at `/tmp/claude-1000/s/848792284755/scratchpad/temis-anon/` (tmp, will vanish):

| file | size | sha256 | in HF as |
|---|---|---|---|
| decisor.int8.onnx | 168,701,606 | 8fc29cb129100f8fc6e7e43a4998bbdb84dc45e961ff728f8be65ad7ba32dfe1 | LFS (sha256 = LFS oid) |
| tokenizer.json | 6,831,096 | 86c1dfbab59efebe083ddf7dfcec3c869f8315f3e6102c3bb7335f65fca7356f | plain git blob a52051c4… (matches local) |
| config.json | 3,206 | 86f89f1587082dd34cb8bef92e4b1477a58cbb284fc6dabe389ad5083d7486cb | plain git blob f013420b… (matches local) |

Repo public, not gated. URL pattern clio-memory already uses: `https://huggingface.co/{repo}/resolve/{rev}/{file}` (CM/src/setup/mod.rs:94-101).

config.json (the parts the runtime reads):
```
version "v1120-entidades-olvido", name "Temis", semver "0.2.0", base "BSC-LT/MrBERT-es",
max_len 1024, long_max_len 1024,
temperatures (soft)        {choice 1.05, score 1.3, noul 1.1}
temperatures_accuracy      {choice 0.8, noul 0.75, score 0.85}        <- API default
temperatures_jevbench      {choice {"4":.75,"5":.75,"3":.9,"2":.5,"6":.8,"*":.8}, noul {"2":.4,"*":.4}, score {"4":.4,"5":.4,"3":.4,"10":.65,"*":.4}}
int8_fp32_layers [2,12,9,20,1], calibration_report {...}
```
ONNX graph (inspected with T/.venv python -I + onnxruntime 1.31.1 + onnx 1.23.2): IR 8, opset ai.onnx 18, producer `onnx.quantize 0.1.0`.
- inputs: `input_ids` int64 [b,t], `attention_mask` int64 [b,t], `opt_pos` int64 [b,k], `opt_mask` int64 [b,k]
- output: `logits` float32 [b,k]
- ops: 83 DynamicQuantizeLinear + 83 MatMulInteger (int8 encoder), 51 float MatMul (head + mlp.Wo of layers 2,12,9,20,1 kept fp32), 45 LayerNormalization, 23 Erf, 22 Softmax. (export: T/scripts/export_onnx.py:61-75, 117-121.)

**Version gap:** production api.imontes.dev/temis serves Temis 2.4.1 (old numbering, run v1119-cortos-review-c); README on feat/numeracion-0.2 marks 0.2.0 "on Hugging Face, not deployed". A local 0.2.0 is a model change for Iván, not just a transport change (Clio bench: 2.4.1 op/mem/del/tool 97/88/79/90 vs 0.2.0 100/81/93/94). The run dir `runs/v1120-entidades-olvido` is not on this machine; the HF copy is the only one.

## 1. Decider inference path (T/temis/runtime.py, encoding.py, schema.py, calibration.py)

### 1.1 Inputs
`decide(state, questions, context=None)` (runtime.py:150). api.py does the same steps itself (api.py:323-344).
- **questions** `{qid: {type, instructions, criteria}}` -> `parse_questions` (schema.py:105-110), order = dict/JSON order. Per question (schema.py:70-102):
  - `noul`: options always `("false","true")`; descriptions from `criteria` (keys lowercased) else `NOUL_DEFAULT` = "No, the statement is false." / "Yes, the statement is true." (schema.py:21).
  - `score`: list of >=2 levels -> options "0".."n-1"; or dict with int-like keys sorted numerically.
  - `choice`: dict >=2 entries, options = keys in given order, descriptions = values.
  - >12 options -> SchemaError. `instructions` stripped, must be non-empty.
- **state** -> `render_state` (schema.py:113-139), cut to 40,000 *code points* (Python str slicing):
  - str: stripped; if it starts with `{`/`[` it is JSON-parsed (on failure returned raw); else returned as is.
  - dict: walk; path joined with ` · `; leaf line `"{path.replace('_',' ')}: {v}"` (the `_`->space replace is on the *whole* path, nested keys included).
  - list of all dicts -> `"{prefix} [i]"` (1-based) recursion; other list -> `"path: " + "; ".join(map(str, v))`; empty list -> `"path: "`.
  - leaf values use **Python `str()`**: `True`/`False`, `None`, `0.5`, `1e+20`, a dict inside a mixed list -> `{'a': 1}` repr. A Rust port must reproduce these spellings (Clio sends `"tainted_session": <bool>` -> line `tainted session: False`).
  - lines joined with `\n`. Key order = order received.
- **context**: only api.py `_context` (list -> `"[i] p"` lines, cut 8,000 chars). Neither Clio nor clio-memory sends it. With context, max_len becomes 2048 (runtime.py:113).

### 1.2 Tokenization (encoding.py)
Tokenizer: MrBERT-es `tokenizer.json`, BPE (vocab 51,200, 109,836 merges, byte_fallback true, fuse_unk true, unk `<unk>`), normalizer = Sequence[Prepend "▁", Replace " "->"▁"], **no pre_tokenizer** (whole text is one BPE word), post_processor TemplateProcessing `<s> A </s>` (not used: `add_special_tokens=False` everywhere), JSON has no truncation/padding; Encoder also calls `no_padding()`/`no_truncation()` (encoding.py:59-60). 1,134 added_tokens (all special).
- Special ids resolved by name (encoding.py:25-28, 48-53): for this vocab `<s>`=0 (bos), `</s>`=2 (eos), `<pad>`=1, option marker `<|reserved_token_1|>`=4, context marker `<|reserved_token_2|>`=5. The module constants `BOS, EOS, PAD, OPT, CTX = 2,1,0,7,8` (encoding.py:22) are mmBERT's and are NOT what the runtime uses.
- `prefix_space` (encoding.py:65-66) = True for this vocab (" context" -> [104,1795,8593], "context" -> [8841]); `_ids()` strips ONE leading space when the text starts with " " (encoding.py:68-71).
- Sequence (encoding.py:73-96), per question, rng=None so `order = [0..n)`:
  ```
  ids = [bos] + ids(f"{kind} question: {instructions}")[:160]           # MAX_INSTR=160 (includes the "kind question:" prefix)
  for each option i: opt_pos.append(len(ids)); ids.append(OPT); ids += ids(" " + option_text(q,i))[:80]   # MAX_OPTION=80
  ids.append(eos)
  budget = max_len - len(ids) - 1
  state = ids(state_text)[:max(budget,0)]          # tokenized whole, then sliced (not tokenizer truncation)
  ids += state + [eos];  return ids[:max_len], opt_pos, order
  ```
  `option_text` (encoding.py:39-45): noul `"no: {d}"`/`"yes: {d}"`; score `"level {k} of {n-1}: {d}"`; choice `k` if k==d else `"{k}: {d}"`.
  max_len = `long_max_len` = 1024 without context (runtime.py:102-103,113).
- Edge: 12 options × 81 + 161 > 1024 -> final `ids[:max_len]` can cut markers, leaving `opt_pos` >= len -> Gather out of range in ONNX (Python would raise). Unreachable with Clio's/clio-memory's questions; a port should refuse instead.
- Edge (same as remote): literal `<|reserved_token_1|>`, `<s>` etc. inside state text are matched as added tokens even with add_special_tokens=False, i.e. text can inject an option marker. Parity requires keeping it; security may want to escape it.
- The state is re-tokenized per question in Python; caching it per call is equivalent.

### 1.3 Batching / run (runtime.py:112-141)
- `per_question` defaults True for ONNX on CPUExecutionProvider (runtime.py:98-99): each question is its own `session.run` with B=1, T=len(ids), K=n; no padding at all. Feed: ids, attention_mask all 1, opt_pos, opt_mask all 1 (int64).
- Batched path (GPU only) pads ids with 0 (= `<s>` here, masked) and opt_pos with 0.
- Output `out[0,:n]` is in marker order; `lg[e.order] = …` is identity at inference.
- Session: `intra_op_num_threads = threads` (Decider default 4, api.py `TEMIS_THREADS` default 2, compose sets 2; runtime.py:92-95, api.py:242, deploy/docker-compose.yml:10). Provider list via `_providers` (CPU only when asked).
- **Why per-question matters (numerically delicate):** every quantized MatMul is preceded by `DynamicQuantizeLinear`, which computes ONE uint8 scale/zero-point per tensor from the min/max over the whole activation tensor (all rows of the batch, padding tokens included). So in a batch, padding rows and the other questions move each question's scale and change its logits: the answer depended on which questions came with it (runtime.py:79-86 docstring; T/tests/test_per_question.py:25-32 asserts `np.array_equal` together vs alone). With B=1 and no padding the result is a function of (question, state) only. A Rust port must also run B=1, unpadded.
- Other delicate points:
  - Weights are QInt8 per-tensor, activations uint8, **no reduce_range** (export_onnx.py:61-75). On x86 without VNNI (e.g. Ryzen 5700X/Zen 3) MLAS's u8s8 AVX2 path can saturate int16 intermediates; per-channel was avoided for that reason (accuracy 0.31). So x86-AVX2, x86-VNNI and aarch64 (production VPS is 4-core ARM) can give slightly different logits: bit-exact parity only on the same CPU + same ORT version (1.31.1). Python bench on 2.4.0: int8 answers agree with fp32 reference 0.94 overall, 0.988 on cliolike; repeatable 1.0 across processes (runs/v1112-mrbert-cortos/bench_cpu.json).
  - mlp.Wo of 5 outlier layers and the head stay fp32 on purpose (int8 there cost 4 points).
  - masked options get -1e4 inside the graph (model.py:27); irrelevant at B=1.

### 1.4 Calibration and probabilities (runtime.py:104-110,143-148; calibration.py:78-84)
- Decider default `calibration="accuracy"`; api.py uses the default -> `temperatures_accuracy` (scalar per kind: choice 0.8, noul 0.75, score 0.85). "soft" = `temperatures`; "jevbench" = per (kind, n) dict with "*" fallback; jevbench falls back to accuracy if absent; accuracy falls back to soft if absent.
- `pick_temperature(temps, kind, n)`: dict -> `t[str(n)]` else `t["*"]` else 1.0; scalar -> it; missing -> 1.0.
- `p = softmax(logits / T)` computed in **float32** (logits are f32 numpy; numpy 2.5.4 keeps f32 when dividing by a Python float; `z - z.max()`, `np.exp`, `/ sum`). Then `make_answer` (runtime.py:159-164) casts to f64: label = options[argmax] (first max on ties), confidence = p[argmax], probabilities {option: p}, `expected` = Σ int(o)·p for score.
- numpy's f32 exp is SIMD with its own ULP error; Rust `f32::exp` can differ in the last bits -> fine after rounding, except values sitting on a rounding/threshold boundary.

### 1.5 Output structure
- api.py `format_answer` (api.py:312-320), **rounded to 2 decimals with Python `round`** (half-even on the binary value):
  - noul `{"type":"noul","noul": p_true}`
  - choice `{"type":"choice","choice": label,"confidence": c,"probabilities": {k: p}}`
  - score `{"type":"score","score": E[level],"confidence": c,"legend": {k: desc},"probabilities": {...}}`
- Response `{"model": "temis-<semver>", "answers": {...}, "usage": {"input_tokens": Σ len(ids), "output_tokens": 0}}`; headers x-temis-request-id/run/uncertainty/latency-ms. `uncertainty()` runtime.py:167-173.
- Clio's thresholds (0.9, 0.1, 0.7, 0.6, 0.5) are compared today against these **2-decimal** values (e.g. a raw 0.8951 arrives as 0.9 and passes `>= 0.9`). To keep today's behavior the port must round the same way before thresholds.
- `schema.Answer.to_typesafe` (schema.py:50-63) is a different (4-decimal) shape used by server.py, not by the deployed API.

## 2. The two remote APIs being replaced

Both routes are the same handler in api.py: `/v1/decide` (api.py:351-353) and `/v1/systemone` alias (api.py:356-358, hidden). Auth Bearer, compare_digest (api.py:295-298). Model must be one of `temis-<semver>`, `temis-latest`, `temis` else 400 (api.py:237, 324-326). Pydantic limits (api.py:140-172): ≤20 questions, choice criteria 2..12, instructions 1..2000 chars, extra fields ignored; questions re-dumped with `exclude_none` then `parse_questions`. Errors `{"detail":{"error_type","message"}}`, 400/401/429. One forward at a time (`threading.Lock`, api.py:238,332). server.py's `/v1/systemone` (server.py:98-106) is the local review UI's Service (store, precedents, retrieval) and is NOT what api.imontes.dev runs (deploy rsyncs api.py, runtime.py, schema.py, encoding.py, naming.py[, calibration.py]: deploy/deploy.sh:20-21).

### 2a. Clio -> `/v1/systemone` (Jev adapter)
- Wire: C/crates/clio-jev/src/client.rs:287-304 builds `{"model", "state": Clean value, "questions": Questions::to_json()}`; transport = `python3 -I adapters/jev/jev_systemone.py` with `{"key","body"}` on stdin (client.rs:86-148); adapter POSTs `${JEV_BASE_URL}/v1/systemone`, only to `api.typesafe.ai` or `api.imontes.dev/temis` (or loopback http), no redirects, 3 s default timeout (C/adapters/jev/jev_systemone.py:18-23,59-77).
- Questions it can send (clio-jev/src/wire.rs:64-175): only `noul {type,instructions}` (never criteria) and `choice {type,instructions,criteria}` with 1..=255 options (Temis accepts 2..12; >12 or 1 option -> 400 -> no answer). Never `score`.
- Expected back (wire.rs:213-255): `model` string 1..80 chars (required), `answers` with exactly the asked names, noul `noul ∈ [0,1]`, choice `choice ∈ options` + `confidence ∈ [0,1]`, `usage.input_tokens` (u64, else estimate bytes/3). Extra answers -> error.
- Client behavior to keep or drop: breaker 3 fails / 60 s, daily budget 2,000,000 input tokens, timeout 3 s (client.rs:33-43, 216-285), 32 KiB state cap (client.rs:12,228), `model_changed()`.
- **Key ordering:** Clio's serde_json has no `preserve_order` (cargo tree: no such feature in clio-brain's graph), so every `json!` object and the `Questions` BTreeMap are serialized with **keys sorted**: questions, choice criteria (option order!) and state keys (render_state line order) all reach Temis alphabetically. E.g. category options arrive as architecture, bugfix, config, decision, discovery, learning, none, pattern, preference, profile, not as written (memory_judge.rs:128-144). Option order changes answers (README: option-rotation flip rate 0.115–0.151), so a local port must feed the same sorted order to reproduce today's answers/thresholds.
- Callers and the Decider calls they need (all `decide(state, questions)` without context, calibration accuracy, 2-dec rounding):
  - `MemoryJudge` (C/crates/clio-brain/src/memory_judge.rs): `guard_answers` 2 noul + 1 choice(10) on `{text,title,category,tainted_session}` (:118-166, thresholds :36-41); `injection_score` 1 noul on `{text,source}` with optional longer timeout (:181-200); `relation` choice(5) on `{proposal,other}` (:209-239, ≥0.7); `preserved` noul on `{original,merged}` (:243-256, ≥0.9); `place` choice(3) (:260-297, ≥0.6).
  - preprompt (C/crates/clio-brain/src/pi/preprompt.rs:509-534 `first_call`: one noul per catalog tool + `NEEDS` on `{person_message}`; :537-575 `relevant`: one noul per candidate memory on `{person_message, memories:{mN: text}}`; threshold 0.5 `clio-jev/src/catalog.rs:10`). Can exceed api.py's 20-question cap (then 400 = no answer today); a local Decider has no cap.
  - review `needs_review` (C/crates/clio-brain/src/cli/chat/review.rs:726-745), merge judge in `clio memory sleep` (C/crates/clio-brain/src/cli/sleep.rs:33-36), MCP server tool host (C/crates/clio-brain/src/cli/mcp.rs:179-193), tool-host process via env (C/crates/clio-brain/src/cli/jev.rs:115-145, main.rs:190).
- Model name sent: `temis-latest` when base_url is TEMIS_URL (jev.rs:71-76, from `clio_memory::temis::DEFAULT_MODEL`), else `jev-latest`.

### 2b. clio-memory -> `/v1/decide`
- CM/src/temis.rs: body `{"model","state","questions"}` (temis.rs:367-378) via `curl --config -` (token on stdin; max-time 10 s; temis.rs:243-273); reads only `answers`; 3 consecutive failures turn Temis off for the process (temis.rs:18, 345-395). States cut to 4,000 chars per memory (temis.rs:16, 487-489).
- Only two questions, both via `sleep::PairJudge` (CM/src/sleep/mod.rs:42-47; impl temis.rs:500-507):
  - `preserved(original, merged)`: noul `se_conserva` on `{"original","unido"}` -> `noul` as f32 (temis.rs:398-412).
  - `relation(proposal, other)`: choice `relacion` (conflicts_with, scoped, compatible, related, ninguna) on `{"propuesta","otra"}` -> (Relation, confidence) (temis.rs:415-444).
- Same key-order effect: inside Clio (library without `cli`, so no preserve_order) the state/criteria go sorted; from the clio-memory binary (`cli` = `serde_json/preserve_order`, CM/Cargo.toml:16) they go in written order. Today the same question gets different option orders depending on which binary sleeps.
- Temis is NOT an `engine::Decider` today: `Engine::with_decider` (CM/src/engine.rs:299-317, trait CM/src/decider.rs:13-17) only has `NearDuplicateDecider`. Temis reaches clio-memory only through `run_judged` (sleep): clio-memory binary `sleep` (CM/src/bin/clio-memory/main.rs:876-886) and Clio's `clio memory sleep` (C/crates/clio-brain/src/cli/sleep.rs:68-80, both via `clio_memory::temis::from_data`).
- Config `load` (temis.rs:54-97): env `CLIO_MEMORY_TEMIS_URL`+`_TOKEN` > Clio vault (`XDG_RUNTIME_DIR/clio/vault-gateway.sock`, secret `temis`, tool `jev`, domain = host of URL; URL = temis.json's or DEFAULT_URL `https://api.imontes.dev/temis`) > `<data>/temis.json` `{url,token,model}` (0600). `setup temis --url/--check/--remove` checks `/health` + `/v1/model` (main.rs:663-723). Doctor: `info temis: configurado (url)` / `no configurado` (CM/src/bin/clio-memory/commands.rs:372-376).

## 3. Rust pieces to reuse

### ort / tokenizers
- clio-memory Cargo.toml:21,26-27: `ort = "=2.0.0-rc.15"`, `default-features = false`, features `["std","load-dynamic","api-22"]`; `tokenizers = "0.21"` (lock 0.21.4), `default-features = false`, `["fancy-regex"]`; both optional behind feature `granite`. Clio has no direct dep: clio-brain features `default = ["model2vec","granite"]` forward to clio-memory (C/crates/clio-brain/Cargo.toml:16-18,27); C/Cargo.lock has ort/ort-sys 2.0.0-rc.15, tokenizers 0.21.4.
- Runtime: **dynamic, never bundled, nothing downloaded at build time** (`load-dynamic`, no `download-binaries`). Library resolved at run time (CM/src/granite.rs:50-57): `ORT_DYLIB_PATH` > `<dir>/../onnxruntime/ort/lib/libonnxruntime.{so,dylib}` > system. Loaded once per process in a private `OnceLock<Environment>` (granite.rs:40, 71-83) via `ort::init_from(path)…with_telemetry(false).build()`; refuses to start unless `ORT_DISABLE_TELEMETRY=1` (`clio_memory::private_runtime()`, CM/src/privacy.rs:4-28). That `env()` is private: a Temis session in the same process needs clio-memory to expose it (or the same path logic), since the dylib can be initialized only once.
- Execution provider: CPU only, default `Session::builder(env)…commit_from_file` (granite.rs:174-177), no thread setting (ORT default = all physical cores). Temis' Python uses 4 (api: 2).
- Published runtime archives = ORT **1.31.1** CPU (same version as Temis' venv and deploy): linux x86_64, linux aarch64, macOS arm64 only (CM/src/setup/mod.rs:578-610); macOS x86_64 and others get none (Granite falls back to potion there). Hosted on clio-memory's GitHub release `onnxruntime-1.31.1` (Microsoft's repo left GitHub). Installed to `~/.cache/clio-models/onnxruntime/ort/` with a `.sha256` mark (mod.rs:568, 650-698). Iván has `~/.cache/clio-models/{granite-embedding-311m-multilingual-r2,onnxruntime,potion-multilingual-128M}`.
- Opset 18 / IR 8 model needs ORT ≥1.14; `api-22` needs ≥1.22: 1.31.1 fits.
- Python side uses tokenizers 0.23.3, Rust 0.21.4: Prepend normalizer, byte_fallback BPE and list-of-pairs merges are supported in 0.21, but token-id parity is unverified.

### Embedding code to copy (CM/src/granite.rs)
`Granite::load_file_idle` checks files + `looks_like_onnx` (≥1 MiB, first byte 0x08) and loads the runtime early (:123-148, 154-162); model+tokenizer read lazily in `IdleCache` (unloaded after 60 s idle, CM/src/idle.rs:11); `run()` builds `Tensor::from_array((shape, Vec<i64>))`, `session.run(ort::inputs!["input_ids" => …, "attention_mask" => …])`, `try_extract_tensor::<f32>()` (:208-248); one text per run for the same padding reason as Temis (:194-195); panics caught (`catch_panic`).
Sharing: clio-memory's daemon holds the only embedding model per data folder, ops `call/embed/model/status/shutdown` (CM/src/daemon/mod.rs:149-165); Clio uses it via `memory_daemon::shared` except in processes holding a secret in their env (tool host) (C/crates/clio-brain/src/memory_daemon.rs:1-40). Clio's judge runs in up to 4 processes (chat, tool host, MCP, sleep): one model copy each unless a daemon op is added.

### Downloaders
- clio-memory: `ModelSpec {repo, rev, dir, files[{remote, local, sha256, size}]}` + `url()` (CM/src/setup/mod.rs:70-102); `install_model(dest, (name,sha256) pairs, fetch)` keeps a file whose sha256 matches, else fetches to `.{name}.download`, renames only when sha256 matches (mod.rs:525-556); `install_runtime` (archives -> staging dir -> `.sha256` mark -> rename, mod.rs:650-698). Fetch = `curl -q -fsSL --retry 3` (`curl_get`, `curl_get_watching`, `curl_fetch`: mod.rs:702-805); used by `setup model` (CM/src/bin/clio-memory/setup_flow.rs:590-631; main.rs:914-935). Files land in `~/.cache/clio-models/<name>/`.
- Clio (`clio setup`/`clio update`): C/crates/clio-brain/src/cli/setup/fetch.rs. `get` = curl https-only, TLS≥1.2, no https->http redirect, stall 60 s (:250-306); `get_verified` deletes on sha mismatch (:334-347); `install_model(home, ModelPin, on)` (:775-850): runtime archives first (kept by `.sha256` mark), then all files gathered in hidden `.<dir>.partial` (files already right are copied, others downloaded+verified) and swapped in only when every file verifies; returns whether anything changed. `ModelPin` is built from clio-memory's own spec (`model_pin()`, :197-233); `Pins.model` is a single `Option<ModelPin>` (:127-135), called from the Memory step (C/crates/clio-brain/src/cli/setup/steps.rs:950-981; failure -> Warn "model later", retried next update). A judge model needs a second pin (or a Vec) through the same `install_model`.

## 4. Configuration today

Clio (`~/.config/clio/config.json`, `JevCfg` C/crates/clio-brain/src/cli/home.rs:228-257): `jev.enabled` (default false), `jev.memory` (true), `jev.tool_hints` (true), `jev.base_url` (None = TypeSafe). Temis selected only when base_url equals `https://api.imontes.dev/temis` (`is_temis`/`key_for`, cli/jev.rs:31-45): secret `temis` toward domain `api.imontes.dev`, tool `jev`; else secret `jev` toward `api.typesafe.ai`. Model `temis-latest` / `jev-latest`.
- Iván's install: config.json `jev = {"base_url": "https://api.imontes.dev/temis", "enabled": true}`; vault secret `temis` dest `jev:api.imontes.dev`; no `temis.json` in `~/.local/share/clio` (clio-memory's sleep gets the key from the vault with DEFAULT_URL); no `answers.json` at `~/.local/share/clio/answers.json`.
- Setup question `judge` (C/crates/clio-brain/src/cli/setup/questions.rs:61-70): pending only if unanswered, `jev.enabled` false and a vault is coming. `ask_judge` (steps.rs:1213-1264): choice Skip / "I have my own Temis" -> URL (prefilled TEMIS_URL; must map to secret `temis`) -> masked key; `--yes` needs `--temis-url` + `--temis-key-file`. Step `Judge` (steps.rs:1266-1289): `vault::put(temis, jev:api.imontes.dev)`, then config `jev.enabled=true`, `jev.base_url=url`. Texts in C/crates/clio-brain/src/cli/setup/text.rs:157,214-223 ("The judge reads outside text before the model does", "I have my own Temis"). Fresh installs: judge off unless a URL and key are given.
- Doctor (C/crates/clio-brain/src/cli/doctor.rs:464-510 `jev_report`): Pass "Jev: off"; Warn if `python3` missing; vault `check(secret,"jev",domain)` -> Pass "Jev: on; the key is in the vault and can only be used toward {domain}" / Warn with `clio vault put {secret} --dest jev:{domain}`.
- Security doc ties: S-44 (scrub before Jev), S-62 (fixed destinations, key on stdin) in C/docs/security.md:18,82; decision C/docs/decisions/0006-local-first-vps-optional.md:29; usage C/docs/usage.md:880-884. A local judge removes the key/destination/python3 requirements those describe.
- clio-memory: temis.json / env vars / vault, `setup temis`, doctor line (section 2b).

## 5. Resource numbers found
- Model file 168.7 MB (README calls MrBERT int8 "152–161 MB").
- Python bench, Temis 2.4.0 int8 (same architecture as 0.2.0), Ryzen 7 5700X, ORT 1.31.1, before per-question (runs/v1112-mrbert-cortos/bench_cpu.json, 2026-11-12): **peak RSS 1,135 MB** (whole Python process, all suites incl. 1024-token states); cold start (load + first call) 1.39 s @1 thread, 0.94 s @4, 0.88 s @8. p50 / p95 per call @4 threads: cliolike 160 / 555 ms (36 ms/question), jevbench 55 / 693, td 953 / 1,563, hardlike 1,350 / 2,232, all 532 / 1,816. @8 threads cliolike p50 108 ms; @1 thread 526 ms.
- runtime.py:79-86: per-question on 2.4.0 int8, 4 threads: p50 579 -> 522 ms, typed-decisions 1,001 -> 742 ms. README: td 856 -> 682 ms/case, hard-like 1,322 -> 1,176 ms.
- README: "29 ms median per call on Clio's benchmark (1 to 4 questions) on a Mac; about 100–170 ms for 3 questions on the 4-core ARM VPS". Rejected packed layout: memory 1,135 -> 614 MB; banded attention +220 MB.
- Production: 2 threads, docker `mem_limit: 2g`, `cpus: 2` (deploy/docker-compose.yml:10,21-22). Remote seen from Clio: median 692 ms, p95 2,812 ms (C/docs/mediciones/2026-11-29-judge-diagnosis.md:822-825). Jev client timeout 3 s.
- For comparison Granite q8: ~490 MB RAM, 26 ms per memory (CM/src/granite.rs:3-4).

## 6. Fixtures for a Rust-vs-Python parity test
- No golden outputs for 0.2.0 exist on disk (run dir not local; all `runs/*/eval_*.json` are older models, probabilities rounded to 4 decimals; benchmarks/jevbench/*-results.jsonl are 1.0.11/2.0.0/2.4.0, rounded to 2).
- Usable inputs: `T/data/cliolike.jsonl` (316 Clio-shaped cases, 2,045 questions, with gold), `T/data/hardlike.jsonl` (1,620, long states), `T/data/patrones.jsonl`, `T/runs/v1112-mrbert-cortos/bench_workload.jsonl` (320 calls over td/hardlike/jevbench/cliolike, long states included), `T/temis/templates.py` (6 examples incl. JSON states).
- Unit-level: T/tests/test_core.py:50-67,248-253 (encoding invariants), T/tests/test_per_question.py (batch invariance), T/tests/test_calibration.py, T/tests/tiny.py (random 4-layer ModernBERT with MrBERT vocab, needs torch+HF download; good for a tiny ONNX in Rust CI).
- To make goldens: T/.venv already has onnxruntime 1.31.1, tokenizers 0.23.3, numpy 2.5.4 (= deploy pins). Dump per question: render_state text, `Encoder.encode` ids/opt_pos, raw logits, accuracy-calibrated probs, api.py 2-dec answer; compare in Rust ids exactly, logits within ~1e-5 on the same machine/threads, 2-dec answers equal. Include cases with sorted vs written key order, bools/None/floats in state, >40k chars, non-ASCII, and literal special-token strings.
