# Audio cues, mixing and adaptive music

`engine.audio_mixer@1` authors one scene-wide audio director. The Rust feature
system decides which sounds exist and how they are mixed. Web Audio decodes and
plays that intent; device clocks, output latency and `onended` callbacks never
drive gameplay. Legacy `engine.audio_source@1` transports remain supported.

Install `AudioPlugin` for focused audio, or retain `FeaturesPlugin` for the full
bundle. `AudioTypesPlugin` provides authoring declarations only. Both paths share
asset declarations, initialization, transport/mixer callbacks and restore checks.
See [focused audio composition](../architecture/feature-bundles.md#add-sound-without-the-full-bundle)
for dependencies, ordering and save identity. For zero-asset deterministic
synthesized sound effects (`engine.foley_queue@1` / `FoleyPreset`), see
[Procedural SFX/Foley, deterministic hitstop and gamepad haptics](game-feel-foley.md).

## Authoring contract

The mixer contains a `seed`, `voice_limit`, named `buses`, named `cues`, optional
`ducks`, and an optional `music` score. Names are stable authored keys, not entity
labels. Discover their schema with `engine schema`.

- Buses form a tree with `master` as the only root. Each has `parent`, `gain`,
  `mute`, and `solo`. Child voices inherit every ancestor's gain and mute. A solo
  selects that bus and its descendants; ancestor routing remains in the product.
- Cues contain weighted `variants` with a content-addressed supported audio file or audio-stream `asset`, required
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
{ "action": "inspect", "scene": "scenes/main.scene.json" }
```

Inspect returns the authored mixers and the observed document/catalog guards.
To create a mixer on an empty anchor, inspect with its stable `entity` UUID.

```json
{
  "action": "preview",
  "scene": "scenes/main.scene.json",
  "entity": "20000000-0000-4000-8000-000000000997",
  "document_revision": "OBSERVED_DOCUMENT_REVISION",
  "validation_catalog": "OBSERVED_VALIDATION_CATALOG",
  "ticks": 45,
  "commands": [
    { "action": "play", "at": 0, "cue": "impact" },
    { "action": "music", "at": 5, "state": "combat", "quantize_ticks": 30, "fade_ticks": 60 }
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
exports. Loads verify SHA256 before decoding. PCM/float WAV, 8–24 bit FLAC, MP3 Layer III, AAC-LC in ADTS, and Ogg Opus mapping family0 are supported, mono/stereo. See compressed format bounds below.
Shared Rust validation checks complete frames before admission; Compressed decoding uses
the same bounded Rust implementation on native and Wasm. WAV decoding uses Web Audio.
The host reserves against the maximum 192 kHz device rate before allocation: 32 MiB
per file, 128 MiB total decoded/reserved cache, four concurrent loads and 64 device
voices shared with legacy sources. Device admission failures are observable diagnostics.

User input unlocks browser audio. Initial music playback waits for all stems and
sufficient device slots for the complete group, then starts them at one
audio-device time. Existing nodes retain their slots; new music is considered as
a group before new effects and legacy voices. A blocked group reports the shared
device bound without starting a partial score or changing Rust admission. Authored loop lengths trim longer files;
a shorter file produces a duration mismatch diagnostic instead of changing the
music period. Pause, ordinary scene replacement and save restoration retire old nodes.
A world transition can retain music when the mixer itself is a root marked
`engine.persistent_entity@1`. Both projections must retain its UUID, source hash,
clock and matching music voice identities/positions. Effects retire on travel.
A changed/reset mixer never inherits the old graph. Device music keeps playing
while transition admission waits, even though the simulation clock is frozen;
this is continuous output, not a sample-accurate device/simulation clock lock.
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

## Long tracks and bounded streaming

An immutable `engine-audio-stream` version 1 JSON asset contains `sample_rate`,
`channels`, and ordered `segments: [{asset, frames}]`. Each segment is a complete,
independently decodable supported audio file with an exact source-frame count.
WAV/FLAC avoid lossy encoder-delay complications; compressed chunks must declare
their actual post-trim decoded frame counts. Segments
must match the manifest's rate/channels. Import rejects missing, nested, malformed
or mismatched dependencies; validation and export traverse every segment, including
ones the game has never played. Reimport replaces the manifest asset explicitly;
it does not mutate referenced chunks or infer scene fields from chunk hashes.

Bounds: 64 KiB manifest, 1–512 segments, 1–8 seconds per segment (only the last may
be shorter), at most one hour. Stream playback requires at least one authored
second and cannot exceed the manifest duration. Existing integer cue clocks and
save semantics are unchanged. The host holds at most 128 manifests, 16 streaming
voices within the shared 64-voice pool, three lookahead segments and four scheduled
source nodes per streaming voice. Scheduled nodes pin their chunks; unneeded chunk
buffers are evicted. The shared 128 MiB budget still applies across streams/effects.
Initial music admission waits for the complete group's windows and voice slots.
Network/decode stalls report `stream_underrun` and resume at the current logical
position; silence during an underrun cannot advance or otherwise change gameplay.
Streams need regular host updates; background-tab timer throttling may underrun.

Prepare source files without changing a scene:

```sh
python3 scripts/prepare-audio-stream.py --source sources/music.wav --output .engine/scratch/music-chunks --seconds 4 --flac
engine asset-import --project . --path .engine/scratch/music-chunks/chunk-000.flac
# Import every chunk in the reported import_order, then the manifest:
engine asset-import --project . --path .engine/scratch/music-chunks/stream.json
```

The optional `--flac` encoder uses local ffmpeg; omit it for PCM WAV chunks.
The runtime does not require ffmpeg. Use the returned manifest asset ID in the
ordinary mixer variant or legacy source. Durations remain authored fixed ticks;
trim a non-integral final tick explicitly. The helper requires a fresh output
folder and never publishes scene edits. Studio auditions use the same stream
scheduler and cancellation rules in their isolated device graph.

### Native and mobile residency

Native desktop, Android and iOS hosts charge each decoded clip the PCM it keeps,
`frames × channels × bytes per sample` at the source rate, against 128 MiB of
loaded clips. MP3, AAC, Opus, 8/16-bit WAV and FLAC up to 16 bits are kept as
16-bit samples, 2 bytes each. 24/32-bit and float WAV and deeper FLAC are kept as
`f32`, 4 bytes each. A lossy clip whose decoded peak passes full scale is stored
with its own scale instead of being clipped. The mixer resamples while it renders
and keeps no resampled copy. A 1,024,000-frame 48 kHz stereo loop costs
4,096,000 bytes as Opus and 8,192,000 bytes as 24-bit FLAC. The 32 MiB per-file
check still assumes a 192 kHz device on every host, so it limits one such file to
1,048,576 frames. Stream manifests are charged their own length and each decoded
segment like a clip. `engine doctor --target ios|android` applies the same charge
to a scene's declared audio. The browser's reservation is unchanged.

### Native desktop streaming

The native desktop player accepts the same immutable version 1 stream manifests
and supported chunk codecs. Package verification checks every segment, including
dormant ones, against its hash, frame count, rate and channel count. Playback
retains manifest metadata and a moving decoded PCM window instead of decoding the
entire track into resident memory. Up to 128 manifests and 16 streamed voices
share the existing 64-voice/128 MiB decoded-reservation limits with clips. Each
voice requests two seconds of device-time lookahead at its resolved pitch, plus
bounded interpolation and phase-drift coverage. Android and iOS continue to reject
streams.

The shared resource ledger owns segment reads and background decoding. Initial
playback and prepared world/save candidates admit their complete initial windows
before publication. Newly introduced synchronized music layers wait for every
layer's complete window before becoming audible together at their current logical
phases. Already-running layers continue during ordinary lookahead misses. Ordinary lookahead has a separate host owner: a delayed chunk
produces silence and an underrun diagnostic without pausing simulation. Cancelled
workers keep reservations until settlement; late completions cannot revive a
released owner. Shared chunks remain pinned while another voice or candidate uses
them. Device callback snapshots retain immutable PCM, with no callback file I/O,
decoding or allocation.

The device follows resolved pitch, gain and loop duration. Linear interpolation
crosses chunk and authored loop boundaries; pause silences output, and restoration
rebuilds device playback from the saved logical source phase. Worker jobs, device
buffers and callback counters are not checkpoint data. Native PCM is not promised
to match Web Audio samples or device timing exactly.

Native diagnostics expose stream voices, buffered segments/bytes, segment
crossings and underrun frames alongside the shared audio cache reservation and
resource-ledger budgets. Target checks validate stream dependencies and duration;
runtime admission remains responsible for simultaneous voice/window capacity.
Filters, compression, resolved occlusion, generated stereo reverb, rectangular
acoustic rooms and independent playback speed resampling are supported on native
desktop as described below; imported reverb impulse assets remain unsupported on
native desktop, and Android/iOS still exclude speed, reverb, rooms, DSP and occlusion.

```sh
python3 scripts/check-native-audio-stream.py --output test-results/native-audio-stream-new
```

This uses the existing SDK fixture and caches, exercises a loop and pause/save/load
with real CPAL callbacks, relaunches from disk and compares complete native/Wasm
state. It also rejects a corrupt dormant segment. It requires an unlocked desktop
and audio output device; callback samples do not prove audible speaker output.
Recorded acceptance pins the tested source
and native/Wasm artifacts, including synchronized layers sharing segment PCM.

Automatic beat detection and sample-accurate simulation/device lock remain outside this contract. Bounded pitch, occlusion and DSP are described below.

### Native desktop DSP

Native desktop applies each cue's resolved gain, high-pass, low-pass, compressor
and optional stereo software reverb/room reflections in that order, followed by
spatial downmix, distance attenuation and equal-power panning. The shared
acoustic-box and completed-physics resolver supplies occlusion gain and cutoff;
the device neither repeats visibility queries nor feeds results back into
simulation. A resolved occlusion cutoff may fall below the authored high-pass
cutoff. This is valid even though authored filter limits must be ordered.

- **Stereo software reverb & acoustic rooms (`native_audio/reverb.rs`)**:
  Authored generated `AudioReverb` (`impulse: None`) and rectangular `AudioRoom`
  projections (`AudioRoomFrame`, up to 6 first-order wall reflections plus Sabine
  tail) run through a deterministic zero-allocation-per-callback stereo
  Freeverb/Schroeder processor (8 parallel lowpass-damped comb filters + 4 series
  allpass filters per channel with stereo spread, deterministic `seed` jitter,
  exact per-comb RT60 feedback gain `10^(-3 * D / (fs * decay))` clamped
  `<= 0.985`, pre-delay bounded `<= 0.1 s`, denormal flush `< 1e-20`, and NaN/Inf
  sanitization). Setting `wet = 0.0` bypasses wet processing bit-for-bit, and
  finite reverb voices drain their bounded decay tail cleanly on clip completion.
- **Pitch & independent speed resampling (`native_audio/mixer.rs`)**:
  Effective playback rates (`speed_q8` when authored, else `pitch_q8`, sanitized
  against NaN/Inf/negative and clamped to `0.25x..=4.0x`) use smooth 4-point
  cubic Hermite (Catmull-Rom) interpolation with wrapped loop stencils and
  segment-boundary linear fallback across both clip and streamed voices, while
  preserving a zero-overhead direct read path at integer phase and exact linear
  interpolation parity at `rate == 1.0`.

Filter coefficients and reverb ring buffers are prepared on the host at the
device sample rate (8–192 kHz), with filter cutoffs capped at 0.499 times that
rate. Low/high-pass filters use Q=1 (Web Audio Q=0 dB). The stereo-linked peak
compressor has a soft knee and exponential attack/release, including explicit
zero-time settings. It uses unity makeup gain; Web Audio's compressor has
automatic makeup and different envelope behavior, so matching authored intent
does not promise matching PCM or loudness.

The bounded callback performs no allocation, decoding or coefficient preparation.
A missing stream chunk outputs silence while zero input advances the device DSP
history. Filter/envelope/reverb history survives ordinary host updates and stream
segment changes; parameter changes, pause/resume, phase correction and graph
replacement reset it. Loads and world activation rebuild device graphs from saved
logical phase. Device history is never saved. Imported reverb impulse files
(`reverb.impulse`) remain rejected on native desktop, including dormant cues.
Android/iOS still reject independent speed, reverb, rooms, DSP and occlusion;
offline target checks use the selected target, independently of the build host.

```sh
python3 scripts/check-native-audio-dsp.py --output test-results/native-audio-dsp-new
node scripts/check-audio-expansion.mjs test-results/audio-occlusion-new
```

The first check measures production filter/compressor output and 64-voice mixer
CPU cost using the release profile and existing export target cache, then exercises
real CPAL/GPU playback, pause, save/load, disk relaunch
and exact native/Wasm state continuation using the existing fixture. The second
checks moving acoustic boxes and 2D/3D physics occlusion with saved continuation.
An unlocked macOS desktop and output device are required for the device check.
Timing is a host-specific observation, not an audio latency guarantee. See the
acceptance record for measured scope and limits.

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
NEW_DIRECTORY [--gzip-snapshots]` after matching native/Wasm builds. The probe
can [read just the mixer](../guides/game-verification.md#reading-one-live-component)
between comparisons. Engine Lab also reads the [course resource](../guides/game-verification.md#reading-one-live-resource),
hero transform and motor to decide the next input. Older bindings can share
one full snapshot per tick. Direct read failures always fail the check.

See `mixer_observation` and Lab's `courier_observations` for read and
comparison counts. `live_snapshot_reads` counts full reads on the live
run only. At overlapping effects, a music fade and completion, the probe
compares full native and Wasm snapshots. It also checks complete state
and checkpoints on every tick of each 60-tick save continuation.
Real browser checks complement deterministic tests; mocks alone cannot
establish audio output.

The acceptance record pins build identities, raw evidence
hashes, retained failures, review fixes and platform limits for this milestone.

## Pitch, occlusion and bounded DSP

A cue's optional `pitch: [min,max]` is a playback-rate range within 0.5..2,
default `[1,1]`. Each admitted effect samples a private counter lane independently
of variant/gain selection and quantizes to 1/256. This is resampling: duration and
pitch change together by default; optional independent speed is described below. Music-layer cues require
`[1,1]` to preserve shared phase. Rejected requests still consume one request index.

Voice state records `pitch_q8`, integer `position_ticks` and `position_fraction`
(the latter is 1/256 of a source tick). Source phase is computed from birth clock
using integer arithmetic. A 2x nonlooping cue finishes in half its authored source
duration; a 0.5x cue takes twice as many simulation ticks. Loops wrap source phase.
Pause freezes phase, and restore independently validates sampled pitch and exact
fraction against the request and birth clock. Device callbacks never determine
logical completion. Stream chunks use the same rate and fractional resume offset;
source duration is divided by rate when scheduling device start times, retaining
the existing three-window/four-node limits.

Attach one `engine.audio_listener@1: {}` to an entity with a transform to use its
composed origin, -Z forward and orthogonalized +Y up. This overrides the camera
listener for device panning and distance. Without it, the existing camera/origin
fallback remains. A spatial cue with nonzero `occlusion_mask` requires this explicit
listener, even before the cue plays. `occlusion_mask:0` defaults to no occlusion.

Author up to 64 `engine.audio_occluder@1` boxes:

```json
{ "size": [1, 4, 4], "mask": 1, "gain": 0.4, "low_pass_hz": 1200, "enabled": true }
```

Size is full local XYZ extent (0.001..10000). The complete affine transform may
rotate, scale or shear the box; world corners remain within±1000000 and frames
must be nonsingular. Masks are 16-bit. The open listener-to-voice-birth segment
must pass through positive box volume; tangencies and coincident endpoints do
not absorb. Sources/listeners inside a box still absorb along its interior.
Every enabled matching box multiplies gain 0..1 and lowers the cutoff by minimum,
in stable entity order. Duplicate/overlapping boxes intentionally compound loss.
Presentation visibility does not disable acoustics; use `enabled` or `mask`.
There is no implicit physics/mesh bake, diffraction, reflection or thickness law.

Rust's read-only mix projection reports the explicit listener, per-voice
`occluders`, `occlusion_gain`, final gain and resolved DSP. Moving a box or listener
changes that projection from the current completed transforms. Checkpoints retain
source geometry and poses, so there is no acoustic cache to resynchronize. Complete
scene/runtime admission rejects duplicate listeners, excess boxes or invalid frames.
There are at most 4096 voice/box tests per projection. This bound is not a timing SLO.

A spatial cue may additionally opt into completed physics geometry:

```json
{
  "min_distance": 1,
  "max_distance": 100,
  "physics": {
    "dimension": "xyz",
    "memberships": 4294967295,
    "filter": 4294967295,
    "gain": 0.4,
    "low_pass_hz": 1200
  }
}
```

Choose `xy` with `Physics2dPlugin` or `xyz` with `PhysicsPlugin`. The generic audio
module uses a versioned read-only query service; it does not own a physics solver.
An explicit listener is required. Each voice casts one bounded ray against completed
colliders, ignores sensors, and uses the existing bidirectional collision-group
filter. The listener entity is excluded; use groups to exclude a source body.
Endpoints are inset by 0.0001 m; coincident endpoints do not query. Endpoints and
ray length must stay within 100000 m. There are at most 64 rays against the existing
2048-collider physics bound per projection. The nearest blocker applies the configured
gain once and lowers the cutoff, in addition to any explicit acoustic boxes. This is
binary line-of-sight absorption, not material thickness, diffraction or reflection.

The mix reports `physics_hit` and `physics_scope: "completed_colliders"`. Moving
walls and world transitions query the current admitted solver; save continuation
reconstructs that solver and the exact voice phase. No independently cached hit is
saved. Isolated cue auditions use an empty provider and report
`physics_scope: "isolated_empty"`; they do not claim to preview world acoustics.

A cue can declare `dsp` with optional `high_pass_hz`, `low_pass_hz` and `compressor`:

```json
{
  "high_pass_hz": 80,
  "low_pass_hz": 10000,
  "compressor": {
    "threshold_db": -24,
    "knee_db": 30,
    "ratio": 12,
    "attack": 0.003,
    "release": 0.25
  }
}
```

Frequencies are 20..20000Hz; authored high-pass must be below low-pass. Compressor
bounds are threshold -100..0dB, knee 0..40dB, ratio 1..20, attack/release 0..1seconds.
The browser clamps filter frequencies below its Nyquist limit. Occlusion combines
with the authored low-pass by minimum and may lower it below the high-pass. Each
voice owns at most three extra nodes: high-pass, low-pass, compressor, in that order
after resolved gain and before spatial panning. Filters use Q=0. An occlusion cue
keeps a bypass low-pass node while unobstructed, so moving geometry updates cutoff
without restarting the sound. Compressor output includes Web Audio's makeup gain;
it reduces dynamic range and is not a guaranteed peak limiter.

These effects share the existing 64-voice bound. Pause/replacement/stop disconnects
all nodes; partial graph allocation failures clean up and report a device warning.
The optional finite convolution reverb below is the only tail effect; arbitrary delay, feedback loops or unbounded DSP graphs are not accepted. Filter and
compressor memory is device state: save restore reconstructs nodes at the exact
logical source phase but does not promise sample-identical filter transients.
Occlusion parameters change at host samples without an implicit smoothing policy.

Isolated agent/Studio auditions add an origin listener when needed but copy no
world occluders. They prove cue behavior, not a level's acoustics; use the runtime
mix projection for that. Existing full-candidate scene guards remain mandatory.

`node scripts/check-audio-expansion.mjs test-results/NEW-PROOF` compares complete
native/release-Wasm pitch phases, masks/moving acoustics, 2D/3D physics queries, DSP intent and saved
continuation. `scripts/check-audio-effects-host.mjs` covers device ownership,
cleanup and pitched stream schedules. After matching native/Wasm builds,
`node scripts/check-audio-expansion-browser.mjs --output test-results/NEW-OUTPUT
--fixture test-results/NEW-PROOF/engine_features-audio_expansion/native.json` measures
actual Chromium OfflineAudioContext output through the production AudioDevice.
It checks frequency ratios, filter attenuation, compressor dynamic range and
resolved occlusion; this is device-processing evidence, not a speaker/latency claim.

## Finite cue reverb

Cues may opt into `dsp.reverb`:

```json
{ "wet": 0.25, "decay_seconds": 0.8, "pre_delay_seconds": 0.02, "damping": 0.5, "seed": 0 }
```

These are the defaults. Wet/damping are0..1, decay0.05..2seconds, predelay0..0.1seconds
and seed is u32. Decay is the generated impulse's -60dB amplitude time and finite
cutoff, not a physical room measurement. Damping smooths its private stereo noise.
The sum of declared concurrency of all reverb cues is at most8, including dormant
cues. Preparation and runtime admission share this validation. The same settings
flow through isolated auditions and the normal read-only mix projection.

The browser creates one finite stereo ConvolverNode per admitted wet voice, with
parallel linear dry/wet gains after filters/compressor and before spatial panning.
Without an explicit impulse asset or room selection, its private seeded
sampler never touches gameplay RNG. Convolution buffers match the actual device
sample rate (8..192kHz); unsupported rates report a device error. Each buffer is at
most3,225,600bytes. At most8 active graphs and8 retiring tails retain less than50MiB
of impulse samples, plus the existing audio cache. Device capacity rejection is
reported, never silently substituted with dry output. Each graph adds five nodes.

Natural source completion, final stream chunk completion and ordinary logical
voice removal let the finite tail drain. At the eight-tail limit, the oldest tail
is retired with a diagnostic. Pause, reset, audio disable, source replacement,
explicit `stopVoices` and world reconfiguration cut tails immediately. Output
lifetimes use device time; callbacks do not alter logical cue completion or save
state. Tail output holds its last gain and spatial frame; it does not continue
following a removed entity or a later bus envelope. Device state reports active
reverb graphs and retiring tails. Sources and partial allocations are disconnected
on every failed or canceled admission.

Reverb source/intent is checkpointed and native/Wasm exact. DSP history and already
emitted acoustic tails are not saved. Restore reconstructs fresh nodes at the
logical source phase, so old tails do not survive and device samples need not be
identical across rates/browsers. Imported impulses and explicit rectangular rooms are described below; bus sends and arbitrary DSP graphs remain unsupported.

Run `node scripts/check-audio-reverb.mjs test-results/NEW` for exact native/Wasm
source, pause/resume and save continuation. `npm run test:host` covers finite
ownership, pause/reset, capacity and allocation failure. Prepare a real device
fixture with `node scripts/prepare-reverb-browser.mjs test-results/NEW-BROWSER
PROOF/native.json`, serve that directory on loopback and press Run in
`/reverb.html`. It measures actual OfflineAudioContext output through AudioDevice:
predelay, post-source tail, finite cutoff, damping, shorter decay, dry bypass and
explicit stop. Retain the browser report and stop the server. This proves DSP
output without claiming physical speaker playback or sample-identical transients.

## Compressed formats, imported impulses and explicit rooms

Shared Rust admission and decoding support MP3 Layer III (MPEG1/2/2.5, no free
bitrate), AAC-LC ADTS (one raw block/frame, no CRC-protected ADTS), and single-stream
Ogg Opus v1 mapping family0. MP4/M4A, chained Ogg and multichannel files are rejected.
MP3/AAC require a constant rate/channel count; complete frame scans reject truncated
or trailing data. Opus verifies page CRC, serial, sequence, continuation and EOS;
limits are4096 pages,20000 packets,64KiB/packet,120ms preskip and±24dB header gain.
Opus produces48kHz PCM. Existing32MiB encoded/decoded and8–192kHz device reservation
bounds apply before allocation. MP3 gapless metadata and Opus preskip/end trim are
honored; ADTS carries no gapless timeline. A codec's actual decoded duration never
changes authored tick duration. The pinned decoders are Symphonia0.5.5 (MPL2.0)
and opus-rs0.1.37 (BSD3); generated440Hz fixtures contain no third-party recordings.

`dsp.reverb.impulse` selects an immutable mono/stereo audio asset up to2seconds.
It is a typed dependency even when its cue never plays, and validation/export
reject missing, streaming or overlong impulses. `wet` and `pre_delay_seconds`
remain active; generated `decay_seconds`, `damping` and `seed` must retain their
defaults. Device admission waits for the impulse; it never falls back to dry sound.
The device linearly resamples the impulse to its context rate, duplicates mono to
stereo and disables automatic normalization. Author headroom explicitly.

`engine.audio_room@1` declares full local `size` (each0.5..100m), six wall energy
`absorption` fractions0.01..1 in−X,+X,−Y,+Y,−Z,+Z order, `mask` (default1),
`priority` (default0), `wet` (default0.25) and `enabled` (defaulttrue). At most16
rooms are accepted, with positive uniform composed scale, orthogonal axes and
composed dimensions0.5..100m. A spatial cue opts in with `room_mask` and needs an
explicit listener. The highest-priority matching room containing both listener
and voice birth position wins, with UUID tie breaking. Outside all rooms, the
same graph remains in wet0 bypass. Explicit cue reverb and room acoustics are
exclusive; both count toward the eight-convolution authored concurrency budget.

The read-only mix reports selected room UUID, six first-order image-source delays
(relative to direct travel at343m/s) and gains, plus a Sabine decay capped0.05..2s.
Positions are quantized in local0.25m cells to bound impulse changes during motion.
Each reflection is added to the finite stereo impulse; reflections share the
source panner. Updating a room impulse can temporarily allocate one additional
bounded convolution buffer before releasing the prior candidate graph. The approximation has no portals, diffraction, mesh inference,
higher-order geometric reflections or directional per-wall panners. Moving room
observations replace the convolution impulse without restarting the source;
device history may change at that boundary. Checkpoints reconstruct projections
from saved scene transforms, not an independent device acoustic cache.

## Independent speed for short clips

A cue's optional `speed`0.5..2 advances source phase independently of `pitch`.
Both quantize to1/256. With pitch2 and speed0.5, frequency doubles while the clip
takes twice its authored duration. Without `speed`, existing pitch-coupled behavior
is unchanged. Independent speed supports effect variants up to300 authored ticks
(5seconds), including loops; stream manifests and synchronized music layers reject
this option. Restore independently validates the exact fractional source phase.

The browser asynchronously prepares a bounded WSOLA buffer at up to24kHz and plays
it at the sampled pitch. Stereo channels share alignment from the higher-energy
channel, preserving opposite-phase signals. Stretch factors are0.25..4; at most12M
correlation samples, two concurrent preparations and32 derived cache entries are
allowed. Scratch reservations and completed buffers share the128MiB audio budget;
active buffers are pinned and idle entries evict under pressure. Work yields every32
windows and canceled generations release reservations. Late admission uses current
Rust source phase. Pitch preservation is approximate; transient smearing and loop
seam artifacts are possible. This is not a studio-quality full-band music processor.

`node scripts/check-audio-complete.mjs NEW_OUTPUT` compares complete native/Wasm
room and speed intent and pause/save continuation exactly. Codec metadata is exact;
all unrounded PCM samples are retained and differences are bounded below1e-5 peak
and1e-6 RMS (device output, never simulation/checkpoint state).
`check-audio-stretch-host.mjs` checks pitch/stereo, allocation bounds, imported IR
samples, room graph replacement and resume offsets. The `/audio-complete.html`
fixture served by `serve-render-capabilities.py --port 4197 --audio-data PROOF/engine_features-audio_complete/native.json` uses actual OfflineAudioContext
output through production AudioDevice and current Wasm decoders. Tests and browser
reports remain scoped to their recorded builds; mocked contexts alone do not prove
sound output.

## Repeated cues and independent ambience

A nonzero `cooldown_ticks` rejects another accepted request for the same cue in
the same mixer clock tick. A value of zero permits same-tick overlap subject to
concurrency and total voice limits. Rejections return an `AudioDecision` and still
consume the private request counter; they are not simulation errors. Inspect the
decision reason rather than duplicating admission policy in game code.

A synchronized music score intentionally requires equal loop durations and a
shared phase. Unrelated rain/wind/room-tone loops should be ordinary `looped` cues
on an ambience bus, started once and managed by their voice IDs. They may have
different authored durations. Do not pad unrelated loops merely to fit the score
contract. Device decoding must cover each authored duration; a decode failure or
short file remains an explicit device diagnostic, never a gameplay clock change.

## Admission probes and repeated requests

`inspect_audio_cue(world, mixer_id, cue, &options)` returns an
`AudioCueAdmission`. Check `accepted()` or its `reason` and `stolen_voice` before
choosing to issue a play command. It runs the same cooldown, concurrency and
priority policy as `play_cue`, validates the complete current mixer state, and
consumes no request counter, variation index, receipt or event. It reserves
nothing: another command or tick may change the answer. Invalid sources, stale
source hashes, invalid options and exhausted counters still return errors.
A rejected **play command** continues to record a decision and consume its
variation index, preserving the existing deterministic contract.

The runtime retains one immutable admitted mixer source and its hash, guarded by
complete typed source equality. Commands and idle updates reuse that source,
validate candidate state before publication, and avoid serializing an existing
state component solely to replace it. The cache has no saved payload; restoration
reconstructs admission from the saved source. Raw scene and checkpoint validation
remain complete. This reduces repeated hashing and copying; it does not remove
per-tick invariants or make probing free.
