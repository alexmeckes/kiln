# Procedural SFX/Foley, Deterministic Hitstop & Gamepad Haptics

Kiln provides three opt-in, deterministic, checkpointed game-feel subsystems
implemented with pure `libm` math so native desktop, mobile, and WebAssembly
targets stay bit-identical across runs and saves:

1. **Procedural SFX & Foley** (`engine.foley_queue@1`, `engine_audio::foley::FoleyPlugin`)
2. **Deterministic Hitstop & Slow-Motion** (`engine.hitstop_state@1`, `engine_features::hitstop::HitstopPlugin`)
3. **Deterministic Gamepad Haptics** (`engine.haptics_state@1`, `engine_features::haptics::HapticsPlugin`)

Each subsystem is installed independently via its standalone `Plugin`, leaving
`FeaturesPlugin`'s default catalog and legacy game checkpoints unchanged unless
a game opts in.

## Procedural SFX & Foley (`engine.foley_queue@1`)

`FoleyPlugin` (`crates/engine_audio/src/foley.rs`) registers the checkpointed
`FoleyQueue` resource (`engine.foley_queue@1`) and its deterministic aging
system (`audio.foley`), allowing games to trigger zero-asset foley and sound
effects synthesized on the fly with bit-identical PCM waveforms across native
and Wasm.

### Built-in `FoleyPreset` catalog

All 13 built-in presets (`FoleyPreset::ALL`, serialized `snake_case`) resolve
deterministically to parametric `ProceduralSfxRecipe` configurations combining
filtered burst noise, a damped modal resonator bank (`MAX_MODAL_PARTIALS = 6`),
a pitch-swept oscillator (`OscWaveform`: `sine`, `triangle`, `sawtooth`,
`square`) shaped by an `AdsrEnvelope`, soft-clip `drive`, and `stereo_width`:

- **Footsteps**: `footstep_stone`, `footstep_wood`, `footstep_grass`, `footstep_metal`
- **Impacts & combat**: `impact_soft`, `impact_heavy`, `metallic_clang`, `explosion`, `whoosh`, `laser`
- **UI & feedback**: `ui_click`, `ui_confirm`, `chime`

Custom recipes use `ProceduralSfx::Custom { recipe: ProceduralSfxRecipe }`
validated within strict bounds: `duration_sec` in `0.005..=4.0` seconds,
sample rates `8,000..=192,000` Hz, `noise_filter_hz` / modal frequencies in
`20..=20,000` Hz, oscillator frequencies in `10..=20,000` Hz, and up to
`MAX_MODAL_PARTIALS = 6` partials.

### Queue bounds, acoustics and public APIs

- **Bounded queue**: `FoleyQueue` retains up to `MAX_FOLEY_EVENTS = 64` active
  `FoleyEvent` entries (evicting the oldest event deterministically when full),
  assigns monotonic `id` counters, and retires events after `duration_ticks`
  (`1..=216,000`).
- **Event parameters**: `pitch` (`0.25..=4.0`), `pitch_variation` (`0.0..=0.5`),
  `intensity` (`0.0..=1.0`), `gain` (`0.0..=4.0`), optional world-space
  `position` (`[f32; 3]`), optional `AudioSpatial` rolloff, and `AudioDsp`.
- **Rust APIs**:
  - `trigger_foley(world, event)`
  - `trigger_foley_preset(world, preset, seed, intensity, position)`
  - `trigger_foley_custom(world, recipe, seed, intensity, position)`
  - `extract_foley_mix(...) -> FoleyMixFrame` (projects active foley voices with
    resolved `engine.audio_occluder@1` occlusion and `engine.audio_room@1` room
    reflections for host playback; see [Audio cues, mixing and adaptive music](audio.md))
  - `synthesize_foley_pcm`, `synthesize_foley_stereo_pcm`, `synthesize_recipe_pcm`
    (pure-`libm` deterministic synthesis via `ProceduralSfxSynth`, consumed on
    native desktop by `crates/engine_desktop_audio/src/procedural_sfx.rs`).

