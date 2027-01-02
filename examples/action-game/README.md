# Signal Run

A third-person action game using the engine's capsule controller, static triangle
collision, reusable rigs, imported skinning, authored animation transitions,
obstructed follow camera, mapped inputs,
audio, HUD, saves and standalone player. All combat and mission rules live in this
independent game crate.

The campaign starts in Dispatch Hub. Choose **District [1]**, complete its mission,
and return with **H** to unlock **Relay Yard [2]**. Relay Yard is a separate combat
arena: restore its three relays, disable all four sentinels, then return to the
southern extraction bay. Both sectors feed persistent campaign progression.
Returning early abandons the current mission. Revisits reconstruct fresh enemies,
relays and local mission state; completed-sector records remain.

In District, restore three amber relays and reach the northern extraction beacon. The raised
terrace has a mesh ramp and stairs. The two districts are separated by a real gap;
jump across it. Sentinel drones patrol, route around fixed obstacles to pursue nearby players, and return home when pursuit ends. Pulse twice to disable a
drone, or sprint away. Restored relays repair integrity and become fall checkpoints.
Losing all integrity ends the mission; Restart restores its authored initial state.

The HUD points toward the closest inactive relay relative to the camera and
shows straight-line distance. Watch for the restore prompt when in reach.
Once the relays are online, the HUD shows any required kills, then guides you
to that sector's exit. A pulse costs 15 energy. Release the button between
pulses, even after the cooldown ends.

Run the [pulse HUD check](../../docs/guides/native-feedback-capture.md) to see ready,
charging, held and rearmed states in four screenshots from one scenario.

| Input | Action |
| --- | --- |
| WASD / arrows / left stick | Move relative to the camera |
| Space / gamepad A | Jump on a new press |
| Left Shift / right shoulder | Sprint while energy remains |
| F / gamepad X | Short-range pulse on a new press |
| C / gamepad Y | Restore nearby relay or extract |
| Q/E / right stick horizontal | Orbit camera |
| R / HUD Restart | Restart mission |
| 1 / Dispatch button | Deploy to District from the hub |
| 2 / Dispatch button | Deploy to Relay Yard after clearing District |
| H / Dispatch button | Return to hub; unfinished local progress is discarded |

```sh
target/debug/engine build --project examples/action-game --profile dev
target/debug/engine dev --project examples/action-game --port 4180
target/debug/engine test --project examples/action-game
node examples/action-game/tools/check_conformance.mjs
node examples/action-game/tools/check_campaign_conformance.mjs
```

To profile the District mission after a dev build, run this from the SDK root
with `jq` installed.

```sh
jq '{scenario: {path, seed, ticks, actions, assertions}, runs: 2, warmup_runs: 0, restore_validators: true}' \
  examples/action-game/tests/mission.scenario.json | \
  target/debug/engine --compact profile --project examples/action-game --request - | \
  jq -e 'select(.ok and .result.passed) | .result.timings | with_entries(select(.key | startswith("restore_validator.signal.")))'
```

Each entry names a game invariant. For example,
`restore_validator.signal.spawn_definitions` checks whether saved drone groups
can be restored in the live scene. It uses `EngineWorld::validate_scene_overlay`
to check the saved definitions against the installed scene validators, including
the game's audio and follow-rig rules, without changing the world. Untouched
animation tracks can stay borrowed. Its time is included in
`phase.restore_validation`. See the [CPU profiling contract](../../docs/guides/performance-api.md)
for the timing fields and replay checks.

`game/src/lib.rs` declares typed contracts and scheduling; `rules.rs` implements
movement intent, combat and progression; `view.rs` follows the resolved capsule
and updates material state. `animation.rs` supplies typed speed, grounded,
vertical-speed, landing and pulse parameters. The authored unified controller
selects idle, locomotion, sprint, jump, fall, landing and pulse graphs. Its runtime
state exposes the selected transition, sampled parameters, condition results,
frozen visual fade and explicitly selected marker events. Walk/run leaves share
a normalized phase; gait transitions transfer that phase before advancing.
The visual rig follows the physics center as a separate entity. Its limb scales
cannot change the capsule's dimensions. Defeated drones despawn; a checkpointed
roster retains the actual authored spawn definitions for restart.

