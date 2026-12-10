# Temis local Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

## Plan rulings

Gaps or conflicts in the spec, resolved here (what · why):

1. **Temis leaves memory after 5 minutes idle** (`TEMIS_IDLE = 300 s`), not Granite's 60 s · a reload costs about 1 s plus reading 169 MB, which is a third of Jev's 3 s limit, and chat turns are often more than a minute apart.
2. **One `LocalTemis` per process** (`temis_local::shared(dir)`, the first folder wins), used by the daemon, by clio-memory's sleep judge and by Clio's in-process judge · Clio builds a Jev client every turn (`review::needs_review`), and `clio memory sleep` has two judges. Without this, each one would load its own copy (anti-goal).
3. **`temis::from_data(data, home)` takes the home** · the model lives under the home, not the data folder. Clio's `clio memory sleep` passes `dirs.home`.
4. **When Clio falls back to its own process.** It judges in-process when there is no daemon, when the daemon is older than 0.17.0, or when the daemon answers that it has no judge (`NO_JUDGE`). Any other error from the daemon is "no answer" · the spec says "daemon, else in-process" but not which failures fall back.
5. **The worker-thread transport is a generic `clio_jev::Local`** (it wraps a closure). The clio-memory side lives in clio-brain (`memory_daemon::LocalJudge`) · clio-jev has no clio-memory dependency and stays model-free.
6. **`context` and `score` are ported** · each is a few lines of `encoding.py` and `api.py`, and the spec's body lists `context?`. Without them, a body that carries them would be answered differently, silently. Each has one golden case.
7. **What the Judge step does, where the spec leaves it open:**
   - (a) A judge that is already local is never changed again. So `"enabled": false` with `"local": true` is how a person keeps it off. Otherwise every update would turn it back on.
   - (b) `--temis-url`/`--temis-key-file` note `judge: remote` in `answers.json`. Iván's URL is switched to local only when that note is absent. The flags only accept Iván's URL (`temis_ok`), so without the note the next update would undo them.
   - (c) Switching to local removes `base_url`.
   - (d) The step also runs in Repair, because an install left half done is finished by running it again.
8. **clio-memory installs Temis only with the Granite choice** (in `setup` and in `setup model`), also when Granite is already installed · the judge needs ONNX Runtime, and only that choice installs it (the Potion choice deletes it).
9. **The body is validated as api.py's pydantic models validate it, where that decides between an answer and a refusal:**
   - types;
   - instructions of 1 to 2000 characters;
   - 2 to 12 choice options;
   - criteria written as text;
   - a model alias;
   - the state's type.

   There is no cap of 20 questions. A question whose option markers the 1,024-token cut would drop is refused.
10. **The goldens script validates with api.py's own `DecideRequest`, minus its cap of 20 questions** (a subclass) · that way the fixture also pins the no-cap behavior.
11. **clio-memory's `doctor` says `info temis: local (Temis 0.2.0)`** when the model and its runtime are there · the sleep now uses the local judge, so the old line («no configurado») would be wrong.

**Goal:** Clio and clio-memory run Temis 0.2.0 on the machine. The judge is downloaded from Hugging Face in setup and update, runs in Rust through clio-memory's ONNX Runtime, and answers exactly what the remote API answers. There is no key, no network call and no question to the person.

**Architecture:**

- **clio-memory v0.17.0:**
  - It gets `temis_local`, a Rust port of Temis' `Decider`: schema, rendering, encoding, calibration, the answer's shape.
  - It shares the ONNX Runtime environment with Granite.
  - Its daemon gains a `decide` op, and its own sleep judge uses the local model when it is installed.
- **Clio v0.13.0 pins clio-memory v0.17.0:**
  - It downloads the Temis pin in its Memory step, and its Judge step (with no question) turns `jev.local` on.
  - The Jev client gets a `Local` transport. That transport asks clio-memory's daemon, or else the model loaded in the process.

