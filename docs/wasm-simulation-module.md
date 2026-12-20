# Wasm simulation module (prototype)

**Status: prototype.** `engine_sim_module` and `engine_sim_host` prove one claim
and measure its cost. Nothing ships through this path yet: no player, export or
CLI command uses it. Read [what is not built](#what-is-not-built) before relying
on anything here.

## The idea

[Article I](../CONSTITUTION.md) already separates authoritative fixed-tick
simulation from read-only presentation. This prototype puts a module boundary on
that line. The simulation (ECS, both physics solvers, scripts, the application's
registered systems) compiles to one Wasm module that imports nothing. A native
host loads it, steps it, and samples state for presentation.

```text
 native host (engine_sim_host)                 Wasm module (engine_sim_module)
 ┌───────────────────────────┐   kiln_sim_*    ┌────────────────────────────────┐
 │ window, input, audio, GPU │ ───────────────▶│ engine_runtime::Simulation     │
 │ samples a Snapshot / frame│◀─────────────── │ ECS + physics + scripts + game │
 └───────────────────────────┘  JSON contracts └────────────────────────────────┘
        may be replaced, metered, sandboxed          no imports, no host access
```

What the boundary would buy, and what today's routes cost instead:

| Property | Today | With the module |
| --- | --- | --- |
| Native equals web | Tested: scalar math, `libm`, parity suites | By construction: the same module bytes run in both |
| Changing gameplay | Relink the native player | Load another module, restore a checkpoint |
| Agent-written code | Trusted Rust in the player process | Reaches only its own linear memory |
| Runaway tick | Hangs the player | Fuel budget turns it into a reported trap |

## The boundary

`engine_sim_module::export_simulation!` exports these functions and a `memory`.
Version `ABI_VERSION = 1`; a host refuses any other version.

| Export | Meaning |
| --- | --- |
| `kiln_sim_abi_version() -> u32` | Boundary version |
| `kiln_sim_alloc(len) -> ptr`, `kiln_sim_free(ptr, len)` | Memory for a request the host writes |
| `kiln_sim_create(ptr, len, seed: u64) -> status` | Admit authored scene JSON and run startup |
| `kiln_sim_step(ptr, len) -> status` | One fixed tick with `InputState` JSON; zero bytes is neutral input |
| `kiln_sim_tick() -> u64` | Current tick; `u64::MAX` before creation |
| `kiln_sim_state_hash() -> status` | Result: the engine's canonical `state_hash()` |
| `kiln_sim_snapshot() -> status` | Result: `engine_core::Snapshot` JSON for presentation |
| `kiln_sim_checkpoint() -> status` | Result: exact `Checkpoint` JSON |
| `kiln_sim_restore(ptr, len) -> status` | Replace state with a validated checkpoint |
| `kiln_sim_result_ptr()`, `kiln_sim_result_len()` | The last call's payload or error text |

Status `0` is success. `1` is a malformed request, `2` an engine refusal (scene
admission, a system error, a checkpoint of another identity) and `3` a call before
creation; each leaves a UTF-8 message in the result buffer. A panic inside the
module is a trap, after which the host refuses to reuse the instance.

The boundary adds no simulation semantics. It carries the contracts the engine
already defines, so a checkpoint taken on either side restores on the other.

A game builds its own module from a `cdylib` crate:

```rust
engine_sim_module::export_simulation!(game::application);
```

The crate's default `bundled` feature exports the bundled registry instead, which
is what the checks below use.

## What is verified

`scripts/check-sim-module.sh` builds the module for `wasm32-unknown-unknown`
(no `wasm-bindgen` step) and runs `engine_sim_host`'s tests against it:

- **Bit-exact parity.** Five bundled scenes (the arena game under scripted input,
  3D rigid bodies, joints, coins and 2D particles) are stepped natively and in the
  module side by side. `state_hash()` is compared after every tick and the final
  `Snapshot` values are compared for equality.
- **Checkpoints cross both ways.** A module checkpoint equals the native one and
  resumes a fresh native simulation; a native checkpoint resumes a replacement
  module instance. Both resumed pairs finish on the original pair's hash. The
  second direction is the hot-reload path.
- **Isolation and limits.** A module with any import is refused before
  instantiation; other boundary versions and missing exports are refused; an
  engine refusal is an error value and leaves the instance usable; a trap poisons
  it; a fuel budget stops a call that never returns; a result that points outside
  linear memory is an error, not a host fault.

The parity tests are `#[ignore]`d in a plain `cargo test` because they need the
built module. The script passes `--ignored`, and a missing module is a failure
there, never a skip.

`scripts/check-sim-module.sh --measure` prints timings from the
`sim_module_overhead` example. It refuses to report a timing if the two final
hashes differ.

## What it costs

Measured once with `scripts/check-sim-module.sh --measure` on a 2-core x86_64
cloud VM, 600 ticks of neutral input, module built with the `wasm-release`
profile (`opt-level = "z"`), host built in release. Treat these as the order of
magnitude for an interpreter, not as a benchmark of record.

| Scene | Native ms/tick | Module ms/tick | Slowdown |
| --- | --- | --- | --- |
| `examples/arena.scene.json` | 0.21 | 8.83 | 42× |
| `examples/physics.scene.json` | 0.67 | 11.57 | 17× |
| `examples/physics-joints.scene.json` | 0.69 | 7.75 | 11× |

The module is 17.2 MiB on disk and held 8.4 to 9.3 MiB of linear memory. Loading
took 110 to 185 ms and creating the simulation 280 to 750 ms. A JSON checkpoint
was 28 to 156 KiB and took 20 to 67 ms to produce and copy out.

Every run above stayed under the 16.7 ms tick budget, but only for these small
scenes and with no headroom for presentation. A speed-optimized module
(`opt-level = 3`) was not measured.

## What is not built

- **No presentation.** Nothing renders from a hosted module. `Snapshot` is the
  generic engine snapshot; the native player's presentation extraction
  (`engine_desktop`) still reads a linked `Engine` directly.
- **No toolchain or CLI integration.** `kiln build`, `play`, `export` and
  `simulate` do not build, select or load modules. A game module is built by hand.
- **No multi-scene worlds.** The boundary wraps one `Simulation`, not a
  `WorldSession`, so transitions and session resources are out of scope.
- **JSON at the boundary.** Input, snapshot and checkpoint cross as JSON. A frame
  loop needs a binary presentation view; this prototype only establishes that the
  state on both sides is identical.
- **Interpreter only.** `wasmi` keeps the dependency small and runs where JIT is
  forbidden, but it is slow. A JIT or ahead-of-time runtime is the route to
  playable speed on desktop; that is a dependency decision this prototype does
  not make.
- **Single-threaded simulation.** `engine_model::parallel` already runs inline on
  `wasm32`, so results are identical, but a hosted module does not use the worker
  pool or parallel ECS waves.
- **No identity binding.** The host does not check a module against a project's
  `identities.simulation`; checkpoints are still validated by the engine inside
  the module.

## Decision this informs

Whether to make the module the development-time simulation (fast reload,
sandboxed agent code, parity by construction) while release builds stay statically
linked. The parity result says the boundary is sound. The cost table says an
interpreter is not enough for real-time play of physics-heavy scenes, so the
next experiment is a faster runtime behind the same eleven exports.
