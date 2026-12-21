# Player pause, resume and saves

New `engine new` projects register `builder.enable_player_controls("pause")` and
map P and Escape to that action. The standalone player and Studio toolbars, mapped keyboard,
gamepad and UI pause actions all use the same registered pause authority. One
resume action is enough, including after loading a paused save.

The kernel consumes the pause action before running systems. While paused, the
ordinary gameplay schedule and simulation clock stop. Default physics, hazards,
animation and audio intent remain frozen. Headless scenarios still admit input frames
so a released and re-pressed pause action can resume. The rising-edge latch is
checkpoint state. A resume input frame runs one normal simulation tick. Explicit
`Engine::set_player_paused` and `WorldSession::set_player_paused` commands change
pause state without advancing time.

Opt-in [time domains](time-domains.md) advance independent clocks on paused step
calls. [Domain-aware callbacks](core-primitives.md#domain-aware-processing) may
explicitly run while paused with neutral input and their sampled domain dt.
Standalone player and Studio send those samples during visible paused playback
when `needs_paused_steps()` requests them. Ordinary gameplay remains frozen;
hidden pages and operation/asset holds do not advance clocks.

[Input contexts](../reference/input-contexts.md) retain buffered presses while globally paused
and require held controls to release on resumption. A modal input context alone
does not pause physics or enable input for paused domain callbacks.

## Adopt the contract in an existing game

If the game already owns a pause flag, register an adapter after its resource and
its `[0,1]` action. Do not also enable the default pause resource:

```rust
builder.register_player_controls(
    "pause",
    |world| world.resource::<Run>().unwrap().paused,
    |world, paused| {
        world.resource_mut::<Run>().unwrap().paused = paused;
        // Update any pause overlay here: the gameplay schedule is now frozen.
        Ok(())
    },
)?;
```

Remove the game's old pause-action toggle and edge latch. Its existing pause flag
remains the authority and remains in saves. The writer runs on an independent,
validated candidate at zero delta time; failure preserves the active runtime.
Callbacks are trusted application code: keep them deterministic and free of
external side effects. Change only pause state and its presentation. Do not reset
physics, write solver-owned velocity, run startup, or advance timers. See
[physics resets](../reference/physics2d.md) for actor restart operations.

The default contract exposes `engine.player_pause@1`; an adapter can use any
registered resource instead. Both register `engine.player_control_latch@1` and
`engine.player_controls@1`. Registration participates in catalog/build identity:
rebuild native and Wasm together. Older saves from an incompatible build are not
silently migrated. Unregistered games retain their previous host/game behavior;
the player does not guess which arbitrary resource field means paused.

## Save and load behavior

Saving preserves the current state and play/pause mode. Loading validates a
separate candidate, admits its assets and rendering, then replaces the runtime.
The saved state is preserved exactly and the player initially holds playback
paused. Press Resume or the mapped pause key once to clear the registered game
pause and start playback. Failed loads retain the current game.

Pause, load and resume clear device input and active audio voices. Input in text
fields is not intercepted. Key repeat does not toggle pause repeatedly. The
mapped pause key works while ordinary game input is disabled; other in-game UI
controls remain disabled while paused. Browser transport waits and visibility
changes do not advance simulation time or rewrite the saved game flag.

Studio's Step button advances one frame while retaining the registered pause
state. Agent `actionStep` and `actionTape` send ordinary logical inputs and honor
pause, just like native scenarios; include a released/re-pressed pause action to
resume those traces.

## Verification

Use [the game verifier](../guides/game-verification.md) for declared native/Wasm scenarios
and serialized save continuation. Set `checkpoint_at` to an input-frame boundary
inside a pause or active movement to exercise it explicitly. Include a browser
hook that pauses during held movement, saves, reloads and resumes once through
each control. Headless parity does not prove DOM input routing or IndexedDB.

For hold actions that retain partial work across the neutral input after resume,
use the explicit policies in [interaction patterns](../reference/interaction-patterns.md).
