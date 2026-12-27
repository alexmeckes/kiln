// Shipped audio lifecycle through trusted player controls and public observations.
import assert from 'node:assert/strict';
import { createHash, randomUUID } from 'node:crypto';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { dirname, resolve } from 'node:path';
import { argumentsMap, launchBrowser, staticServer, withTimeout } from './performance-browser.mjs';

const options = argumentsMap();
assert(
  options.has('package') && options.has('output'),
  'Use --package EXPORT --game lab|signal|tactics --output NEW_DIRECTORY [--backend webgpu|webgl]',
);
const directory = resolve(String(options.get('package')));
const output = resolve(String(options.get('output')));
const game = String(options.get('game'));
const backend = String(options.get('backend') || 'webgpu');
assert(['lab', 'signal', 'tactics'].includes(game));
assert(['webgpu', 'webgl'].includes(backend));
await mkdir(dirname(output), { recursive: true });
await mkdir(output);
const manifest = JSON.parse(await readFile(resolve(directory, 'export-manifest.json'), 'utf8'));
const active = (state) => state.active || state;
const mixerOf = (state) =>
  Object.values(active(state).scene.entities).find(
    (entity) => entity.components['engine.audio_mixer_state@1'],
  )?.components['engine.audio_mixer_state@1'];
const state = (page) => page.evaluate(() => window.enginePlayer.snapshot());
const devices = (page) => page.evaluate(() => window.enginePlayer.progress().devices);
const record = (name, value) =>
  writeFile(resolve(output, name), JSON.stringify(value, null, 2) + '\n');
