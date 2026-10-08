// Input-only game acceptance. Compare complete native/Wasm snapshots and active
// clip save continuations; observations never mutate authored scenes or game rules.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { argumentsMap } from './performance-browser.mjs';

const root = fileURLToPath(new URL('../', import.meta.url));
const options = argumentsMap();
assert.ok(options.has('output'), 'Use --output NEW_DIRECTORY --game lab|tactics');
const game = String(options.get('game') || 'lab');
assert.ok(['lab', 'tactics'].includes(game));
const project = resolve(root, 'examples', game === 'lab' ? 'engine-lab' : 'tactics-game');
const output = resolve(String(options.get('output')));
mkdirSync(dirname(output), { recursive: true });
mkdirSync(output, { recursive: false });
const record = (name, value) =>
  writeFileSync(resolve(output, name), JSON.stringify(value, null, 2) + '\n');
const buildEnvelope = JSON.parse(
  execFileSync(resolve(root, 'target/debug/engine'), ['build-status', '--project', project]),
);
assert.equal(buildEnvelope.ok, true);
const build = buildEnvelope.result;
assert.equal(build.status, 'ready');
assert.equal(build.stale, false, 'Rebuild the project first');
const path = game === 'lab' ? 'scenes/sprites.scene.json' : 'scenes/main.scene.json';
const source = readFileSync(resolve(project, path), 'utf8');
const { initSync, WasmSimulation } = await import(
  pathToFileURL(resolve(build.web, 'pkg/engine_web.js'))
);
initSync({ module: readFileSync(resolve(build.web, 'pkg/engine_web_bg.wasm')) });
const sim = new WasmSimulation(source, 17);
const tape = [];
const captures = [];
const clips = new Set();
const hero = '89000000-0000-4000-8000-000000000002';
const snapshot = () => JSON.parse(sim.state_json());
function courierInput(state) {
  const course = state.resources['lab.course_state@1'];
  const components = state.scene.entities[hero].components;
  const [x] = components['engine.transform3d@1'].translation;
  const target = [-9, -3.5, 8, 12.5][Math.min(course.collected.length, 3)];
  const move = x < target - 0.12 ? 1 : x > target + 0.12 ? -1 : 0;
  const jump =
    components['engine.character_motor2d@1'].grounded &&
    ((x > -6.2 && x < -4.8) || (x > 1.1 && x < 3.1));
  return { actions: { 'lab.move': move, 'lab.jump': Number(jump) } };
}
function verifyCapture(label) {
  const expected = snapshot();
  const request = {
    path,
    seed: 17,
    ticks: tape.length,
    actions: tape,
    assertions: [{ path: '/tick', op: 'eq', value: tape.length }],
  };
  record(`${label}.request.json`, request);
  const native = JSON.parse(
    execFileSync(
      build.native,
      ['scenario', '--project', project, '--request', resolve(output, `${label}.request.json`)],
      { maxBuffer: 64 * 1024 * 1024 },
    ),
  );
  assert.equal(native.ok, true, JSON.stringify(native));
  assert.equal(native.result.passed, true);
  assert.deepEqual(native.result.snapshot, expected, `${label}: complete native/Wasm state`);
  record(`${label}.native.json`, native);
  const candidate = sim.saved_candidate(sim.save_game(`${game}: ${label}`));
  const uninterrupted = sim.saved_candidate(sim.save_game(`${game}: uninterrupted`));
  try {
    assert.deepEqual(JSON.parse(candidate.checkpoint_json()), JSON.parse(sim.checkpoint_json()));
    for (let tick = 0; tick < 30; tick++) {
      const frame = JSON.stringify(
        game === 'lab' ? courierInput(JSON.parse(uninterrupted.state_json())) : { actions: {} },
      );
      uninterrupted.action_step(1, frame);
      candidate.action_step(1, frame);
      assert.deepEqual(JSON.parse(candidate.state_json()), JSON.parse(uninterrupted.state_json()));
      assert.deepEqual(
        JSON.parse(candidate.checkpoint_json()),
        JSON.parse(uninterrupted.checkpoint_json()),
      );
    }
  } finally {
    candidate.free();
    uninterrupted.free();
  }
  captures.push({
    label,
    tick: tape.length,
    state_hash: expected.state_hash,
    exact_save_continuation_ticks: 30,
  });
}

try {
  if (game === 'lab') {
    let airborne = false;
    let walking = false;
    for (let tick = 0; tick < 900; tick++) {
      const frame = courierInput(snapshot());
      tape.push(frame);
      sim.action_step(1, JSON.stringify(frame));
      const state = snapshot();
      const clip = state.scene.entities[hero].components['engine.sprite_animation_state@1'].clip;
      clips.add(clip);
      if (clip === 'walk' && !walking) {
        walking = true;
        verifyCapture('walking');
      }
      if (clip === 'jump' && tick > 40 && !airborne) {
        airborne = true;
        verifyCapture('airborne');
      }
      if (state.resources['lab.course_state@1'].won) break;
    }
    const state = snapshot();
    assert.equal(state.resources['lab.course_state@1'].won, true, JSON.stringify(state.resources));
    assert.equal(state.resources['lab.course_state@1'].deaths, 0);
    assert.equal(state.resources['lab.course_state@1'].collected.length, 3);
    assert.ok(walking && airborne);
    assert.ok(clips.has('cheer'));
    verifyCapture('complete');
  } else {
    const scenario = JSON.parse(
      readFileSync(resolve(project, 'tests/campaign.scenario.json'), 'utf8'),
    );
    const seen = new Set();
    for (let tick = 0; tick < scenario.ticks; tick++) {
      const frame = scenario.actions[tick] || { actions: {} };
      tape.push(frame);
      sim.action_step(1, JSON.stringify(frame));
      const state = snapshot();
      for (const entity of Object.values(state.scene.entities)) {
        if (!entity.components['tactics.unit@1']) continue;
        const animation = entity.components['engine.sprite_animation_state@1'];
        assert.ok(animation, 'Every live unit uses an authored animation template');
        clips.add(animation.clip);
        if (['walk', 'attack'].includes(animation.clip) && !seen.has(animation.clip)) {
          seen.add(animation.clip);
          verifyCapture(animation.clip);
        }
      }
    }
    assert.ok(clips.has('walk') && clips.has('attack') && clips.has('idle'));
    verifyCapture('campaign');
  }
  record('tape.json', { path, seed: 17, ticks: tape.length, actions: tape });
  const report = {
    ok: true,
    game,
    build_id: build.build_id,
    profile: build.profile,
    ticks: tape.length,
    clips: [...clips].sort(),
    captures,
  };
  record('report.json', report);
  console.log(JSON.stringify(report, null, 2));
} finally {
  sim.free();
}
