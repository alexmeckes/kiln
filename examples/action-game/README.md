# Signal Run

A third-person action game using the engine's capsule controller, static triangle
collision, articulated rigs, animation crossfades, follow camera, mapped inputs,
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
movement intent, combat and progression; `view.rs` maps state to clips/materials.
The visual rig follows the physics center as a separate entity. Its limb scales
cannot change the capsule's dimensions. Defeated drones despawn; a checkpointed
roster retains the actual authored spawn definitions for restart.

`tools/author_scene.py` generates original geometry/sound, imports them through
MCP, discovers the current schema and revision, then applies one guarded scene
replacement. It saves the exact submitted request before transmission. Run it only
to intentionally regenerate the entire scene; use ordinary guarded component
operations for individual edits. It needs a successful matching application build.

`game/test_support/mod.rs` drives logical inputs and records the acceptance route.
`game/examples/record_scenarios.rs` writes the reviewed scenario tapes. The mission
test cannot teleport the player, change health, mark relays complete or bypass
collision. Native/Wasm conformance also exercises saves during a jump/crossfade.

The skeleton uses rigid articulated parts. Weighted skinning and imported GLB
animation are not implemented. The camera follows and orbits but does not avoid
walls. Keyboard/gamepad play is the target for this game; physical mobile input and
performance acceptance remain separate work.
