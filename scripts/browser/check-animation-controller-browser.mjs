// Signal Run controller acceptance through the published game factory and real
// keyboard mapping. Owns one private static server/browser, never a Studio tab.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdir, readdir, readFile, writeFile } from 'node:fs/promises';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import {
  argumentsMap,
  distribution,
  launchBrowser,
  staticServer,
  withTimeout,
} from './performance-browser.mjs';
import { assertLoadedApplicationIdentity } from './browser-runtime-identity.mjs';
import {
  assessStreamFailures,
  installStreamObserver,
  observeNetwork,
} from './browser-stream-evidence.mjs';
import { readSnapshot, snapshotWriter } from '../dev/verification-snapshots.mjs';
import { hydrateRigClipsJson } from '../dev/rig-clips.mjs';

const root = fileURLToPath(new URL('../../', import.meta.url));
const options = argumentsMap();
const snapshots = snapshotWriter(options);
assert.ok(
  options.has('output'),
  'Use --output NEW_DIRECTORY [--backend all|webgpu|webgl] [--gzip-snapshots]',
);
const project = resolve(String(options.get('project') || resolve(root, 'examples/action-game')));
const output = resolve(String(options.get('output')));
const backend = String(options.get('backend') || 'all');
assert.ok(['all', 'webgpu', 'webgl'].includes(backend));
const backends = backend === 'all' ? ['webgpu', 'webgl'] : [backend];
const hash = (bytes) => createHash('sha256').update(bytes).digest('hex');
const PLAYER = '30000000-0000-4000-8000-000000000001';
const RIG = '30000000-0000-4000-8000-000000000002';
const CONTROLLER = 'engine.animation_controller@1';
const CONTROLLER_STATE = 'engine.animation_controller_state@1';
const TRANSFORM = 'engine.transform3d@1';
await mkdir(dirname(output), { recursive: true });
await mkdir(output, { recursive: false });
const envelope = JSON.parse(
  execFileSync(resolve(root, 'target/debug/engine'), ['build-status', '--project', project], {
    encoding: 'utf8',
    timeout: 120000,
    maxBuffer: 4 * 1024 * 1024,
  }),
);
assert.equal(envelope.ok, true, JSON.stringify(envelope));
const build = envelope.result;
assert.equal(build.status, 'ready');
assert.equal(build.stale, false, 'Build Signal Run after source changes before acceptance');
const scenePath = resolve(project, 'scenes/main.scene.json');
const sceneBytes = await readFile(scenePath);
const hydratedSceneBytes = Buffer.from(
  hydrateRigClipsJson(sceneBytes.toString('utf8'), resolve(project, 'assets')),
  'utf8',
);
const publication = {
  native: hash(await readFile(build.native)),
  wasm: hash(await readFile(resolve(build.web, 'pkg/engine_web_bg.wasm'))),
  bindings: hash(await readFile(resolve(build.web, 'pkg/engine_web.js'))),
};
assert.equal(publication.native, build.provenance.payloads.native);
assert.equal(publication.wasm, build.provenance.payloads.wasm);
const document = `<!doctype html>
<meta charset="utf-8"><title>Signal Run animation controller acceptance</title><link rel="icon" href="data:,">
<style>
html,body { margin:0; width:100%; height:100%; overflow:hidden; background:#111b2b; }
canvas { display:block; width:100%; height:100%; }
#ui { position:absolute; inset:0; pointer-events:none; }
.game-ui-element { position:absolute; white-space:pre-wrap; font-family:system-ui,sans-serif; line-height:1.1; border:0; padding:0; margin:0; }
[hidden] { display:none !important; }
</style>
<canvas id="canvas" tabindex="0"></canvas><div id="ui"></div>
<script type="module">
import init, { initialize, WasmSimulation, ArenaRenderer } from '/pkg/engine_web.js';
import { GameHost } from '/game-host.js';
import { loadRenderAssets, configureGameCamera, resizeRenderer } from '/player-runtime.js';
const equal = (a,b,label) => {
  if (JSON.stringify(a)!==JSON.stringify(b)) throw new Error(label);
};
window.hostErrors = [];
window.ready = (async () => {
  const wasm = await init();
  initialize();
  const source = await (await fetch('/__scene.json')).text();
  const sim = new WasmSimulation(source,17);
  const canvas = document.getElementById('canvas');
  const renderer = await ArenaRenderer.create(canvas,new URL(location.href).searchParams.get('backend'));
  resizeRenderer(canvas,renderer,1);
  configureGameCamera(renderer,sim);
  await loadRenderAssets(renderer,sim,(id)=>'/assets/'+id);
  const host = new GameHost(canvas,document.getElementById('ui'), {
    onError:(error)=>window.hostErrors.push(String(error)), assetUrl:(id)=>'/assets/'+id,
  });
  host.audioEnabled=false;
  host.configure(JSON.parse(source));
  host.enabled=true;
  const state = () => JSON.parse(sim.state_json());
  const player = ${JSON.stringify(PLAYER)};
  const rig = ${JSON.stringify(RIG)};
  const transform = ${JSON.stringify(TRANSFORM)};
  let componentChecks = 0;
  const checkComponent = (target, snapshot) => {
    if (typeof target.component_json !== 'function') return;
    const actual = JSON.parse(target.component_json(player, transform));
    equal(actual, snapshot.scene.entities[player].components[transform], 'Player transform differs from snapshot');
    if (target.component_json(rig, 'engine.character_motor@1') !== undefined) {
      throw new Error('Rig unexpectedly owns a character motor');
    }
    componentChecks++;
  };
  // Software rendering queues draws far slower than ticks run, until a later screenshot or
  // page wait times out. Submit only the frames that are observed there.
  const sparseDraws = ${JSON.stringify(options.has('software'))};
  const draw = (target=sim, submit=true) => {
    configureGameCamera(renderer,target);
    host.update(JSON.parse(target.game_host_state_json()), {
      simulation:target, running:true, playing:true, camera:JSON.parse(renderer.camera_json()),
    });
    if (submit) renderer.draw(target);
  };
  const observation = () => {
    const before = state(), checkpoint = sim.checkpoint_json();
    checkComponent(sim, before);
    draw(); renderer.draw_interpolated(sim,0.35); draw();
    equal(state(),before,'Rendering changed complete authoritative state');
    if (sim.checkpoint_json()!==checkpoint) throw new Error('Rendering changed checkpoint bytes');
    return { state:before, renderer:JSON.parse(renderer.capabilities_json()), camera:JSON.parse(renderer.camera_json()) };
  };
  const frameWorkMs = [];
  const phases = { input: [], simulation: [], presentation: [] };
  const advance = async (ticks, observe=true) => {
    const mapped=[];
    for(let tick=0;tick<ticks;tick++) {
      await new Promise(requestAnimationFrame);
      const start = performance.now();
      const input=host.input(sim);
      mapped.push(input);
      const mappedAt = performance.now();
      sim.action_step(1,JSON.stringify(input));
      const steppedAt = performance.now();
      draw(sim, !sparseDraws);
      const submittedAt = performance.now();
      phases.input.push(mappedAt - start);
      phases.simulation.push(steppedAt - mappedAt);
      phases.presentation.push(submittedAt - steppedAt);
      frameWorkMs.push(submittedAt - start);
    }
    if (observe) return { ...observation(), mapped };
    // Complete snapshots are megabytes; polling needs only the two inspected entities.
    const { tick, scene } = state();
    const entities = { [player]:scene.entities[player], [rig]:scene.entities[rig] };
    return { state:{ tick, scene:{ entities } }, mapped };
  };
  const savedContinuation = async (frames) => {
    const saved = sim.save_game('Controller interrupted transition');
    const before = state(), checkpoint = sim.checkpoint_json();
    const candidate = sim.saved_candidate(saved);
    try {
      equal(JSON.parse(candidate.state_json()),before,'Save candidate differs from full original state');
      checkComponent(candidate, before);
      if(candidate.checkpoint_json()!==checkpoint) throw new Error('Save candidate checkpoint differs');
      draw(candidate);
      if(candidate.checkpoint_json()!==checkpoint) throw new Error('Candidate drawing mutated checkpoint');
      equal(state(),before,'Candidate drawing changed original owner');
      const trace=[];
      let continued=before;
      for(let tick=0;tick<frames.length;tick++) {
        // Yield so that a slow machine never blocks the page for the whole continuation.
        await new Promise(requestAnimationFrame);
        const frame=JSON.stringify({actions:frames[tick]});
        sim.action_step(1,frame); candidate.action_step(1,frame);
        continued=state();
        equal(JSON.parse(candidate.state_json()),continued,'Restored full-state continuation differs at '+tick);
        checkComponent(candidate, continued);
        if(candidate.checkpoint_json()!==sim.checkpoint_json()) throw new Error('Restored checkpoint differs at '+tick);
        trace.push({tick:continued.tick,state_hash:continued.state_hash});
      }
      const invalid=JSON.parse(saved);
      invalid.checksum='0'.repeat(64);
      let rejected=false;
      try { sim.load_game(JSON.stringify(invalid)); } catch { rejected=true; }
      if(!rejected) throw new Error('Corrupt save accepted');
      equal(state(),continued,'Failed save load changed live owner');
      sim.load_game(saved);
      equal(state(),before,'Save load did not restore complete original state');
      if(sim.checkpoint_json()!==checkpoint) throw new Error('Save load did not restore original checkpoint');
      observation();
      return { saved_state:before,continued_state:continued,trace,continuation_ticks:frames.length,corrupt_save_rejected:true };
    } finally { candidate.free(); }
  };
  window.controllerProbe = {
    advance,
    observation,
    savedContinuation,
    metrics: () => ({ frameWorkMs, phases, componentChecks, wasmMemoryBytes: wasm.memory.buffer.byteLength }),
  };
  return { catalog:JSON.parse(sim.catalog_json()),...observation() };
})();
window.ready.catch(()=>{});
</script>`;
const assetDir = resolve(project, 'assets');
const expectedPaths = {};
for (const name of await readdir(assetDir)) {
  const match = name.match(/^([0-9a-f]{64})(?:\.\w+)?$/);
  if (!match) continue;
  const bytes = await readFile(resolve(assetDir, name));
  assert.equal(hash(bytes), match[1], `Signal Run asset ${name} hash mismatch`);
  const pin = { bytes: bytes.byteLength, sha256: match[1] };
  expectedPaths[`/assets/${match[1]}`] = pin;
  expectedPaths[`/assets/${name}`] = pin;
}
const server = await staticServer(build.web, {
  routes: new Map([
    ['/__controller.html', { body: document, type: 'text/html' }],
    ['/__scene.json', { body: hydratedSceneBytes, type: 'application/json' }],
  ]),
  assets: assetDir,
  compression: false,
  verifyAssetHashes: true,
});
const report = {
  format: 'signal-animation-controller-browser-v1',
  started_at: new Date().toISOString(),
  passed: false,
  project,
  build_id: build.build_id,
  source_hash: build.source_hash,
  profile: build.profile,
  publication,
  scene_sha256: hash(sceneBytes),
  viewport: { width: 1280, height: 800, device_scale_factor: 1 },
  scope:
    'Private static page, published Signal Run factory, real keyboard through GameHost, actual renderer. Complete render/save/checkpoint comparisons. Functional desktop evidence, not Studio or IndexedDB acceptance, artistic grading, audio audibility, mobile or performance evidence.',
  software_forced: options.has('software'),
  snapshot_storage: snapshots.stats,
  runs: [],
};
const components = (observation, id) => observation.state.scene.entities[id].components;
const controller = (observation) => components(observation, RIG)[CONTROLLER_STATE];
const motor = (observation) => components(observation, PLAYER)['engine.character_motor@1'];
const position = (observation) => components(observation, PLAYER)[TRANSFORM].translation;
async function persist() {
  await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
}
async function capture(page, run, label, observation) {
  const stem = `${run.backend}-${label}`;
  const state = snapshots.write(resolve(output, `${stem}.json`), observation);
  const screenshot = resolve(output, `${stem}.png`);
  await page.screenshot({
    path: screenshot,
    animations: 'disabled',
    timeout: options.has('software') ? 120000 : 30000,
  });
  run.captures.push({
    label,
    state,
    state_sha256: hash(await readFile(state)),
    screenshot,
    screenshot_sha256: hash(await readFile(screenshot)),
    tick: observation.state.tick,
    state_hash: observation.state.state_hash,
  });
}
async function advance(page, ticks = 1, observe = true) {
  return page.evaluate(
    ([ticks, observe]) => controllerProbe.advance(ticks, observe),
    [ticks, observe],
  );
}
async function until(page, predicate, label, limit = 180) {
  let observed;
  for (let tick = 0; tick < limit; tick++) {
    observed = await advance(page, 1, false);
    if (predicate(observed))
      return { ...observed, ...(await page.evaluate(() => controllerProbe.observation())) };
  }
  throw new Error(
    `Timed out awaiting ${label}: ${JSON.stringify({ tick: observed.state.tick, motor: motor(observed), controller: controller(observed) })}`,
  );
}
async function saveCheck(page, run, label, frames) {
  const evidence = await page.evaluate(
    (frames) => controllerProbe.savedContinuation(frames),
    frames,
  );
  const path = snapshots.write(resolve(output, `${run.backend}-${label}-save.json`), evidence);
  run.saves.push({
    label,
    path,
    sha256: hash(await readFile(path)),
    tick: evidence.saved_state.tick,
    continuation_ticks: evidence.continuation_ticks,
  });
  run.checks.push(
    `${label}_full_saved_candidate_and_checkpoint`,
    `${label}_60tick_exact_restored_continuation`,
    `${label}_corrupt_envelope_atomic_rejection`,
  );
}
function assertState(observed, expected) {
  const selected = controller(observed);
  const blend = components(observed, RIG)['engine.animation_blend_state@1'];
  assert.equal(selected.state, expected);
  assert.equal(selected.decision.tick, observed.state.tick - 1);
  assert.equal(blend.sampled_tick, selected.decision.tick);
  assert.equal(selected.decision.kind, 'tick');
  assert.ok(selected.decision.reason.length > 0, 'Decision must explain the selected state');
  assert.ok(selected.decision.matched.includes(selected.decision.selected));
  assert.equal(selected.sampled_parameters.values.grounded, motor(observed).grounded);
  assert.equal(
    selected.sampled_parameters.values.vertical_speed,
    motor(observed).vertical_velocity,
  );
  return { selected, blend };
}
function assertSync(observed, leader, follower) {
  const { blend } = assertState(observed, leader === 'walk' ? 'locomotion' : 'sprint');
  const clips = components(observed, RIG)['engine.rig@1'].clips;
  const absolute = (leaf) =>
    blend.clips[leaf].cycles * clips[leaf].duration_ticks + blend.clips[leaf].position_ticks;
  assert.equal(
    absolute(follower),
    Math.floor((absolute(leader) * clips[follower].duration_ticks) / clips[leader].duration_ticks),
  );
  assert.ok(
    blend.weights.movement[leader] > 0.99,
    'Resolved velocity must weight the matching gait',
  );
}
function assertMarker(observed, marker, leaf) {
  const selected = controller(observed);
  assert.ok(
    selected.events.some(
      (event) => event.kind === 'marker' && event.marker === marker && event.leaf === leaf,
    ),
    `Missing ${marker} marker: ${JSON.stringify(selected.events)}`,
  );
  assert.ok(
    selected.events.every((event) => event.leaf === leaf),
    'Only the authored event leader emits markers',
  );
}
async function checkHud(page, observation, pulse) {
  const state = observation.state.resources['signal.state@1'];
  assert.ok(state.vitals.endsWith('PULSE ' + pulse), state.vitals);
  for (const [suffix, text] of [
    ['602', state.vitals],
    ['603', state.status],
  ]) {
    const element = page.locator(
      '[data-entity-id="30000000-0000-4000-8000-000000000' + suffix + '"]',
    );
    assert.ok(await element.isVisible(), 'Missing visible HUD element ' + suffix);
    assert.equal(await element.getAttribute('aria-label'), text);
    const box = await element.boundingBox();
    const { width, height } = page.viewportSize();
    assert.ok(
      box.x >= 0 && box.y >= 0 && box.x + box.width <= width && box.y + box.height <= height,
      'HUD outside viewport: ' + suffix,
    );
  }
}

