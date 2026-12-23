# Cohere Transcribe 2.0 Nano on WebGPU

The engine of the page's microphone: plain JavaScript and WGSL, no dependency, no WebAssembly and no `eval`, so the page's CSP stays as it is.

- Source: <https://github.com/oaustegard/experiments>, commit `41c8505786abe756302696c95e9ed6592b6a5792` (2026-12-20): `cohere-transcribe-pack/web/{cohere,mel,tokenizer}.js` and `_lib/wgsl/{kernels,runtime}.js`. MIT (`LICENSE`).
- Changed here: the two import paths at the top of `cohere.js`, and one line of `SeqEngine.create` in `runtime.js` (marked `Clio:`) that lets the weights be read from disk a piece at a time.
- `cohere.d.ts`, `mel.d.ts` and `tokenizer.d.ts` are Clio's: only what Clio calls.
- The model (Cohere Labs, Apache-2.0) is not here: Clio downloads its files and hands them to the device (`crates/clio-brain/src/cli/setup/fetch.rs`, `VOICE_FILES`).

To move to a newer commit: copy the five files, make those two changes again, read the whole diff, and run `npm run check`.
