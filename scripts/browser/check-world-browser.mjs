// Real Signal Run world acceptance. Studio may drive the public logical action
// tape; the static player uses physical keys/visible UI and read-only observation.
// No builds, source edits, generated artifact repair, or shared browser profiles.
import assert from 'node:assert/strict';
import { assertLoadedApplicationIdentity } from './browser-runtime-identity.mjs';
import { spawn, execFile } from 'node:child_process';
import { createHash } from 'node:crypto';
import { readFile, writeFile, mkdir, realpath } from 'node:fs/promises';
import { dirname, join, resolve } from 'node:path';
import { promisify } from 'node:util';
import { assertBrowserRuns, browserSelection } from './ci-browser-shards.mjs';
import {
  launchBrowser,
  staticServer,
  withPageStartup,
  withTimeout,
} from './performance-browser.mjs';
import {
  installStreamObserver,
  assessStreamFailures,
  observeNetwork,
} from './browser-stream-evidence.mjs';
import {
  observePlayerProfileContract,
  assertPlayerProfileContract,
} from './player-observation-contract.mjs';
import { hydrateRigClips } from '../dev/rig-clips.mjs';

const surfaces = ['studio', 'player'];
const { args, shard, names, backends, expectedRuns } = browserSelection(surfaces, {
  export: { type: 'string' },
  build: { type: 'string' },
  scene: { type: 'string', default: 'scenes/hub.scene.json' },
  campaign: { type: 'string' },
  executable: { type: 'string' },
});
for (const key of ['project', 'export', 'output']) assert(args[key], `Required --${key}`);
const project = await realpath(args.project),
  exported = await realpath(args.export);
