# Audio cues, mixing and adaptive music

`engine.audio_mixer@1` authors one scene-wide audio director. The Rust feature
system decides which sounds exist and how they are mixed. Web Audio decodes and
plays that intent; device clocks, output latency and `onended` callbacks never
drive gameplay. Legacy `engine.audio_source@1` transports remain supported.

## Authoring contract

The mixer contains a `seed`, `voice_limit`, named `buses`, named `cues`, optional
`ducks`, and an optional `music` score. Names are stable authored keys, not entity
labels. Discover their schema with `engine schema`.

- Buses form a tree with `master` as the only root. Each has `parent`, `gain`,
  `mute`, and `solo`. Child voices inherit every ancestor's gain and mute. A solo
  selects that bus and its descendants; ancestor routing remains in the product.
- Cues contain weighted `variants` with a content-addressed WAV `asset`, required
  `duration_ticks`, optional `weight` and `gain`. A cue specifies its `bus`,
  `priority`, `concurrency`, `cooldown_ticks`, `looped`, a sampled `gain` range,
  and optional `spatial` distances/rolloff.
- A spatial cue requires an explicit world-space position for every play request.
  It captures that position at admission; it does not follow an entity. Linear
  and inverse attenuation use declared minimum and maximum distances.
- Duck rules name a source bus, target bus, gain, and attack/release tick lengths.
  Logical nonzero voices in the source subtree trigger them **before** bus mute,
  solo, and ducking. This is an activity sidechain, not device RMS analysis. Muting
  the source does not release its duck. Multiple duck rules multiply.
- A music score maps layer names to cues and state names to layer gains. Its cues
  must each have one nonspatial, looping variant, fixed cue gain, and the same
  duration. All layers, including silent ones, reserve voices and advance on one
  clock. Missing layer entries in a music state mean zero gain.

Limits: one mixer, 16 buses, 128 cues, 16 variants per cue, 64 total voices,
16 duck rules, 16 music layers and 32 music states. Names are at most 96 bytes.
Durations and fades are bounded to 216,000 ticks. Source gains and command gains
are 0–4; duck gains are 0–1. The resolved per-voice device gain is clamped to 4;
bus observations retain the complete routing product. This clamp is not a
mastering limiter: summed voices can still clip, so author sensible levels.

## Game integration and scheduling

Game decisions belong before `features.audio_mixer`. Use the named public APIs:

```rust
play_cue(world, mixer_id, "impact", AudioPlayOptions::default())?;
set_audio_bus(world, mixer_id, "music", 0.4, 30)?;
set_audio_bus_flags(world, mixer_id, "ambience", false, true)?;
set_music_state(world, mixer_id, "combat", 30, 60)?;
```

The music call selects the next multiple of 30 audio ticks, then crossfades layer
gains over 60 ticks. Repeating the current or pending state does not restart it.
Selecting the current state while another state is pending cancels that pending
change. Transitions preserve layer phase; an interrupted fade starts from its
current sample. `set_audio_mixer_paused` freezes the audio clock and its ramps.
`stop_audio_voice` can stop an effect, but cannot stop a reserved music layer.

Each valid cue request consumes one private counter index, even if rejected.
Weighted selection and gain variation use that counter and the authored seed,
never gameplay RNG. Cooldown is checked before per-cue concurrency, then the
global pool. A higher-priority effect can steal the oldest voice among the
lowest-priority eligible effects; equal priority rejects. Music slots cannot be
stolen. Rejections are successful, inspectable decisions rather than system
errors. Invalid commands fail before publishing a new mixer state.

`engine.audio_mixer_state@1` retains source identity, integer clock, voice IDs and
birth clocks, selected variants/gains, cooldowns, bus/duck envelopes, current and
pending music states, and the latest 128 admission receipts. `audio.cue` events
carry receipts; `audio.voice_finished` reports logical completion. Full snapshots
and checkpoints preserve these facts. Restore validates source/state agreement,
sampled variants, counters, references, layer phase and envelope bounds. A sound
file's decoded duration never changes this state.

## Agents and Studio

Use `engine audio --project ROOT --request request.json`, MCP `engine_audio`, or
`POST /api/audio`. They all call `Project::audio`.

```json
{"action":"inspect","scene":"scenes/main.scene.json"}
```

Inspect returns the authored mixers and the observed document/catalog guards.
To create a mixer on an empty anchor, inspect with its stable `entity` UUID.

```json
{
  "action":"preview",
  "scene":"scenes/main.scene.json",
  "entity":"20000000-0000-4000-8000-000000000997",
  "document_revision":"OBSERVED_DOCUMENT_REVISION",
  "validation_catalog":"OBSERVED_VALIDATION_CATALOG",
  "ticks":45,
  "commands":[
    {"action":"play","at":0,"cue":"impact"},
    {"action":"music","at":5,"state":"combat","quantize_ticks":30,"fade_ticks":60}
  ]
}
```

