// Navigation acceptance owns private static pages and an ephemeral server only.
// The shipped Rust follower plans/moves; the real overlay only observes it.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { argumentsMap, launchBrowser, staticServer, withTimeout } from './performance-browser.mjs';
import { assertLoadedApplicationIdentity } from './browser-runtime-identity.mjs';
import { readSnapshot, snapshotWriter } from '../dev/verification-snapshots.mjs';

const root = fileURLToPath(new URL('../../', import.meta.url));
const options = argumentsMap();
const snapshots = snapshotWriter(options);
assert.ok(
  options.has('output'),
  'Use --output NEW_DIRECTORY [--project ROOT] [--backend all|webgpu|webgl] [--gzip-snapshots]',
);
const project = resolve(String(options.get('project') || resolve(root, 'examples/action-game')));
const output = resolve(String(options.get('output')));
const selected = String(options.get('backend') || 'all');
assert.ok(['all', 'webgpu', 'webgl'].includes(selected));
const backends = selected === 'all' ? ['webgpu', 'webgl'] : [selected];
const hash = (bytes) => createHash('sha256').update(bytes).digest('hex');
const actorId = '30000000-0000-4000-8000-000000000980';
const meshId = '30000000-0000-4000-8000-000000000970';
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
assert.equal(build.stale, false, 'Publish the matching native/Wasm game before acceptance');
const scenePath = resolve(project, 'scenes/navigation.scene.json');
const sceneBytes = await readFile(scenePath);
const publication = {
  native: hash(await readFile(build.native)),
  wasm: hash(await readFile(resolve(build.web, 'pkg/engine_web_bg.wasm'))),
  bindings: hash(await readFile(resolve(build.web, 'pkg/engine_web.js'))),
  overlay: hash(await readFile(resolve(build.web, 'navigation-overlay.js'))),
};
assert.equal(publication.native, build.provenance.payloads.native);
assert.equal(publication.wasm, build.provenance.payloads.wasm);
const document = `<!doctype html>
<meta charset="utf-8"><title>Navigation acceptance</title><link rel="icon" href="data:,">
<link rel="stylesheet" href="/player.css">
<style>
html,body { margin:0; width:100%; height:100%; overflow:hidden; background:#111b2b; }
#stage { position:absolute; inset:36px 0 0; }
#canvas { display:block; width:100%; height:100%; }
#overlay,#ui { position:absolute; inset:0; width:100%; height:100%; pointer-events:none; }
#toolbar { height:36px; color:#def; background:#10202a; font:12px system-ui; display:flex; align-items:center; gap:12px; }
[hidden] { display:none !important; }
</style>
<div id="toolbar"><button id="toggle" aria-pressed="false">Routes</button><span id="status"></span></div>
<div id="stage"><canvas id="canvas" tabindex="0"></canvas><canvas id="overlay" aria-hidden="true" hidden></canvas><div id="ui"></div></div>
<script type="module">
import init, { initialize, WasmSimulation, ArenaRenderer } from '/pkg/engine_web.js';
import { GameHost } from '/game-host.js';
import { NavigationOverlay } from '/navigation-overlay.js';
import { loadRenderAssets, configureGameCamera, resizeRenderer } from '/player-runtime.js';
const equal = (a,b,message) => {
  if (JSON.stringify(a)!==JSON.stringify(b)) throw new Error(message);
};
window.hostErrors=[];
window.ready=(async () => {
  await init(); initialize();
  const source=await (await fetch('/__scene.json')).text();
  const sim=new WasmSimulation(source,17);
  const canvas=document.getElementById('canvas');
  const params=new URL(location.href).searchParams;
  const software=params.get('software')==='1';
  const renderer=await ArenaRenderer.create(canvas,params.get('backend'));
  resizeRenderer(canvas,renderer,1);
  configureGameCamera(renderer,sim);
  await loadRenderAssets(renderer,sim,(id)=>'/assets/'+id);
  const host=new GameHost(canvas,document.getElementById('ui'),{
    onError:(error)=>window.hostErrors.push(String(error)), assetUrl:(id)=>'/assets/'+id,
  });
  host.audioEnabled=false; host.configure(JSON.parse(source)); host.enabled=true;
  const overlay=new NavigationOverlay(document.getElementById('overlay'),document.getElementById('status'));
  const state=()=>JSON.parse(sim.state_json());
  const navigation=()=>JSON.parse(sim.navigation_state_json());
  const draw=(target=sim)=> {
    configureGameCamera(renderer,target);
    host.update(JSON.parse(target.game_host_state_json()),{
      simulation:target,running:true,playing:true,camera:JSON.parse(renderer.camera_json()),
    });
    renderer.draw(target);
    overlay.update(target,renderer);
  };
  document.getElementById('toggle').addEventListener('click',()=> {
    const enabled=overlay.setEnabled(!overlay.enabled);
    document.getElementById('toggle').setAttribute('aria-pressed',String(enabled));
    overlay.update(sim,renderer);
  });
  const observe=(before=state(), checkpoint=sim.checkpoint_json())=> {
    draw(); renderer.draw_interpolated(sim,0.35); draw();
    equal(state(),before,'Draw/overlay mutated authoritative state');
    if(sim.checkpoint_json()!==checkpoint) throw new Error('Draw/overlay changed checkpoint bytes');
    const layer=document.getElementById('overlay');
    const pixels=layer.getContext('2d').getImageData(0,0,layer.width,layer.height).data;
    let painted=0;
    for(let i=3;i<pixels.length;i+=4) if(pixels[i]>0) painted++;
    return {state:before,navigation:navigation(),overlay:overlay.observation(),overlay_pixels:painted,renderer:JSON.parse(renderer.capabilities_json()),camera:JSON.parse(renderer.camera_json())};
  };
  const advance=async(ticks)=> {
    const trace=[];
    for(let i=0;i<ticks;i++) {
      const shouldDraw = !software || i === ticks - 1;
      if (shouldDraw) await new Promise(requestAnimationFrame);
      const input=host.input(sim);
      sim.action_step(1,JSON.stringify(input));
      if (shouldDraw) draw();
      trace.push({input,navigation:navigation()});
    }
    return trace;
  };
  const presentationCheck=()=> {
    const before=state(),checkpoint=sim.checkpoint_json(),camera=renderer.camera_json();
    for(const enabled of [false,true,false,true]) {
      overlay.setEnabled(enabled); overlay.update(sim,renderer);
    }
    renderer.orbit(0.1,0.05); renderer.draw(sim); overlay.update(sim,renderer);
    renderer.set_projection('orthographic'); renderer.draw(sim); overlay.update(sim,renderer);
    renderer.set_camera(camera); draw();
    equal(state(),before,'Presentation controls mutated authoritative state');
    if(sim.checkpoint_json()!==checkpoint) throw new Error('Presentation controls changed checkpoint bytes');
    return observe(before, checkpoint);
  };
  const saveContinuation=()=> {
    const saved=sim.save_game('Navigation route continuation'),before=state(),checkpoint=sim.checkpoint_json();
    if(!Number.isSafeInteger(before.tick) || before.fault!==null) throw new Error('Invalid saved route state');
    const candidate=sim.saved_candidate(saved),trace=[];
    try {
      equal(JSON.parse(candidate.state_json()),before,'Saved candidate differs');
      if(candidate.checkpoint_json()!==checkpoint) throw new Error('Saved checkpoint differs');
      const input=JSON.stringify({actions:{}});
      let continued=before, continuedCheckpoint=checkpoint;
      for(let i=0;i<60;i++) {
        sim.action_step(1,input); candidate.action_step(1,input);
        continued=state();
        if(continued.tick!==before.tick+i+1 || continued.fault!==null)
          throw new Error('Fault or wrong tick in route continuation at '+(before.tick+i+1));
        equal(JSON.parse(candidate.state_json()),continued,'Restored full state differs at '+continued.tick);
        continuedCheckpoint=sim.checkpoint_json();
        if(candidate.checkpoint_json()!==continuedCheckpoint) throw new Error('Restored physics checkpoint differs at '+continued.tick);
        trace.push({tick:continued.tick,state_hash:continued.state_hash});
      }
      const invalid=JSON.parse(saved); invalid.checksum='0'.repeat(64);
      let rejected=false;
      try {sim.load_game(JSON.stringify(invalid));} catch {rejected=true;}
      if(!rejected) throw new Error('Corrupt save accepted');
      equal(state(),continued,'Rejected save changed owner');
      if(sim.checkpoint_json()!==continuedCheckpoint) throw new Error('Rejected save changed checkpoint bytes');
      sim.load_game(saved); equal(state(),before,'Saved route was not restored');
      if(sim.checkpoint_json()!==checkpoint) throw new Error('Original checkpoint not restored');
      draw();
      return {saved_state:before,continued_state:continued,trace,continuation_ticks:60,corrupt_save_rejected:true};
    } finally { candidate.free(); }
  };
  draw();
  window.navigationProbe={advance,observe,presentationCheck,saveContinuation};
  return {catalog:JSON.parse(sim.catalog_json()),...observe()};
})();
window.ready.catch(()=>{});
</script>`;
const server = await staticServer(build.web, {
  routes: new Map([
    ['/__navigation.html', { body: document, type: 'text/html' }],
    ['/__scene.json', { body: sceneBytes, type: 'application/json' }],
  ]),
  assets: resolve(project, 'assets'),
  compression: false,
  verifyAssetHashes: true,
});
const report = {
  format: 'navigation-browser-v1',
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
    'Private static page using published game factory, real GameHost keys, shipped navigation overlay and actual renderer. Exact state/checkpoint and saved continuation checks. Not a Studio service, performance, physical-mobile or artistic acceptance claim.',
  software_forced: options.has('software'),
  snapshot_storage: snapshots.stats,
  runs: [],
};
const persist = () =>
  writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');

