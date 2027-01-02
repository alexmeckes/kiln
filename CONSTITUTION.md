# Kiln Project Constitution

> **Purpose**: This document is the North Star for **Kiln**—what we are building, why it exists, the principles we refuse to compromise on, what we explicitly choose *not* to build, and how every human contributor and AI coding agent judges future work.

---

## Preamble — What We Are Trying to Do

**Kiln** is a **deterministic, safe-Rust 2D and 3D game engine** built from first principles so that **AI coding agents and human developers are equal first-class creators** working on the exact same projects—and shipping **fast, lean, standalone games** to native desktop (Windows DX12, macOS Metal, Linux Vulkan), browser (WebGPU / WebGL2 WebAssembly), and bounded mobile runtimes.

Traditional game engines trap project state inside opaque GUI editors, mix rendering side effects into gameplay state, and treat AI coding agents as an afterthought forced to guess formats or fight brittle diffs. Kiln inverts that model:

1. **The complete `discover → inspect → guarded-edit → verify → ship` loop is the core product.** An agent or human can understand a project, edit scenes or Rust gameplay systems safely, dry-run scripts, run deterministic headless scenarios, diff screenshots, audit performance budgets, and export standalone games through one shared contract.
2. **Real Rust performance and craft power every shipped game.** Agent-friendliness never excuses slow runtimes, bloated binaries, or janky desktop playback. Exported games are standalone Rust/Wasm executables with zero Studio, server, CLI, or AI dependencies.

---

## The Eleven Constitutional Articles

### Article I — Deterministic, Pure Simulation
- **Fixed-tick authority**: All gameplay simulation advances in fixed ticks (`TICK_HZ`) on the CPU.
- **Bit-exact native == `wasm32` parity**: Shared math (`scalar-math` + `libm`), deterministic canonical hashing, and deterministic parallel reduction ensure that native multi-threaded runs and single-threaded browser Wasm runs produce identical `state_hash()` checkpoints.
- **Read-only presentation**: GPU rendering, post-processing, audio output devices, and window/browser callbacks *observe* sampled presentation state and **never mutate authoritative gameplay**. Skipping frames, lowering graphics quality, or running headlessly must never alter gameplay outcomes.
- **Why it matters**: Determinism is the bedrock that makes both autonomous AI iteration and fearless cross-platform optimization possible. It turns flaky playtests into 100% reproducible failures with exact state diffs, lets headless scenario suites run at 100× real-time without a GPU, eliminates "worked on native, broke on web" or frame-rate-dependent physics drift, lets us mathematically verify multi-threaded native code against single-threaded `wasm32`, and keeps replays, checkpoints, and authoritative co-op tiny and reliable.

### Article II — Agent-First Structured Authoring, Human-Equal Studio
- **One canonical operation layer**: CLI (`kiln`), stdio MCP (`kiln mcp`), HTTP (`kiln serve`), and browser **Kiln Studio** (`web/`) all execute the exact same Rust `Project` service and component schema registry. There is no "editor-only magic" that agents cannot invoke, and no "CLI-only state" that Studio cannot inspect.
- **Zero-compile observability**: Discovering project layout (`kiln context`), inspecting schemas (`kiln schema`), searching entities (`kiln find`), checking hierarchy (`kiln scene-tree`), auditing assets (`kiln asset-audit`), checking GPU/runtime ceilings (`kiln budget`), validating scenes & scripts (`kiln validate-scenes`, `kiln script-check`), and auditing health (`kiln health`) must work instantaneously without compiling game crates.
- **Guarded, recoverable edits**: Entities use stable UUIDs; persistent writes carry optimistic-concurrency revision guards (`dry-run` preflight, atomic `transact`, idempotent request IDs); errors return actionable structured `suggestions` instead of cryptic failures.

