# Agent and project interfaces

Read the root instructions and `docs/history/code-map.md` before changing these interfaces.

`Project` in `project.rs` is the shared operation layer. `lib.rs`, `mcp.rs` and `service.rs` translate transports; they should not implement different authoring rules. `store.rs` owns single-scene transactions, `transaction/` owns guarded scene groups and the cooperating project lock, `content.rs` owns prefab source decisions, `scenario.rs` owns assertion evidence, and `toolchain.rs` owns trusted application builds and selection.

Dispatch to the selected application before acquiring a project guard. The lock order is project, then content or scene; nested same-thread calls share ownership. Read-only observers refuse pending recovery. A durable group decision recovers verified archived bytes without rerunning current plugin validation; new edits and undo validate before admission. Release source locks before running startup or stepping systems.

Change publication additionally holds the build-selection guard before acquiring
the project guard and through the durable transaction. It executes the already
selected application without redispatching under those locks. Evaluation holds
neither guard while invoking game workers.

Within `toolchain/`, `cargo.rs` owns Cargo phases, artifact messages and test diagnostics; `output.rs` owns bounded captures and their metadata; `service_process.rs` owns application children and startup evidence. `ensure_current_build` may compile and select; `status` is read-only. Keep successful build/status responses compact. Put captured failure text and truncation metadata in the error envelope, never loose stdout.

Use named serializable request/response types where a contract is reused. Keep diagnostics structured with code, path/span and useful actual/expected evidence. Numeric JSON equality uses engine semantic canonicalization; do not use lossy rounding or raw serde number-spelling equality.

Changes to write/retry behavior need failure-path tests: stale revisions, repeated requests, decisions saved before/after publication and external third values. Never report a precommit rejection after a durable decision without retaining recovery evidence. Document whether an operation reads the latest source or pins an observed revision.

`changes/` owns executable scene-change plans. Candidate inputs and evaluation cases
are immutable; publication uses the exact tested writes, original project observation
and complete guards through `transaction/`. Reuse one request ID only for the same
payload. Release authored locks before supervised baseline/candidate simulation.
Compact evidence must report truncation explicitly; browser bundles are opt-in and
native scenario success is not GPU or play-quality evidence. See `docs/guides/changes.md`.
`changes/prefab.rs` derives complete prefab rollouts under the original query
observation. Preserve explicit overrides and reject the entire proposal on any
instance conflict. Store resolved scene writes in the ordinary candidate;
evaluation/publication must never regenerate them from live source or archives.
Manifest plans must pin the complete declared regression suite. Test JSON can
change without changing compiled build freshness; retain its exact source guards
and recheck them at publication. Additional cases supplement, never replace, the
suite. Suite discovery is source-only and must not compile or invoke callbacks.
`changes/jobs/` owns background evaluation journals, control generations and
per-job runner leases. Keep the global record lock short and release it before
game workers. Commit control receipts atomically with their journal transition;
never replay an admitted side with no durable outcome. A stored process ID is
diagnostic only: the runner lease and parent-watch pipe own worker lifetimes.

Keep stdout reserved for JSON/JSON-RPC. Compiler progress belongs on stderr and diagnostics in structured results. Check both custom applications and the bundled fallback; success on one registry does not establish success on the other.