`campaign.rs` declares `signal.progression@1` as a portable session resource.
Authored `signal.campaign@1` settings choose extraction, required sentinel kills
and action-to-edge exits. `scenes/hub.scene.json` holds the reusable `engine.world@1`
graph; `main.scene.json` remains the original District mission, and
`relay-yard.scene.json` is independently authored. Scene entry anchors are applied
before physics initialization. The runtime validates a replacement world before
activation; gameplay never reads a scene file itself.

`tools/author_scene.py` generates original geometry/sound and uses
`tools/character_content.py` to inspect and prepare the licensed CesiumMan GLB
through public MCP operations. It discovers the current schema/revision and
applies the complete authored scene in one guarded replacement. It saves the exact submitted request before transmission. Run it only
to intentionally regenerate the entire scene; use ordinary guarded component
operations for individual edits. It needs a successful matching application build.
`tools/author_campaign.py` reuses the committed imported actor and assets to
compose the hub and yard. It creates missing documents through the public API,
retains their UUIDs, and applies each scene with its observed revision/catalog.
After intentionally regenerating the original mission, run this campaign author
again to restore its campaign settings and travel controls. Source generation is
not a multi-document transaction; publish settled scenes before building/exporting.

Mission tests and recorders load the current authored scenes from disk through
`game/test_support/scene.rs`. Editing mission geometry or HUD data can reuse the
compiled native and Wasm players.

## Rules and visual checks

Every recorded tape except the HUD sample also checks the rules in
`game/test_support/rules.rs` after each input. For example, the player has
health while the mission is running, and the first kill takes two pulses. The
recorders write the rules into the tapes, so edit that file and record again
rather than editing the JSON.
`duel.scenario.json` pulses only when a drone is in range. The longer tapes also
pulse on the way, which would hide a one-pulse kill.

[`checks/visual.json`](checks/visual.json) renders real frames and checks that
the pulse state, the first hit, defeat and extraction can be read on the HUD. It
also checks the large win/lose banner, including on phones in both orientations:

```sh
target/debug/kiln build --project examples/action-game --profile dev --native-only
target/debug/kiln loop --project examples/action-game --request-json '{"operation":"check","probes":0,"declared":false}' --compact
```

This needs a graphics adapter and takes a few minutes, mostly replaying the
defeat and mission tapes. Omit `"declared":false` to run the gameplay tapes too.
CI runs the tapes and their rules but not the visual checks. See
[visual verification](../../docs/guides/visual-verification.md).

`game/test_support/mod.rs` drives logical inputs and records the acceptance route.
`game/examples/record_scenarios.rs` writes the reviewed scenario tapes. Both
recorders set a save boundary halfway through each tape so the verifier can
reuse the native checkpoint and continuation when comparing the same request
in Wasm. The mission test drives the player through collisions, combat and
relay activation with logical inputs. Native/Wasm conformance also exercises
saves during a jump/crossfade.
The separate `game/test_support/campaign.rs` drives both missions and return trips
through `WorldSession`. `record_campaign.rs` records the campaign tape without
rewriting historical single-scene tapes. Session assertions use `/active/...` for
current scene state and `/transition_sequence` for travel history. Campaign saves
restore active scene, progression, physics and animation together.

The character pipeline preserves source nodes, inverse binds and four-weight
skinning. CesiumMan supplies `animation_0` for locomotion, sampled at 60 Hz. Idle
holds its rest pose; jump and pulse are original poses authored on its joints,
not additional imported animations. An art-only anchor aligns the feet without
changing collision. `CREDITS.md` records attribution and modifications; export
copies that explicit file with a payload hash. Source license/provenance remains
in `content/character`.

Walk and run are timing variants of that one imported clip, not additional source
animations. Landing recovers from an authored brace to rest. Marker ticks are
authored timing cues; they do not claim physical foot contacts. Movement remains
velocity-driven collision control, while the animation controller follows its
resolved observations. The reusable controller also supports root-motion-driven
capsules, covered by a separate engine fixture.

With Python 3.11 or newer, `python3 examples/action-game/tools/author_animation.py`
migrates just the current campaign actors after a matching build. It guards all three consumed scenes and
validates their world in one public transaction, retaining the exact request
before transmission. Full regeneration also installs the same controller through
`animation_content.py`.

Focused acceptance for the current controller:

