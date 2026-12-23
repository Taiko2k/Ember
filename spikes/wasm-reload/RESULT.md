# Spike: wasm module hot reload (PLAN 6.3 "Host and module", 6.6)

Verdict: the architecture works. All five items pass (one caveat: the 250 ms runaway-module
epoch trap is implemented but was not exercised by a test). Numbers are from one run of
`./reload-test.sh` on the dev machine (16 cores, Rust 1.100.1, wasmtime 51.0.1, notify 9, postcard 1.2).

Layout: `host/` (native, simulated 75 Hz loop), `module/` (cdylib, `wasm32-unknown-unknown`),
`module/src/proto.rs` (shared message types + ABI constants, included by the host with `#[path]`),
`reload-test.sh`. Build with `CARGO_TARGET_DIR=<repo>/target/wasm`.

## Design choices

**Core wasm + hand-rolled ABI, `wasm32-unknown-unknown`, not the component model / wasip2.**
- The boundary is a handful of retained messages. A postcard blob in linear memory is the same
  thing wit-bindgen would generate, minus the machinery: no canonical-ABI lift/lower, no wasm-tools
  componentization step, no WASI imports dragged into a module that must have no system access
  (PLAN: the module holds no handles).
- `wasm32-wasip2` links WASI preview2 adapters and needs the host to provide WASI; we want
  *zero* imports except our own. `unknown-unknown` gives exactly that (one import: `underworld.log`).
- The cost: we own serialization and the version check. Both are ~100 lines. WIT would make
  sense if third parties wrote modules; they won't.
- Panics: wasm32 has no unwinding on stable, so a panic is `unreachable` = a wasmtime trap. That
  maps directly onto "module crashed, host keeps going". A panic hook logs the message through
  `underworld.log` before the trap.

**ABI** (`module/src/lib.rs` header): `abi_version`, `init`, `input_buf(len)->ptr`,
`update(len)->u64`, `save_state()->u64`, `restore_state(len)->i32`. Buffers are module-owned and
reused (no alloc/free exports, no per-call allocation on the module side for input). Replies are
packed `(ptr<<32)|len`; `0` from `update` means "nothing changed" (no decode at all). Wire format
postcard. Interface version = `ABI_VERSION` in `proto.rs`; checked before anything else is called.
State has its own `StateEnvelope{version, body}` so a module can migrate old state (stub in `restore`).

**Threads.** Frame thread: sleeps to absolute deadlines (`t0 + n*13.333 ms`), sends the `Input` over
an unbounded channel (never blocks), drains the output channel with `try_iter`, "draws" the
retained state. Module thread (`worker.rs`): blocks on the channel, coalesces queued inputs
(sums dt, newest pose, all events in order), calls `update`. Reloader thread (`reload.rs`): notify
watch on the *directory* (cargo replaces the file), 30 ms debounce, hash check (skip identical),
compile + instantiate off-thread, send the ready candidate to the module thread.

**Swap protocol** (module thread, between two updates): old.save_state -> new.restore_state ->
new.update(empty input) must return a full display list -> only then replace. The old instance is
untouched until everything about the new one has worked, so any failure just drops the candidate.
Display list is published with a bumped `generation`.

**Runtime crash protocol.** A trapped instance cannot be asked for state, so after every update that
changed something the host stores `save_state()` bytes (1.8 us, see below) as `last_good_state`
(rule for modules: state may only change when `update` reports a change). On a trap: roll back to
the *previous compiled module* + snapshot; if there is none, restart the same module from the
snapshot; after 3 consecutive traps freeze the module and keep drawing the last state. The input
that caused the trap is dropped. The host keeps one previous `wasmtime::Module` (compiled code)
for this.

**Watchdog.** Engine epoch ticker (1 ms) + 250 ms deadline per call traps runaway loops
(implemented, not separately tested).

## Measurements

| What | Result |
|---|---|
| Boundary, update unchanged (n=4486) | wasm call p50 0.5 us, p99 0.7 us; host copy (serialize input, write, read) p50 1.6 us, p99 2.1 us |
| Boundary, update changed (n=324) | wasm call p50 1.5 us; copy+decode p50 2.1 us, p99 4.8 us (display list of ~10 cmds) |
| save_state (snapshot after each change) | p50 1.8 us, max 5 us |
| Swap (module thread busy: save + restore + first update) | 30 us |
| wasmtime compile, 57 KB module, Cranelift opt=speed | 47-52 ms (`opt=none`: 37-40 ms) |
| Instantiate | 0.1 ms |
| cargo build --release of module, incremental, 1-line edit | p50 194 ms, max 209 ms (clean build 2.0 s) |
| Save source -> new display list in host (50 reloads) | p50 276 ms, p99 289 ms, max 289 ms |
| ...of which cargo | ~194 ms; host: detect+30 ms debounce+read+compile ~88 ms; swap+first output <1 ms |
| Reloads completed | 50/50 |
| Counter across 50 reloads (+ panic, rejects, slow) | never reset, 0 backward steps; final 129 vs 130 clicks sent: the one lost is the click that trapped the panicking build |
| Missed frames (whole run: 4823 frames, 55 swaps, 1 rollback, 10 slow updates) | 0 missed, 0 frames > 1 ms late, max lateness 959 us |
| Memory: RSS at swap #1 / #5 / #25 / #50 | 16.5 / 17.0 / 17.3 / 17.2 MiB: flat after warm-up, old instances are freed |
| Slow module (35 ms per click) | 10 SLOW log lines (34.5 ms vs 13.33 ms budget), frame loop unaffected (0 missed) |

