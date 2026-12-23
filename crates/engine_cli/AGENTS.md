# Agent and project interfaces (`engine_cli`)

Read the root [`AGENTS.md`](../../AGENTS.md) and [`ARCHITECTURE.md`](../../ARCHITECTURE.md) first.

## Ownership & layering

- `project.rs` (`Project`) is the single shared operation layer. `lib.rs`, `entry.rs`, `mcp/`, and `service.rs` translate transports only — never duplicate authoring rules across transports.
- `store.rs` owns single-scene transactions; `transaction/` owns guarded multi-scene groups and the cooperating project lock; `content.rs` owns prefab source decisions; `scenario.rs` owns assertion evidence; `toolchain/` owns application builds, selection, and worker supervision; `scripted_runtime.rs` owns zero-compile `runtime = "scripted"` execution; `self_teach.rs` owns Core CLI/MCP surface ordering, single-pass validation, and `working_example` generation.

## Locking & concurrency invariants

- Dispatch to the selected application before acquiring a project guard. Lock order is always **project → content/scene** (nested same-thread calls share ownership).
- Read-only observers refuse pending recovery. Release source locks before running game startup or stepping callbacks.
- Change publication holds the build-selection guard before the project guard and executes the already-selected application without redispatching under locks; evaluation holds neither guard while invoking game workers.

## Guarded mutations & change plans

- Changes to write/retry behavior require failure-path tests: stale revisions, repeated requests, decisions saved before/after publication, and external third values. Never report a precommit rejection after a durable decision without retaining recovery evidence.
- `changes/` owns immutable scene-change plans ([`docs/guides/changes.md`](../../docs/guides/changes.md)): pin the complete declared regression suite, retain exact test source guards, store resolved prefab writes in the candidate (never regenerate at publication), and never replay an admitted side with no durable outcome.
- Keep `changes/jobs/` global record locks short and released before spawning game workers; runner leases and parent-watch pipes own worker lifetimes.

## Wire hygiene

- Keep stdout strictly reserved for JSON/JSON-RPC; compiler progress belongs on stderr and failure captures belong in structured error envelopes with truncation metadata.
- Use named serializable request/response types and engine semantic canonicalization for numeric JSON equality. Test both custom game applications and the bundled fallback.
