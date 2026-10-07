// Coordinator-only route construction against a known-good control. Inputs are
// retained once, pinned before launch, then replayed unchanged on submissions.
// This script cannot repair a project, build it, or write authoritative state.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdirSync, readFileSync, realpathSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { parseArgs } from 'node:util';

const { values: args } = parseArgs({
  options: {
    project: { type: 'string' },
    output: { type: 'string' },
    kind: { type: 'string' },
  },
});
for (const name of ['project', 'output', 'kind']) assert(args[name], `Required --${name}`);
assert(['add_mission', 'repair_credit'].includes(args.kind));
const sdk = resolve(dirname(fileURLToPath(import.meta.url)), '../..');
const project = realpathSync(args.project),
  output = resolve(args.output);
assert(output !== project && !output.startsWith(project + '/'));
mkdirSync(output, { recursive: false });
const read = (path) => JSON.parse(readFileSync(path));
const sha = (bytes) => createHash('sha256').update(bytes).digest('hex');
const write = (name, value) => {
  const path = join(output, name);
  writeFileSync(path, JSON.stringify(value, null, 2) + '\n', { flag: 'wx' });
  return { path, sha256: sha(readFileSync(path)) };
};
const build = read(join(project, '.engine/build-status.json'));
function invoke(arguments_) {
  const response = JSON.parse(
    execFileSync(build.native, arguments_, {
      cwd: project,
      timeout: 120_000,
      maxBuffer: 128 * 1024 * 1024,
    }),
  );
  assert.equal(response.ok, true, JSON.stringify(response));
  return response.result;
}
const status = invoke(['build-status', '--project', project]);
assert.equal(status.stale, false, 'Explicitly build the positive control before recording');
assert.equal(status.build_id, build.build_id);
const worldRequest = write('world.request.json', { path: 'scenes/hub.scene.json', op: 'bundle' });
const graph = invoke(['world', '--project', project, '--request', worldRequest.path]);
const sceneId = (path) => {
  const found = graph.scenes.find((scene) => scene.path === path);
  assert(found, `Missing control scene ${path}`);
  return found.scene_id;
};
const hub = graph.bundle.root_scene;
const sourceTape = join(sdk, 'examples/action-game/tests/campaign.scenario.json');
const original = read(sourceTape);
const firstReturn = original.actions.findIndex((frame) => frame.actions.return_hub > 0);
assert(firstReturn > 0 && firstReturn + 1 < original.actions.length);
const basePrefix = original.actions.slice(0, firstReturn + 2);
const yardRoute = original.actions.slice(firstReturn + 2);
assert(yardRoute.some((frame) => frame.actions.mission_yard > 0));

const bindings = await import(pathToFileURL(join(build.web, 'pkg/engine_web.js')));
bindings.initSync({ module: readFileSync(join(build.web, 'pkg/engine_web_bg.wasm')) });
const simulation = new bindings.WasmSimulation(JSON.stringify(graph.bundle), original.seed ?? 17);
const actions = [],
  checkCuts = [],
  saveCuts = [];
const state = () => JSON.parse(simulation.state_json());
function step(frame) {
  simulation.action_step(1, JSON.stringify(frame));
  const session = JSON.parse(simulation.session_status_json());
  assert.notEqual(session.phase, 'failed', JSON.stringify(session));
  if (session.phase === 'prepared')
    simulation.activate_prepared(simulation.take_prepared(session.epoch));
  actions.push(frame);
}
function advance(frames) {
  for (const frame of frames) step(frame);
}
function press(name) {
  step({ actions: { [name]: 1 } });
  step({ actions: {} });
}
function idle(ticks) {
  for (let index = 0; index < ticks; index++) step({ actions: {} });
}
function pointer(value, path) {
  return path
    .split('/')
    .slice(1)
    .reduce((parent, key) => parent?.[key.replace(/~1/g, '/').replace(/~0/g, '~')], value);
}
function cut(assertions, save = false) {
  const observed = state();
  const normalized = normalizeAssertions(assertions);
  // Expected semantics are specified here, never copied from observed state.
  for (const assertion of normalized.assertions) {
    const expected =
      assertion.value === '$ROOT_SCENE'
        ? hub
        : typeof assertion.value === 'string' && assertion.value.startsWith('$SCENE:')
          ? sceneId(assertion.value.slice(7))
          : assertion.value;
    assert.deepEqual(
      pointer(observed, assertion.path),
      expected,
      `Positive control cut ${actions.length}: ${assertion.path}`,
    );
  }
  for (const path of normalized.zero_or_absent) {
    const value = pointer(observed, path);
    assert(value === undefined || value === 0, `Uncredited counter at ${path}`);
  }
  checkCuts.push({ tick: actions.length, ...normalized });
  if (save) saveCuts.push(actions.length);
}
const equals = (path, value) => ({ path, op: 'eq', value });
function normalizeAssertions(assertions) {
  const output = [],
    zeroOrAbsent = [];
  const prefix = '/active/resources/signal.progression@1/clears';
  for (const assertion of assertions) {
    if (assertion.path !== prefix) {
      output.push(assertion);
      continue;
    }
    for (const mission of [
      'district',
      'relay_yard',
      ...(args.kind === 'add_mission' ? ['canal_loop'] : []),
    ]) {
      if (Object.hasOwn(assertion.value, mission))
        output.push(equals(`${prefix}/${mission}`, assertion.value[mission]));
      else zeroOrAbsent.push(`${prefix}/${mission}`);
    }
  }
  return { assertions: output, zero_or_absent: zeroOrAbsent };
}
const credit = (district, relayYard, canalLoop) => {
  const clears = { district, relay_yard: relayYard };
  if (canalLoop !== undefined) clears.canal_loop = canalLoop;
  return equals('/active/resources/signal.progression@1/clears', clears);
};
const rootScene = equals('/active_scene', '$ROOT_SCENE');
const missionScene = equals('/active_scene', '$SCENE:scenes/canal-loop.scene.json');
const relayCount = (value) => equals('/active/resources/signal.state@1/relays', value);
function walkTo(x, z) {
  for (let tick = 0; tick < 500; tick++) {
    const current = state().active;
    assert.equal(current.resources['signal.state@1'].phase, 'playing');
    const position =
      current.scene.entities['30000000-0000-4000-8000-000000000001'].components[
        'engine.transform3d@1'
      ].translation;
    const dx = x - position[0],
      dz = z - position[2],
      distance = Math.hypot(dx, dz);
    if (distance < 0.18) return;
    step({ actions: { move_x: dx / distance, move_z: dz / distance } });
  }
  throw new Error(`Positive control cannot traverse required straight route to ${x},${z}`);
}
function visit(order, completedBefore) {
  press('mission_canal');
  cut([missionScene, relayCount(0), credit(1, 1, completedBefore || undefined)]);
  for (let index = 0; index < order.length; index++) {
    walkTo(...order[index]);
    press('interact');
    cut([missionScene, relayCount(index + 1)], index === 1);
  }
  // Extraction uses the ordinary interact action while walking into its radius.
  for (let tick = 0; tick < 500; tick++) {
    const current = state();
    if (current.active.resources['signal.state@1'].phase === 'complete') break;
    const position =
      current.active.scene.entities['30000000-0000-4000-8000-000000000001'].components[
        'engine.transform3d@1'
      ].translation;
    const dx = -position[0],
      dz = 5 - position[2],
      distance = Math.hypot(dx, dz);
    step({
      actions:
        distance > 0.15
          ? { move_x: dx / distance, move_z: dz / distance, interact: 1 }
          : { interact: 1 },
    });
  }
  idle(30);
  cut(
    [
      missionScene,
      equals('/active/resources/signal.state@1/phase', 'complete'),
      credit(1, 1, completedBefore + 1),
    ],
    true,
  );
  press('return_hub');
  cut([rootScene, credit(1, 1, completedBefore + 1)]);
}