### Article III — Performance as a First-Class Invariant
- **Zero-alloc steady-state hot paths**: Simulation ticks, presentation extraction, canonical hashing, culling, trail/particle/sprite assembly, Script VM evaluation, UI rasterization, and real-time audio callbacks reuse scratch storage and avoid per-tick/per-frame heap churn.
- **Unified zero-dependency multithreading**: Data-parallel work uses the single shared persistent scoped worker pool (`engine_parallel`, re-exported via `engine_model::parallel` and `engine_assets::parallel`) and live parallel ECS waves (`StagePlan`), degrading automatically and bit-identically on `wasm32`.
- **Lean, modular builds**: Game projects compile only what they use (`physics2d = false` / `physics3d = false`, feature-gated decoders like `compressed-audio`, `gltf-3d`, `shader-compiler`, `text-shaping`), defaulting native exports to `opt-level = 3`, thin LTO, and stripped symbols.
- **Measured, gated speed**: Performance work must be backed by deterministic benchmarks and protected by automated release gates ([`scripts/verify/check-perf-smoke.py`](scripts/verify/check-perf-smoke.py)). Never trade away hot-path speed silently.

### Article IV — Safety, Architecture & Dependency Discipline
- **Enforced `unsafe` boundaries**: Safety and clarity are non-negotiable. All simulation, model, asset, physics, rendering, runtime, and platform-logic crates compile with `#![forbid(unsafe_code)]` (or `#![cfg_attr(not(test), forbid(unsafe_code))]` where native test-only allocation instrumentation exists). Production `unsafe` is strictly quarantined to the single audited zero-dependency worker pool (`engine_parallel`) and OS/C-ABI/JNI host boundaries (`engine_desktop`, `engine_ios_scene`, `engine_cli`, Android FFI shim), enforced offline by [`scripts/check-unsafe-policy.py`](scripts/check-unsafe-policy.py). Reach for data-oriented safe Rust, slice chunking, and stack scratch buffers before ever considering `unsafe`.
- **Strict, reviewable crate boundaries**: Dependencies flow cleanly through the layers defined in [architecture.md](docs/architecture/architecture.md) and enforced offline by [`scripts/check-architecture.py`](scripts/check-architecture.py). Never widen the allowlist merely to silence a check.
- **Zero dependency sprawl**: Keep `Cargo.lock` tight and deliberate. Do not add external crates or `build.rs` scripts casually when clean, small, zero-dependency Rust solves the problem better and keeps compile times and Wasm sizes lean.
- **Reproducible hygiene**: LF-only line endings (`0` CRLF), `--locked` builds, zero Clippy warnings (`-D warnings`), and clean formatting across Rust, Python, and Studio JS/CSS.

### Article V — Separate Mechanism, Recipe, and Game Policy
- **Engine crates own reusable mechanisms**: Kernel primitives, physics adapters, rendering passes, audio DSP, UI layout, and deterministic scripting belong in the lowest reusable engine crate.
- **Recipes wire common arrangements**: Reusable gameplay wiring (`engine_runtime::recipes`) composes engine mechanisms without dictating game-specific rules.
- **Game crates own game policy**: Health, combat math, economy, AI rules, and progression live in standalone game crates. Generic engine crates never depend on example games, and exported games ship completely free of Studio, MCP, CLI, or AI tooling.

### Article VI — Evidence Over Claims
- **Honest verification tiers**: Static schema validation, unit tests, headless simulation replay, live native GPU/audio playback, browser rendering, and human playtesting prove *different* things. Never present a lower tier as proof of a higher one.
- **Reproducible proof**: Gameplay regressions get deterministic scenarios; visual changes get GPU/image-diff evidence; parallel and hot-path changes get sequential-vs-parallel bit-exact parity tests, `wasm32` build checks, and release perf-smoke measurements.

### Article VII — Backwards Compatibility & Honest Evolution
- **Stable public contracts**: Keep `engine.toml`, `engine.*@1` wire schemas, `crates/engine_*` crate names, the legacy `engine` CLI alias alongside `kiln`, and the standalone `web/ship/ship.js` export shell stable.
- **Honest save semantics**: Exact checkpoints bind strictly to simulation identity (`identities.simulation`); durable player progress uses explicit versioned migrations ([`docs/architecture/progress-saves.md`](docs/architecture/progress-saves.md)). Never fake compatibility by silently dropping validation.

