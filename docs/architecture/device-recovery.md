# Recovering a presentation device

The browser player, Studio and native desktop rebuild a lost GPU without replacing
the active runtime. Renderer device/surface loss is `RenderStatus::Lost { reason }`;
GPU validation faults remain errors and do not trigger recovery. Presentation
resources are disposable and reconstructed from admitted content and runtime
observations, never from a second simulation or replayed startup callbacks.

## Host policy

Browser recovery permits three reconstructions per page lifetime and 15 seconds
per reconstruction. A WebGL loss event calls `preventDefault`, releases held input
capture and waits for `webglcontextrestored`. A loss remains pending even when both
events arrive between animation frames. WebGPU uses the device-lost status. A
dead GL context detected before event dispatch also enters recovery.

The replacement admits the current scene's meshes, instance tables, textures,
material programs and render pipeline before publication. Studio additionally
admits its retained authored scene. Camera and editor presentation settings are
restored. Speculative GPU staging detaches from the old device before it is freed;
encoded prefetch bytes survive and fresh staging resumes afterward. Late optional
mesh downloads pin the original renderer and cannot import into its replacement.
Timed-out admission aborts content fetches; a device that completes late
is freed instead of published. Recovery failure is reported through the host's
existing error UI. The same simulation and save storage remain retained.

An in-flight world transition retains its original prepared candidate and
RuntimeGeneration guard. On recoverable loss, its GPU content is admitted into the
replacement, then that same candidate is submitted and activated once. The host
does not retake the ticket or repeat destination startup. A changed generation
rejects the stale candidate. An unrecoverable admission error follows the existing
explicit transition-rejection route while retaining the active scene.

Native desktop permits three reconstructions per launch. It recreates the surface
and renderer for the existing window, revalidates and reimports retained immutable
GPU assets, and prepares the active pipeline before drawing. An interrupted
resource upload is retried through the existing ledger; pending workers and
candidate ownership remain retained. The runtime, input adapter, audio device,
UI capture and save store are unchanged. There is no browser-style wall-clock
timeout around native driver calls.

Recovery time is excluded from the host accumulator. Reconstruction does not
advance authoritative ticks, reset the world, import a save, or synthesize input
samples. Browser device capture is released through the ordinary input-reset
message path. Native held input remains owned by its existing adapter.

This policy covers the standalone browser player, Studio and native desktop.
Mobile continues to use its separate suspension/device lifecycle. Auxiliary
Studio audition/debug preview renderers and private network-view clients do not
have automatic reconstruction through this policy.

## Verification

`node scripts/check-renderer-recovery.mjs` covers context events, capture release,
single-flight admission, failed publication, timeout, late-device disposal and
retry limits. `npm run test:player` checks the actual shipping-player recovery
path for retained simulation identity, exact save bytes and unchanged tick count.
`node scripts/check-world-host.mjs` injects a failure during candidate admission
and checks that the original candidate is retained and activated once.

After building current Wasm, run:

```sh
node scripts/check-device-recovery.mjs --output test-results/device-recovery
```

This opens real WebGPU and WebGL contexts, destroys/loses each device, reconstructs
it, checks subsequent submissions and compares the exact checkpoint around the
loss. It reuses the SDK's Wasm and creates no game or build cache.

`python3 scripts/check-native-player.py --output test-results/native-recovery`
runs the native acceptance fixture, injects a loss with a held movement key and
requires one successful reconstruction. The native injection compares complete
checkpoint, snapshot and session observations before and after recovery; the
existing disk-save/relaunch and exact Wasm continuation checks remain in force.
Native-feature Clippy is required as well. Scripted input and submitted frames do
not establish physical-input behavior, matching pixels or audible speaker output.