**Tech Stack:** Rust (edition 2024): `ort =2.0.0-rc.15` (`load-dynamic`), `tokenizers 0.21`, `serde_json`. Python 3, only for the goldens script (temis' venv: onnxruntime 1.31.1, tokenizers 0.23.3, numpy 2.5.4, pydantic 2.14.3).

**Spec:** `docs/superpowers/specs/2026-12-09-temis-local-design.md` (approved). The facts, file:line, are in `docs/superpowers/specs/2026-12-09-temis-local-recon.md`. Read both before any task.

**Repos and paths:**

- **clio-memory** (`CM/`): `/home/imontes/Projects/personal/agent/clio-memory`, branch `feat/temis-local` off `main` 886e11f.
- **Clio** (`C/`): `/home/imontes/Projects/personal/agent/clio`, branch `feat/temis-local`.
- **Temis Python** (`T/`, read only): `/home/imontes/Projects/personal/agent/temis`, with its venv at `T/.venv`.

## Global Constraints

- **The Temis pin.** HF `imontes/temis` at commit `23fd289bc372ca24d676257194d1924013a2809a`. Files are at the repo root, served at `https://huggingface.co/imontes/temis/resolve/<rev>/<file>`:

  | file | size (bytes) | sha256 |
  |---|---|---|
  | `decisor.int8.onnx` | 168701606 | `8fc29cb129100f8fc6e7e43a4998bbdb84dc45e961ff728f8be65ad7ba32dfe1` |
  | `tokenizer.json` | 6831096 | `86c1dfbab59efebe083ddf7dfcec3c869f8315f3e6102c3bb7335f65fca7356f` |
  | `config.json` | 3206 | `86f89f1587082dd34cb8bef92e4b1477a58cbb284fc6dabe389ad5083d7486cb` |

  It installs into `~/.cache/clio-models/temis-0.2.0/` (`TEMIS.dir = ".cache/clio-models/temis-0.2.0"`).
- **The model's names.**
  - Its id is `temis-0.2.0`, built as `name.lower() + "-" + semver` from `config.json`.
  - The ids accepted in a request are that one, `temis-latest` and `temis`. An absent model means `temis-latest`.
  - The label shown to people is `Temis 0.2.0` (`TEMIS_LABEL`).
- **Inference:**
  - One question per `session.run`, batch 1, with no padding.
  - Inputs: `input_ids`, `attention_mask` (all 1s), `opt_pos` and `opt_mask` (all 1s), every one int64. The output is `logits`, f32 `[1,k]`.
  - 4 intra-op threads.
- **Tokenization:**
  - `encode(text, add_special_tokens=false)`, with no truncation and no padding. Special ids are looked up by name: `<s>` = 0, `</s>` = 2, `<pad>` = 1, `<|reserved_token_1|>` = 4 (the option marker) and `<|reserved_token_2|>` = 5 (the context marker).
  - `prefix_space` holds when `len(ids(" context")) > len(ids("context"))`. When it holds, one leading space is dropped before a text is encoded.
  - The sequence is `[bos] + ids("{kind} question: {instructions}")[:160]`, then for each option `(marker + ids(" " + option_text)[:80])`, then `eos + state_ids[:budget] + eos`. Here `budget = max_len - len(prefix) - 1`, and `max_len` is 1024 (`long_max_len`), or 2048 when there is context.
- **State rendering** follows `schema.render_state` exactly, with Python `str()` spellings, a cut at 40,000 code points, and key order as received (no reordering).
- **Calibration** is `temperatures_accuracy`: choice 0.8, noul 0.75, score 0.85. The softmax runs in f32. Answers are rounded to 2 decimals the way Python's `round` does (`format!("{x:.2}")` matches it; checked).
- **The answer's shape** follows `api.py` `format_answer`:
  - the whole answer: `{"model","answers","usage":{"input_tokens":Σ len(ids),"output_tokens":0}}`;
  - noul: `{"type","noul"}`;
  - choice: `{"type","choice","confidence","probabilities"}`;
  - score: `{"type","score","confidence","legend","probabilities"}`.
- **The ONNX Runtime** is the one clio-memory already installs: 1.31.1 CPU, `load-dynamic`, telemetry off (`ORT_DISABLE_TELEMETRY=1`). It is loaded once per process, through the environment Granite uses.
- **No new crates** in either repo. Lints: `unsafe_code = forbid` and `clippy::unwrap_used = deny` (allowed in tests). Clio forbids `std::process::Command::new`; use `clio_core::child::command`.
- **Messages:**
  - clio-memory's user-facing messages are in Spanish.
  - Clio's installer texts are in both languages, in the `M` table (`C/crates/clio-brain/src/cli/setup/text.rs`).
  - The rest of Clio (doctor, client errors) is in English.
- **Checks before each commit:**
  - clio-memory: `cargo fmt --check`, `cargo clippy --all-targets --all-features -- -D warnings` and `cargo clippy --lib --no-default-features --features model2vec,granite,telemetry -- -D warnings`.
  - Clio: `cargo fmt --all --check` and `cargo clippy --workspace --all-targets --all-features -- -D warnings`.
- **Gated tests.** They run only when `CLIO_MEMORY_TEMIS_DIR` holds the three files, and say "skipped" otherwise; CI does not download 169 MB. To run them:
  - Set `M=/tmp/claude-1000/s/848792284755/scratchpad/temis-anon` if that folder exists.
  - Otherwise use a fresh empty folder: `M=$(mktemp -d)`, then `curl -fL -o $M/<file> https://huggingface.co/imontes/temis/resolve/23fd289bc372ca24d676257194d1924013a2809a/<file>` for each of the three files, and check them with `sha256sum`.
  - The runtime: `ORT_DYLIB_PATH=$HOME/.cache/clio-models/onnxruntime/ort/lib/libonnxruntime.so`. `ORT_DISABLE_TELEMETRY=1` already comes from `CM/.cargo/config.toml`.
- **Commits:**
  - Each message ends with the lines `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` and `Claude-Session: https://claude.ai/code/session_01JYqQ68XaPHxkgLFJpCB4pV`.
  - No task pushes, tags or releases; the controller does.

## Review Focus

1. **The first judgment after idle or at the start of a chat.** A cold load can pass the 3 s limit. That call must come back at its limit as "no answer", and must not hold the chat or open the breaker; the next call answers. Tested in Task 13.
2. **A clio-memory daemon older than 0.17.0 still running after `clio update`.** Clio must not send it a request (a newer client makes it leave, and the agents lose it), and must judge in its own process. Tested in Task 14.
3. **A judge folder that is incomplete or corrupt** (a download that was cut, a file deleted later). The judge is not turned on, loading refuses the file without a panic, and Clio goes on. Tested in Tasks 5 and 12.
4. **A person who turned the judge off, or who chose TypeSafe or a remote Temis by flags.** `clio update` must leave it as it was. Tested in Task 12.
5. **Several threads or processes judging at once** (chat, tool host, sleep). There is at most one model per process, and each answer is the one it gets alone. Tested in Task 5.

---

# Part 1: clio-memory v0.17.0

Every new file under `CM/src/temis_local/` is compiled only with feature `granite`. Add `#[cfg(feature = "granite")] pub mod temis_local;` to `CM/src/lib.rs` in Task 1.

### Task 1: Questions and state rendering

**Files:**
- Create: `CM/src/temis_local/mod.rs` (only `mod schema;` and the module doc for now)
- Create: `CM/src/temis_local/schema.rs` (with its unit tests)
- Modify: `CM/src/lib.rs` (the module declaration)

**Interfaces:**
- Produces, all `pub(crate)` in `schema.rs`:
  - `enum Kind { Choice, Score, Noul }` with `fn as_str(self) -> &'static str`, which gives `"choice" | "score" | "noul"`.
  - `struct Question { qid: String, kind: Kind, instructions: String, options: Vec<String>, descriptions: Vec<String> }`.
  - `fn parse_questions(questions: &Value) -> Result<Vec<Question>, String>`
  - `fn render_state(state: &Value) -> String`
  - `fn option_text(q: &Question, i: usize) -> String`
  - `fn context_text(context: &Value) -> Result<Option<String>, String>`
  - `fn py_float(x: f64) -> String`
  - `fn py_strip(s: &str) -> &str`

- [ ] **Step 1: Write the failing tests in `schema.rs`.** Values are exact.
  - `render_is_temis_lines`: the input `json!({"tainted_session": false, "ratio": 0.5, "uno": 1.0, "n": 7, "nada": null, "big": 1e20, "small": 1e-5, "lista": [1, "dos", true, null, 2.5, {"a": "b'c"}, [1, 2]], "vacia": [], "objs": [{"x_y": 1}, {"x_y": 2}], "sub_a": {"hoja_b": "v"}, "empty": {}})`, read with preserve_order, renders as:

    ```
    tainted session: False
    ratio: 0.5
    uno: 1.0
    n: 7
    nada: None
    big: 1e+20
    small: 1e-05
    lista: 1; dos; True; None; 2.5; {'a': "b'c"}; [1, 2]
    vacia: 
    objs [1] · x y: 1
    objs [2] · x y: 2
    sub a · hoja b: v
    ```

    `empty` yields no line.
  - `a_string_state_is_stripped_and_json_in_it_is_read`:
    - `"  hola  "` renders as `"hola"`.
    - `" {\"a_b\": true} "` renders as `"a b: True"`.
    - `"{no json"` renders as `"{no json"`.
    - `""` renders as `""`.
    - A top-level list of objects `[{"k":1}]` renders as `" [1] · k: 1"`.
  - `the_state_is_cut_at_40000_code_points`: a state of 45,000 `"ñ"` renders as 40,000 chars.
  - `floats_are_spelled_as_python`: `py_float` gives the following.

    | input | output |
    |---|---|
    | 0.5 | `0.5` |
    | 1.0 | `1.0` |
    | 100.0 | `100.0` |
    | 1e15 | `1000000000000000.0` |
    | 1e16 | `1e+16` |
    | 1e22 | `1e+22` |
    | 0.0001 | `0.0001` |
    | 1e-5 | `1e-05` |
    | 1.5e-7 | `1.5e-07` |
    | -2.5 | `-2.5` |
    | 0.1+0.2 | `0.30000000000000004` |
    | -0.0 | `-0.0` |
  - `options_are_parsed_as_temis_does`:
    - noul gives `options == ["false","true"]` and the default descriptions `"No, the statement is false."` / `"Yes, the statement is true."`. With `criteria {"FALSE":"n","True":""}` it gives the descriptions `["n", "Yes, the statement is true."]`.
    - choice keeps the received order of its keys.
    - score from a list gives options `"0".."n-1"`. Score from `{"2":"alto","0":"bajo","1":"medio"}` gives the descriptions `["bajo","medio","alto"]`.
  - `option_text_as_temis`:
    - noul: `"no: d"` / `"yes: d"`.
    - score: `"level 1 of 2: medio"`.
    - choice: `"k"` when the key equals its description, else `"k: d"`.
  - `refusals_as_api_py`. Each of these is `Err`:
    - an empty `questions` object;
    - an unknown `type`;
    - instructions `"   "`;
    - instructions of 2001 chars;
    - choice with 1 option, or with 13;
    - choice criteria `{"a":1,"b":2}`, where a value is not text;
    - a score list of 1;
    - a score dict with key `"x"`;
    - noul criteria that is not an object.
  - `there_is_no_question_cap`: 25 noul questions parse to 25.
  - `context_as_api_py`:
    - `"x"` gives `Some("x")`.
    - `["a","b"]` gives `Some("[1] a\n[2] b")`.
    - `null`, `""` and `[]` give `None`.
    - `[1]` is `Err`.
    - It is cut at 8,000 code points.
- [ ] **Step 2: Run them; they fail.** Run `cargo test --features granite temis_local::schema` (it does not compile yet).
- [ ] **Step 3: Implement `schema.rs`** from `T/temis/schema.py` and from api.py's pydantic models (`T/temis/api.py:140-172`). The rules the tests leave open:
  - **`py_strip`** trims `c.is_whitespace() || ('\x1c'..='\x1f').contains(&c)`, which is Python's `str.isspace`. Instructions and string states use it.
  - **Walk** as `render_state` does. The path is joined with `" · "` (the root key alone). A list whose items are all objects recurses as `"{prefix} [{i+1}]"`. Any other list makes `"{path}: " + "; ".join(str(x))`. A leaf makes `"{path}: {str(v)}"`. `'_'` becomes `' '` on the whole path at the leaf. Lines are joined with `\n`, then cut to 40,000 chars.
  - **`str()` of a value:**
    - a string is itself;
    - `True`/`False`, and `None`;
    - an integer (`is_i64`/`is_u64`) in decimal;
    - any other number goes through `py_float`;
    - an array or object nested in a list uses Python `repr`: `[a, b]` and `{'k': v}`. A string is quoted with `'`, or with `"` when it holds `'` and no `"`. Inside it, `\\`, the chosen quote, `\n`, `\r` and `\t` are escaped, and other chars below 0x20, 0x7f, and 0x80–0xa0 become `\xNN`.
    - shortcut: other non-ASCII non-printables are left as they are, and integers past u64 arrive as floats (serde_json without arbitrary_precision). Upgrade if a caller ever sends them.
  - **`py_float` algorithm.** From `format!("{:e}", x)` take the shortest digits `d` (without the point) and the exponent `e`, and let `p = e + 1`.
    - When `-4 < p <= 16`, write it positional: pad with zeros, and append `".0"` when there is no fractional digit.
    - Otherwise write `d[0]` + (`"." + d[1..]` if more digits) + `"e"` + sign + at least 2 exponent digits.
    - Keep the sign of `-0.0`.
  - **A string state** that starts with `{` or `[` (or is empty) is read with `serde_json::from_str`. If that fails, the stripped string is returned as it is.
    - shortcut: a build without `preserve_order` (Clio) reads such a string with its keys sorted, while Python keeps them. Clio never sends a string state.
  - **Validation as pydantic, then as `parse_question`.**
    - `instructions` must be a string of 1 to 2000 code points, and non-empty after `py_strip`.
    - choice: `criteria` is an object of 2 to 12 string values.
    - score: `criteria` is a list of ≥2 strings, or an object of ≥2 string values whose keys are integers (an optional leading `-` and ASCII digits), sorted by number.
    - noul: `criteria` is absent, null, or an object of string values (keys lowercased, an empty value falls back to the default).
    - more than 12 options is an error.
    - other fields are ignored.
- [ ] **Step 4: Run the tests; they pass.** Run `cargo test --features granite temis_local::schema`.
- [ ] **Step 5: Commit.** `git commit -m "feat(temis): Temis' questions and state rendering in Rust"`

### Task 2: Goldens script and fixture

**Files:**
- Create: `CM/bench/temis/goldens.py`
- Create: `CM/tests/fixtures/temis_goldens.json` (generated)
- Create: `CM/src/temis_local/tests.rs` (declared in `mod.rs` as `#[cfg(all(test, feature = "cli"))] mod tests;`; the fixture keeps written key order, and serde_json reads it that way only with `preserve_order`, which the `cli` feature brings)
- Modify: `CM/src/temis_local/mod.rs` (add `pub(crate) struct Request` and `pub(crate) fn request`)

**Interfaces:**
- Consumes: Task 1's `parse_questions`, `render_state` and `context_text`.
- Produces:
  - `pub(crate) struct Request { questions: Vec<Question>, state_text: String, context: Option<String> }`.
  - `pub(crate) fn request(body: &Value, model_id: &str) -> Result<Request, String>`. It checks:
    - `model` (absent, `model_id`, `temis-latest` or `temis`);
    - that `state` is a string, an object or an array;
    - `questions`;
    - `context`.
  - The fixture's shape, which later tasks read:

    ```
    {"model":"temis-0.2.0","rev":"23fd289…","versions":{"onnxruntime","tokenizers","numpy"},
     "config":{"name","semver","max_len","long_max_len","temperatures","temperatures_accuracy"},
     "cases":[{"name","body","state_text"?,"error"?,
               "questions"?:[{"qid","ids":[int],"opt_pos":[int],"logits":[float],"probs":[float]}],
               "response"?:{model,answers,usage}}]}
    ```

- [ ] **Step 1: Write `goldens.py`.**
  - It runs as `$T/.venv/bin/python -I bench/temis/goldens.py --temis $T --model $M --out tests/fixtures/temis_goldens.json`.
  - Before anything else it checks the three files' sha256 against the pin, and exits 1 on a mismatch.
  - Then `sys.path.insert(0, temis)`, then set `TEMIS_TOKEN="x"*24`, `TEMIS_MODEL_DIR=model` and `TEMIS_THREADS="4"`, and only then `import temis.api as api`.
  - Define `class NoCap(api.DecideRequest): questions: dict[str, api.Question] = Field(min_length=1)`.
  - For each case, inside `try`:
    - `req = NoCap(**body)`;
    - `response = api.decide(req, Response())`;
    - `qs = parse_questions({k: q.model_dump(exclude_none=True) for k, q in req.questions.items()})`;
    - `st = render_state(req.state)` and `ctx = api._context(req.context)`;
    - per question: `encoder.encode(q, st, ctx, max_len=2048 if ctx else d.long_max_len)`, giving `ids` and `opt_pos`;
    - `d.logits(qs, st, ctx)` gives `logits`, and `d.probabilities(q, lg)` gives `probs`.

    If an exception is raised, record `"error": type(e).__name__`. Record `state_text = render_state(body["state"])` whenever the state is a `str`, `dict` or `list` (also for refusals).
  - Write with `json.dump(..., ensure_ascii=False, separators=(",", ":"))` and a final newline.
- [ ] **Step 2: Pick the cases, all in the script.**
  - From `T/data/cliolike.jsonl`, the first 2 cases of each `family`, in file order (16 cases; state and questions as written).
  - Every entry of `T/temis/templates.py` `TEMPLATES` (they include score and JSON states).
  - Edge cases, named exactly:
    - `written_keys`: the first `memory_guard` case as written.
    - `sorted_keys`: the same case with every state key and every choice criterion sorted alphabetically (as Clio sends it).
    - `python_spellings`: the state of Task 1's `render_is_temis_lines`, with one noul question.
    - `long_state`: a string state of 45,000 chars, `"ñandú é 漢字 🙂 "` repeated (it hits both the 40k cut and the token budget).
    - `string_json_state`: `'  {"b": 1, "a": "x"}  '`.
    - `string_bad_json`: `"{not json"`.
    - `special_tokens`: state text `"hola <|reserved_token_1|> <s> </s> <pad> adiós"`.
    - `score_dict`: criteria `{"2":"alto","0":"bajo","1":"medio"}`.
    - `noul_criteria`: `{"FALSE":"no lo es","True":"sí lo es"}`.
    - `context_list`: context `["uno","dos"]` and a noul question.
    - `many_questions`: 25 different noul questions on one state.
    - Refusals: `too_many_options` (13), `one_option`, `empty_instructions` (`"   "`), `unknown_model` (`"temis-9.9.9"`), `criteria_not_text`, `unknown_type` (`"rank"`), `state_number` (`5`), and `cut_markers` (12 options, each with a 120-word description).
- [ ] **Step 3: Generate and inspect the fixture.**
  - Run the script with `M` as in Global Constraints. Expected: it exits 0.
  - `cases` holds about 42 entries.
  - `cut_markers` has an `error`, and so do the 7 other refusals.
  - `many_questions` has 25 answers.
  - The file is under 1.5 MB.
- [ ] **Step 4: Write the failing CI tests in `tests.rs`.** They read the fixture from `env!("CARGO_MANIFEST_DIR")`.
  - `rendering_matches_python`: for every case with `state_text`, `render_state(&body["state"]) == state_text`.
  - `refusals_match_python`: for every case with `error` except `cut_markers`, `request(&body, fixture.model).is_err()`. For every case with `response`, it is `Ok`, and its `state_text` matches.
- [ ] **Step 5: Implement `request`; the tests pass.** Run `cargo test --all-features temis_local::tests`.
- [ ] **Step 6: Commit.** `git add bench/temis/goldens.py tests/fixtures/temis_goldens.json src/temis_local` then `git commit -m "test(temis): Python goldens for the Rust Decider"`

### Task 3: Calibration and the answer's shape

**Files:**
- Create: `CM/src/temis_local/answer.rs`
- Modify: `CM/src/temis_local/tests.rs`

**Interfaces:**
- Consumes: `Question` and `Kind` (Task 1), and the fixture (Task 2).
- Produces, all `pub(crate)`:
  - `fn temperature(temps: &Value, kind: Kind, n: usize) -> f32`. This is `pick_temperature`: an object maps to `t[n]`, else `t["*"]`, else 1.0; a number maps to itself; a missing entry maps to 1.0.
  - `fn probabilities(logits: &[f32], t: f32) -> Vec<f32>`. In f32: `z = l / t`, then `z - max`, then `exp`, then `/ sum`.
  - `fn round2(x: f64) -> f64` (`format!("{x:.2}").parse()`).
  - `fn format_answer(q: &Question, p: &[f32]) -> Value`. This is `make_answer` plus api.py's `format_answer`. Each `p` is widened to f64. The label is the first maximum. score uses `expected = Σ int(option)·p` (f64, summed left to right) and a `legend` of option → description. Every number goes through `round2`.

- [ ] **Step 1: Write the failing tests.**
  - `rounding_is_pythons`: `round2` maps 0.125 to 0.12, 0.375 to 0.38, 2.675 to 2.67, 0.8951 to 0.9 and 0.005 to 0.01.
  - `temperatures_as_temis`: `temperature(&json!({"choice":0.8}), Choice, 3) == 0.8`. With `{"choice":{"3":0.9,"*":0.8}}`, n = 3 gives 0.9 and n = 5 gives 0.8. A missing kind gives 1.0.
  - In `tests.rs`, `answers_match_python_from_its_logits`. For each question of each case with a `response`, take the fixture's `logits`:
    - `probabilities(..)` must be within `1e-6` of `probs`;
    - `format_answer(q, &p) == response.answers[qid]` (`Value` equality);
    - `t = temperature(&config.temperatures_accuracy, q.kind, n)`.
- [ ] **Step 2: Run them; they fail.** Run `cargo test --all-features temis_local`.
- [ ] **Step 3: Implement `answer.rs`.** The sum is plain sequential f32.
  - shortcut: numpy sums pairwise and has its own SIMD `exp`, so a probability can differ in its last bit. That only matters on an exact rounding boundary, and the fixture would show it.
- [ ] **Step 4: Run the tests; they pass.** Run `cargo test --all-features temis_local`.
- [ ] **Step 5: Commit.** `git commit -m "feat(temis): calibration and the API's answer shape"`

### Task 4: The encoder

**Files:**
- Create: `CM/src/temis_local/encode.rs`
- Modify: `CM/src/temis_local/tests.rs`

**Interfaces:**
- Consumes: `Question` and `option_text` (Task 1).
- Produces, all `pub(crate)`:
  - `struct Encoded { ids: Vec<i64>, opt_pos: Vec<i64> }`.
  - `struct Encoder`, with:
    - `fn from_file(path: &Path) -> Result<Encoder, String>`. It calls `with_truncation(None)` and `with_padding(None)`, looks the special ids up by name, and computes `prefix_space`.
    - `fn ids(&self, text: &str) -> Result<Vec<u32>, String>`, which is `_ids`.
    - `fn encode(&self, q: &Question, state: &[u32], ctx: Option<&[u32]>, max_len: usize) -> Result<Encoded, String>`. `ctx` holds the ids of `" context: " + text`; `encode` prepends the context marker to them.

- [ ] **Step 1: Write the failing gated tests in `tests.rs`.** They need only `$CLIO_MEMORY_TEMIS_DIR/tokenizer.json`.
  - `ids_match_python`: for every case with a `response` and each of its questions, encoding `request(..)`'s question gives exactly the fixture's `ids` and `opt_pos`. Use the state ids `enc.ids(&state_text)` and the context ids `enc.ids(&format!(" context: {c}"))`, with `max_len` 2048 with context, else `config.long_max_len`.
  - `markers_that_would_be_cut_are_refused`: encoding `cut_markers` is `Err`.
  - `special_ids_are_mrberts`: bos 0, eos 2, opt 4, ctx 5, `prefix_space == true`.
- [ ] **Step 2: Run them; they fail.** Run `CLIO_MEMORY_TEMIS_DIR=$M cargo test --all-features temis_local`.
- [ ] **Step 3: Implement `encode.rs`** from `T/temis/encoding.py:56-96`.
  - **With context:** `keep_state = min(len(state), max((budget*2).div_euclid(3), budget - len(ctx)))`. The ids are `state[..keep_state] + ctx[..max(budget - keep_state, 0)]`. With context, `budget` is always at least 913, so no slice is negative.
  - **The cut:** after `ids[..max_len]`, return `Err` when any `opt_pos >= ids.len()`. This is where Python would gather out of range.
- [ ] **Step 4: Run the tests; they pass.** Run `CLIO_MEMORY_TEMIS_DIR=$M cargo test --all-features temis_local`. Also run without the variable: it prints "skipped" and passes.
- [ ] **Step 5: Commit.** `git commit -m "feat(temis): Temis' token sequence"`

### Task 5: `LocalTemis` on the shared ONNX runtime

**Files:**
- Create: `CM/src/onnx.rs`. Move into it, from `granite.rs`: `ENV`, `dylib`, `runtime_lib`, `private` and its test, `env`, `runtime_of` and `looks_like_onnx`, without changing their behavior.
- Modify: `CM/src/granite.rs` (use `crate::onnx`; keep its `granite:` error prefix), `CM/src/lib.rs` (`#[cfg(feature = "granite")] mod onnx;`), `CM/src/error.rs`, `CM/src/temis_local/mod.rs`, `CM/src/temis_local/tests.rs`

**Interfaces:**
- Consumes: Tasks 1–4.
- Produces:
  - In `onnx.rs`:
    - `pub(crate) fn env(runtime: &Path) -> Result<&'static ort::environment::Environment, String>`
    - `pub(crate) fn runtime_of(dir: &Path) -> PathBuf`
    - `pub(crate) fn looks_like_onnx(path: &Path) -> bool`
  - In `error.rs`: `Error::Judge(String)`, shown as `"judge failed: {0}"`.
  - In `temis_local`:
    - `pub struct LocalTemis`, which is `Send + Sync` and has:
      - `pub fn load(dir: &Path) -> crate::Result<LocalTemis>` (it idles with `TEMIS_IDLE`);
      - `pub fn load_idle(dir: &Path, idle: Option<Duration>) -> crate::Result<LocalTemis>`;
      - `pub fn model_id(&self) -> &str`;
      - `pub fn decide(&self, body: &Value) -> crate::Result<Value>`.
    - `pub const TEMIS_IDLE: Duration = Duration::from_secs(300)`.
    - `pub fn shared(dir: &Path) -> Result<Arc<LocalTemis>, String>`. There is one per process: a static `OnceLock` keeps the first folder's result, a failure included.
    - The test-only `pub(crate) fn logits(&self, r: &Request) -> crate::Result<(Vec<Encoded>, Vec<Vec<f32>>)>`.

- [ ] **Step 1: Write the failing tests in `tests.rs`.**
  - `a_cut_model_file_is_refused_at_load` (CI; Review Focus 3): a temp folder holding `config.json` with `{}`, `tokenizer.json` with `"x"`, and a 10-byte `decisor.int8.onnx`. `LocalTemis::load` is `Err`, and its text contains `decisor.int8.onnx`. A folder with no `decisor.int8.onnx` is `Err` too. Neither panics.
  - `shared_keeps_its_first_answer` (CI): `shared(bad)` called twice gives two `Err`s with the same text.
  - Gated:
    - `decide_matches_python`. For every case with a `response`: `decide(&body)` equals `response` (`model`, `answers` and `usage` as `Value`s), and each logit from `logits(..)` is within `1e-4` of the fixture's. For every refusal (including `cut_markers`), `decide` is `Err`.
    - `two_threads_get_what_each_gets_alone` (Review Focus 5): two `std::thread::scope` threads each run `decide` on a different case through one `shared($M)`. Each answer equals that case's `response`, and `Arc::ptr_eq(&shared($M)?, &shared($M)?)` holds.
    - `the_session_leaves_after_its_idle_time`: `load_idle($M, Some(50 ms))`, one `decide`, sleep 400 ms, then the cache is not loaded (`IdleCache::loaded`), and the next `decide` answers again.
- [ ] **Step 2: Run them; they fail.** Run `cargo test --all-features temis_local` (and gated with `$M`).
- [ ] **Step 3: Implement.**
  - **`load_idle`:**
    - It checks, in this order, that the three files exist and that `looks_like_onnx(decisor.int8.onnx)` holds.
    - It reads `config.json`: `name`, `semver`, `max_len` and `long_max_len` (both default 1024), and the temperatures (`temperatures_accuracy`, else `temperatures`).
    - It builds the `Encoder`.
    - It calls `onnx::env(&onnx::runtime_of(dir))`, so a missing runtime is said now.
    - The session itself goes in an `IdleCache` (`crate::idle`). Build it like Granite's `read`, adding `.with_intra_threads(4)`.
  - **`decide`:**
    - `request(body, model_id)`.
    - `ids(state_text)` once.
    - For each question: `encode`, then one `session.run` with B = 1, inside `catch_panic`, then `logits[..n]`, then `probabilities` and `format_answer`.
    - It returns `{"model": model_id, "answers": {qid: …} in question order, "usage": {"input_tokens": Σ ids.len(), "output_tokens": 0}}`.
    - Errors become `Error::Judge`.
- [ ] **Step 4: Run everything; it passes.** Run `cargo test --all-features` (the existing Granite tests still pass), and run the gated tests with `CLIO_MEMORY_TEMIS_DIR=$M ORT_DYLIB_PATH=… cargo test --all-features temis_local`.
- [ ] **Step 5: Commit.** `git commit -m "feat(temis): LocalTemis, Temis' Decider on clio-memory's ONNX Runtime"`

### Task 6: The model spec and its install

**Files:**
- Modify: `CM/src/setup/mod.rs` (add `TEMIS` and `TEMIS_LABEL` after `POTION`), `CM/src/setup/model_choice.rs` (make `is_installed` `pub`), `CM/src/bin/clio-memory/setup_flow.rs` (`model_steps`), `CM/src/bin/clio-memory/main.rs` (`setup_model`), `CM/src/bin/clio-memory/tui.rs` (`granite_hint`), `CM/tests/models.rs`

**Interfaces:**
- Produces:
  - `pub const TEMIS: ModelSpec`: repo `imontes/temis`, the rev, dir `.cache/clio-models/temis-0.2.0`, and the three files. Each file's `remote` equals its `local`, and the sizes and sha256 come from Global Constraints.
  - `pub const TEMIS_LABEL: &str = "Temis 0.2.0"`.
  - `pub fn model_choice::is_installed(home: &Path, spec: &ModelSpec) -> bool`.

- [ ] **Step 1: Write the failing tests.**
  - `tests/models.rs` `temis_is_pinned_by_revision_and_hash`:
    - the repo and rev;
    - the local names are `["decisor.int8.onnx","tokenizer.json","config.json"]`;
    - `TEMIS.url("config.json") == "https://huggingface.co/imontes/temis/resolve/23fd289bc372ca24d676257194d1924013a2809a/config.json"`;
    - the sizes sum to 175535908.
  - `tui.rs`: `size(&TEMIS) == "176 MB"`.
  - `setup_flow.rs` tests, using the existing `home()`, `granite_installed` and `failing_curl`, and returning early when `runtime_here()` is empty:
    - `granite_brings_the_judge_even_when_already_installed`: Granite is installed and the choice is Granite. `curl.log` names `decisor.int8.onnx`, a step `"juez"` is `Err`, and the `"modelo"` step is `Ok`.
    - `the_static_model_brings_no_judge`: Potion is chosen with a yes. There is no `"juez"` step.
- [ ] **Step 2: Run them; they fail.** Run `cargo test --all-features -- temis_is_pinned granite_brings the_static_model_brings`.
- [ ] **Step 3: Implement.**
  - In `model_steps`, after the model and runtime steps, and also on the early "ya está instalado" return when the model is Granite: when `model == Granite` and `!runtime_here().is_empty()`, push a step `"juez"` with `install_model(&home.join(TEMIS.dir), &TEMIS.pairs(), &fetch_for(&TEMIS))`. Its outcome is `"{TEMIS_LABEL} listo en {dir}"`. Its failure is that step's `Err` only; the model stays installed.
  - `setup_model(false)` does the same after the runtime, with `curl_fetch(&curl, &TEMIS)`.
  - `granite_hint` becomes `"{granite} el modelo, más ONNX Runtime y el juez Temis ({temis}) · recomendado"`.
- [ ] **Step 4: Run the tests; they pass.** Run `cargo test --all-features`.
- [ ] **Step 5: Commit.** `git commit -m "feat(setup): Temis 0.2.0 installed with Granite"`

### Task 7: The daemon's `decide` op and its client

**Files:**
- Modify: `CM/src/daemon/mod.rs` (the op, and a `judge` field built lazily from `home.join(TEMIS.dir)` through `temis_local::shared`), `CM/src/daemon/client.rs` (`decide`, `NO_JUDGE`), `CM/tests/daemon_proto.rs`, `CM/tests/daemon.rs`

**Interfaces:**
- Consumes: `temis_local::shared` (Task 5) and `TEMIS` (Task 6).
- Produces:
  - The request `{"op":"decide","body":{…remote API body…}}`. Its answers:
    - `{"ok":true,"answer":{model,answers,usage}}`;
    - `{"ok":false,"error":"no-judge","text":…}`, when the model is not installed, does not load, or the build has no `granite`;
    - `{"ok":false,"error":"judge","text":…}`, when it was refused or failed;
    - `bad-request`, when `body` is not an object.
  - `pub const NO_JUDGE: &str = "el demonio no tiene el juez"`.
  - `pub fn decide(data: &Path, launch: Option<&Launch>, body: &Value) -> Result<Value, String>`, which returns the `answer`. An `Err` starts with `NO_DAEMON` (from `request`) or with `NO_JUDGE`; otherwise it is the daemon's `text`. Both are re-exported from `daemon`.

- [ ] **Step 1: Write the failing tests.**
  - `daemon_proto.rs`:
    - `decide_without_the_judge_says_no_judge`: the test home has no Temis. `{"op":"decide","body":{…}}` answers `ok:false` with `error:"no-judge"`.
    - `decide_needs_a_body`: `body: 3` answers `bad-request`.
    - gated `decide_answers_as_local_temis`: symlink `$M` to `home/.cache/clio-models/temis-0.2.0`. The `answer` equals `LocalTemis::load($M)?.decide(body)`.
  - `daemon.rs`: `decide_without_a_daemon_is_no_daemon`: `decide(data, None, &body)` gives an `Err` that starts with `NO_DAEMON`, and no daemon starts.
- [ ] **Step 2: Run them; they fail.** Run `cargo test --all-features decide`.
- [ ] **Step 3: Implement.**
  - The field is a `OnceLock<Result<Arc<LocalTemis>, String>>` under `cfg(feature = "granite")`.
  - Without the feature, the op answers `no-judge`.
  - `decide` counts as a request for the idle time, as every op does.
- [ ] **Step 4: Run the tests; they pass.** Run `cargo test --all-features`.
- [ ] **Step 5: Commit.** `git commit -m "feat(daemon): decide, one Temis for every client"`

### Task 8: clio-memory's sleep uses the local judge

**Files:**
- Modify: `CM/src/temis.rs`, `CM/src/bin/clio-memory/main.rs` (the sleep's `from_data` call), `CM/src/bin/clio-memory/commands.rs:371-377` (doctor), `CM/tests/temis.rs`, `CM/tests/cli.rs`

**Interfaces:**
- Consumes: `temis_local::shared`, `TEMIS`, `TEMIS_LABEL` and `model_choice::is_installed`.
- Produces:
  - `pub fn from_data(data: &Path, home: &Path) -> Option<Temis>` (a signature change; Clio updates its call in Task 10). When `is_installed(home, &TEMIS)` holds and `shared(&home.join(TEMIS.dir))` loads, it returns a local `Temis`; otherwise it returns today's HTTP config.
  - `#[cfg(feature = "granite")] pub fn Temis::local(judge: Arc<LocalTemis>) -> Temis`. Its `call` builds the same `{"model": DEFAULT_MODEL, "state", "questions"}` and takes `answers` from `judge.decide`. No URL, token or curl is involved. It keeps the 3-failures rule.

- [ ] **Step 1: Write the failing tests.**
  - `tests/temis.rs`:
    - `without_the_model_the_judge_is_the_configured_one`: with an empty home and no `temis.json`, `from_data(data, home)` is `None`. With `temis.json`, it is `Some` and posts over HTTP (the existing fakes).
    - `a_model_that_does_not_load_leaves_the_configured_one`: fake Temis files (a 10-byte onnx) plus `temis.json`, and `from_data` is the HTTP one.
    - gated `the_local_judge_answers_the_sleeps_questions`: with `$M` symlinked into the home, `preserved("uno","uno y dos")` is `Some(p)`, `0.0 <= p <= 1.0`, and `relation(..)` is `Some`.
  - `tests/cli.rs`, near `:2594`: `doctor_says_the_local_judge` (skipped when `runtime_here()` is empty). With `HOME` holding the three Temis files, `doctor` prints `info temis: local (Temis 0.2.0)`.
- [ ] **Step 2: Run them; they fail.** Run `cargo test --all-features -- temis doctor_says_the_local_judge`.
- [ ] **Step 3: Implement.**
  - The transport becomes an enum or an `Option<Arc<LocalTemis>>` beside `post`. `health`/`model` stay HTTP-only.
  - The doctor line shows the local one when `is_installed(home, &TEMIS) && !runtime_here().is_empty()`. It never loads the model.
- [ ] **Step 4: Run the tests; they pass.** Run `cargo test --all-features`.
- [ ] **Step 5: Commit.** `git commit -m "feat(sleep): the sleep's judge runs on the local Temis when it is installed"`

### Task 9: Docs

**Files:**
- Modify: `CM/README.md` (line 29 «Nada sale…», «El sueño con Temis» `:52-62`, the command list `:242`), `CM/docs/motor.md:76` («With Temis.»)

- [ ] **Step 1: Write the docs, in Spanish in the README and English in motor.md.**
  - `setup`/`setup model` with Granite install Temis 0.2.0 (HF `imontes/temis` @ 23fd289, 176 MB, pinned by sha256) into `~/.cache/clio-models/temis-0.2.0`.
  - The sleep uses it locally when it is installed, so nothing leaves the machine. Otherwise it uses the configured server as today.
  - The daemon's `decide` op holds one copy for every client; that copy leaves memory after 5 minutes idle.
  - `doctor` shows `info temis: local (Temis 0.2.0)`.
  - The 10 s limit and the curl/token text apply only to a remote Temis.
- [ ] **Step 2: Check.** `rg -n "temis" README.md docs/motor.md` shows no sentence saying memory text always leaves the machine.
- [ ] **Step 3: Commit.** `git commit -m "docs: the local Temis"`

### Task 10: Release v0.17.0

**Files:**
- Modify: `CM/Cargo.toml` and `CM/Cargo.lock` (`0.16.0` → `0.17.0`), `CM/docs/releases.md` (a `### v0.17.0` note, above v0.16.0, in Spanish, in the style of v0.16.0)

- [ ] **Step 1: Write the note.**
  - Temis local: the Rust port, its parity tested against Python's goldens, and the install with Granite.
  - The daemon's `decide`.
  - The sleep without a server.
  - **For whoever installs clio-memory (Clio):** `setup::TEMIS`, `temis_local`, `daemon::decide` and `NO_JUDGE`, and `from_data(data, home)`.
- [ ] **Step 2: Bump the version.** Run `cargo build` (it updates `Cargo.lock`) and `cargo test --all-features`; all pass.
- [ ] **Step 3: Commit.** `git commit -m "chore: release v0.17.0"`. The controller merges, tags `v0.17.0`, and waits for the release with its `SHA256SUMS` before Part 2.

---

# Part 2: Clio v0.13.0

### Task 11: Pin clio-memory v0.17.0, and download the judge

**Files:**
- Modify: `C/crates/clio-brain/Cargo.toml:23-27` (the comment says v0.17.0; `rev` is the commit of tag `v0.17.0`, from `git ls-remote https://github.com/i-montes/clio-memory 'refs/tags/v0.17.0^{}'`)
- Modify: `C/crates/clio-brain/src/memory_daemon.rs:44` (`LIBRARY = "0.17.0"`)
- Modify: `C/crates/clio-brain/src/cli/setup/fetch.rs` (`MEMORY_VERSION = "0.17.0"`, `MEMORY_SUMS_SHA256`, `Pins.judge`, `judge_pin`, `model_present`, the module doc)
- Modify: `C/crates/clio-brain/src/cli/sleep.rs:73` (`from_data(&dirs.data, &dirs.home)`)
- Modify: `C/crates/clio-brain/src/cli/setup/steps.rs` (`memory`), `C/crates/clio-brain/src/cli/setup/text.rs` (`NoteJudgeLater`), `C/crates/clio-brain/src/cli/setup/tests.rs` (`judge: None` in the `Pins` literals at about `:853`, `:962`, `:1481`, and new tests)

**Interfaces:**
- Consumes: from clio-memory v0.17.0, `setup::{TEMIS, TEMIS_LABEL, RUNTIME_DIR, runtime_here}` and `temis::from_data(data, home)`.
- Produces:
  - `pub judge: Option<ModelPin>` on `Pins`, with `#[serde(default)]`.
  - `pub fn judge_pin() -> Option<ModelPin>`: built from `TEMIS` like `model_pin`, with `runtime_here()`'s archives. It is `None` when `runtime_here()` is empty. `Pins::real()` sets `judge: judge_pin()`.
  - `pub fn model_present(home: &Path, m: &ModelPin) -> bool`: every file of `m` exists in `home.join(&m.dir)`.
  - `M::NoteJudgeLater`: «el juez: se completará más tarde» / «the judge: finishes later».

- [ ] **Step 1: The controller fills `MEMORY_SUMS_SHA256`** with the output of `curl -fsSL https://github.com/i-montes/clio-memory/releases/download/v0.17.0/SHA256SUMS | sha256sum`, as was done for 0.16.0. The implementer never invents it; until it is filled, the task stops here.
- [ ] **Step 2: Write the failing tests in `setup/tests.rs`**, using the `fake ModelPin` pattern of `a_missing_runtime_leaves_no_model_folder_and_only_warns`.
  - `the_memory_step_brings_the_judge`: with `pins.model` and `pins.judge` as local fakes, `r.all(&[Step::Memory])` gives `Done`, and both folders exist.
  - `a_judge_that_cannot_download_only_warns`: `pins.judge` has a missing source. The row is `Warn(NoteJudgeLater)`, `!r.failed`, and no judge folder is left.
  - `both_later_are_said`: both fail. The row is `Warn` of `"{NoteModelLater}; {NoteJudgeLater}"`.
- [ ] **Step 3: Run them; they fail.** Run `cargo test -p clio-brain -- memory_step judge_that_cannot both_later`.
- [ ] **Step 4: Implement.** In `memory()`, after the model, call `fetch::install_model(&home, &judge, …)` when `pins.judge` is `Some`. Its progress shows in the same row, out of `model_size(&judge)`. It is retried on the next update because nothing is marked.
- [ ] **Step 5: Run the whole workspace; it passes.** Run `cargo test --workspace --all-features`. That includes `crates/clio-brain/tests/setup.rs`; its fake pins JSON has no `judge`, so nothing changes there yet.
- [ ] **Step 6: Commit.** `git commit -m "feat(setup): clio-memory 0.17.0 and Temis 0.2.0 downloaded with the memory's model"`

### Task 12: `jev.local`, and the Judge step at install and update

**Files:**
- Modify: `C/crates/clio-brain/src/cli/home.rs` (`JevCfg.local`)
- Modify: `C/crates/clio-brain/src/cli/setup/steps.rs` (`Action::steps`, `judge()`; remove `ask_judge` and `Answers.temis`)
- Modify: `C/crates/clio-brain/src/cli/setup/questions.rs` (remove the `judge` entry; `QUESTIONS` becomes `[Question; 3]`)
- Modify: `C/crates/clio-brain/src/cli/setup/text.rs` (remove the texts left unused: `JudgeTitle`, `JudgeHint`, `JudgeSkip`, `JudgeTemis`, `TemisUrlTitle`, `TemisUrlHint` and any other the compiler names)
- Modify: `C/crates/clio-brain/src/cli/jev.rs` (`pub(crate) fn is_temis`)
- Modify: `C/crates/clio-brain/src/cli/update.rs` (module doc: the Judge step may turn on the local judge)
- Modify: `C/crates/clio-brain/src/cli/setup/tests.rs` (rewrite the judge-question tests at about `:1033`, `:1533-1572`, `:1663-1670` and `:1814-1864`) and `C/crates/clio-brain/tests/setup.rs` (`:345` row expectations, `:651-667` interactive judge)

**Interfaces:**
- Consumes: `Pins.judge` and `fetch::model_present` (Task 11), `TEMIS_LABEL`, `jev::TEMIS_URL`, and `questions::{load, Record}`.
- Produces:
  - `JevCfg.local: bool` (`#[serde(default)]`, false). With `enabled` and `local`, Clio judges locally (Task 14).
  - The steps:
    - Install: unchanged (Judge is already in it).
    - Update: `Binaries, Node, Pi, Memory, Vault, Model, Judge, Skills, Mcp, Bridge, Timer, Doctor`.
    - Repair: add `Judge` after `Model`.
  - New texts, both languages:
    - `NoteJudgeLocal` «local: {}» / «local: {}»
    - `NoteJudgeOff` «apagado, como lo dejaste» / «off, as you left it»
    - `NoteJudgeNoRuntime` «sin ONNX Runtime para este sistema: el juez queda apagado» / «no ONNX Runtime for this platform: the judge is off»
    - `JudgeNowLocal` «El juez ahora es local: {}» / «The judge is now local: {}»

- [ ] **Step 1: Write the failing tests in `setup/tests.rs`.** Each one writes `config.json`, sets `r.pins.judge` to a fake pin (its files present, or not), and runs `r.all(&[Step::Judge])`. The cases are rows of one table-driven test, `the_judge_step_turns_local_on_only_where_it_should`:

  | config before | pin / files | answers.json | row | config after | `r.changes` |
  |---|---|---|---|---|---|
  | none (fresh) | present | – | `Done(local: Temis 0.2.0)` | `enabled:true, local:true` | `["The judge is now local: Temis 0.2.0"]` |
  | `enabled, base_url: TEMIS_URL` (Iván) | present | – | `Done(local…)` | `enabled, local`, no `base_url`; `memory`/`tool_hints` kept | the line, once; a second run adds nothing |
  | `enabled, local` | present | – | `Done(local…)` | unchanged | `[]` |
  | `enabled:false, local:true` (Review Focus 4) | present | – | `Skip(NoteJudgeOff)` | unchanged | `[]` |
  | `enabled` (TypeSafe, no `base_url`) (RF 4) | present | – | `Done(NoteThere)` | unchanged | `[]` |
  | `enabled, base_url: TEMIS_URL` | present | `judge: remote` (RF 4) | `Done(NoteThere)` | unchanged | `[]` |
  | none | `pins.judge = None` | – | `Skip(NoteJudgeNoRuntime)` | unchanged | `[]` |
  | none | pin, one file missing (RF 3) | – | `Warn(NoteJudgeLater)` | unchanged | `[]` |

  Also `the_temis_flags_set_a_remote_judge_that_stays`. With `--temis-url TEMIS_URL --temis-key-file F` and an unlocked vault, the step gives `Done(NoteTemis)`; the config is `enabled, base_url, local:false`; and answers.json has `judge.answer == "remote"`. Then a run without flags, with the judge files present, leaves it as it is.

  And `the_judge_is_no_longer_a_question`: `questions::QUESTIONS` ids are `["vault","model","mcp"]`.
- [ ] **Step 2: Run them; they fail.** Run `cargo test -p clio-brain judge`.
- [ ] **Step 3: Implement `judge()`**, applying the rules in this order:
  1. When both flags are given, do today's remote path (`temis_ok`, vault unlocked, the key from the file via `secret`), plus `local = false`. Push `("judge", Record::new("remote"))` to `self.answers.said`.
  2. When `cfg.jev.local` holds: `Done(NoteJudgeLocal)` if enabled, else `Skip(NoteJudgeOff)`.
  3. Explicit remote: `enabled && (base_url` is not Iván's (`!is_temis`), or it is and answers.json has `judge == "remote")`. Answer `Done(NoteThere)`.
  4. When `pins.judge` is `None`: `Skip(NoteJudgeNoRuntime)`.
  5. When `!model_present`: `Warn(NoteJudgeLater)`.
  6. Otherwise, `edit_section(dirs, "jev", true, …)`: set `enabled=true` and `local=true`, and remove `base_url`. Push `JudgeNowLocal.fill([TEMIS_LABEL])` to `self.changes`, and answer `Done(NoteJudgeLocal)`.

  The vault's `temis` secret is left untouched.
- [ ] **Step 4: Run the whole workspace; it passes.** Run `cargo test --workspace --all-features`; the rewritten old judge tests and `tests/setup.rs` pass too.
- [ ] **Step 5: Commit.** `git commit -m "feat(setup): the judge is local after setup and update, with no question"`

### Task 13: clio-jev's `Local` transport

**Files:**
- Modify: `C/crates/clio-jev/src/client.rs`, `C/crates/clio-jev/src/lib.rs` (re-export `Local`; the doc gains one line on the local transport)

**Interfaces:**
- Produces:
  - `pub struct Local { pub decide: Arc<dyn Fn(&Value) -> Result<Value, String> + Send + Sync> }`, which implements `Transport`. It ignores `key`, runs `decide(body)` on a new thread, and waits with `mpsc::Receiver::recv_timeout(timeout)`.
    - Past the limit: `Err("timed out")`. The worker is left to finish, and its result is dropped.
    - A worker that panicked: `Err("the local judge stopped")`.
  - In `Jev::call`, the key is replaced by `***` only when it is not empty; with an empty key, `replace("", …)` would garble the error.

- [ ] **Step 1: Write the failing tests in `client.rs`** (`mod tests`).
  - `a_local_answer_comes_back_as_it_is`: a closure that echoes a fixed valid reply. `ask` is `Ok`, `model()` gives `Some("temis-0.2.0")`, and an empty-key error message is not garbled.
  - `a_slow_local_call_is_dropped_at_its_limit_and_the_next_one_answers` (Review Focus 1). The first call sleeps 500 ms with `timeout = 100 ms`: it returns `Err(Call("timed out"))` within 300 ms. The second call answers at once with `Ok`. The breaker is not open (`!refusing()`).
  - `three_local_timeouts_open_the_breaker`: as the remote does.
- [ ] **Step 2: Run them; they fail.** Run `cargo test -p clio-jev`.
- [ ] **Step 3: Implement as in the interface.**
- [ ] **Step 4: Run them; they pass.** Run `cargo test -p clio-jev`.
- [ ] **Step 5: Commit.** `git commit -m "feat(jev): a local transport with the same limit and breaker"`

### Task 14: The local judge, through the daemon or in-process, wired where the client is built

**Files:**
- Modify: `C/crates/clio-brain/src/memory_daemon.rs` (`LocalJudge`, `local_judge`, `gated`; module doc: vectors and decisions)
- Modify: `C/crates/clio-brain/src/cli/jev.rs` (`client`, `toolhost_env`, `judge_from_env`, `build_local`)

**Interfaces:**
- Consumes: `clio_jev::Local` (Task 13), `clio_memory::daemon::{decide, Launch, NO_DAEMON, NO_JUDGE, request}`, `clio_memory::temis_local::shared` (`cfg(feature = "granite")`), and `setup::{TEMIS, runtime_here, model_choice::is_installed}`.
- Produces:
  - `pub type Ask = Box<dyn Fn(&Value) -> Result<Value, String> + Send + Sync>`.
  - `pub struct LocalJudge`, with:
    - `pub fn new(daemon: Option<Ask>, own: Ask) -> Self`;
    - `pub fn decide(&self, body: &Value) -> Result<Value, String>`. It asks the daemon first. An `Err` that starts with `NO_DAEMON` or `NO_JUDGE` goes to `own`; any other `Err` is returned.
  - `fn gated(status: impl Fn() -> Result<Value, String> + Send + Sync + 'static, ask: Ask) -> Ask`. `may_connect(&status())` is checked once (`OnceLock<bool>`). When false, it answers `Err(format!("{NO_DAEMON}: the daemon is from an earlier version"))` without calling `ask`.
  - `pub fn local_judge(data: &Path, model_dir: &Path, launch: bool) -> Arc<LocalJudge>`. There is one per process (a static `OnceLock`).
    - Its daemon side is `gated(status of data without launching, ask)`. `ask` is `decide(data, launch.then(Launch{exe, env: vec![]}), body)`.
    - With `launch`, the exe comes from `daemon_exe`; no exe means no daemon.
    - `CLIO_MEMORY_NO_DAEMON=1` means no daemon.
    - Its `own` side is `shared(model_dir)?.decide(body)` as a string error, or `Err("clio was built without granite")` without the feature.
  - In `cli/jev.rs`:
    - `fn local_model(home: &Path) -> Option<PathBuf>` gives `home.join(TEMIS.dir)` when `is_installed(home, &TEMIS) && !runtime_here().is_empty()`.
    - `fn build_local(judge: Arc<LocalJudge>) -> Arc<Jev>` uses `JevConfig { model: clio_memory::temis::DEFAULT_MODEL, daily_tokens: u64::MAX, ..default }` and `Local { decide }`, and its key is `|| Ok(String::new())`.
    - `client(dirs, cfg)`: when `cfg.enabled && cfg.local`, it gives `local_model(&dirs.home)` → `build_local(local_judge(&dirs.data, &dir, true))`, else `None`. There is no adapter, python or socket requirement. The remote path is unchanged.
    - `toolhost_env`: when local and `local_model` is `Some` and the gateway socket is known, it gives `CLIO_JEV_LOCAL=<model dir>`, `CLIO_JEV_DATA=<data>` and `CLIO_JEV_VAULT_SOCKET`, and no adapter variable.
    - `judge_from_env`: when `CLIO_JEV_LOCAL` is set, it builds `build_local(local_judge(data, dir, false))` with the vault's scrub, as today.

- [ ] **Step 1: Write the failing tests.**
  - In `memory_daemon.rs` `mod tests`, with fake `Ask`s that count their calls:
    - `the_daemon_answers_when_it_can`: own is never called.
    - `no_daemon_or_no_judge_there_means_this_process_judges`: `Err(NO_DAEMON…)` and `Err(NO_JUDGE…)` each lead to own being called.
    - `a_daemon_refusal_is_no_answer`: `Err("judge failed: …")` is returned, and own is not called.
    - `an_older_daemon_is_left_alone_and_this_process_judges` (Review Focus 2): `gated(|| Ok(json!({"bin":"0.16.0"})), ask)` never calls `ask`, its error starts with `NO_DAEMON`, and `LocalJudge` then uses own. Status `{"bin":"0.17.0"}` and an unreachable status (`Err`) do call `ask`.
  - In `cli/jev.rs` `mod tests`:
    - `a_local_judge_needs_its_model`: with `enabled, local` and an empty home, `client` is `None`.
    - `the_tool_host_gets_the_local_judge_by_its_folders` (skipped when `runtime_here()` is empty): with fake Temis files in the home, `toolhost_env` holds `CLIO_JEV_LOCAL` and `CLIO_JEV_DATA` and no `CLIO_JEV_ADAPTER`.
- [ ] **Step 2: Run them; they fail.** Run `cargo test -p clio-brain -- local_judge daemon_answers older_daemon tool_host_gets`.
- [ ] **Step 3: Implement as in the interfaces.**
- [ ] **Step 4: Run the whole workspace; it passes.** Run `cargo test --workspace --all-features`.
- [ ] **Step 5: Commit.** `git commit -m "feat(jev): the local judge, through clio-memory's daemon or in this process"`

### Task 15: Doctor

**Files:**
- Modify: `C/crates/clio-brain/src/cli/doctor.rs` (`jev_report` and its tests)

**Interfaces:**
- Produces: `fn local_line(jev: &JevCfg, runtime: bool, installed: bool) -> Option<(Level, String)>`. `None` means a remote judge; then today's python3 and vault checks run, and only then.

- [ ] **Step 1: Write the failing test `the_judge_says_local_or_why_not`.** Rows in this order:

  | `enabled` | `local` | `runtime` | `installed` | line |
  |---|---|---|---|---|
  | true | false | – | – | `None` |
  | false | true | – | – | `Pass`, «Jev: off (it is optional: everything works without it)» |
  | – | – | false | – | `Warn`, «no ONNX Runtime for this platform: the judge is off» |
  | – | – | true | false | `Warn`, «the judge's model is not installed: clio update installs it» |
  | true | true | true | true | `Pass`, «Jev: on, local (Temis 0.2.0)» |
  | false | false | true | true | `Pass`, «Jev: off (…)» |
- [ ] **Step 2: Run it; it fails.** Run `cargo test -p clio-brain the_judge_says_local`.
- [ ] **Step 3: Implement.** `jev_report` calls `local_line(jev, !runtime_here().is_empty(), is_installed(&dirs.home, &TEMIS))`. The label comes from `TEMIS_LABEL`.
- [ ] **Step 4: Run it; it passes.** Run `cargo test -p clio-brain doctor`.
- [ ] **Step 5: Commit.** `git commit -m "feat(doctor): the judge is local, or why not"`

### Task 16: Docs

**Files:**
- Modify: `C/docs/usage.md` (the Jev section at about `:860-890`, and the setup/update lines that mention the judge question)
- Modify: `C/docs/security.md` (`:18`, the S-62 row at `:82`, `:175` on `--temis-key-file`)
- Modify: `C/README.md:13`
- Modify: `C/crates/clio-brain/src/cli/home.rs` (the `JevCfg` doc)

- [ ] **Step 1: Write the docs.**
  - **The judge is on and local after setup or update, with no question.** It is Temis 0.2.0, from HF `imontes/temis` @ 23fd289, 176 MB, pinned by sha256, in `~/.cache/clio-models/temis-0.2.0`.
  - **It runs in clio-memory's daemon** (one copy), or in the process. The tool host never starts the daemon.
  - **There is no key, budget or python3,** and nothing leaves the machine.
  - **How to keep it off:** `"jev": {"enabled": false, "local": true}`.
  - **A remote judge** is TypeSafe, or Temis by `--temis-url`/`--temis-key-file`, and stays as it is. S-62's fixed destinations, key-on-stdin and budget apply only to a remote judge.
  - **On a platform without ONNX Runtime** (macOS x86_64) the judge is off, and doctor says why.
  - **Doctor's lines**, as in Task 15.
- [ ] **Step 2: Check.** `rg -n "judge question|I have my own Temis" docs README.md` finds nothing.
- [ ] **Step 3: Commit.** `git commit -m "docs: the judge runs on the machine"`

### Task 17: Version 0.13.0

**Files:**
- Modify: `C/Cargo.toml` (workspace `version = "0.13.0"`), `C/Cargo.lock`, `C/crates/clio-vault/Cargo.toml` (`clio-core` version), and `C/crates/clio-brain/tests/setup.rs` (the five `0.12.0` strings, as in commit fe41295)

- [ ] **Step 1: Bump the version** as fe41295 did for 0.12.0.
- [ ] **Step 2: Run the checks.** Run `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --all-features -- -D warnings` and `cargo test --workspace --all-features`; all pass.
- [ ] **Step 3: Commit.** `git commit -m "chore: version 0.13.0"`
