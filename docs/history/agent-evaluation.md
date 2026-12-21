# Unfamiliar-agent authoring evaluation

This protocol measures whether an agent with no engine implementation history can
turn a game brief into working source and authored content. It is a pilot, not a
claim of a completion-rate or cost advantage over another engine. A comparative
study needs multiple independently sampled agents, matched tasks and a baseline.

## Prespecified creation task: Relay Collector

Start from `engine new --template game` in an isolated project. The agent receives
the brief below, the repository's contributor instructions, the CLI path, and the
SDK documentation paths. It does not receive the evaluator implementation or any
conversation history. Public schemas, source and examples are available. The SDK
is read-only for the trial; all game code belongs in the new project. Authored
scene changes must use guarded public operations.

Build a small playable browser game from the starter. Move the player in the XZ
plane using logical `move_x` and `move_z` actions, each in [-1, 1], at 3 meters per
second. Normalize diagonal movement. Place three visible collectible beacons at
(2, 0), (2, -2), and (-2, -2). Collect once within 0.45 meters. A registered
`collector.state@1` resource exposes integer `score` and boolean `won`; winning
requires all three. Bind a visible HUD to score. `restart` on a new press resets
the player to the origin, all beacons and the score. Holding restart must not reset
every tick. Register meaningful schemas, validators, actions and ordered systems.
Make keyboard controls and a scene camera usable in the browser. Produce at least
one passing public scenario and a coherent native/Wasm build. Keep the game rules
out of engine crates.

The player has stable UUID `40000000-0000-4000-8000-000000000001`. Its transform
uses X and Z for movement. These fixed observation contracts let the evaluator
test behavior without relying on internal function names or the agent's tests.

## Evaluation rules, fixed before execution

- One fresh agent context, no follow-up hints or manual repair, 20-minute wall
  budget. Dependency warming is recorded separately. Use the configured model;
  record the actual model and token totals if the agent runtime exposes them.
- Preserve the exact brief, initial source identity, tool transcript, elapsed
  time, final source/build identity and evaluator output. An agent's assertion
  that it finished is not success evidence.
- Evaluate idle, cardinal and diagonal movement; collect each beacon and reject
  double collection; win, restart edge semantics and post-restart collection.
  Use a held-out route different from any scenario supplied by the agent.
- Compare complete native/Wasm states and save continuation at an intermediate
  point. Invalid custom data must be rejected through the public registry.
- Audit scene writes in the transcript and journal for guarded public operations.
  Count observable compiler attempts and failed tool calls; report unavailable
  instrumentation explicitly. Do not estimate missing monetary costs.
- Score functional correctness, public authoring compliance and evidence
  completeness separately. Preserve failures as results; do not quietly change
  assertions or repair a failed submission and call it a pass.

`scripts/evaluate-agent-game.mjs` is the behavioral evaluator. It is run by the
coordinator after the agent finishes, outside the agent's working directory.
Native tests, browser evidence and any human inspection are separate evidence.

## Boundaries

This brief is public and reproducible. "Held out" means the executing agent does
not receive or inspect the evaluator in this trial; it is not a security boundary.
The evaluated agent may read SDK source and docs, as a real coding agent would.
One successful small game would establish feasibility on that task, not broad
engine usability. More demanding future tasks should cover both reference games,
unfamiliar bug diagnosis, imported content, ambiguous briefs and longer projects.

## Recorded pilot

The first fresh-context run completed in 515.835 seconds (8 minutes 36 seconds)
without hints or repairs. The coordinator's unchanged behavioral evaluator passed
movement, diagonal normalization, a different collection route, winning, restart
edges, recollection, exact save continuation and complete native/Wasm state.
A separate native/Wasm probe rejected negative custom player speed. The journal
and transcript audit verified two guarded scene replacements and found no SDK
writes, evaluator reads or direct authored scene overwrites.

The agent made 48 shell calls with five failures: registry DNS, changing SDK source,
two sandbox socket-binding failures, and a nonexistent source-file search. Five
explicit application builds included four successes; initial discovery also tried
an automatic build that failed DNS. The run included cold private-target compilation
and concurrent coordinator SDK changes, so its time is not a clean latency baseline.
The initial runner also omitted the required initial source/SDK digest; that
evidence is missing for this pilot. The runner now captures it before launch.

The participant correctly left browser play unverified after binding was denied.
Separate coordinator checks of the unchanged submitted build verified physical
keyboard movement and collection on actual WebGPU and WebGL2. These checks do not
turn into participant-performed evidence. The compact identities, usage counters,
audit and results are in [evidence/agent-evaluation-pilot.json](../evidence/agent-evaluation-pilot.json);
local raw transcripts and screenshots remain in ignored `test-results/agent-evaluation`.