An optional `candidate` replaces the entire authored mixer for the experiment.
Preview validates the complete candidate scene, asset references and persisted
8 MiB document bound using the current compiled application. It never rebuilds,
writes, recovers transactions or runs game startup. Guards are mandatory even
without a candidate. A stale guard requires inspection and reconsideration.

Previews allow 600 ticks and 128 ordered commands. Commands at zero run after
isolated initialization; commands at N run after N feature ticks. Supported
actions are `play`, `bus`, `bus_flags`, `music`, `pause`, and `stop`. The command
timeline continues while the audio mixer is paused. The result contains complete
state, the resolved mix and admission receipts, alongside the exact guarded
operations for a changed source. Temporary commands never enter that source.

Persist returned operations through ordinary `engine apply`; retain the original
guards and request ID on uncertain retries. The shared journal supplies undo.
Studio's Audio panel uses the same operation, displays bus/voice decisions, and
auditions a frozen resolved sample in an isolated device graph. Audition does not
advance the live game or invent a JavaScript copy of the mixer simulation.
The audition listener is explicitly at the origin; `audition_listener` and
`audition_voices` report its position and each voice's distance/final gain. This
does not predict the camera listener in a running game.

## Browser and packaging

The device projection sends only resolved voices and bus gains, not a duplicate
of the full source or receipt history. All authored cue variants are still asset
dependencies, including dormant sounds and silent music layers, and ship in
exports. Loads verify SHA256 before decoding. PCM/float WAV is supported, with
32 MiB decoded per sound, 128 MiB cache, four concurrent loads and 64 device voices
shared with legacy sources. Device admission failures are observable diagnostics.

User input unlocks browser audio. Initial music playback waits for all stems and
sufficient device slots for the complete group, then starts them at one
audio-device time. Existing nodes retain their slots; new music is considered as
a group before new effects and legacy voices. A blocked group reports the shared
device bound without starting a partial score or changing Rust admission. Authored loop lengths trim longer files;
a shorter file produces a duration mismatch diagnostic instead of changing the
music period. Pause, scene replacement and save restoration retire old nodes.
Simulation may continue while assets decode or audio is locked, so late sounds
begin at their current logical position. Web Audio output samples and device
latency are not promised to match across platforms.

The host uses the current presentation camera as its listener, or the origin
with forward −Z and up +Y when no camera is supplied. Spatial positions are
world-space birth positions. Linear and inverse rolloff both become silent at
or beyond `max_distance`; the host explicitly gates the inverse tail because a
Web Audio inverse panner alone does not provide that cutoff. Inside the range,
Web Audio applies the distance law and directional filtering. The resolved Rust
gain is applied once before that device attenuation.

`AudioDevice.audioDeviceState()` reports context state, current device voices,
asset/cache counts and the latest 32 deduplicated diagnostics. These explain
asset failures, authored loop duration mismatches, projection failures and the
combined legacy/mixer device voice bound. They never revise Rust admission. `GameHost` sends device warnings through the
separate `onAudioError` callback. The standalone player shows a sound warning,
and Studio reports it without faulting or pausing the game; input/UI failures
retain their ordinary `onError` path.
Natural completion retires a node without replaying the same frozen intent.
The same bounded device adapter powers isolated `MixerPreviewAudio` auditions;
there are no game input listeners or live-world mutations in that adapter.

No streaming/compressed formats, DSP effects, audio occlusion, pitch variation,
automatic beat detection, sample-accurate simulation/device lock, or cross-world
music persistence are included in this contract.

## Examples and verification

Signal Run selects exploration/combat/victory music and spatial effects from
mission events and collision-resolved movement. Lumen Tactics layers enemy turns,
overlaps UI and attack cues, and transitions on victory. The Courier course uses
jump, movement, pickup and completion sounds. Rules remain in each game crate.
Each game admits a missing optional mixer, but validates the cue names, music
states and spatial requirements its policy consumes when that mixer is present.
`scripts/audio_assets.py` synthesizes original WAVs;
`scripts/author-audio.py` imports them and publishes the scenes through guarded
project transactions.

Run audio Rust tests, `verify_audio_mixer.mjs`, the host/panel checks, real browser
audio output checks, and `check-audio-games.mjs --game lab|signal|tactics --output
NEW_DIRECTORY` after matching native/Wasm builds. Game evidence compares complete
native/Wasm snapshots and saved continuation during overlapping effects and music
fades. Real browser checks complement deterministic tests; mocks alone cannot
establish audio output.

The [acceptance record](audio-acceptance.json) pins build identities, raw evidence
hashes, retained failures, review fixes and platform limits for this milestone.