## Deterministic Hitstop & Slow-Motion (`engine.hitstop_state@1`)

`HitstopPlugin` (`crates/engine_features/src/hitstop.rs`) registers the
checkpointed `HitstopState` resource (`engine.hitstop_state@1`) and its
fixed-tick countdown system (`features.hitstop`). Gameplay systems scale or
freeze integration during impact frames while presentation-time systems
(`CameraShake3d`, `CameraShake2d`, audio, haptics, and hit-flash decay)
continue ticking smoothly.

### Contract & bounds

- **Fields**: `remaining_ticks`, `total_ticks` (both `<= MAX_HITSTOP_TICKS = 600`),
  `time_scale` (`0.0..=1.0`, `1.0` when inactive; `0.0` is a full gameplay freeze),
  `priority: i16`, `max_stack_ticks` (`1..=600`, default `DEFAULT_MAX_STACK_TICKS = 60`),
  `flash_intensity` (`0.0..=1.0`), `flash_decay` (`0.0..=64.0` / sec, default `8.0`),
  and monotonic `trigger_count`.
- **Priority & stacking (`HitstopRequest`)**:
  - Lower `priority` requests are ignored while a higher-priority hitstop is active.
  - Higher `priority` requests replace the active window immediately.
  - Equal `priority` requests either extend remaining ticks additively up to
    `max_stack_ticks` (`stack: true`) or take `max(remaining_ticks, ticks)`
    (`stack: false`), taking the slower `min(time_scale)` and raising
    `flash_intensity` if higher.
- **Rust APIs**:
  - `trigger_hitstop(world, ticks, time_scale) -> bool`
  - `trigger_hitstop_with(world, request: HitstopRequest) -> bool`
  - `clear_hitstop(world)`
  - `is_hitstop_active(world) -> bool`
  - `effective_gameplay_dt(world, dt) -> f32` (`dt * current_time_scale()`)
  - `hitstop_flash_intensity(world) -> f32`

## Deterministic Gamepad Haptics (`engine.haptics_state@1`)

`HapticsPlugin` (`crates/engine_features/src/haptics.rs`) registers the
checkpointed `HapticsState` resource (`engine.haptics_state@1`) and its
fixed-tick envelope evaluator (`features.haptics`), exposing clamped, finite
per-player `(low_motor, high_motor)` intensities in `[0.0, 1.0]` for desktop,
mobile, and browser gamepad hosts (complementing the host-side feedback contract
in [Controllers, player ownership and input preferences](controller-input.md)).

### Envelope shapes, bounds & public APIs

- **Five deterministic `RumblePattern` curves** (serialized `snake_case`, pure
  `libm` math):
  - `constant`: steady output across the full window.
  - `impact`: immediate sharp punch with fast quadratic/cubic roll-off.
  - `explosion`: heavy initial blast with turbulent low-frequency decay.
  - `pulse`: three rhythmic tactile bursts across the duration.
  - `heartbeat`: double-thump "lub-dub" cardiac pulses followed by quiet rest.
- **Bounds & eviction**: supports `MAX_HAPTICS_PLAYERS = 8` player slots
  (`0..8`) and up to `MAX_HAPTICS_ENVELOPES = 32` simultaneous `RumbleEnvelope`
  entries (`duration_sec` in `0.001..=10.0`, `delay_sec` in `0.0..=10.0`,
  `low_freq`/`high_freq` in `0.0..=1.0`, scaled by `master_intensity` when
  `enabled` is `true`). When the queue is full, the soonest-finishing envelope
  (lowest `remaining_sec()`, tie-broken by lowest `id`) is evicted
  deterministically. Steady-state stepping performs zero heap allocations.
- **Rust APIs**:
  - `trigger_rumble(world, player_slot, low_freq, high_freq, duration_sec, delay_sec, pattern)`
  - `trigger_impact_rumble(world, player_slot, intensity)`
  - `trigger_explosion_rumble(world, player_slot, intensity)`
  - `active_haptics_motors(world, player_slot) -> (f32, f32)`
  - `clear_haptics(world)`