```sh
node scripts/verify/check-signal-animation.mjs --output test-results/signal-animation --gzip-snapshots
node scripts/browser/check-animation-controller-browser.mjs --output test-results/signal-animation-browser --backend all --gzip-snapshots
```

Use fresh output directories. The animation and navigation probes
[poll a single component](../../docs/guides/game-verification.md#reading-one-live-component)
while waiting for a transition. They compare each component with the complete
snapshot at named phases. See `component_observations` in each report.
These checks include typed transition decisions,
phase handoff, physical controls and complete saved continuation during interrupted
blends. The browser check records HUD labels, frame work on the browser thread
and Wasm memory capacity. Full mission and campaign scenarios still exercise
the same game rules. Omit `--gzip-snapshots` to keep plain JSON.
The [storage guide](../../docs/guides/build-storage.md#retaining-test-evidence-and-old-packages)
lists other checks with compressed output. For paired release measurements
on native, Node and Chromium, see [Signal Run simulation](../../docs/reference/benchmarks.md).

The follow-camera obstruction sphere sweep excludes the player and sensors.
Its resolved distance, hit entity and minimum-distance limitation are inspectable
and checkpointed. It does not depenetrate a camera starting inside geometry.
See the [character contract](../../docs/guides/characters.md) for asset and rig limits,
public inspect/prepare requests, state-machine semantics and unsupported data.

The standalone player has a named browser-local save slot with Save/Load buttons.
Reload the same exported URL and load the same slot to continue a compatible
build. A successful load pauses; press Resume to play. Rejected/corrupt saves
retain the current runtime. Slots use IndexedDB and require the same origin,
player path and scene; they do not provide cloud synchronization or save migration.

Character acceptance records the imported
single scene, all five exact native/Wasm scenarios, full missions on WebGPU/WebGL2,
physical controls, and standalone UI save/reload/restart. The older acceptance
report remains evidence for the earlier rigid-part character. Neither report is
relabeled as campaign acceptance. Independent agent
trials and edit-to-play measurements remain separate pending gates. Keyboard/gamepad play is the target;
physical mobile input and performance acceptance remain separate work.

`navigation.rs` supplies sentinel decisions; generic engine navigation owns path
queries, swept travel, blockage retries and saved route state. Regenerate declared
walkable surfaces with `python3.11 tools/author_navigation.py` from this directory.
It prepares raw floor/blocker recipes through public read-only operations and
publishes all consumed scenes in one guarded project transaction. Run it after
intentional base scene regeneration to restore navigation components.

The separate `scenes/navigation.scene.json` course stays outside the campaign graph.
Keys **1**, **2**, **3** request a wall detour, a disconnected island and return home;
**B** toggles a physical corridor barrier. Enable Studio's **Routes** overlay to
inspect the planned route and progress. `node scripts/verify/check-signal-navigation.mjs
--output NEW_DIRECTORY --gzip-snapshots` from the SDK root checks complete native/Wasm snapshots
and saved route continuation; `scripts/browser/check-navigation-browser.mjs` exercises
physical controls, both GPU backends and the shipped overlay. See
[engine navigation contracts](../../docs/reference/navigation.md) for bounds and exclusions.

`game/src/effects.rs` triggers shared particle emitters for pulse impacts, relay
restoration and movement dust. Impact origins are captured before defeated drones
despawn. Dust samples the resolved capsule velocity and grounded state every 12
ticks; it is a movement cue, not an imported animation foot-contact marker. The
game rules do not inspect particle state. Missing emitters keep partial scenes
usable and cannot change damage, movement, mission progress or rewards.

`tools/effects_content.py` holds reusable burst presets with private seeds, curves,
gravity and explicit alpha/additive blending. Each emitter owns a bounded pool of
256 particles. After a matching project build, install just those entities without
regenerating the mission:

```sh
python3 scripts/dev/author-game-effects.py --project action-game
node scripts/verify/check-game-effects.mjs --game signal --output test-results/signal-effects
```

Run those commands from the SDK root and use a fresh evidence directory. Authoring
guards all three consumed campaign scenes in one transaction. Acceptance replays
the existing input-only mission, compares complete native/Wasm snapshots during
each effect and verifies saves while particles are alive. Engine tests separately
cover bounded saturation and invalid checkpoint rejection.