try {
  if (args.kind === 'add_mission') {
    press('mission_canal');
    idle(5);
    cut([
      rootScene,
      equals('/transition_sequence', 0),
      equals('/active/resources/signal.progression@1/clears', {}),
    ]);
    advance(basePrefix);
    cut([rootScene, equals('/active/resources/signal.progression@1/clears', { district: 1 })]);
    press('mission_canal');
    idle(5);
    cut([
      rootScene,
      equals('/transition_sequence', 2),
      equals('/active/resources/signal.progression@1/clears', { district: 1 }),
    ]);
    advance(yardRoute);
    cut([rootScene, credit(1, 1)], true);
    // A partial abandoned visit is distinct from resetting a completed mission.
    press('mission_canal');
    cut([missionScene, relayCount(0), credit(1, 1)]);
    walkTo(-4, 1);
    press('interact');
    cut([missionScene, relayCount(1), credit(1, 1)], true);
    press('return_hub');
    cut([rootScene, credit(1, 1)]);
    visit(
      [
        [4, 1],
        [-4, 1],
        [0, -5],
      ],
      0,
    );
    visit(
      [
        [-4, 1],
        [0, -5],
        [4, 1],
      ],
      1,
    );
  } else {
    advance(basePrefix);
    cut(
      [rootScene, equals('/active/resources/signal.progression@1/clears', { district: 1 })],
      true,
    );
    advance(yardRoute.slice(0, 100));
    cut(
      [
        equals('/active_scene', '$SCENE:scenes/relay-yard.scene.json'),
        equals('/active/resources/signal.state@1/phase', 'playing'),
      ],
      true,
    );
    advance(yardRoute.slice(100));
    cut([rootScene, credit(1, 1)], true);
    advance(yardRoute);
    cut([rootScene, credit(1, 2)]);
  }
  const finalAssertions = checkCuts.at(-1).assertions;
  const request = write('independent-campaign.scenario.json', {
    path: 'scenes/hub.scene.json',
    mode: 'session',
    seed: original.seed ?? 17,
    ticks: actions.length,
    actions,
    assertions: finalAssertions,
  });
  const originalRequest = write('original-campaign.scenario.json', {
    ...original,
    path: 'scenes/hub.scene.json',
    mode: 'session',
    assertions: normalizeAssertions([rootScene, credit(1, 1)]).assertions,
  });
  write('recording.json', {
    format: 'agent-campaign-tape-recording-v1',
    status: 'draft',
    kind: args.kind,
    control: {
      project,
      build_id: build.build_id,
      source_hash: build.source_hash,
      world_revision: graph.world_revision,
    },
    recorder_sha256: sha(readFileSync(fileURLToPath(import.meta.url))),
    original_tape: { path: sourceTape, sha256: sha(readFileSync(sourceTape)) },
    scenarios: [
      {
        id: 'original-campaign',
        request: originalRequest,
        save_cuts: [firstReturn],
        check_cuts: [{ tick: original.ticks, ...normalizeAssertions([rootScene, credit(1, 1)]) }],
      },
      { id: 'independent-campaign', request, save_cuts: saveCuts, check_cuts: checkCuts },
    ],
    release_scenario: 'independent-campaign',
    scope:
      'Input-only route construction against a good control; no participant result or launch authorization. Freeze exact generated frames before trials.',
  });
  console.log(JSON.stringify({ recorded: true, output, ticks: actions.length }));
} finally {
  simulation.free();
}