async function exercise(page, run, initial) {
  assert.ok(
    components(initial, RIG)[CONTROLLER],
    'Imported character must use the unified controller',
  );
  assert.equal(components(initial, RIG)['engine.animation_machine@1'], undefined);
  assert.equal(components(initial, RIG)['engine.animation_blend_graph@1'], undefined);
  assert.ok(
    Object.values(initial.state.scene.entities).some(
      (entity) => entity.components['engine.skin@1'],
    ),
    'Imported character skin must remain present',
  );
  run.checks.push('imported_character_controller_has_sole_pose_authority');
  await page.locator('#canvas').click({ position: { x: 900, y: 650 } });
  const idle = await advance(page, 5);
  assert.equal(motor(idle).grounded, true);
  const idleState = assertState(idle, 'idle').selected;
  assert.deepEqual(idleState.decision.condition_results['0'], [false]);
  assert.equal(
    idleState.decision.matched.includes(0),
    false,
    'Pulse condition must be visibly unmatched without attack',
  );
  await checkHud(page, idle, 'READY');
  assert.match(idle.state.resources['signal.state@1'].status, /^Amber relay/);
  await capture(page, run, 'idle', idle);
  await page.keyboard.down('KeyA');
  const walking = await advance(page, 12);
  assert.ok(walking.mapped.every((input) => input.actions.move_x === -1));
  assert.ok(
    Math.hypot(position(walking)[0] - position(idle)[0], position(walking)[2] - position(idle)[2]) >
      0.2,
  );
  assertSync(walking, 'walk', 'run');
  await capture(page, run, 'walking', walking);
  await page.keyboard.down('ShiftLeft');
  const sprintEntry = await advance(page, 1);
  const entering = assertState(sprintEntry, 'sprint').selected;
  assert.equal(entering.decision.from, 'locomotion');
  assert.equal(entering.decision.taken, true);
  const beforeClock = components(walking, RIG)['engine.animation_blend_state@1'].clips.walk;
  assert.equal(
    entering.previous_clips.run.position_ticks,
    Math.floor(beforeClock.position_ticks / 2),
  );
  assert.equal(entering.previous_clips.run.cycles, beforeClock.cycles);
  await capture(page, run, 'sprint-transition', sprintEntry);
  const running = await advance(page, 8);
  assert.ok(running.mapped.every((input) => input.actions.sprint === 1));
  assertSync(running, 'run', 'walk');
  assertMarker(running, 'step_left', 'run');
  assert.ok(
    running.state.resources['signal.state@1'].stamina <
      walking.state.resources['signal.state@1'].stamina,
  );
  await capture(page, run, 'sprinting', running);
  await page.keyboard.down('Space');
  const jumping = await advance(page, 1);
  await page.keyboard.up('Space');
  await page.keyboard.up('ShiftLeft');
  await page.keyboard.up('KeyA');
  assert.equal(motor(jumping).grounded, false);
  assertState(jumping, 'jump');
  assertMarker(jumping, 'takeoff', 'clip');
  assert.ok(
    jumping.state.resources['signal.state@1'].jumps >
      running.state.resources['signal.state@1'].jumps,
  );
  await capture(page, run, 'jumping', jumping);
  run.checks.push(
    'physical_walk_and_sprint_with_stamina',
    'phase_preserving_walk_sprint_handoff',
    'explicit_gait_event_leader',
    'physical_grounded_jump_with_takeoff_marker',
  );
  await saveCheck(
    page,
    run,
    'airborne',
    Array.from({ length: 60 }, (_, tick) => ({
      move_x: tick < 10 ? -0.4 : 0,
      attack: tick === 3 ? 1 : 0,
    })),
  );
  const falling = await until(
    page,
    (state) => !motor(state).grounded && motor(state).vertical_velocity < 0,
    'falling',
  );
  assertState(falling, 'fall');
  await capture(page, run, 'falling', falling);
  const landing = await until(page, (state) => motor(state).grounded, 'landing');
  assertState(landing, 'land');
  assertMarker(landing, 'landing', 'clip');
  assert.ok(controller(landing).fade, 'Landing starts a visual transition');
  await capture(page, run, 'landing', landing);
  await page.keyboard.down('KeyF');
  const pulse = await advance(page, 1);
  await page.keyboard.up('KeyF');
  const interrupt = assertState(pulse, 'pulse').selected;
  assert.equal(interrupt.decision.from, 'land');
  assert.equal(interrupt.decision.taken, true);
  assert.ok(interrupt.decision.fade_before, 'Decision must expose the interrupted landing fade');
  assert.ok(interrupt.fade, 'Pulse must replace the in-progress landing fade');
  assertMarker(pulse, 'pulse', 'clip');
  assert.ok(
    pulse.state.resources['signal.state@1'].attacks >
      landing.state.resources['signal.state@1'].attacks,
  );
  await checkHud(page, pulse, 'CHARGING');
  await capture(page, run, 'pulse-interruption', pulse);
  await saveCheck(
    page,
    run,
    'pulse-interruption',
    Array.from({ length: 60 }, (_, tick) => ({
      move_x: tick < 8 ? -0.3 : 0,
      jump: tick === 2 ? 1 : 0,
    })),
  );
  await checkHud(page, pulse, 'CHARGING');
  const stopped = await advance(page, 45);
  assertState(stopped, 'idle');
  await checkHud(page, stopped, 'READY');
  await capture(page, run, 'idle-after-pulse', stopped);
  run.checks.push(
    'visible_mission_and_pulse_feedback_after_input_and_restore',
    'physics_drives_fall_and_landing',
    'pulse_interrupts_landing_fade',
    'explicit_action_and_landing_markers',
    'decision_and_sampled_parameters_are_inspectable',
    'draw_and_interpolation_preserve_full_authoritative_state',
  );
}