const output = resolve(args.output);
await mkdir(dirname(output), { recursive: true });
await mkdir(output); // Never replace earlier evidence.
const json = async (path) => JSON.parse(await readFile(path, 'utf8'));
const hash = (bytes) => createHash('sha256').update(bytes).digest('hex');
const report = {
  format: 'engine-world-browser-acceptance',
  version: 1,
  started_at: new Date().toISOString(),
  project,
  export: exported,
  passed: false,
  requested_backends: backends,
  shard,
  expected_runs: expectedRuns,
  harness_sha256: hash(await readFile(new URL(import.meta.url))),
  stream_observer_sha256: hash(
    await readFile(new URL('./browser-stream-evidence.mjs', import.meta.url)),
  ),
  player_observation_contract_sha256: hash(
    await readFile(new URL('./player-observation-contract.mjs', import.meta.url)),
  ),
  runs: [],
  scope: {
    studio:
      'Physical hub travel plus public actionTape full campaign, campaign UI saves, backend and device lifecycle',
    player:
      'Physical hub/District travel, UI save/reload and runtime ownership; no player mutation bridge or claim of physical full-campaign completion',
    visual: 'Retained screenshots show submitted states; no human artistic or enjoyment review',
    performance: 'Functional acceptance only; no frame-time or hardware performance claim',
    transport:
      'transport_clean assesses uninjected requests. Exact controlled503/cancellation requests remain separately identified; verified full-body CDP failures are explained delivery anomalies, never clean transport.',
  },
  gate_revision: 2,
  gate_change:
    'Revision1 evidence remains in browser-01. Functional/content-integrity admission is separate from raw transport cleanliness; a response anomaly is explainable only by exact request-instance EOF/length/SHA evidence. No partial or unexplained delivery is accepted.',
};
const persist = () =>
  writeFile(join(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
let browser, service, server;
const streamObservers = new WeakMap();
async function startService(build) {
  assert.equal(build.status, 'ready');
  assert.equal(build.stale, false);
  const child = spawn(
    build.native,
    ['serve', '--project', project, '--web', build.web, '--port', '0'],
    { stdio: ['ignore', 'pipe', 'pipe'] },
  );
  let stderr = '',
    stdout = '',
    buffer = '';
  const ready = new Promise((yes, no) => {
    child.on('error', no);
    child.once('exit', (code) =>
      no(new Error(`Owned project service exited ${code}: ${stderr}\n${stdout}`)),
    );
    child.stdout.on('data', (chunk) => {
      stdout = (stdout + chunk).slice(-1024 * 1024);
    });
    child.stderr.on('data', (chunk) => {
      stderr = (stderr + chunk).slice(-1024 * 1024);
      buffer += chunk;
      let index;
      while ((index = buffer.indexOf('\n')) >= 0) {
        const line = buffer.slice(0, index);
        buffer = buffer.slice(index + 1);
        try {
          const entry = JSON.parse(line);
          if (entry.event === 'server_ready') yes(entry.url);
        } catch {}
      }
    });
  });
  const close = async () => {
    if (child.exitCode === null && child.signalCode === null) {
      child.kill('SIGTERM');
      await Promise.race([
        new Promise((done) => child.once('exit', done)),
        new Promise((done) => setTimeout(done, 2000)),
      ]);
      if (child.exitCode === null && child.signalCode === null) child.kill('SIGKILL');
    }
    await writeFile(join(output, 'service-stderr.log'), stderr);
    await writeFile(join(output, 'service-stdout.log'), stdout);
  };
  try {
    return { child, url: await withTimeout(ready, 30000, 'owned service readiness'), close };
  } catch (error) {
    await close();
    throw error;
  }
}
async function request(path, body) {
  const response = await fetch(new URL(path, service.url), {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(body),
  });
  const envelope = await response.json();
  assert(response.ok && envelope.ok, JSON.stringify(envelope));
  return envelope.result;
}
async function observation(page, surface) {
  return page.evaluate(
    (kind) =>
      kind === 'studio'
        ? {
            state: engineStudio.state(),
            progress: engineStudio.progress(),
            caps: engineStudio.capabilities().renderer,
            devices: engineStudio.progress().devices,
          }
        : {
            state: enginePlayer.snapshot(),
            progress: enginePlayer.progress(),
            caps: enginePlayer.report().backend,
            devices: enginePlayer.report().devices,
          },
    surface,
  );
}
async function waitScene(page, surface, id) {
  await page.waitForFunction(
    ({ surface, id }) => {
      const session = (
        surface === 'studio' ? window.engineStudio?.progress() : window.enginePlayer?.progress()
      )?.session;
      return session?.phase === 'active' && session.active_scene === id;
    },
    { surface, id },
    { timeout: 45000 },
  );
  await page.evaluate(
    () => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))),
  );
}
async function pause(page, surface) {
  if (surface === 'studio') {
    if (await page.evaluate(() => engineStudio.progress().running))
      await page.locator('#pause-button').click();
  } else if ((await page.locator('#pause').textContent()) === 'Pause')
    await page.locator('#pause').click();
}
async function resume(page, surface) {
  if (surface === 'studio') {
    if (!(await page.evaluate(() => engineStudio.progress().running)))
      await page.locator('#pause-button').click();
  } else if ((await page.locator('#pause').textContent()) === 'Resume')
    await page.locator('#pause').click();
}
async function resumeReleasedInput(page, surface) {
  const before = (await observation(page, surface)).state.session_tick;
  await resume(page, surface);
  // A paused failed transition retains the completed request tick, including
  // game-owned rising-edge latches. Deliver released input before a fresh press.
  await page.waitForFunction(
    ({ surface, before }) => {
      const snapshot = surface === 'studio' ? engineStudio.state() : enginePlayer.snapshot();
      return (
        snapshot.session_tick > before &&
        !snapshot.active.resources['signal.campaign_state@1'].held.includes('mission_district')
      );
    },
    { surface, before },
    { timeout: 10000 },
  );
}
async function press(page, key) {
  await page.locator('#canvas').focus();
  await page.keyboard.down(key);
  await page.waitForTimeout(85);
  await page.keyboard.up(key);
}
async function screenshot(page, surface, run, name) {
  await streamObservers.get(page)?.capture();
  const data = await observation(page, surface),
    stem = `${run.name}-${name}`;
  await writeFile(join(output, `${stem}.json`), JSON.stringify(data, null, 2) + '\n');
  const pixels = await page.screenshot({
    path: join(output, `${stem}.png`),
    fullPage: true,
    timeout: args.software ? 120000 : 30000,
  });
  return {
    state: `${stem}.json`,
    image: `${stem}.png`,
    image_sha256: hash(pixels),
    state_hash: data.state.state_hash,
    active_scene: data.state.active_scene,
  };
}
async function saveUi(page, surface, slot) {
  if (surface === 'studio') {
    await page.locator('#save-game-button').click();
    await page.locator('#save-slot').fill(slot);
    await page.locator('#save-game-form button[type=submit]').click();
    await page.locator('#save-list .save-row').filter({ hasText: slot }).waitFor();
    await page.locator('[data-close=save-game-dialog]').click();
  } else {
    await page.locator('#save-slot').fill(slot);
    await page.locator('#save').click();
    await page.waitForFunction(() =>
      document.querySelector('#save-status').textContent.startsWith('Saved'),
    );
  }
}
async function loadUi(page, surface, slot) {
  if (surface === 'studio') {
    await page.locator('#load-game-button').click();
    await page
      .locator('#save-list .save-row')
      .filter({ hasText: slot })
      .getByRole('button', { name: 'Load', exact: true })
      .click();
    await page.locator('#save-game-dialog').waitFor({ state: 'hidden' });
  } else {
    await page.locator('#save-slot').fill(slot);
    await page.locator('#load').click();
    await page.waitForFunction(() =>
      document.querySelector('#save-status').textContent.startsWith('Loaded'),
    );
  }
}
async function check(run, name, operation) {
  const entry = { name, passed: false };
  run.checks.push(entry);
  try {
    entry.evidence = await operation();
    entry.passed = true;
  } catch (error) {
    entry.error = String(error.stack || error);
    throw error;
  } finally {
    await persist();
  }
}
function refs(scene) {
  return new Set(
    Object.values(scene.entities)
      .flatMap((entity) => [
        entity.components['engine.mesh@1']?.asset,
        entity.components['engine.material@1']?.color_texture,
        entity.components['engine.sprite@1']?.texture,
        entity.components['engine.tilemap@1']?.texture,
      ])
      .filter(Boolean),
  );
}
// Export may re-encode rig clips as KRIG2, which renames the asset and so changes the world
// revision. Everything else, including each clip's structure, must match the source world.
function rigNeutralWorld(world, assetsDir) {
  const copy = hydrateRigClips(structuredClone(world), assetsDir);
  const rigAssets = new Set();
  for (const scene of Object.values(copy.scenes))
    for (const entity of Object.values(scene.entities)) {
      const rig = entity.components['engine.rig@1'];
      if (!rig?.clips_asset) continue;
      rigAssets.add(rig.clips_asset);
      delete rig.clips_asset;
      rig.clips = Object.fromEntries(
        Object.entries(rig.clips).map(([name, clip]) => [
          name,
          {
            duration_ticks: clip.duration_ticks,
            looped: clip.looped ?? false,
            markers: clip.markers ?? [],
            tracks: clip.tracks.map(({ joint, property }) => ({ joint, property })),
          },
        ]),
      );
    }
  return { world: copy, rigAssets };
}
const worldRevisions = {};
let bundle, manifest, campaign, build, hub, district, isolatedAsset, expectedAssets;
async function boot(page, surface, backend) {
  await streamObservers.get(page)?.capture();
  await withPageStartup(
    page,
    () => loadWorld(page, surface, backend),
    args.software ? 180000 : 120000,
    `${surface} ${backend} world startup`,
  );
}
async function loadWorld(page, surface, backend) {
  const url = `${surface === 'studio' ? service.url : server.url}/?backend=${backend}&measure=1`;
  // Software rendering has stalled a reload past 30 seconds on a hosted runner.
  await page.goto(url, {
    waitUntil: 'domcontentloaded',
    timeout: args.software ? 120000 : 30000,
  });
  await page.waitForFunction(
    (kind) => Boolean(kind === 'studio' ? window.engineStudio : window.enginePlayer),
    surface,
    { timeout: 45000 },
  );
  await page.evaluate(
    (kind) => (kind === 'studio' ? engineStudio.ready : enginePlayer.ready),
    surface,
  );
  if (surface === 'studio') {
    await page.evaluate(async (path) => {
      await engineStudio.loadScene(path);
      await engineStudio.play();
    }, args.scene);
  }
  await waitScene(page, surface, hub);
}
async function runMatrix(surface, backend) {
  const started = performance.now();
  assert.ok(['studio', 'player'].includes(surface), 'Missing world case implementation');
  const run = {
    name: `${surface}-${backend}`,
    surface,
    backend,
    passed: false,
    checks: [],
    errors: [],
    console_errors: [],
    request_failures: [],
    requests: [],
    responses: [],
    controlled_requests: [],
  };
  report.runs.push(run);
  const context = await browser.newContext({ viewport: { width: 1280, height: 800 } });
  const page = await context.newPage();
  page.setDefaultTimeout(30000);
  const expectedPaths = { ...expectedAssets };
  if (surface === 'player') {
    const manifestBytes = await readFile(join(exported, 'export-manifest.json'));
    expectedPaths['/export-manifest.json'] = {
      bytes: manifestBytes.byteLength,
      sha256: hash(manifestBytes),
    };
    const world = manifest.payloads.find((entry) => entry.path === 'world.json');
    expectedPaths['/world.json'] = { bytes: world.bytes, sha256: world.sha256 };
  }
  const streams = await installStreamObserver(page, expectedPaths);
  streamObservers.set(page, streams);
  const network = await observeNetwork(page);
  const requestIds = new WeakMap(),
    controlledRequests = new WeakMap();
  const ownInjectedRequest = (route, kind) => {
    const request = route.request();
    const record = {
      injection_id: `${kind}-${run.controlled_requests.length + 1}`,
      request_id: requestIds.get(request),
      url: request.url(),
      kind,
      at_ms: Date.now(),
    };
    controlledRequests.set(request, record);
    run.controlled_requests.push(record);
  };
  page.on('pageerror', (error) => run.errors.push(String(error)));
  page.on('console', (message) => {
    if (message.type() === 'error')
      run.console_errors.push({
        text: message.text(),
        location: message.location(),
        at_ms: Date.now(),
        injected: false,
      });
  });
  page.on('request', (request) => {
    const id = run.requests.length + 1;
    requestIds.set(request, id);
    run.requests.push({ id, url: request.url(), method: request.method(), at_ms: Date.now() });
  });
  page.on('response', (response) =>
    run.responses.push({
      request_id: requestIds.get(response.request()),
      url: response.url(),
      status: response.status(),
      at_ms: Date.now(),
    }),
  );
  page.on('requestfailed', (request) => {
    const control = controlledRequests.get(request);
    run.request_failures.push({
      request_id: requestIds.get(request),
      url: request.url(),
      failure: request.failure(),
      at_ms: Date.now(),
      injected: Boolean(control),
      injection_id: control?.injection_id,
    });
  });
  try {
    await check(run, 'Matching runtime and requested GPU backend', async () => {
      await boot(page, surface, backend);
      const current = await observation(page, surface);
      assert.equal(current.caps.backend, backend === 'webgpu' ? 'BrowserWebGpu' : 'Gl');
      assert.equal(current.state.world_revision, worldRevisions[surface]);
      if (surface === 'studio') {
        run.loaded_application = assertLoadedApplicationIdentity(
          await page.evaluate(() => engineStudio.catalog().application_identity),
          build,
        );
      }
      if (surface === 'player') {
        assert.equal(await page.evaluate(() => typeof window.engineStudio), 'undefined');
        run.player_observation_contract = assertPlayerProfileContract(
          await page.evaluate(observePlayerProfileContract),
        );
      }
      return {
        build_id: surface === 'studio' ? build.build_id : manifest.application_build.build_id,
        world_revision: current.state.world_revision,
        browser: browser.version(),
        capture: await screenshot(page, surface, run, 'hub'),
      };
    });
    if (surface === 'studio') {
      await check(run, 'Visible Studio comparison executes the complete saved world', async () => {
        await pause(page, surface);
        await page.locator('[data-bottom="tests"]').click();
        await page.locator('#test-ticks').fill('4');
        await page.locator('#compare-button').click();
        await page.waitForFunction(() =>
          document.querySelector('#test-summary').textContent.includes('PASSED'),
        );
        const result = JSON.parse(await page.locator('#test-report').textContent());
        assert.equal(result.mode, 'session');
        assert.equal(result.world_revision, worldRevisions.studio);
        assert.equal(result.native_wasm_match, true);
        assert.equal(result.passed, true);
        await page.locator('[data-bottom="assets"]').click();
        return result;
      });
    }
    await check(
      run,
      'Physical travel, local restart, and bounded repeated device/cache ownership',
      async () => {
        const returns = [];
        for (let cycle = 0; cycle < 4; cycle++) {
          await resume(page, surface);
          await press(page, 'Digit1');
          await waitScene(page, surface, district);
          assert.deepEqual(
            (await observation(page, surface)).state.active.resources['signal.progression@1']
              .clears,
            {},
          );
          await page.keyboard.down('KeyW');
          await press(page, 'KeyH');
          await waitScene(page, surface, hub);
          await page.keyboard.up('KeyW');
          await pause(page, surface);
          const observed = await observation(page, surface);
          assert.equal(observed.devices.held_keys, 0);
          assert.equal(observed.devices.held_buttons, 0);
          assert(observed.devices.voices <= 64 && observed.devices.audio_loads <= 4);
          assert(observed.devices.audio_bytes <= 128 * 1024 * 1024);
          returns.push({
            meshes: observed.caps.cached_meshes,
            mesh_bytes: observed.caps.mesh_resident_bytes,
            textures: observed.caps.cached_textures,
            texture_bytes: observed.caps.texture_resident_bytes,
            devices: observed.devices,
          });
        }
        for (const result of returns.slice(1)) {
          assert.equal(result.meshes, returns[0].meshes);
          assert.equal(result.mesh_bytes, returns[0].mesh_bytes);
          assert.equal(result.textures, returns[0].textures);
          assert.equal(result.texture_bytes, returns[0].texture_bytes);
        }
        return { returns, capture: await screenshot(page, surface, run, 'repeated-travel') };
      },
    );
    if (surface === 'studio')
      await check(
        run,
        'Full campaign through ordinary named actions with session progression',
        async () => {
          await page.evaluate(async () => {
            await engineStudio.play();
            engineStudio.pause();
          });
          const yardFrame =
            campaign.actions.findIndex((frame) => frame.actions?.mission_yard > 0) + 2;
          assert(yardFrame > 1, 'Campaign tape must enter Yard before its release frame');
          const yard = await withTimeout(
            page.evaluate(
              (frames) => engineStudio.actionTape(frames),
              campaign.actions.slice(0, yardFrame),
            ),
            600000,
            'campaign prefix through Yard admission',
          );
          assert.equal(yard.active_scene, '3ecc7d77-0a94-441e-be3a-8aec14e9b66a');
          assert.equal(yard.transition_sequence, 3);
          assert.deepEqual(yard.active.resources['signal.progression@1'].clears, { district: 1 });
          const yardCapture = await screenshot(page, surface, run, 'yard-entry');
          const completed = await withTimeout(
            page.evaluate(
              (frames) => engineStudio.actionTape(frames),
              campaign.actions.slice(yardFrame),
            ),
            600000,
            'complete campaign tape',
          );
          const clears = completed.active.resources['signal.progression@1'].clears;
          assert(clears.district >= 1 && clears.relay_yard >= 1);
          assert.equal(completed.active_scene, hub);
          assert(completed.transition_sequence >= 4);
          return {
            progression: clears,
            yard_entry: { tick: yard.session_tick, capture: yardCapture },
            capture: await screenshot(page, surface, run, 'campaign-complete'),
          };
        },
      );
    await check(
      run,
      'Campaign slot restores exact state from another scene after page reload',
      async () => {
        await resume(page, surface);
        await press(page, 'Digit1');
        await waitScene(page, surface, district);
        await press(page, 'KeyD');
        await pause(page, surface);
        const saved = (await observation(page, surface)).state;
        await saveUi(page, surface, 'campaign_check');
        await resume(page, surface);
        await press(page, 'KeyH');
        await waitScene(page, surface, hub);
        await pause(page, surface);
        await page.waitForLoadState('networkidle');
        await boot(page, surface, backend);
        await pause(page, surface);
        await loadUi(page, surface, 'campaign_check');
        const loaded = (await observation(page, surface)).state;
        assert.deepEqual(loaded, saved);
        return {
          saved_scene: saved.active_scene,
          full_state_hash: saved.state_hash,
          progression: saved.active.resources['signal.progression@1'].clears,
          capture: await screenshot(page, surface, run, 'saved-campaign'),
        };
      },
    );
    await check(
      run,
      'Delayed destination completion cannot replace a restarted world',
      async () => {
        let release;
        const gate = new Promise((yes) => {
          release = yes;
        });
        let entered = false;
        const pattern = `**/assets/${isolatedAsset}*`;
        await page.route(pattern, async (route) => {
          ownInjectedRequest(route, 'delayed');
          entered = true;
          await gate;
          await route.continue().catch(() => {});
        });
        // Connected scenes preload as soon as the world starts, so intercept before booting.
        await boot(page, surface, backend);
        await press(page, 'Digit1');
        await page.waitForFunction(
          (kind) =>
            (kind === 'studio' ? engineStudio : enginePlayer).progress().session.phase ===
            'prepared',
          surface,
          { timeout: 15000 },
        );
        await withTimeout(
          (async () => {
            while (!entered) await page.waitForTimeout(25);
          })(),
          15000,
          'delayed asset request',
        );
        const pending = await observation(page, surface);
        assert.equal(pending.state.active_scene, hub);
        assert.equal(pending.progress.session.phase, 'prepared');
        await page.waitForTimeout(180);
        assert.equal(
          (await observation(page, surface)).state.session_tick,
          pending.state.session_tick,
        );
        await page.locator(surface === 'studio' ? '#play-button' : '#restart').click();
        await waitScene(page, surface, hub);
        release();
        await page.waitForTimeout(250);
        await page.unroute(pattern);
        const after = await observation(page, surface);
        assert.equal(after.state.active_scene, hub);
        assert.equal(after.state.transition_sequence, 0);
        return {
          pending_tick: pending.state.session_tick,
          after: after.progress,
          capture: await screenshot(page, surface, run, 'cancelled-destination'),
        };
      },
    );
    await check(run, 'Failed destination asset retains the valid source world', async () => {
      const pattern = `**/assets/${isolatedAsset}*`;
      await page.route(pattern, (route) => {
        ownInjectedRequest(route, 'unavailable');
        return route.fulfill({ status: 503, body: 'Injected unavailable candidate asset' });
      });
      await boot(page, surface, backend);
      await resume(page, surface);
      await press(page, 'Digit1');
      await page.waitForFunction(
        (kind) => {
          const progress = kind === 'studio' ? engineStudio.progress() : enginePlayer.progress();
          return (
            progress.session.phase === 'active' &&
            !progress.transition_loading &&
            progress.session.epoch > 0
          );
        },
        surface,
        { timeout: 15000 },
      );
      const rejected = await observation(page, surface);
      const rejectionCapture = await screenshot(page, surface, run, 'rejected-destination');
      assert.equal(rejected.state.active_scene, hub);
      assert.equal(rejected.state.transition_sequence, 0);
      await page.unroute(pattern);
      await page.waitForLoadState('networkidle');
      await resumeReleasedInput(page, surface);
      await press(page, 'Digit1');
      await waitScene(page, surface, district);
      return {
        rejected_state_hash: rejected.state.state_hash,
        rejected_tick: rejected.state.session_tick,
        rejected_action_latch: rejected.state.active.resources['signal.campaign_state@1'].held,
        rejected_capture: rejectionCapture,
        capture: await screenshot(page, surface, run, 'recovered-destination'),
      };
    });
    await check(run, 'No unexpected page errors or production authoring requests', async () => {
      assert.deepEqual(run.errors, []);
      // A console line has no request object. Exempt only an unambiguous503
      // response belonging to the exact request intercepted by this harness.
      for (const error of run.console_errors) {
        if (!/server responded with a status of 503/.test(error.text)) continue;
        const responses = run.responses.filter(
          (response) =>
            response.url === error.location.url &&
            response.status === 503 &&
            Math.abs(response.at_ms - error.at_ms) < 1000,
        );
        if (responses.length !== 1) continue;
        const controlled = run.controlled_requests.find(
          (entry) => entry.kind === 'unavailable' && entry.request_id === responses[0].request_id,
        );
        if (controlled) {
          error.injected = true;
          error.injection_id = controlled.injection_id;
        }
      }
      assert.deepEqual(
        run.console_errors.filter((entry) => !entry.injected),
        [],
      );
      const records = await streams.capture();
      run.transport = assessStreamFailures({
        events: network,
        records,
        expectedPaths,
        failures: run.request_failures,
        origin: new URL(surface === 'studio' ? service.url : server.url).origin,
      });
      assert.deepEqual(run.transport.unexplained, []);
      if (surface === 'player')
        assert(
          !run.requests.some((entry) =>
            /\/(?:api\/|app\.js|debug-panel\.js)/.test(new URL(entry.url).pathname),
          ),
        );
      return {
        requests: run.requests.length,
        transport_clean: run.transport.transport_clean,
        verified_delivery_anomalies: run.transport.explained.length,
        application_cancelled_fetches: run.transport.cancelled.length,
        injected_failures: run.request_failures.filter((entry) => entry.injected),
      };
    });
    run.passed = true;
  } catch (error) {
    run.error = String(error.stack || error);
    await withTimeout(screenshot(page, surface, run, 'failure'), 30000, 'failure capture').catch(
      () => {},
    );
  } finally {
    run.consumed_bodies = await streams
      .capture()
      .catch((error) => [{ observer_error: String(error) }]);
    run.network = network;
    await persist();
    await context.close();
    run.seconds = (performance.now() - started) / 1000;
  }
  console.error(`${run.name}: ${run.passed ? 'PASS' : 'FAIL'} (${run.seconds.toFixed(1)}s)`);
}
try {
  build = await json(args.build || join(project, '.engine/build-status-dev.json'));
  manifest = await json(join(exported, 'export-manifest.json'));
  assert.equal(manifest.entry_kind, 'world');
  expectedAssets = {};
  for (const entry of await json(join(exported, 'assets.index.json'))) {
    // Compare actual package bytes before trusting its metadata as an observer pin.
    const bytes = await readFile(join(exported, entry.path));
    assert.equal(hash(bytes), entry.asset_id);
    assert.equal(bytes.byteLength, entry.bytes);
    const pin = { bytes: entry.bytes, sha256: entry.asset_id };
    expectedAssets[`/assets/${entry.asset_id}`] = pin;
    expectedAssets[`/assets/${entry.asset_id}.${entry.extension}`] = pin;
  }
  const campaignPath = resolve(args.campaign || join(project, 'tests/campaign.scenario.json'));
  const campaignBytes = await readFile(campaignPath);
  campaign = JSON.parse(campaignBytes);
  report.campaign_input = { path: campaignPath, sha256: hash(campaignBytes) };
  const observedStatus = await promisify(execFile)(
    build.native,
    ['build-status', '--project', project],
    { timeout: 30000, maxBuffer: 4 * 1024 * 1024 },
  );
  const freshness = JSON.parse(observedStatus.stdout);
  assert.equal(freshness.ok, true, observedStatus.stdout);
  assert.equal(freshness.result.profile, 'dev');
  assert.equal(freshness.result.status, 'ready');
  assert.equal(freshness.result.stale, false);
  assert.equal(
    freshness.result.build_id,
    build.build_id,
    'Selected web publication differs from requested Studio build',
  );
  assert.equal(freshness.result.source_hash, build.source_hash);
  assert.equal(
    freshness.result.retained_profiles.dev.stale,
    false,
    'Rebuild the development fixture before acceptance',
  );
  assert.equal(freshness.result.retained_profiles.dev.build_id, build.build_id);
  assert.equal(freshness.result.retained_profiles.dev.status, 'ready');
  assert.equal(freshness.result.retained_profiles.release.status, 'ready');
  assert.equal(
    freshness.result.retained_profiles.release.source_hash,
    manifest.application_build.source_hash,
  );
  assert.equal(
    freshness.result.retained_profiles.release.stale,
    false,
    'Export must match current source',
  );
  assert.equal(
    freshness.result.retained_profiles.release.build_id,
    manifest.application_build.build_id,
  );
  service = await startService(build);
  const resolved = await request('/api/world', { path: args.scene, op: 'bundle' });
  bundle = resolved.bundle;
  worldRevisions.studio = resolved.world_revision;
  worldRevisions.player = manifest.world_revision;
  if (worldRevisions.studio !== worldRevisions.player) {
    const source = rigNeutralWorld(bundle, join(project, 'assets'));
    const packaged = rigNeutralWorld(
      await json(join(exported, 'world.json')),
      join(exported, 'assets'),
    );
    assert.deepEqual(packaged.world, source.world, 'Export may only re-encode rig clips');
    assert.notDeepEqual(packaged.rigAssets, source.rigAssets);
    for (const id of source.rigAssets) {
      const { byteLength: bytes } = await readFile(join(project, 'assets', `${id}.rig`));
      const pin = { bytes, sha256: id };
      expectedAssets[`/assets/${id}`] = pin;
      expectedAssets[`/assets/${id}.rig`] = pin;
    }
  }
  hub = bundle.root_scene;
  district = Object.entries(bundle.scenes).find(([, scene]) =>
    Object.values(scene.entities).some(
      (entity) => entity.components['signal.campaign@1']?.mission === 'district',
    ),
  )?.[0];
  assert(district, 'Fixture must contain Signal Run District');
  isolatedAsset = [...refs(bundle.scenes[district])].find(
    (id) => !refs(bundle.scenes[hub]).has(id),
  );
  assert(
    isolatedAsset,
    'Destination needs a unique asset for real delayed/failure admission checks',
  );
  report.identities = {
    dev_build_id: build.build_id,
    release_build_id: manifest.application_build.build_id,
    world_revision: manifest.world_revision,
    source_world_revision: worldRevisions.studio,
    hub,
    district,
    isolated_asset: isolatedAsset,
    campaign_sha256: hash(await readFile(join(project, 'tests/campaign.scenario.json'))),
  };
  server = await staticServer(exported, { compression: false, verifyAssetHashes: true });
  browser = await launchBrowser({
    executable: args.executable,
    headed: args.headed,
    software: args.software,
  });
  for (const surface of names)
    for (const backend of backends) await runMatrix(surface, backend);
  assertBrowserRuns(report.runs, names, backends);
  report.passed = report.runs.length === expectedRuns && report.runs.every((run) => run.passed);
  report.transport_clean =
    report.runs.length === expectedRuns &&
    report.runs.every((run) => run.transport?.transport_clean === true);
} catch (error) {
  report.error = String(error.stack || error);
} finally {
  await browser?.close();
  await server?.close();
  await service?.close();
  report.completed_at = new Date().toISOString();
  await persist();
}
console.log(
  JSON.stringify(
    {
      passed: report.passed,
      report: join(output, 'report.json'),
      error: report.error,
      shard,
      runs: report.runs.map(({ name, passed, checks, seconds }) => ({
        name,
        seconds,
        passed,
        failed_checks: checks.filter((entry) => !entry.passed),
      })),
    },
    null,
    2,
  ),
);
if (!report.passed) process.exitCode = 1;