// Progress reports are rewritten between cases. Store completed traces once
// in compressed mode, keeping the default inline format for existing readers.
async function archiveTrace(run) {
  if (snapshots.stats.encoding !== 'gzip') return;
  const path = snapshots.write(resolve(output, `${run.case}-${run.backend}-trace.json`), run.trace);
  run.trace_file = { path, frames: run.trace.length, sha256: hash(await readFile(path)) };
  delete run.trace;
}

function readTrace(run) {
  if (!run.trace_file) return run.trace;
  const trace = readSnapshot(run.trace_file.path);
  assert.equal(trace.length, run.trace_file.frames);
  return trace;
}
const follower = (view) => view.agents.find((agent) => agent.id === actorId);
const observedFollower = (observed) => follower(observed.navigation);
async function capture(page, run, label, observed) {
  const stem = `${run.case}-${run.backend}-${label}`;
  const path = snapshots.write(resolve(output, `${stem}.json`), observed);
  const screenshot = resolve(output, `${stem}.png`);
  await page.screenshot({ path: screenshot });
  run.captures.push({
    label,
    state: path,
    state_sha256: hash(await readFile(path)),
    screenshot,
    screenshot_sha256: hash(await readFile(screenshot)),
    tick: observed.state.tick,
    state_hash: observed.state.state_hash,
  });
}
async function advance(page, run, ticks) {
  const trace = await page.evaluate((ticks) => navigationProbe.advance(ticks), ticks);
  run.trace.push(...trace);
  return follower(trace.at(-1).navigation);
}
async function press(page, run, key, action) {
  await page.keyboard.down(key);
  await advance(page, run, 1);
  assert.equal(run.trace.at(-1).input.actions[action], 1, `${key} must map to ${action}`);
  await page.keyboard.up(key);
  return advance(page, run, 1);
}
async function until(page, run, predicate, label, max = 900) {
  for (let ticks = 0; ticks < max; ticks += 10) {
    const agent = await advance(page, run, 10);
    if (predicate(agent)) return agent;
  }
  throw new Error(
    `Did not reach ${label}; final follower ${JSON.stringify(follower(run.trace.at(-1).navigation))}`,
  );
}
async function save(page, run, label) {
  const evidence = await page.evaluate(() => navigationProbe.saveContinuation());
  const stem = `${run.case}-${run.backend}-${label}-save`;
  const path = snapshots.write(resolve(output, `${stem}.json`), evidence);
  run.saves.push({
    label,
    path,
    sha256: hash(await readFile(path)),
    tick: evidence.saved_state.tick,
    continuation_ticks: evidence.continuation_ticks,
  });
  run.checks.push(`${label}_60_tick_exact_save_and_corrupt_rejection`);
}
function assertRoute(observed) {
  const agent = observedFollower(observed),
    state = agent.state,
    route = state.route;
  assert.equal(route.status, 'found');
  assert.ok(route.waypoints.length >= 3, 'The fixed wall needs an intermediate portal waypoint');
  assert.ok(route.portals.length >= 1, 'The route must cross a declared portal');
  assert.ok(route.regions.length >= 2, 'The fixed wall needs a multi-region detour');
  assert.equal(route.regions.length, route.waypoints.length - 1);
  const mesh = observed.state.scene.entities[meshId].components['engine.navigation_mesh@1'];
  assert.ok(route.regions.every((id) => mesh.regions[id]));
  const overlay = observed.overlay.agents.find((a) => a.id === actorId);
  assert.equal(overlay.route_points, route.waypoints.length);
  assert.equal(overlay.status, state.status);
  assert.equal(overlay.waypoint, state.waypoint);
  assert.ok(overlay.projected_segments >= 2, 'At least two real route segments must project');
  assert.ok(observed.overlay_pixels > 100, 'Route canvas must contain visible painted pixels');
  assert.equal(observed.overlay.error, null);
}
async function exercise(page, run) {
  await page.locator('#canvas').click({ position: { x: 1000, y: 600 } });
  await advance(page, run, 30);
  const before = await page.evaluate(() => navigationProbe.observe());
  assert.equal(before.overlay_pixels, 0, 'Disabled overlay must leave its canvas empty');
  await page.locator('#toggle').click();
  assert.equal(await page.locator('#toggle').getAttribute('aria-pressed'), 'true');
  const enabled = await page.evaluate(() => navigationProbe.observe());
  assert.deepEqual(enabled.state, before.state, 'Toggle must not step or mutate');
  const readonly = await page.evaluate(() => navigationProbe.presentationCheck());
  assert.deepEqual(readonly.state, before.state);
  run.checks.push('toggle_camera_projection_draw_are_read_only');
  if (run.case === 'unreachable') {
    await press(page, run, 'Digit2', 'nav_unreachable');
    const rejected = await page.evaluate(() => navigationProbe.observe());
    const agent = observedFollower(rejected);
    assert.equal(agent.state.status, 'unreachable');
    assert.equal(agent.state.route.status, 'disconnected');
    assert.deepEqual(agent.state.route.waypoints, []);
    assert.equal(rejected.overlay.agents.find((a) => a.id === actorId).projected_segments, 0);
    assert.ok(agent.state.reason.length > 0);
    await capture(page, run, 'disconnected', rejected);
    await save(page, run, 'unreachable');
    run.checks.push('disconnected_island_reports_unreachable_without_fake_route');
    return;
  }
  if (run.case === 'blocked') await press(page, run, 'KeyB', 'nav_block');
  await press(page, run, 'Digit1', 'nav_detour');
  const planned = await page.evaluate(() => navigationProbe.observe());
  assertRoute(planned);
  await capture(page, run, 'planned', planned);
  await save(page, run, 'route');
  if (run.case === 'blocked') {
    const blocked = await until(
      page,
      run,
      (agent) => agent.state.status === 'blocked',
      'physical blockage',
    );
    assert.ok(blocked.state.blocked_ticks > 0);
    assert.equal(
      blocked.state.route.status,
      'found',
      'Physical blockage differs from disconnected topology',
    );
    assert.ok(blocked.state.last_motion, 'Physical motion receipt retained');
    const observed = await page.evaluate(() => navigationProbe.observe());
    assert.equal(observed.overlay.agents.find((a) => a.id === actorId).status, 'blocked');
    await capture(page, run, 'blocked', observed);
    await save(page, run, 'blocked');
    run.checks.push('physical_barrier_stops_valid_route_with_observable_blockage');
    return;
  }
  await until(page, run, (agent) => agent.position[2] < -4.5, 'wall detour');
  await capture(page, run, 'detour', await page.evaluate(() => navigationProbe.observe()));
  const arrived = await until(
    page,
    run,
    (agent) => agent.state.status === 'arrived',
    'destination',
  );
  assert.ok(Math.hypot(arrived.position[0] - 5, arrived.position[2] + 5) < 0.6);
  assert.ok(run.trace.some(({ navigation }) => follower(navigation).position[0] > 1));
  for (const { navigation } of run.trace) {
    const [x, , z] = follower(navigation).position;
    assert.ok(
      !(Math.abs(x) < 0.8 && Math.abs(z) < 4.2),
      'Capsule must not cut through the fixed wall',
    );
  }
  await capture(page, run, 'arrived', await page.evaluate(() => navigationProbe.observe()));
  await press(page, run, 'Digit3', 'nav_return');
  const home = await until(page, run, (agent) => agent.state.status === 'arrived', 'return goal');
  assert.ok(Math.hypot(home.position[0] + 5, home.position[2]) < 0.6);
  await capture(page, run, 'returned', await page.evaluate(() => navigationProbe.observe()));
  run.checks.push(
    'physical_goal_routes_around_wall_and_returns',
    'no_observed_capsule_center_enters_wall',
  );
}
const exerciseTimeout = options.has('software') ? 360000 : 240000;
let browser;
try {
  browser = await launchBrowser({ software: options.has('software') });
  report.browser = await browser.version();
  for (const backend of backends)
    for (const testCase of ['detour', 'blocked', 'unreachable']) {
      const run = {
        backend,
        case: testCase,
        passed: false,
        checks: [],
        captures: [],
        saves: [],
        trace: [],
        errors: [],
        request_failures: [],
        http_failures: [],
        teardown_events: [],
      };
      report.runs.push(run);
      await persist();
      const context = await browser.newContext({
        viewport: { width: 1280, height: 800 },
        deviceScaleFactor: 1,
      });
      const page = await context.newPage();
      let tearingDown = false;
      page.on('pageerror', (error) => run.errors.push(String(error)));
      page.on('console', (message) => {
        if (message.type() === 'error') run.errors.push(message.text());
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
      try {
        await page.goto(
          `${server.url}/__navigation.html?backend=${backend}&software=${options.has('software') ? '1' : '0'}`,
          {
            waitUntil: 'networkidle',
            timeout: 60000,
          },
        );
        await page.waitForFunction(() => Boolean(window.ready), null, { timeout: 60000 });
        const initial = await withTimeout(
          page.evaluate(() => window.ready),
          120000,
          'navigation startup',
        );
        run.identity = assertLoadedApplicationIdentity(initial.catalog.application_identity, build);
        assert.equal(initial.renderer.backend, backend === 'webgpu' ? 'BrowserWebGpu' : 'Gl');
        run.actual_backend = initial.renderer.backend;
        run.adapter = initial.renderer.adapter;
        run.checks.push('matching_factory_and_actual_backend');
        await withTimeout(exercise(page, run), exerciseTimeout, `${testCase} route checks`);
        assert.deepEqual(await page.evaluate(() => window.hostErrors), []);
        assert.deepEqual(run.errors, []);
        assert.deepEqual(run.request_failures, []);
        assert.deepEqual(run.http_failures, []);
        run.checks.push('no_browser_host_network_or_http_errors');
        run.passed = true;
      } catch (error) {
        run.failure = String(error.stack || error);
        console.error(
          `[navigation-browser] ${backend}/${testCase} failed (ticks=${run.trace.length}, errors=${run.errors.length}, request_failures=${run.request_failures.length}, http_failures=${run.http_failures.length}): ${run.failure}`,
        );
        if (run.errors.length) console.error('  console/page errors:', run.errors);
        if (run.request_failures.length) console.error('  request failures:', run.request_failures);
        if (run.http_failures.length) console.error('  http failures:', run.http_failures);
        try {
          await capture(page, run, 'failure', await page.evaluate(() => navigationProbe.observe()));
        } catch (captureError) {
          run.capture_failure = String(captureError);
          console.error(`  failure capture error: ${run.capture_failure}`);
        }
      } finally {
        tearingDown = true;
        await page.close().catch(() => {});
        await context.close();
        await archiveTrace(run);
        run.completed_at = new Date().toISOString();
        await persist();
      }
    }
  report.backend_comparisons = [];
  if (backends.length === 2 && report.runs.every((run) => run.passed)) {
    for (const gpu of report.runs.filter((run) => run.backend === 'webgpu')) {
      const gl = report.runs.find((run) => run.backend === 'webgl' && run.case === gpu.case);
      assert.deepEqual(
        readTrace(gpu),
        readTrace(gl),
        `${gpu.case}: input or navigation trace differs between renderer backends`,
      );
      for (const capture of gpu.captures) {
        const peer = gl.captures.find((other) => other.label === capture.label);
        assert.ok(peer);
        const first = readSnapshot(capture.state);
        const second = readSnapshot(peer.state);
        assert.deepEqual(first.state, second.state);
        assert.deepEqual(first.navigation, second.navigation);
        report.backend_comparisons.push({
          case: gpu.case,
          label: capture.label,
          tick: first.state.tick,
          state_hash: first.state.state_hash,
        });
      }
      for (const saved of gpu.saves) {
        const peer = gl.saves.find((other) => other.label === saved.label);
        assert.ok(peer);
        assert.deepEqual(
          readSnapshot(saved.path),
          readSnapshot(peer.path),
          `${gpu.case}/${saved.label}: full save continuation differs between renderer backends`,
        );
      }
    }
  }
  assert.deepEqual(server.integrityErrors, []);
  report.integrity = {
    native_unchanged: hash(await readFile(build.native)) === publication.native,
    wasm_unchanged:
      hash(await readFile(resolve(build.web, 'pkg/engine_web_bg.wasm'))) === publication.wasm,
    bindings_unchanged:
      hash(await readFile(resolve(build.web, 'pkg/engine_web.js'))) === publication.bindings,
    overlay_unchanged:
      hash(await readFile(resolve(build.web, 'navigation-overlay.js'))) === publication.overlay,
    scene_unchanged: hash(await readFile(scenePath)) === report.scene_sha256,
  };
  assert.ok(Object.values(report.integrity).every(Boolean));
  report.passed =
    report.runs.length === backends.length * 3 && report.runs.every((run) => run.passed);
} catch (error) {
  report.failure = String(error.stack || error);
  console.error(`[navigation-browser] fatal error: ${report.failure}`);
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
      runs: report.runs.map(({ backend, case: testCase, passed, failure, checks }) => ({
        backend,
        case: testCase,
        passed,
        failure,
        checks: checks.length,
      })),
    },
    null,
    2,
  ),
);
if (!report.passed) process.exitCode = 1;
