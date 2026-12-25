# Remote feedback: one engine contract for local and cloud agents

Status: design and integration plan. Existing native feedback, capture, and playtest capabilities are the starting point; a hosted graphics service is not part of Kiln today.

## Why

A studio may run ten game-development agents in parallel. Most of their work is source editing, compiling, deterministic state tests and simulation. Native visual feedback should be an occasional, bounded capability, not a requirement that every coding session own a GPU or manually move between computers.

Kiln is unusually well positioned for this because the engine already exposes the same simulation and presentation state through native feedback. The goal is to make an AI agent's development loop as short and reproducible as a test suite:

```
edit source -> run seeded CPU feedback -> request native captures when needed
            -> inspect frames + assertion/renderer evidence -> edit source
```

A remote controller can provide the graphics machine and return results to the original agent. Kiln should define the **portable test and evidence contract**, not manage cloud accounts, infrastructure billing, SSH, or agent subscriptions.

## Build on what already exists

- [Native feedback](native-feedback.md) compiles the dev game and executes a scenario without a display or GPU for ordinary assertions.
- [Native feedback screenshots](native-feedback-capture.md) use the same simulation and renderer with optional capture boundaries; the engine already reports PNG hashes, renderer capabilities, timings and state-before/state-after evidence. Capture is opt-in.
- [Native feedback sessions](native-feedback.md) reuse a verified build and support repeated scenario requests; source invalidation must remain correct.
- The existing playtest runner executes seeded episodes and returns machine-readable outcomes. Headless batch testing should remain independent of hardware graphics.

Prefer the actual engine API/CLI over GUI automation. A remote service can call these APIs without a human moving sessions or copying screenshots.

## Proposed integration contract

Each game should have a portable, versioned feedback recipe. The first version can be a checked-in scenario plus a small manifest or command wrapper, not a new engine DSL.

The recipe should identify:
- the game and exact committed revision (including pinned Kiln SDK and asset identities);
- the scenario, fixed seed, input/frame boundaries and expected assertions;
- capability requirement: CPU-only, software visual preview, or native hardware visual acceptance;
- expected output paths and size/timeout limits;
- evidence: structured scenario result, capture metadata, adapter/backend, PNG/asset digests, build route and timings.

A controller submits the exact revision and recipe, prepares an isolated checkout, reuses a project-local build cache, runs the engine, and returns the bundle of results. The engine owns the simulation and capture. The controller owns queueing, machine lifecycle, authentication, retention and transport.

## Engine changes worth prioritizing

1. **Standardize an output bundle.** A single optional output-directory convention for feedback/capture commands so callers can discover the scenario receipt, screenshots and metrics without bespoke scripts. Keep existing CLI flags compatible.
2. **Make capability explicit.** Expose the actual adapter/backend, hardware vs software, renderer identity, and the reason for analytical-only fallback in a stable machine-readable field. Never label a fallback as a hardware success.
3. **Minimize the warm loop.** Retain verified build identity and cache-hit/source-invalidation telemetry; measure edit-to-first useful test and edit-to-first frame separately. Keep native capture dependencies out of ordinary headless runs where possible. Use the existing feedback worker feature for smaller native relinks.
4. **Preserve determinism.** Repeat fixed inputs and seed, verify authoritative state is unchanged by capture, and keep CPU-only, software image, hardware graphics and release/device acceptance as distinct evidence.
5. **Validate at least two actual games.** Start with the existing SDK example, then a real game with independently built assets. Verify exact revision and native GPU, nonblank PNG and hash, same scenario result, cold/warm timing and cache footprint. Add negative controls for software fallback, stale source, and changed save/checkpoint state.

Only after the automated receipt loop is reliable should we consider interactive streaming or a GPU pool. Keep the first implementation small: one worker, multiple queued jobs, no coordinated changes to game source or production deployment required.

## Non-goals

- Running a production game server or releasing a build from a development proof.
- Reimplementing cloud GPU orchestration inside Kiln.
- Guaranteeing game quality from screenshots or scenario tests.
- Claiming cross-platform parity from a Linux Vulkan capture alone.