Module opt-level sweep (incremental rebuild ms / wasm size / wasmtime compile speed|none):
opt0 136 / 254 KB / 152|115 ms; opt1 185 / 66 KB / 52|40; opt2 197 / 60 KB / 50|38;
opt s 183 / 58 KB / 49|37; opt3 191 / 57 KB / 48|37. This module is tiny (serde+postcard only).
The numbers say little about a module with taffy + cosmic-text: expect rustc codegen and lld to
dominate and grow; wasmtime compile scales with wasm size (~1 ms/KB here).

## Behaviour checks (reload-test.sh)

- Broken build (syntax error): cargo fails, no .wasm change, 0 swaps, old module keeps running.
- `panic-update` build: loads fine (panic is only on first click), traps, `ROLLBACK to previous module`,
  frame loop unaffected, state kept; the next clean build loads normally.
- `bad-restore` (state rejected): `RELOAD_FAIL ... module rejected the saved state (code 3)`, old kept.
- `bad-abi`: `interface version mismatch: module speaks v999, host speaks v1. Rebuild the module ...`, old kept.

## What went wrong / gotchas

- wasmtime 51 has its own `wasmtime::Error`/`Result`/`bail!`/`error::Context`; it does not convert
  to `anyhow::Error` with `?`. Use wasmtime's, drop anyhow in the host.
- `gen` is a reserved keyword in edition 2024 (renamed `generation`).
- First wasmtime build is slow even with default features off (cranelift+runtime only): ~71 s wall, ~8 min CPU.
- Rust stdout to a file is line buffered, so host.log is safe to tail; the script polls it every 5 ms.
- Debounce is a visible part of latency (30 ms of the ~88 ms host side). cargo writes the .wasm in
  one go, so 5-10 ms would probably do; kept at 30 for editors that write slowly.
- `rustc_codegen_cranelift` is nightly-only (no rustup here) and does not target wasm, so "cranelift
  backend" is not an option for module compile time; wasmtime's own Cranelift is unrelated to that.
- Not tested: epoch watchdog actually firing, module memory growth limit (256 MiB set), Winch
  (wasmtime baseline compiler; not enabled), wasmtime's on-disk compile cache, module with big deps.

## Recommendations for phase 1

- Keep core wasm, `wasm32-unknown-unknown`, postcard. Move `proto.rs` into a small `underworld-proto`
  crate used by host and module (kept to serde types only, so it compiles for both).
- Interface: keep "one `update(Input) -> Option<Output>`" plus save/restore. Add a `Command` list to
  `Output` (D-Bus calls, settings writes) and a log import. Make `Output` events-in/retained-out
  exactly as now; boundary cost (~4 us/frame) is negligible, so do not optimise it (no shared-memory
  tricks, no zero-copy). If display lists grow to hundreds of cmds, diff per panel (`panel_id`) instead
  of full replacement.
- Invariant to document for module authors: state changes only inside an update that reports change
  (needed for crash snapshots). A trap loses at most the event that caused it.
- Rejected modules/rollbacks: surface `ToHost::Error` in VR (already plumbed; currently logged).
- Compile times: wasmtime compile (~50 ms) is already smaller than cargo (~190 ms). Attack cargo:
  keep `incremental = true`, `codegen-units` high, `debug = false` for the module; put heavy deps
  (taffy, cosmic-text) in their own crates with `[profile.release.package."*"] opt-level = 3` and the
  module crate at `opt-level = 1` (opt1 gave a 66 KB module at about the same compile cost as opt3 here;
  opt0 is faster to build (136 ms) but 4x larger wasm and 3x slower to compile in wasmtime, so net no
  gain). Use `UNDERWORLD_WASM_OPT=none` (Cranelift opt-level none) in dev for ~25% faster wasmtime compile
  if the module is big. Re-measure once taffy/cosmic-text are in: this is the main open risk to the
  "few seconds" goal. A `cargo watch`-style build driver in the host is not needed; the script's
  edit-then-build shape is what a dev `just watch` target would do.
- Consider serialising the compiled module (`Module::serialize`) only if wasmtime compile
  exceeds ~300 ms; not needed now.
- Keep the 3-trap freeze and the one-previous-module rollback; they cost nothing.