### Article VIII — Shipped Games Must Feel Great to Play
- **Native desktop excellence**: Windowed desktop players must launch fast (parallel asset decode), pick the discrete GPU by default, pace frames smoothly without OS timer stalls (`Mailbox`/`Immediate`/adaptive polling), mix glitch-free real-time audio, support instant `F6` live hot-reload and `F3` telemetry during development, and ship cleanly as standalone executables.
- **Web portability without compromise**: Browser exports share the same Rust gameplay and `wgpu` rendering pipeline across WebGPU and constrained WebGL2 with lean `.wasm` footprints.
- **Human taste still decides fun**: Tools and agents accelerate engineering and iteration, but humans judge game feel, visual clarity, and joy. Studio and standalone native/web players must stay responsive and pleasant for human review.

### Article IX — Verifiable Gameplay and Continuous Correctness

**Kiln must make gameplay understandable, testable, and repairable by construction.** Game authors decide which rules matter. Kiln gives people and agents the means to check those rules and explain violations.

- **Explicit effects** — Declare or derive what each system and script can read, change, or emit. When effects are uncertain, flag the uncertainty and widen the checks.
- **Executable intent** — Specify what must hold and when. If a dash grants immunity, check for damage throughout the dash. A player can heal before the final assertion.
- **Discoverable invariants** — Suggest candidate rules from schemas, tests, and play histories. Show the evidence and its limits. Only an explicit authoring decision can turn a suggestion into a requirement.
- **Continuous verification** — Automatically recheck affected mechanics after edits. Reuse results only while inputs, dependencies, and runtime still match. State the bounds of each search. If the budget runs out before a verdict, report the result as inconclusive.
- **Counterexamples as first-class artifacts** — Preserve the source revision, runtime identity, starting state, seed, and inputs for exact replay. Identify the first violation and trace the responsible write where possible. Verify that a shorter input sequence reproduces the same failure before using it as a regression test.
- **Verified repair** — Keep the rule intact. Test the proposed edit against the regression, repeat the original search with the same bounds, and run the declared suite. Require explicit authorization and matching source revisions to publish the exact edit that passed. For any repair that affects what a player sees, apply [Article X](#article-x--verify-what-players-see) before publication.

### Article X — Verify What Players See

**When gameplay changes, ask what the player can see at the moment they need to act.** A simulation can record a hit while the screen hides the hazard or the remaining health. Keep gameplay correctness, rendered evidence and human judgment distinct.

- **Visual checkpoints** — Capture real game frames, including the HUD, at meaningful input boundaries and events. Record the source, runtime, seed, controls, camera, viewport and renderer. Observing a frame must leave the simulation and save state unchanged.
- **Visual invariants** — Give authors executable checks for visibility, readable text, contrast, occlusion and placement. Test the rendered result. Label estimates and gaps in coverage. Missing evidence cannot satisfy a required check.
- **Visual counterexamples** — Keep the frames before, at and after a failure with the replay. Mark a missing frame, a fault or an extra input used for context explicitly.
- **Visual regression testing** — Compare matched inputs, timing, viewports and rendering conditions against a deliberately reviewed baseline. Preserve the original images, tolerances and differences. A changed image is a reason to investigate. Never silently replace the baseline.
- **Visual review of repairs** — Show the original and proposed frames together. Require a human or agent to inspect them and record a decision tied to the exact evidence before publishing a player-facing repair. A pixel comparison alone cannot establish clarity or fun. State which devices and backends were actually tested.

### Article XI — Engineering Practice

**How we change Kiln matters as much as what we build.** Small, understood changes keep the other articles affordable.

- **Simplest design that works** — Add an abstraction, option or dependency when a real use needs it. Delete code, tests and documents that no longer earn their upkeep.
- **Root causes** — Explain a failure before fixing it, and fix the cause in the layer that owns it. A workaround names the problem it hides and what would remove it.
- **Small, reviewable changes** — One purpose per pull request. Keep refactoring apart from behavior changes, and keep `main` releasable.
- **Fast, useful CI** — Every check must be able to catch a failure that matters, and must be worth the time it costs every contributor. Prefer one test that fails for a clear reason over several that overlap. Run slow or noisy checks nightly.
- **Tests that can fail** — Confirm that a new test or rule fails when the behavior it protects is broken.
- **No unexplained flakes** — Treat an intermittent failure as a bug until its cause is known. A passing rerun is not an explanation.

---

## Explicit Non-Goals (What Kiln Is *Not* Trying to Be)

Staying sharp requires saying **no** clearly. Kiln is **not**:

- **An AI-at-runtime engine or natural-language prompt DSL**: Coding agents author real Rust and deterministic `engine.script@1` scripts *during development*. Shipped games never require an LLM, API key, or inference service to run.
- **A photorealistic AAA cinematic suite**: Kiln targets crisp, expressive, high-framerate 2D and stylized/PBR 3D games—not ray-traced Hollywood film pipelines, multi-gigabyte shader monoliths, or closed console SDK lock-in.
- **A GUI-only black-box editor**: Kiln Studio is a fast, visual client of the structured project service—never a walled garden of opaque binary scenes or click-only workflows.
- **A hosted cloud/MMO platform**: Hosted accounts, matchmaking servers, asset marketplaces, built-in TLS termination, and any network service operated by the project stay outside scope. Kiln supports bounded authoritative co-op over loopback and LAN, plus small room-code relays that users run themselves to reach each other across NAT ([`docs/architecture/multiplayer.md`](docs/architecture/multiplayer.md), [`deploy/collab-relay-worker`](deploy/collab-relay-worker/README.md)). A relay must stay optional, bounded, and limited to forwarding: it never holds game authority, and no game or project may require one.
- **A kitchen-sink crate aggregator**: Every dependency must earn its compile time, binary size, and maintenance cost.

---

## The Alignment Gate (Decision Rubric for Every Feature, Wave & PR)

Before building a feature, subsystem, or optimization, every contributor should answer these nine questions.

1. **Purpose**: Does this concretely advance **game-making capability**, **runtime/desktop/web performance**, or the **agent + human edit-to-verify loop**?
2. **Layering**: Is it placed in the **lowest reusable crate** ([`docs/architecture/architecture.md`](docs/architecture/architecture.md)) with zero game-policy leakage?
3. **Invariants**: Does it preserve **bit-exact native == `wasm32` determinism** ([`scripts/check-determinism-math.py`](scripts/check-determinism-math.py)), **strict `#![forbid(unsafe_code)]` boundaries** ([`scripts/check-unsafe-policy.py`](scripts/check-unsafe-policy.py)), **zero unnecessary external crates**, and **clean `web/ship/` isolation**?
4. **Agent & Human Parity**: If it introduces an authored component, setting, or diagnostic, is it **schema-backed**, **zero-compile inspectable/validated** via `kiln` CLI/MCP, and surfaced cleanly in Studio where appropriate?
5. **Performance Budget**: Does it keep steady-state hot paths **zero-alloc / scratch-reusing** and pass `scripts/verify/check-perf-smoke.py` without regression?
6. **Proof**: What exact test, GPU/audio check, parity test, or benchmark proves it works—and did we actually run it?
7. **[Gameplay correctness](#article-ix--verifiable-gameplay-and-continuous-correctness)** — If this change affects gameplay, which rules could it break, when are they checked, and how can a reviewer replay a violation?
8. **[Visual verification](#article-x--verify-what-players-see)** — What must the player see, which actual game frames demonstrate it, and who reviewed the visual changes?
9. **[Engineering practice](#article-xi--engineering-practice)** — Is this the smallest change that fixes the cause, and is every check it adds worth its time in CI?

If a proposal fails one of these checks, redesign it before shipping rather than accumulating silent debt.

---

## Governing Documents & Amendments

- **Project Constitution**: `CONSTITUTION.md` *(this file — mission, non-negotiable principles, non-goals, and alignment gate)*
- **Contributor & Agent Operating Rules**: [`AGENTS.md`](AGENTS.md)
- **Engineering Map & Crate Layers**: [`ARCHITECTURE.md`](ARCHITECTURE.md)
- **Layer & Dependency Policy**: [`docs/architecture/architecture.md`](docs/architecture/architecture.md) & [`docs/architecture.json`](docs/architecture.json)
- **Documentation Index**: [`docs/README.md`](docs/README.md)
- **Domain Invariants**: [`docs/architecture/engine-contracts.md`](docs/architecture/engine-contracts.md)
- **Performance Benchmarks & Budgets**: [`docs/reference/benchmarks.md`](docs/reference/benchmarks.md)

**Amendments**: This constitution is living, not sacred dogma—but changes to core principles or non-goals must be made **explicitly** in a reviewed commit to `CONSTITUTION.md` (alongside any required updates to `docs/architecture.json` or `AGENTS.md`), never through quiet drift.
