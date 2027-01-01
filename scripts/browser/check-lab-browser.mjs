// Engine Lab functional browser checks. Owns only a private browser and ephemeral
// static server; never starts Project services, rebuilds or edits authored scenes.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdir, readdir, readFile, writeFile } from 'node:fs/promises';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { launchBrowser, staticServer, withTimeout } from './performance-browser.mjs';
import { assertBrowserRuns, browserSelection } from './ci-browser-shards.mjs';
import { assertLoadedApplicationIdentity } from './browser-runtime-identity.mjs';
import {
  assessStreamFailures,
  installStreamObserver,
  observeNetwork,
} from './browser-stream-evidence.mjs';
import { checkCollisionCourse } from './lab-collision-browser.mjs';

const root = fileURLToPath(new URL('../../', import.meta.url));
const sceneFiles = [
  ['physics', 'scenes/main.scene.json'],
  ['animation', 'scenes/animation.scene.json'],
  ['movement', 'scenes/movement.scene.json'],
  ['characters', 'scenes/characters.scene.json'],
  ['locomotion', 'scenes/locomotion.scene.json'],
  ['collision', 'scenes/collision.scene.json'],
];
const { args, shard, names, backends, expectedRuns } = browserSelection(
  sceneFiles.map(([name]) => name),
);
assert.ok(
  args.output,
  'Use --output NEW_DIRECTORY [--project ROOT] [--backend all|webgpu|webgl] [--shard NAME]',
);
const project = resolve(args.project || resolve(root, 'examples/engine-lab'));
const output = resolve(args.output);
const hash = (bytes) => createHash('sha256').update(bytes).digest('hex');
await mkdir(dirname(output), { recursive: true });
await mkdir(output, { recursive: false });
const status = JSON.parse(
  execFileSync(resolve(root, 'target/debug/engine'), ['build-status', '--project', project], {
    timeout: 120000,
    maxBuffer: 4 * 1024 * 1024,
    encoding: 'utf8',
  }),
);
assert.equal(status.ok, true, JSON.stringify(status));
const build = status.result;
assert.equal(build.status, 'ready');
assert.equal(build.stale, false, 'Build the lab before browser acceptance');
const sourcePaths = new Map(sceneFiles.map(([name, file]) => [name, resolve(project, file)]));
const sources = new Map(
  await Promise.all([...sourcePaths].map(async ([name, path]) => [name, await readFile(path)])),
);
const publication = {
  native: hash(await readFile(build.native)),
  wasm: hash(await readFile(resolve(build.web, 'pkg/engine_web_bg.wasm'))),
  bindings: hash(await readFile(resolve(build.web, 'pkg/engine_web.js'))),
};
assert.equal(publication.native, build.provenance.payloads.native);
assert.equal(publication.wasm, build.provenance.payloads.wasm);

