# Signal Run

A third-person action game using the engine's capsule controller, static triangle
collision, reusable rigs, imported skinning, authored animation transitions,
obstructed follow camera, mapped inputs,
audio, HUD, saves and standalone player. All combat and mission rules live in this
independent game crate.

Restore three amber relays and reach the northern extraction beacon. The raised
terrace has a mesh ramp and stairs. The two districts are separated by a real gap;
jump across it. Sentinel drones pursue nearby players. Pulse twice to disable a
drone, or sprint away. Restored relays repair integrity and become fall checkpoints.
Losing all integrity ends the mission; Restart restores its authored initial state.

| Input | Action |
| --- | --- |
| WASD / arrows / left stick | Move relative to the camera |
| Space / gamepad A | Jump on a new press |
| Left Shift / right shoulder | Sprint while energy remains |
| F / gamepad X | Short-range pulse on a new press |
| C / gamepad Y | Restore nearby relay or extract |
| Q/E / right stick horizontal | Orbit camera |
| R / HUD Restart | Restart mission |

```sh
target/debug/engine build --project examples/action-game --profile dev
target/debug/engine dev --project examples/action-game --port 4180
target/debug/engine test --project examples/action-game
node examples/action-game/tools/check_conformance.mjs
```

`game/src/lib.rs` declares typed contracts and scheduling; `rules.rs` implements
movement intent, combat and progression; `view.rs` writes an observable motion parameter and material state.
The authored animation machine maps that parameter to clip aliases; its runtime
state exposes the selected state and transition reason.
The visual rig follows the physics center as a separate entity. Its limb scales
cannot change the capsule's dimensions. Defeated drones despawn; a checkpointed
roster retains the actual authored spawn definitions for restart.

`tools/author_scene.py` generates original geometry/sound and uses
`tools/character_content.py` to inspect and prepare the licensed CesiumMan GLB
through public MCP operations. It discovers the current schema/revision and
applies the complete authored scene in one guarded replacement. It saves the exact submitted request before transmission. Run it only
to intentionally regenerate the entire scene; use ordinary guarded component
operations for individual edits. It needs a successful matching application build.

`game/test_support/mod.rs` drives logical inputs and records the acceptance route.
`game/examples/record_scenarios.rs` writes the reviewed scenario tapes. The mission
test cannot teleport the player, change health, mark relays complete or bypass
collision. Native/Wasm conformance also exercises saves during a jump/crossfade.

The character pipeline preserves source nodes, inverse binds and four-weight
skinning. CesiumMan supplies `animation_0` for locomotion, sampled at 60 Hz. Idle
holds its rest pose; jump and pulse are original poses authored on its joints,
not additional imported animations. An art-only anchor aligns the feet without
changing collision. `CREDITS.md` records attribution and modifications; export
copies that explicit file with a payload hash. Source license/provenance remains
in `content/character`.

The follow-camera obstruction sphere sweep excludes the player and sensors.
Its resolved distance, hit entity and minimum-distance limitation are inspectable
and checkpointed. It does not depenetrate a camera starting inside geometry.
See the [character contract](../../docs/characters.md) for asset and rig limits,
public inspect/prepare requests, state-machine semantics and unsupported data.

The standalone player has a named browser-local save slot with Save/Load buttons.
Reload the same exported URL and load the same slot to continue a compatible
build. A successful load pauses; press Resume to play. Rejected/corrupt saves
retain the current runtime. Slots use IndexedDB and require the same origin,
player path and scene; they do not provide cloud synchronization or save migration.

[Character acceptance](../../docs/character-acceptance.json) records the imported
scene, all five exact native/Wasm scenarios, full missions on WebGPU/WebGL2,
physical controls, and standalone UI save/reload/restart. The older acceptance
report remains evidence for the earlier rigid-part character. Independent agent
trials and edit-to-play measurements remain separate pending gates. Keyboard/gamepad play is the target;
physical mobile input and performance acceptance remain separate work.
