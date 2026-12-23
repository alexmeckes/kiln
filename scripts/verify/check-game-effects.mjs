// Effects are observed during the existing input-only game scenarios. Compare
// entire snapshots and active-effect save continuations, not particle counts alone.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { argumentsMap } from '../browser/performance-browser.mjs';
import { hydrateRigClipsJson } from '../dev/rig-clips.mjs';

const root = fileURLToPath(new URL('../../', import.meta.url));
const options = argumentsMap();
assert.ok(options.has('output'), 'Use --output NEW_DIRECTORY --game signal|tactics');
const game = String(options.get('game') || 'signal');
assert.ok(['signal', 'tactics'].includes(game));
const project = resolve(root, 'examples', game === 'signal' ? 'action-game' : 'tactics-game');
const output = resolve(String(options.get('output')));
mkdirSync(dirname(output), { recursive: true });
mkdirSync(output, { recursive: false });
const record = (name, value) =>
  writeFileSync(resolve(output, name), JSON.stringify(value, null, 2) + '\n');
const hash = (value) => createHash('sha256').update(value).digest('hex');
const status = JSON.parse(
  execFileSync(resolve(root, 'target/debug/engine'), ['build-status', '--project', project], {
    encoding: 'utf8',
    maxBuffer: 4 * 1024 * 1024,
  }),
);
assert.equal(status.ok, true, JSON.stringify(status));
const build = status.result;
assert.equal(build.status, 'ready');
assert.equal(build.stale, false, 'Rebuild this game against the current SDK first');
const source = hydrateRigClipsJson(
  readFileSync(resolve(project, 'scenes/main.scene.json'), 'utf8'),
  resolve(project, 'assets'),
);
const wasm = readFileSync(resolve(build.web, 'pkg/engine_web_bg.wasm'));
assert.equal(hash(wasm), build.provenance.payloads.wasm);
assert.equal(hash(readFileSync(build.native)), build.provenance.payloads.native);
const { initSync, WasmSimulation } = await import(
  pathToFileURL(resolve(build.web, 'pkg/engine_web.js'))
);
initSync({ module: wasm });
const scenario = JSON.parse(
  readFileSync(
    resolve(
      project,
      'tests',
      game === 'signal' ? 'mission.scenario.json' : 'campaign.scenario.json',
    ),
  ),
);
const emitters =
  game === 'signal'
    ? {
        pulse: '30000000-0000-4000-8000-000000000990',
        dust: '30000000-0000-4000-8000-000000000991',
        relay: '30000000-0000-4000-8000-000000000992',
      }
    : {
        attack: '20000000-0000-4000-8000-000000000990',
        restoration: '20000000-0000-4000-8000-000000000991',
      };
const simulation = new WasmSimulation(source, scenario.seed);
const captures = [];
const seen = new Set();
const empty = { actions: {} };
const frame = (index) => JSON.stringify(scenario.actions[index] || empty);

function compareNative(label, ticks, snapshot) {
  const request = {
    path: 'scenes/main.scene.json',
    seed: scenario.seed,
    ticks,
    actions: scenario.actions.slice(0, ticks),
    assertions: [{ path: '/tick', op: 'eq', value: ticks }],
  };
  const path = resolve(output, `${label}.request.json`);
  record(`${label}.request.json`, request);
  const result = JSON.parse(
    execFileSync(build.native, ['scenario', '--project', project, '--request', path], {
      encoding: 'utf8',
      maxBuffer: 64 * 1024 * 1024,
    }),
  );
  assert.equal(result.ok, true, JSON.stringify(result));
  assert.equal(result.result.passed, true);
  assert.deepEqual(snapshot, result.result.snapshot, `${label}: complete native/Wasm snapshot`);
  record(`${label}.native.json`, result);
}

function checkSave(label, ticks) {
  const original = new WasmSimulation(source, scenario.seed);
  for (let index = 0; index < ticks; index++) original.action_step(1, frame(index));
  const save = original.save_game(`${game} active ${label}`);
  const restored = original.saved_candidate(JSON.stringify(JSON.parse(save)));
  try {
    assert.deepEqual(JSON.parse(restored.state_json()), JSON.parse(original.state_json()));
    for (let offset = 0; offset < 30; offset++) {
      original.action_step(1, frame(ticks + offset));
      restored.action_step(1, frame(ticks + offset));
      assert.deepEqual(JSON.parse(restored.state_json()), JSON.parse(original.state_json()));
      // Browser save transport normalizes JSON number spelling (for example
      // 20.0 in the saved authored drone roster becomes 20). Compare every
      // parsed value exactly; never round floats or discard checkpoint fields.
      assert.deepEqual(
        JSON.parse(restored.checkpoint_json()),
        JSON.parse(original.checkpoint_json()),
      );
    }
    compareNative(`${label}-continued`, ticks + 30, JSON.parse(original.state_json()));
    record(`${label}.save.json`, JSON.parse(save));
  } finally {
    restored.free();
    original.free();
  }
}

try {
  for (let index = 0; index < scenario.ticks; index++) {
    simulation.action_step(1, frame(index));
    const snapshot = JSON.parse(simulation.state_json());
    for (const [label, id] of Object.entries(emitters)) {
      if (seen.has(label)) continue;
      const state = snapshot.scene.entities[id]?.components['engine.particle_state@1'];
      assert.ok(state, `${label} emitter is authored and initialized`);
      if (state.particles.length === 0) continue;
      seen.add(label);
      compareNative(label, index + 1, snapshot);
      checkSave(label, index + 1);
      captures.push({
        label,
        tick: index + 1,
        live: state.particles.length,
        emitted: state.emitted,
      });
    }
  }
  assert.deepEqual(
    [...seen].sort(),
    Object.keys(emitters).sort(),
    'Input-only scenario reaches each effect',
  );
  record('report.json', {
    format: 'game-effects-conformance-v1',
    passed: true,
    game,
    build_id: build.build_id,
    source_hash: build.source_hash,
    scene_sha256: hash(source),
    captures,
    checks: [
      'complete native/Wasm snapshots',
      'JSON-normalized active-effect saves',
      '30-tick uninterrupted/restored snapshots and exact checkpoint JSON values',
      'native continuation snapshots',
    ],
  });
  console.log(JSON.stringify({ passed: true, game, captures, output }, null, 2));
} finally {
  simulation.free();
}