let browser;
try {
  browser = await launchBrowser({
    software: options.has('software'),
    headed: options.has('headed'),
  });
  report.browser = browser.version();
  for (const selected of backends) {
    const context = await browser.newContext({
      viewport: { width: 1280, height: 800 },
      deviceScaleFactor: 1,
    });
    const page = await context.newPage();
    const run = {
      backend: selected,
      passed: false,
      errors: [],
      request_failures: [],
      http_failures: [],
      teardown_events: [],
      checks: [],
      captures: [],
      saves: [],
    };
    report.runs.push(run);
    let tearingDown = false;
    const record = (value) => (tearingDown ? run.teardown_events : run.errors).push(value);
    page.on('pageerror', (error) => record(String(error)));
    page.on('console', (message) => {
      if (message.type() === 'error') record(message.text());
    });
    page.on('requestfailed', (request) =>
      (tearingDown ? run.teardown_events : run.request_failures).push({
        url: request.url(),
        failure: request.failure(),
      }),
    );
    page.on('response', (response) => {
      if (response.status() >= 400)
        run.http_failures.push({ url: response.url(), status: response.status() });
    });
    const streams = await installStreamObserver(page, expectedPaths);
    const network = await observeNetwork(page);
    try {
      await page.goto(`${server.url}/__controller.html?backend=${selected}`, {
        waitUntil: 'networkidle',
        timeout: 60000,
      });
      const initial = await withTimeout(
        page.evaluate(() => window.ready),
        120000,
        'Signal Run initialization',
      );
      run.identity = assertLoadedApplicationIdentity(initial.catalog.application_identity, build);
      assert.equal(initial.renderer.backend, selected === 'webgpu' ? 'BrowserWebGpu' : 'Gl');
      run.actual_backend = initial.renderer.backend;
      run.adapter = initial.renderer.adapter;
      run.checks.push('matching_factory_and_actual_backend');
      await exercise(page, run, initial);
      const metrics = await page.evaluate(() => controllerProbe.metrics());
      run.frame_work_ms = distribution(metrics.frameWorkMs);
      assert.ok(run.frame_work_ms.count > 0);
      run.frame_phases_ms = {};
      for (const [phase, samples] of Object.entries(metrics.phases)) {
        const stats = distribution(samples);
        assert.equal(stats.count, run.frame_work_ms.count);
        run.frame_phases_ms[phase] = stats;
      }
      run.wasm_linear_memory_bytes = metrics.wasmMemoryBytes;
      run.component_checks = metrics.componentChecks;
      if (run.component_checks > 0) run.checks.push('component_reads_match_complete_snapshots');
      run.measurement_scope =
        'Input, one Wasm step, UI and draw submission per sampled frame. Excludes RAF waits, GPU completion, screenshots and save probes. Memory is final Wasm capacity.';
      assert.deepEqual(await page.evaluate(() => window.hostErrors), []);
      assert.deepEqual(run.errors, []);
      // Chromium can report ERR_ABORTED for a fetch whose whole body the page received.
      run.transport = assessStreamFailures({
        events: network,
        records: await streams.capture(),
        expectedPaths,
        failures: run.request_failures,
        origin: new URL(server.url).origin,
      });
      assert.deepEqual(run.transport.unexplained, []);
      assert.deepEqual(run.http_failures, []);
      run.checks.push('no_host_browser_network_or_http_errors');
      run.passed = true;
    } catch (error) {
      run.failure = String(error.stack || error);
      try {
        await capture(
          page,
          run,
          'failure',
          await page.evaluate(() => controllerProbe.observation()),
        );
      } catch (captureError) {
        run.capture_failure = String(captureError);
      }
    } finally {
      tearingDown = true;
      await context.close();
      run.completed_at = new Date().toISOString();
      await persist();
    }
  }
  if (backends.length === 2 && report.runs.every((run) => run.passed)) {
    const [gpu, gl] = report.runs;
    report.backend_comparisons = [];
    for (const capture of gpu.captures) {
      const counterpart = gl.captures.find((other) => other.label === capture.label);
      assert.ok(counterpart, `Missing WebGL capture for ${capture.label}`);
      const first = readSnapshot(capture.state);
      const second = readSnapshot(counterpart.state);
      assert.deepEqual(
        first.state,
        second.state,
        `${capture.label}: full authoritative state differs between renderer backends`,
      );
      report.backend_comparisons.push({
        label: capture.label,
        tick: first.state.tick,
        state_hash: first.state.state_hash,
      });
    }
    for (const saved of gpu.saves) {
      const counterpart = gl.saves.find((other) => other.label === saved.label);
      const first = readSnapshot(saved.path);
      const second = readSnapshot(counterpart.path);
      assert.deepEqual(
        first,
        second,
        `${saved.label}: full save continuation differs between renderer backends`,
      );
    }
  }
  assert.deepEqual(server.integrityErrors, []);
  report.integrity = {
    native_unchanged: hash(await readFile(build.native)) === publication.native,
    wasm_unchanged:
      hash(await readFile(resolve(build.web, 'pkg/engine_web_bg.wasm'))) === publication.wasm,
    bindings_unchanged:
      hash(await readFile(resolve(build.web, 'pkg/engine_web.js'))) === publication.bindings,
    scene_unchanged: hash(await readFile(scenePath)) === report.scene_sha256,
  };
  assert.ok(Object.values(report.integrity).every(Boolean));
  report.passed = report.runs.length === backends.length && report.runs.every((run) => run.passed);
} catch (error) {
  report.failure = String(error.stack || error);
} finally {
  await browser?.close();
  await server.close();
  report.completed_at = new Date().toISOString();
  await persist();
}
console.log(
  JSON.stringify(
    {
      passed: report.passed,
      report: resolve(output, 'report.json'),
      failure: report.failure,
      runs: report.runs.map(({ backend, passed, failure }) => ({ backend, passed, failure })),
    },
    null,
    2,
  ),
);
if (!report.passed) process.exitCode = 1;