const document = `<!doctype html>
<meta charset="utf-8"><title>Engine Lab acceptance</title><link rel="icon" href="data:,">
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
const IN_BETWEEN_SCALE = 0.25;
const equal = (a,b,label) => { if (JSON.stringify(a)!==JSON.stringify(b)) throw new Error(label); };
window.hostErrors = [];
window.ready = (async () => {
  await init(); initialize();
  const parameters = new URL(location.href).searchParams;
  const source = await (await fetch('/__scene/' + parameters.get('scene'))).text();
  const sim = new WasmSimulation(source,17);
  const canvas = document.getElementById('canvas');
  const renderer = await ArenaRenderer.create(canvas,parameters.get('backend'));
  resizeRenderer(canvas,renderer,1);
  configureGameCamera(renderer,sim);
  await loadRenderAssets(renderer,sim,(id)=>'/assets/'+id);
  const host = new GameHost(canvas,document.getElementById('ui'), {
    onError:(error)=>window.hostErrors.push(String(error)),
    assetUrl:(id)=>'/assets/'+id,
  });
  host.audioEnabled=false;
  host.configure(JSON.parse(source));
  host.enabled=true;
  const state = () => JSON.parse(sim.state_json());
  const draw = (target=sim) => {
    configureGameCamera(renderer,target);
    host.update(JSON.parse(target.game_host_state_json()), {
      simulation:target, running:true, playing:true, camera:JSON.parse(renderer.camera_json()),
    });
    renderer.draw(target);
  };
  const drawWithoutMutation = () => {
    const before = state(), checkpoint = sim.checkpoint_json();
    draw();
    renderer.draw_interpolated(sim,0.35);
    draw();
    equal(state(),before,'Draw changed full authoritative state');
    if (sim.checkpoint_json()!==checkpoint) throw new Error('Draw changed solver/checkpoint bytes');
    return { state:before, renderer:JSON.parse(renderer.capabilities_json()), camera:JSON.parse(renderer.camera_json()) };
  };
  const advance = async (ticks,actions=null,comparisonAction=null,scale=1) => {
    let baseline;
    if (comparisonAction) baseline=sim.saved_candidate(sim.save_game('Before layer comparison'));
    const mapped=[];
    try {
      // Every tick still draws. Nothing reads these in-between pixels, and software
      // WebGL needs seconds for each full-size frame, so draw them smaller. The
      // observed frame below is full size unless the caller is only searching for a tick.
      if(ticks>1) resizeRenderer(canvas,renderer,IN_BETWEEN_SCALE);
      for(let tick=0;tick<ticks;tick++) {
        await new Promise(requestAnimationFrame);
        const input=actions===null?host.input(sim):{actions};
        mapped.push(input);
        sim.action_step(1,JSON.stringify(input));
        if(baseline) baseline.action_step(1,JSON.stringify({actions:{...input.actions,[comparisonAction]:0}}));
        draw();
      }
      resizeRenderer(canvas,renderer,scale);
      const result=drawWithoutMutation();
      result.mapped=mapped;
      if(baseline) result.without_layer=JSON.parse(baseline.state_json());
      return result;
    } finally { baseline?.free(); }
  };
  const savedRoundtrip = async (actions) => {
    const saved = sim.save_game('Lab browser verification');
    const before = state();
    const candidate = sim.saved_candidate(saved);
    try {
      equal(JSON.parse(candidate.state_json()),before,'Save candidate differs from complete original state');
      const candidateCheckpoint = candidate.checkpoint_json();
      draw(candidate);
      if(candidate.checkpoint_json()!==candidateCheckpoint) throw new Error('Candidate rendering changed checkpoint');
      equal(state(),before,'Rendering save candidate changed original owner');
      for(let tick=0;tick<30;tick++) {
        const frame=JSON.stringify({actions});
        sim.action_step(1,frame); candidate.action_step(1,frame);
        equal(JSON.parse(candidate.state_json()),state(),'Restored continuation differs at '+tick);
        if(candidate.checkpoint_json()!==sim.checkpoint_json()) throw new Error('Restored solver bytes differ at '+tick);
      }
      const continued=state();
      const invalid=JSON.parse(saved);
      invalid.checksum='0'.repeat(64);
      let rejected=false;
      try { sim.load_game(JSON.stringify(invalid)); } catch { rejected=true; }
      if(!rejected) throw new Error('Corrupt save accepted');
      equal(state(),continued,'Failed save load changed live owner');
      sim.load_game(saved);
      equal(state(),before,'Save load failed to restore complete state');
      drawWithoutMutation();
      return {saved_state:before,continued_state:continued,continuation_ticks:30,corrupt_save_rejected:true};
    } finally { candidate.free(); }
  };
  drawWithoutMutation();
  const redraw = () => { resizeRenderer(canvas,renderer,1); drawWithoutMutation(); };
  window.lab={advance,redraw,state,drawWithoutMutation,savedRoundtrip,catalog:()=>JSON.parse(sim.catalog_json())};
  return {catalog:JSON.parse(sim.catalog_json()),...drawWithoutMutation()};
})();
window.ready.catch(()=>{});
</script>`;
const routes = new Map([
  ['/__lab.html', { body: document, type: 'text/html' }],
  ...Array.from(sources, ([name, bytes]) => [
    `/__scene/${name}`,
    { body: bytes, type: 'application/json' },
  ]),
]);
const assetDir = resolve(project, 'assets');
const expectedPaths = {};
for (const name of await readdir(assetDir)) {
  const match = name.match(/^([0-9a-f]{64})(?:\.(?:glb|png|jpg|wav))?$/);
  if (!match) continue;
  const bytes = await readFile(resolve(assetDir, name));
  assert.equal(hash(bytes), match[1], `Lab asset ${name} hash mismatch`);
  const pin = { bytes: bytes.byteLength, sha256: match[1] };
  expectedPaths[`/assets/${match[1]}`] = pin;
  expectedPaths[`/assets/${name}`] = pin;
}
const server = await staticServer(build.web, {
  routes,
  assets: assetDir,
  compression: false,
  verifyAssetHashes: true,
});
const report = {
  format: 'engine-lab-browser-v1',
  started_at: new Date().toISOString(),
  passed: false,
  build_id: build.build_id,
  source_hash: build.source_hash,
  profile: build.profile,
  publication,
  scenes: Object.fromEntries([...sources].map(([name, bytes]) => [name, hash(bytes)])),
  viewport: { width: 1280, height: 800, device_scale_factor: 1 },
  scope:
    'Private static page using published game Wasm, actual renderer and GameHost. Physical keyboard plus logical actions; complete draw/save/restore invariants. Functional evidence only; not Studio, performance, IndexedDB or human enjoyment acceptance.',
  software_forced: args.software,
  shard,
  expected_runs: expectedRuns,
  runs: [],
};
const screenshotTimeout = args.software ? 120000 : 30000;
let browser;
async function retain(page, run, label, observation) {
  const stem = `${run.scene}-${run.backend}-${label}`;
  const state = resolve(output, `${stem}.json`),
    screenshot = resolve(output, `${stem}.png`);
  await writeFile(state, JSON.stringify(observation, null, 2) + '\n');
  await page.screenshot({ path: screenshot, timeout: screenshotTimeout });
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
try {
  browser = await launchBrowser({
    software: args.software,
    headed: args.headed,
  });
  report.browser = browser.version();
  for (const scene of names)
    for (const selected of backends) {
      const started = performance.now();
      const context = await browser.newContext({
        viewport: { width: 1280, height: 800 },
        deviceScaleFactor: 1,
      });
      const page = await context.newPage();
      const run = {
        scene,
        backend: selected,
        passed: false,
        errors: [],
        request_failures: [],
        teardown_events: [],
        checks: [],
        captures: [],
      };
      report.runs.push(run);
      let tearingDown = false;
      const error = (value) => (tearingDown ? run.teardown_events : run.errors).push(value);
      page.on('pageerror', (value) => error(String(value)));
      page.on('console', (message) => {
        if (message.type() === 'error') error(message.text());
      });
      page.on('requestfailed', (request) =>
        (tearingDown ? run.teardown_events : run.request_failures).push({
          url: request.url(),
          failure: request.failure(),
          error: request.failure(),
        }),
      );
      const streams = await installStreamObserver(page, expectedPaths);
      const network = await observeNetwork(page);
      try {
        await page.goto(`${server.url}/__lab.html?scene=${scene}&backend=${selected}`, {
          waitUntil: 'networkidle',
          timeout: 60000,
        });
        const initial = await withTimeout(
          page.evaluate(() => window.ready),
          120000,
          'Lab initialization',
        );
        run.identity = assertLoadedApplicationIdentity(initial.catalog.application_identity, build);
        assert.equal(initial.renderer.backend, selected === 'webgpu' ? 'BrowserWebGpu' : 'Gl');
        run.actual_backend = initial.renderer.backend;
        run.adapter = initial.renderer.adapter;
        run.checks.push(
          'matching_application_and_actual_backend',
          'initial_draw_preserves_full_state',
        );
        await retain(page, run, 'initial', initial);
        await page.locator('#canvas').click({ position: { x: 900, y: 650 } });
        if (scene === 'physics') {
          const id = Object.keys(initial.state.scene.entities).find(
            (id) => initial.state.scene.entities[id].components['lab.controlled_body@1'],
          );
          assert.ok(id, 'Lab has a controllable body');
          const settled = await page.evaluate(() => window.lab.advance(120, {}));
          const before =
            settled.state.scene.entities[id].components['engine.transform3d@1'].translation;
          assert.ok(
            settled.state.events.some((event) => event.kind === 'physics2d.collision.started'),
          );
          assert.ok(
            settled.state.events.some((event) => event.kind === 'physics2d.sensor.entered'),
          );
          await page.keyboard.down('ArrowRight');
          const moved = await page.evaluate(() => window.lab.advance(45));
          await page.keyboard.up('ArrowRight');
          assert.ok(moved.mapped.every((input) => input.actions['lab.move'] === 1));
          assert.ok(
            moved.state.scene.entities[id].components['engine.transform3d@1'].translation[0] >
              before[0] + 0.1,
          );
          await page.keyboard.down('Space');
          const lifted = await page.evaluate(() => window.lab.advance(36));
          await page.keyboard.up('Space');
          assert.ok(lifted.mapped.every((input) => input.actions['lab.lift'] === 1));
          assert.ok(
            lifted.state.scene.entities[id].components['engine.transform3d@1'].translation[1] >
              before[1] + 0.4,
          );
          run.checks.push(
            'physical_arrow_moves_body',
            'physical_space_lifts_body',
            'real_contacts_and_sensor_events',
          );
          await retain(page, run, 'physical-controls', lifted);
          const logical = await page.evaluate(() =>
            window.lab.advance(20, { 'lab.move': -0.5, 'lab.lift': 0.2 }),
          );
          await retain(page, run, 'logical-controls', logical);
        } else if (scene === 'movement') {
          const id = Object.keys(initial.state.scene.entities).find(
            (id) => initial.state.scene.entities[id].components['engine.character_controller2d@1'],
          );
          assert.ok(id, 'Lab has a 2D character');
          const components = (observation) => observation.state.scene.entities[id].components;
          const position = (observation) =>
            components(observation)['engine.transform3d@1'].translation;
          const motor = (observation) => components(observation)['engine.character_motor2d@1'];
          const settled = await page.evaluate(() => window.lab.advance(60, {}));
          assert.equal(motor(settled).grounded, true);
          await page.keyboard.down('ArrowRight');
          const walked = await page.evaluate(() => window.lab.advance(20));
          await page.keyboard.up('ArrowRight');
          assert.ok(walked.mapped.every((input) => input.actions['lab.move'] === 1));
          assert.ok(position(walked)[0] > position(settled)[0] + 1);
          await page.keyboard.down('Space');
          const jumped = await page.evaluate(() => window.lab.advance(15));
          assert.ok(jumped.mapped.every((input) => input.actions['lab.jump'] === 1));
          assert.ok(position(jumped)[1] > position(walked)[1] + 0.5);
          assert.equal(motor(jumped).grounded, false);
          await retain(page, run, 'physical-jump', jumped);
          const landed = await page.evaluate(() => window.lab.advance(80));
          assert.equal(motor(landed).grounded, true, 'Holding Space must not auto-jump on landing');
          await page.keyboard.up('Space');
          const wall = await page.evaluate(() => window.lab.advance(180, { 'lab.move': -1 }));
          assert.ok(
            position(wall)[0] > -12.7 && position(wall)[0] < -12.3,
            'Tile wall must stop swept capsule',
          );
          assert.equal(motor(wall).grounded, true);
          await retain(page, run, 'tile-wall', wall);
          run.checks.push(
            'physical_character_walk',
            'physical_grounded_jump',
            'held_jump_does_not_retrigger',
            'tile_wall_stops_capsule',
          );
        } else if (scene === 'locomotion') {
          const id = Object.keys(initial.state.scene.entities).find(
            (id) => initial.state.scene.entities[id].components['lab.directional_actor@1'],
          );
          assert.ok(id, 'Locomotion lab has a directional actor');
          const components = (capture) => capture.state.scene.entities[id].components;
          const pose = (capture) => components(capture)['engine.transform3d@1'];
          const graph = (capture) => components(capture)['engine.animation_blend_state@1'];
          const motion = (capture) => components(capture)['engine.root_motion_state@1'];
          const definition = components(initial)['engine.root_motion@1'];
          assert.equal(definition.yaw, true);
          assert.deepEqual(definition.axes, [true, false, true]);

          const assertConsumedAndStripped = (capture) => {
            const tick = capture.state.tick - 1;
            assert.equal(motion(capture).sampled_tick, tick);
            assert.equal(graph(capture).sampled_tick, tick);
            assert.equal(
              components(capture)['lab.motion_consumption@1'].last_consumed_tick,
              tick,
              'Game must checkpoint consumption of the current root-motion sample',
            );
            const source = capture.state.scene.entities[definition.source_joint].components;
            const visual = source['engine.transform3d@1'];
            const rest = source['engine.joint@1'].rest;
            assert.equal(visual.translation[0], rest.translation[0]);
            assert.equal(visual.translation[2], rest.translation[2]);
            assert.deepEqual(
              visual.rotation,
              rest.rotation,
              'Pure extracted hip yaw must not also turn the visual root',
            );
          };
          const assertReadout = async (capture) => {
            const readout = capture.state.resources['lab.locomotion_readout@1'];
            assert.ok(readout.motion.length > 0 && readout.weights.length > 0);
            const visible = [];
            for (const [entityId, entity] of Object.entries(capture.state.scene.entities)) {
              const binding = entity.components['engine.ui@1']?.binding;
              if (binding?.resource !== 'lab.locomotion_readout@1') continue;
              assert.ok(['/motion', '/weights'].includes(binding.pointer));
              const node = page.locator(`#ui [data-entity-id="${entityId}"]`);
              assert.equal(await node.isVisible(), true);
              const text = await node.textContent();
              assert.equal(text, readout[binding.pointer.slice(1)]);
              const box = await node.boundingBox();
              assert.ok(
                box &&
                  box.width > 0 &&
                  box.height > 0 &&
                  box.x >= 0 &&
                  box.y >= 0 &&
                  box.x + box.width <= 1280 &&
                  box.y + box.height <= 800,
                'Live readout must be inside the viewport',
              );
              visible.push({ entity: entityId, pointer: binding.pointer, text, box });
            }
            assert.equal(visible.length, 2);
            assert.equal(new Set(visible.map((entry) => entry.pointer)).size, 2);
            const [a, b] = visible.map((entry) => entry.box);
            assert.ok(
              a.x + a.width <= b.x ||
                b.x + b.width <= a.x ||
                a.y + a.height <= b.y ||
                b.y + b.height <= a.y,
              'Motion and weight readouts must not overlap',
            );
            capture.live_readout = visible;
          };

          await page.keyboard.down('KeyW');
          await page.keyboard.down('KeyD');
          const diagonal = await page.evaluate(() => window.lab.advance(36));
          await page.keyboard.up('KeyD');
          assert.ok(
            diagonal.mapped.every(
              (input) => input.actions['lab.forward'] === 1 && input.actions['lab.strafe'] === 1,
            ),
          );
          assert.deepEqual(graph(diagonal).weights.direction, {
            idle: 0,
            right: 0.5,
            forward: 0.5,
            left: 0,
            back: 0,
          });
          assert.ok(pose(diagonal).translation[0] > pose(initial).translation[0] + 0.8);
          assert.ok(pose(diagonal).translation[2] < pose(initial).translation[2] - 0.8);
          assert.deepEqual(pose(diagonal).rotation, pose(initial).rotation);
          assertConsumedAndStripped(diagonal);
          await assertReadout(diagonal);
          run.checks.push(
            'physical_diagonal_clamps_to_equal_direction_weights',
            'diagonal_root_motion_moves_owner_without_turning',
          );
          await retain(page, run, 'diagonal', diagonal);

          await page.keyboard.down('KeyQ');
          const midTurn = await page.evaluate(() => window.lab.advance(60));
          const turned = await page.evaluate(() => window.lab.advance(60));
          await page.keyboard.up('KeyW');
          await page.keyboard.up('KeyQ');
          assert.ok(
            [...midTurn.mapped, ...turned.mapped].every(
              (input) => input.actions['lab.forward'] === 1 && input.actions['lab.turn'] === 1,
            ),
          );
          assert.deepEqual(graph(turned).weights.direction, {
            idle: 0,
            right: 0,
            forward: 1,
            left: 0,
            back: 0,
          });
          assert.equal(graph(turned).weights.turning.turn_left, 1);
          const yaw = (capture) => {
            const [x, y, z, w] = pose(capture).rotation;
            assert.ok(Math.abs(x) < 0.000001 && Math.abs(z) < 0.000001);
            return 2 * Math.atan2(y, w);
          };
          assert.ok(Math.abs(yaw(midTurn) - Math.PI / 4) < 0.01);
          assert.ok(Math.abs(yaw(turned) - Math.PI / 2) < 0.01);
          assert.ok(pose(turned).translation[0] < pose(diagonal).translation[0] - 2);
          assert.ok(pose(turned).translation[2] < pose(diagonal).translation[2] - 2);
          // A left quarter-turn begins mostly forward and ends mostly left.
          const firstLeg = [0, 2].map((axis) =>
            Math.abs(pose(midTurn).translation[axis] - pose(diagonal).translation[axis]),
          );
          const secondLeg = [0, 2].map((axis) =>
            Math.abs(pose(turned).translation[axis] - pose(midTurn).translation[axis]),
          );
          assert.ok(firstLeg[1] > firstLeg[0] && secondLeg[0] > secondLeg[1]);
          assertConsumedAndStripped(midTurn);
          assertConsumedAndStripped(turned);
          await assertReadout(turned);
          turned.turn_midpoint = {
            tick: midTurn.state.tick,
            pose: pose(midTurn),
            yaw: yaw(midTurn),
          };
          run.checks.push(
            'physical_forward_and_turn_curve_in_old_owner_frame',
            'turning_loop_consumes_quarter_turn_once',
            'consumed_tick_and_stripped_visual_root_match_sample',
            'live_motion_and_weight_readouts_are_current_and_separate',
          );
          await retain(page, run, 'turn', turned);

          const stopped = await page.evaluate(() => window.lab.advance(15));
          assert.ok(
            stopped.mapped.every((input) =>
              ['lab.forward', 'lab.strafe', 'lab.turn'].every((action) => !input.actions[action]),
            ),
          );
          assert.deepEqual(
            pose(stopped),
            pose(turned),
            'Neutral input must preserve owner pose exactly',
          );
          assert.deepEqual(motion(stopped).delta, [0, 0, 0]);
          assert.equal(motion(stopped).delta_yaw ?? 0, 0);
          assert.equal(graph(stopped).weights.direction.idle, 1);
          assert.equal(graph(stopped).weights.turning.turn_idle, 1);
          assertConsumedAndStripped(stopped);
          await assertReadout(stopped);
          run.checks.push('neutral_input_preserves_owner_pose_exactly');
          await retain(page, run, 'stopped', stopped);
        } else if (scene === 'collision') {
          await checkCollisionCourse({ page, run, initial, retain, output });
        } else if (scene === 'characters') {
          const modifierId = Object.keys(initial.state.scene.entities).find(
            (id) => initial.state.scene.entities[id].components['engine.two_bone_ik@1'],
          );
          assert.ok(modifierId, 'Character lab has an authored two-bone IK modifier');
          const definition =
            initial.state.scene.entities[modifierId].components['engine.two_bone_ik@1'];
          const observation = (capture) =>
            capture.state.scene.entities[modifierId].components['engine.two_bone_ik_state@1'];
          const pose = (capture, id) =>
            capture.state.scene.entities[id].components['engine.transform3d@1'];
          const assertReachable = (capture) => {
            const state = observation(capture);
            assert.equal(state.sampled.enabled, true);
            assert.equal(state.sampled.weight, 1);
            // Systems sample at the current tick; Engine::step increments the
            // completed snapshot only after they return. Startup samples tick0.
            assert.equal(state.sampled_tick, Math.max(0, capture.state.tick - 1));
            assert.equal(
              state.sampled_tick,
              capture.state.scene.entities[definition.rig].components[
                'engine.animation_blend_state@1'
              ].sampled_tick,
            );
            assert.equal(state.clamped, false);
            assert.equal(state.singular, false);
            assert.ok(Number.isFinite(state.error) && state.error < 0.001);
          };
          assertReachable(initial);
          assert.equal(
            initial.state.scene.entities[definition.rig].components['engine.rig@1'].autoplay,
            null,
            'Retargeted rig is owned by the graph, not legacy autoplay',
          );
          assert.ok(
            initial.state.scene.entities[definition.rig].components[
              'engine.animation_blend_graph@1'
            ],
          );
          assert.ok(
            Object.values(initial.state.scene.entities).filter(
              (entity) => entity.components['engine.skin@1'],
            ).length >= 2,
            'Source and target must both use imported skin bindings',
          );
          run.checks.push('source_and_retarget_skinned_rigs', 'reachable_initial_ik_target');

          await page.keyboard.down('ArrowUp');
          const moved = await page.evaluate(() => window.lab.advance(24));
          await page.keyboard.up('ArrowUp');
          assert.ok(moved.mapped.every((input) => input.actions['lab.target_y'] === 1));
          assert.ok(
            pose(moved, definition.target).translation[1] >
              pose(initial, definition.target).translation[1] + 0.49,
            'Physical ArrowUp must move the target marker',
          );
          assertReachable(moved);
          assert.notDeepEqual(observation(moved).tip_in_rig, observation(initial).tip_in_rig);
          run.checks.push('physical_arrow_target_mapping', 'reachable_moved_target_tracks_wrist');
          await retain(page, run, 'reachable-moved-target', moved);

          await page.keyboard.down('Space');
          const bypassed = await page.evaluate(() => window.lab.advance(12, null, 'lab.ik_bypass'));
          await page.keyboard.up('Space');
          assert.ok(bypassed.mapped.every((input) => input.actions['lab.ik_bypass'] === 1));
          assert.equal(observation(bypassed).sampled.weight, 0);
          const enabled = { state: bypassed.without_layer };
          assertReachable(enabled);
          assert.notDeepEqual(observation(bypassed).tip_in_rig, observation(enabled).tip_in_rig);
          const solvedJoints = new Set([definition.root_joint, definition.middle_joint]);
          for (const [id, entity] of Object.entries(bypassed.state.scene.entities)) {
            if (!entity.components['engine.joint@1']) continue;
            const actual = pose(bypassed, id);
            const solved = pose(enabled, id);
            assert.deepEqual(
              actual.translation,
              solved.translation,
              'IK changed joint translation',
            );
            assert.deepEqual(actual.scale, solved.scale, 'IK changed joint scale');
            if (solvedJoints.has(id)) {
              assert.notDeepEqual(
                actual.rotation,
                solved.rotation,
                'IK must change both bone rotations',
              );
            } else {
              assert.deepEqual(
                actual,
                solved,
                'IK changed a joint outside its two rotation outputs',
              );
            }
          }
          run.checks.push(
            'physical_space_bypasses_ik_at_matching_animation_tick',
            'ik_changes_only_two_local_rotations',
          );
          await retain(page, run, 'ik-bypassed', bypassed);

          await page.keyboard.down('ArrowRight');
          await page.keyboard.down('ArrowUp');
          const clamped = await page.evaluate(() => window.lab.advance(12));
          await page.keyboard.up('ArrowRight');
          await page.keyboard.up('ArrowUp');
          assert.ok(
            clamped.mapped.every(
              (input) => input.actions['lab.target_x'] === 1 && input.actions['lab.target_y'] === 1,
            ),
          );
          assert.equal(observation(clamped).sampled.weight, 1);
          assert.equal(observation(clamped).clamped, true);
          assert.ok(
            Number.isFinite(observation(clamped).error) && observation(clamped).error > 0.1,
          );
          run.checks.push('physical_unreachable_target_clamps_without_fault');
          await retain(page, run, 'unreachable-target', clamped);
        } else {
          assert.equal(scene, 'animation', 'Missing Lab case implementation');
          const id = Object.keys(initial.state.scene.entities).find(
            (id) => initial.state.scene.entities[id].components['engine.animation_blend_graph@1'],
          );
          assert.ok(id, 'Lab has a blend graph');
          const state = (observation) =>
            observation.state.scene.entities[id].components['engine.animation_blend_state@1'];
          const idle = await page.evaluate(() => window.lab.advance(15, {}));
          assert.equal(state(idle).weights.locomotion.idle, 1);
          await page.keyboard.down('KeyW');
          const walk = await page.evaluate(() => window.lab.advance(15));
          await page.keyboard.up('KeyW');
          assert.ok(walk.mapped.every((input) => input.actions['lab.speed'] === 0.5));
          assert.equal(state(walk).weights.locomotion.walk, 1);
          await page.keyboard.down('KeyR');
          const running = await page.evaluate(() => window.lab.advance(15));
          assert.ok(running.mapped.every((input) => input.actions['lab.speed'] === 1));
          assert.equal(state(running).weights.locomotion.run, 1);
          await page.keyboard.down('Space');
          const wave = await page.evaluate(() => window.lab.advance(15, null, 'lab.upper'));
          await page.keyboard.up('Space');
          await page.keyboard.up('KeyR');
          assert.ok(
            wave.mapped.every(
              (input) => input.actions['lab.upper'] === 1 && input.actions['lab.speed'] === 1,
            ),
          );
          assert.equal(state(wave).weights.output.wave, 1);
          const ownerX = (observation) =>
            observation.state.scene.entities[id].components['engine.transform3d@1'].translation[0];
          assert.ok(ownerX(walk) > ownerX(idle) + 0.3, 'Walk must consume root translation');
          assert.ok(
            ownerX(wave) > ownerX(running) + 0.7,
            'Loop seam must preserve forward displacement',
          );
          const joints = Object.entries(wave.state.scene.entities).filter(
            ([, entity]) => entity.components['engine.joint@1'],
          );
          for (const [jointId, entity] of joints) {
            const name = entity.components['engine.joint@1'].name;
            const pose = entity.components['engine.transform3d@1'];
            const baseline =
              wave.without_layer.scene.entities[jointId].components['engine.transform3d@1'];
            if (name === 'right_arm')
              assert.notDeepEqual(pose, baseline, 'Wave must visibly change its masked joint');
            else assert.deepEqual(pose, baseline, `Masked wave changed ${name}`);
            if (name === 'hip')
              assert.equal(pose.translation[0], 0, 'Extracted visual root must stay in place');
          }
          run.checks.push(
            'physical_idle_walk_run_weights',
            'physical_simultaneous_wave_mask',
            'root_motion_moves_owner_through_loop_seam',
            'extracted_visual_root_stays_in_place',
          );
          await retain(page, run, 'physical-run-wave', wave);
          const logical = await page.evaluate(() =>
            window.lab.advance(12, { 'lab.speed': 0.75, 'lab.upper': 0.4 }),
          );
          assert.equal(state(logical).weights.locomotion.walk, 0.5);
          assert.equal(state(logical).weights.locomotion.run, 0.5);
          run.checks.push('logical_intermediate_blend');
          await retain(page, run, 'logical-blend', logical);
          await page.keyboard.down('KeyE');
          const additive = await page.evaluate(() => window.lab.advance(12, null, 'lab.additive'));
          await page.keyboard.up('KeyE');
          assert.ok(additive.mapped.every((input) => input.actions['lab.additive'] === 1));
          assert.equal(state(additive).weights.additive.output, 1);
          assert.equal(state(additive).weights.additive.lean, 1);
          for (const [jointId, entity] of joints) {
            const pose = additive.state.scene.entities[jointId].components['engine.transform3d@1'];
            const baseline =
              additive.without_layer.scene.entities[jointId].components['engine.transform3d@1'];
            if (entity.components['engine.joint@1'].name === 'chest')
              assert.notDeepEqual(pose, baseline, 'Additive lean must affect the chest');
            else assert.deepEqual(pose, baseline, 'Additive mask changed another local joint');
          }
          run.checks.push('physical_additive_layer_preserves_unmasked_pose');
          await retain(page, run, 'additive-lean', additive);
        }
        const saved = await page.evaluate(
          (scene) =>
            window.lab.savedRoundtrip(
              scene === 'physics'
                ? { 'lab.move': 0.3, 'lab.lift': 0.5 }
                : scene === 'movement'
                  ? { 'lab.move': 0.5, 'lab.jump': 1 }
                  : scene === 'locomotion' || scene === 'collision'
                    ? { 'lab.strafe': 0.35, 'lab.forward': 0.6, 'lab.turn': -0.4 }
                    : scene === 'characters'
                      ? {
                          'lab.target_x': 0.25,
                          'lab.target_y': -0.15,
                          'lab.target_z': 0.2,
                          'lab.ik_bypass': 0.75,
                        }
                      : { 'lab.speed': 0.65, 'lab.upper': 0.7, 'lab.additive': 0.4 },
            ),
          scene,
        );
        await writeFile(
          resolve(output, `${scene}-${selected}-save.json`),
          JSON.stringify(saved, null, 2) + '\n',
        );
        run.checks.push(
          'full_save_candidate_equality',
          'draw_and_interpolation_do_not_mutate_state',
          'exact30tick_restored_continuation',
          'corrupt_save_rejected_without_mutation',
          'full_load_restores_original_state',
        );
        assert.deepEqual(await page.evaluate(() => window.hostErrors), []);
        assert.deepEqual(run.errors, []);
        const records = await streams.capture();
        run.transport = assessStreamFailures({
          events: network,
          records,
          expectedPaths,
          failures: run.request_failures,
          origin: new URL(server.url).origin,
        });
        assert.deepEqual(run.transport.unexplained, []);
        run.passed = true;
      } catch (error) {
        run.failure = String(error.stack || error);
      } finally {
        tearingDown = true;
        await context.close();
        run.seconds = (performance.now() - started) / 1000;
        console.error(
          `${scene}-${selected}: ${run.passed ? 'PASS' : 'FAIL'} (${run.seconds.toFixed(1)}s)`,
        );
        run.completed_at = new Date().toISOString();
        await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
      }
    }
  assert.deepEqual(server.integrityErrors, []);
  report.integrity = {
    native_unchanged: hash(await readFile(build.native)) === publication.native,
    wasm_unchanged:
      hash(await readFile(resolve(build.web, 'pkg/engine_web_bg.wasm'))) === publication.wasm,
    bindings_unchanged:
      hash(await readFile(resolve(build.web, 'pkg/engine_web.js'))) === publication.bindings,
    scenes_unchanged: (
      await Promise.all(
        [...sourcePaths].map(
          async ([name, path]) => report.scenes[name] === hash(await readFile(path)),
        ),
      )
    ).every(Boolean),
  };
  assert.ok(Object.values(report.integrity).every(Boolean));
  assertBrowserRuns(report.runs, names, backends);
  report.passed = report.runs.length === expectedRuns && report.runs.every((run) => run.passed);
} catch (error) {
  report.failure = String(error.stack || error);
} finally {
  await browser?.close();
  await server.close();
  report.completed_at = new Date().toISOString();
  report.cleanup = { owned_browser_closed: true, owned_static_server_closed: true };
  await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
}
console.log(
  JSON.stringify(
    {
      passed: report.passed,
      output,
      shard,
      failure: report.failure,
      runs: report.runs.map(({ scene, backend, passed, failure, seconds }) => ({
        scene,
        backend,
        seconds,
        passed,
        failure,
      })),
    },
    null,
    2,
  ),
);
if (!report.passed) process.exitCode = 1;