const report = {
  format: 'audio-export-browser-v1',
  game,
  backend,
  build_id: manifest.application_build.build_id,
  host_sha256: createHash('sha256')
    .update(await readFile(resolve(directory, 'game-host-audio.js')))
    .digest('hex'),
  passed: false,
  checks: [],
  scope:
    'Actual standalone game, physical keyboard and UI audio/save controls, real AudioContext with nonzero analyser PCM, exact complete save/reload snapshots and a failed-asset negative control. Read-only player observation; no gameplay mutation hooks. Isolated output routing/envelope/phase checks are in check-audio-browser; no physical-speaker or perceptual-quality claim.',
};
let server, browser;
async function ready(page, pageErrors = []) {
  if (pageErrors.length > 0) {
    throw new Error(`Page error during standalone audio game boot: ${pageErrors.join('; ')}`);
  }
  let onPageError;
  const pageErrorPromise = new Promise((_, reject) => {
    onPageError = (error) =>
      reject(new Error(`Page error during standalone audio game boot: ${error.message || error}`));
    page.on('pageerror', onPageError);
  });
  const bootPromise = (async () => {
    await page.waitForFunction(() => Boolean(window.enginePlayer), null, {
      polling: 50,
      timeout: 120_000,
    });
    await withTimeout(
      page.evaluate(() => window.enginePlayer.ready),
      120000,
      'Standalone audio game boot',
    );
  })();
  bootPromise.catch(() => {});
  pageErrorPromise.catch(() => {});
  try {
    await Promise.race([bootPromise, pageErrorPromise]);
  } finally {
    page.off('pageerror', onPageError);
  }
}
async function ticks(page, amount) {
  // An active software renderer can take over 20 s to advance 90 ticks.
  // Preserve the stall limit and bound the entire wait separately.
  let last = await page.evaluate(() => window.enginePlayer.progress().tick);
  const target = last + amount;
  const deadline = performance.now() + 120_000;
  while (last < target) {
    const remaining = Math.ceil(deadline - performance.now());
    assert(remaining > 0, `Audio lifecycle stopped at tick ${last} waiting for ${target}`);
    const next = await page.waitForFunction(
      (previous) => {
        const tick = window.enginePlayer.progress().tick;
        return tick > previous && tick;
      },
      last,
      { polling: 100, timeout: Math.min(20_000, remaining) },
    );
    last = await next.jsonValue();
    await next.dispose();
  }
}
async function pause(page) {
  if ((await page.locator('#pause').textContent()) === 'Pause')
    await page.locator('#pause').click();
  assert.equal(await page.locator('#pause').textContent(), 'Resume');
}
async function resume(page) {
  if ((await page.locator('#pause').textContent()) === 'Resume')
    await page.locator('#pause').click();
  await page.locator('#canvas').focus();
}
async function load(page, slot) {
  await page.locator('#save-slot').fill(slot);
  await page.locator('#load').click();
  await page.waitForFunction(() =>
    document.querySelector('#save-status').textContent.startsWith('Loaded'),
  );
  assert.equal(await page.locator('#pause').textContent(), 'Resume');
  assert.equal(await page.locator('#save-status').getAttribute('data-error'), 'false');
}
try {
  server = await staticServer(directory, { compression: false, verifyAssetHashes: true });
  browser = await launchBrowser({
    software: options.has('software'),
    headed: options.has('headed'),
  });
  report.browser = browser.version();
  const page = await browser.newPage({ viewport: { width: 1280, height: 900 } });
  // Test-only observation branch: the production master keeps its destination,
  // while an unconnected analyser reads the same actual device samples. This
  // never exposes a gameplay mutation API or replaces the host's audio logic.
  await page.addInitScript(() => {
    const NativeContext = window.AudioContext;
    const analyses = new WeakMap();
    const contexts = [];
    const connect = AudioNode.prototype.connect;
    AudioNode.prototype.connect = function (target, ...options) {
      const result = connect.call(this, target, ...options);
      if (target === this.context.destination && analyses.has(this.context))
        connect.call(this, analyses.get(this.context));
      return result;
    };
    window.AudioContext = class ObservedContext extends NativeContext {
      constructor(...args) {
        super(...args);
        const analyser = this.createAnalyser();
        analyser.fftSize = 2048;
        analyses.set(this, analyser);
        contexts.push(this);
      }
    };
    window.audioDeviceSamples = () =>
      contexts.map((context) => {
        const analyser = analyses.get(context);
        const values = new Float32Array(analyser.fftSize);
        analyser.getFloatTimeDomainData(values);
        let sum = 0,
          peak = 0;
        for (const value of values) {
          sum += value * value;
          peak = Math.max(peak, Math.abs(value));
        }
        return {
          state: context.state,
          sample_rate: context.sampleRate,
          rms: Math.sqrt(sum / values.length),
          peak,
          samples: values.length,
        };
      });
  });
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.goto(`${server.url}/?backend=${backend}&measure=1`);
  await ready(page, errors);
  const initial = await state(page);
  assert(mixerOf(initial)?.music, 'Shipped authored music is active');
  await page.locator('#sound').click();
  await page.waitForFunction(() => window.enginePlayer.progress().devices.voices >= 3);
  report.started = await devices(page);
  assert.equal(report.started.audio_context, 'running');
  assert.deepEqual(report.started.audio_diagnostics, []);
  assert(report.started.audio_voices.filter((voice) => voice.bus === 'music').length >= 3);
  await page.waitForFunction(() =>
    window.audioDeviceSamples().some((context) => context.rms > 1e-6),
  );
  report.output_samples = await page.evaluate(() => window.audioDeviceSamples());
  assert(
    report.output_samples.some((context) => context.state === 'running' && context.rms > 1e-6),
  );
  report.checks.push(
    'trusted sound enable starts every authored music stem and produces nonzero device PCM',
  );

  await page.locator('#canvas').focus();
  // Watch on rAF and click #pause synchronously in the same animation frame an
  // effect voice appears, so cues never expire across Playwright IPC
  // round-trips before pausing.
  const capturedEffect = page.evaluate(
    () =>
      new Promise((resolve, reject) => {
        const deadline = performance.now() + 25000;
        const poll = () => {
          const state = window.enginePlayer.snapshot();
          const active = state.active || state;
          const hasEffect = Object.values(active.scene.entities).some((entity) =>
            entity.components['engine.audio_mixer_state@1']?.voices.some(
              (voice) => voice.music_layer === null,
            ),
          );
          if (hasEffect) {
            const button = document.querySelector('#pause');
            if (button && button.textContent === 'Pause') button.click();
            resolve(true);
            return;
          }
          if (performance.now() >= deadline) {
            reject(new Error('Timed out waiting for a non-music audio cue voice'));
            return;
          }
          requestAnimationFrame(poll);
        };
        requestAnimationFrame(poll);
      }),
  );
  let effectFound = false;
  const settledEffect = capturedEffect.then(
    () => {
      effectFound = true;
    },
    () => {
      effectFound = true;
    },
  );
  let heldKey = null;
  const waitTickOrDone = async (before) => {
    if (effectFound) return;
    await Promise.race([
      settledEffect,
      page
        .waitForFunction(
          ({ before }) => {
            const progress = window.enginePlayer.progress();
            return progress.tick > before || !progress.controls.running;
          },
          { before },
          { timeout: 10000 },
        )
        .catch(() => {}),
    ]);
  };
  const tapKey = async (key) => {
    if (effectFound) return;
    const beforeDown = await page.evaluate(() => window.enginePlayer.progress().tick);
    await page.keyboard.down(key);
    heldKey = key;
    await waitTickOrDone(beforeDown);
    await page.keyboard.up(key);
    heldKey = null;
    if (!effectFound) {
      const beforeUp = await page.evaluate(() => window.enginePlayer.progress().tick);
      await waitTickOrDone(beforeUp);
    }
  };
  try {
    if (game === 'tactics') {
      // Slow software WebGL frames can step up to the 6-tick catch-up cap in
      // one rAF, which expires the 6-tick UI blip within the same draw call.
      // Drive rising-edge tactical movement (ArrowUp + Space) to trigger the
      // 8-tick step cue, synchronizing each edge with simulation ticks.
      const sequence = ['ArrowUp', 'Space', 'ArrowUp', 'Space', 'r'];
      let step = 0;
      while (!effectFound) {
        await tapKey(sequence[step % sequence.length]);
        step++;
      }
    } else {
      await page.keyboard.down('Space');
      heldKey = 'Space';
    }
    await capturedEffect;
    await pause(page);
  } finally {
    if (heldKey) await page.keyboard.up(heldKey);
  }
  const saved = await state(page);
  const mixer = mixerOf(saved);
  assert(
    mixer.voices.some((voice) => voice.music_layer === null),
    'Save retains an overlapping effect and music voices',
  );
  assert(mixer.voices.some((voice) => voice.music_layer !== null));
  assert(mixer.decisions.some((decision) => decision.reason === 'accepted'));
  assert.equal((await devices(page)).voices, 0, 'Pausing retires all device sources');
  const slot = `audio_${game}_${randomUUID().slice(0, 8)}`;
  await record('saved-state.json', saved);
  await page.locator('#save-slot').fill(slot);
  await page.locator('#save').click();
  await page.waitForFunction(() =>
    document.querySelector('#save-status').textContent.startsWith('Saved'),
  );
  assert.deepEqual(await state(page), saved);
  report.saved = { tick: active(saved).tick, state_hash: active(saved).state_hash, mixer };
  report.checks.push(
    'physical gameplay triggers cues; paused save retains effect/music intent without live nodes',
  );
  await resume(page);
  await ticks(page, 90);
  await pause(page);
  assert.notDeepEqual(await state(page), saved);
  await load(page, slot);
  assert.deepEqual(await state(page), saved, 'UI load restores the complete state exactly');
  assert.equal((await devices(page)).voices, 0);
  await resume(page);
  await page.waitForFunction(() => window.enginePlayer.progress().devices.voices >= 3);
  const resumed = await devices(page);
  assert.deepEqual(resumed.audio_diagnostics, []);
  assert(resumed.generation > report.started.generation);
  report.after_load = resumed;
  report.checks.push(
    'load retires previous voices and resumes restored intent in a new device generation',
  );

  await page.reload({ waitUntil: 'domcontentloaded' });
  await ready(page, errors);
  await load(page, slot);
  assert.deepEqual(
    await state(page),
    saved,
    'Browser reload retains every snapshot field through IndexedDB',
  );
  assert.equal((await devices(page)).voices, 0);
  await record('reloaded-state.json', await state(page));
  await page.locator('#sound').click();
  await resume(page);
  await page.waitForFunction(() => window.enginePlayer.progress().devices.voices >= 3);
  report.after_reload = await devices(page);
  assert.deepEqual(report.after_reload.audio_diagnostics, []);
  await page.locator('#sound').click();
  assert.equal((await devices(page)).voices, 0, 'Mute releases every physical voice');
  await ticks(page, 3);
  await page.locator('#sound').click();
  await page.waitForFunction(() => window.enginePlayer.progress().devices.voices >= 3);
  await pause(page);
  assert.equal((await devices(page)).voices, 0);
  report.checks.push('exact IndexedDB reload, independent audio unlock, mute and resume');
  const observed = await page.evaluate(() => window.enginePlayer.report());
  assert.equal(observed.backend.backend, backend === 'webgpu' ? 'BrowserWebGpu' : 'Gl');
  assert.equal(await page.locator('#error').isVisible(), false);
  assert.deepEqual(errors, []);
  assert.deepEqual(server.integrityErrors, []);
  assert(!server.requests.some((request) => request.path.startsWith('/api/')));
  report.checks.push(
    'standalone verified assets, requested GPU backend, no authoring API calls or browser errors',
  );
  report.renderer = observed.backend;
  // Close the primary page before opening the isolated failure-control context
  // so software-rendered CI runners do not run two live WebGL2/Wasm instances
  // simultaneously.
  await page.close();

  // A network/device failure is an observation, never a simulation stop. Fail one
  // required music stem in a separate fresh page; do not touch authored state.
  const sourceMixer = Object.values(active(saved).scene.entities).find(
    (entity) => entity.components['engine.audio_mixer@1'],
  ).components['engine.audio_mixer@1'];
  const firstLayer = Object.values(sourceMixer.music.layers)[0];
  const blockedAsset = sourceMixer.cues[firstLayer.cue].variants[0].asset;
  const failureContext = await browser.newContext();
  const failurePage = await failureContext.newPage();
  const failureErrors = [];
  failurePage.on('pageerror', (error) => failureErrors.push(error.message));
  try {
    await failurePage.route(
      (url) => url.pathname === `/assets/${blockedAsset}`,
      (route) =>
        route.fulfill({
          status: 503,
          contentType: 'text/plain',
          body: 'Synthetic unavailable sound',
        }),
    );
    await failurePage.goto(`${server.url}/?backend=${backend}&measure=1`);
    await ready(failurePage, failureErrors);
    await failurePage.locator('#sound').click();
    await failurePage.waitForFunction(() =>
      window.enginePlayer
        .progress()
        .devices.audio_diagnostics.some((entry) => entry.code === 'asset_failed'),
    );
    const beforeFailureTicks = await failurePage.evaluate(
      () => window.enginePlayer.progress().tick,
    );
    await ticks(failurePage, 30);
    report.device_failure_control = {
      blocked_asset: blockedAsset,
      before_tick: beforeFailureTicks,
      after_tick: await failurePage.evaluate(() => window.enginePlayer.progress().tick),
      devices: await devices(failurePage),
      warning: await failurePage.locator('#sound').textContent(),
    };
    assert(report.device_failure_control.after_tick >= beforeFailureTicks + 30);
    assert.equal(await failurePage.locator('#error').isVisible(), false);
    assert.deepEqual(failureErrors, []);
    assert.equal(report.device_failure_control.warning, 'Sound warning');
    report.checks.push(
      'failed music asset reports a sound warning while the actual game keeps advancing',
    );
  } finally {
    await failureContext.close();
  }
  report.requests = server.requests;
  report.passed = true;
} catch (error) {
  report.error = error.stack || String(error);
  throw error;
} finally {
  await record('report.json', report);
  await browser?.close();
  await server?.close();
}
console.log(JSON.stringify({ passed: report.passed, output, checks: report.checks }, null, 2));
