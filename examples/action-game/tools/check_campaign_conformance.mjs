// Compare the real public native scenario with the matching Wasm campaign.
// Saves cross scene boundaries; input tapes contain no direct state mutations.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const project = fileURLToPath(new URL('../', import.meta.url));
const status = JSON.parse(readFileSync(resolve(project, '.engine/build-status.json'), 'utf8'));
assert.equal(status.status, 'ready', 'Build the current Signal Run campaign first');
const invoke = (args) => {
  const envelope = JSON.parse(execFileSync(status.native, args, { maxBuffer: 128 * 1024 * 1024 }));
  assert.equal(envelope.ok, true, JSON.stringify(envelope));
  return envelope.result;
};
const current = invoke(['build-status', '--project', project]);
assert.equal(current.stale, false, 'The selected publication must match current sources');
assert.equal(current.build_id, status.build_id);
const temporary = mkdtempSync(join(tmpdir(), 'signal-campaign-parity-'));
let bundle;
try {
  const requestPath = join(temporary, 'world.json');
  writeFileSync(requestPath, JSON.stringify({ path: 'scenes/hub.scene.json', op: 'bundle' }));
  bundle = invoke(['world', '--project', project, '--request', requestPath]).bundle;
} finally {
  rmSync(temporary, { recursive: true });
}
assert.equal(Object.keys(bundle.scenes).length, 3);
const requestPath = resolve(project, 'tests/campaign.scenario.json');
const request = JSON.parse(readFileSync(requestPath, 'utf8'));
assert.equal(request.mode, 'session');
const native = invoke(['scenario', '--project', project, '--request', requestPath]);
assert.equal(native.passed, true, JSON.stringify(native.assertions));
const { initSync, WasmSimulation } = await import(
  pathToFileURL(resolve(status.web, 'pkg/engine_web.js'))
);
initSync({ module: readFileSync(resolve(status.web, 'pkg/engine_web_bg.wasm')) });
const rigClipCache = new Map();
for (const scene of Object.values(bundle.scenes || {})) {
  for (const entity of Object.values(scene?.entities || {})) {
    const rig = entity?.components?.['engine.rig@1'];
    if (rig && rig.clips == null && typeof rig.clips_asset === 'string') {
      if (!rigClipCache.has(rig.clips_asset)) {
        const bytes = readFileSync(resolve(project, 'assets', `${rig.clips_asset}.rig`));
        assert.equal(createHash('sha256').update(bytes).digest('hex'), rig.clips_asset);
        const asset = JSON.parse(bytes.toString('utf8'));
        assert.equal(asset.format, 'engine-rig-clips');
        assert.equal(asset.version, 1);
        rigClipCache.set(rig.clips_asset, asset.clips);
      }
      rig.clips = rigClipCache.get(rig.clips_asset);
    }
  }
}
const source = JSON.stringify(bundle);
const original = new WasmSimulation(source, request.seed);
let restored = null;
const saves = [];
const seen = new Set();
const step = (simulation, frame) => {
  simulation.action_step(1, JSON.stringify(frame));
  const status = JSON.parse(simulation.session_status_json());
  assert.notEqual(status.phase, 'failed', JSON.stringify(status));
  if (status.phase === 'prepared') {
    const candidate = simulation.take_prepared(status.epoch);
    simulation.activate_prepared(candidate);
  }
};
try {
  for (let tick = 0; tick < request.ticks; tick++) {
    const frame = request.actions[tick] || { actions: {} };
    step(original, frame);
    const state = JSON.parse(original.state_json());
    if (restored) {
      step(restored, frame);
      assert.deepEqual(
        JSON.parse(restored.state_json()),
        state,
        `Save continuation at session tick ${tick + 1}`,
      );
    }
    const sequence = state.transition_sequence;
    const cut = sequence === 2 || sequence === 4 || (sequence === 3 && state.active.tick >= 20);
    if (cut && !seen.has(sequence)) {
      seen.add(sequence);
      if (restored) restored.free();
      restored = new WasmSimulation(source, 99);
      const save = JSON.stringify(JSON.parse(original.save_game(`Campaign boundary ${sequence}`)));
      restored.load_game(save);
      assert.deepEqual(
        JSON.parse(restored.state_json()),
        state,
        `Immediate restore at transition ${sequence}`,
      );
      saves.push({
        transition_sequence: sequence,
        session_tick: state.session_tick,
        active_scene: state.active_scene,
        state_hash: state.state_hash,
      });
    }
  }
  const final = JSON.parse(original.state_json());
  assert.deepEqual(final, native.snapshot, 'Complete native/Wasm campaign state differs');
  assert.equal(final.transition_sequence, 4);
  assert.equal(final.active_scene, bundle.root_scene);
  assert.deepEqual(final.active.resources['signal.progression@1'].clears, {
    district: 1,
    relay_yard: 1,
  });
  assert.equal(saves.length, 3, 'Both return boundaries and mid-yard save must be observed');
  console.log(
    JSON.stringify(
      {
        ok: true,
        project: 'Signal Run campaign',
        build_id: status.build_id,
        checks: [
          'two input-only missions and four scene transitions',
          'complete native/Wasm session snapshot equality',
          'JSON saves after travel and during the second mission',
          'exact continuation through later transitions',
          'portable progression and fresh hub-local state',
        ],
        ticks: request.ticks,
        world_revision: final.world_revision,
        state_hash: final.state_hash,
        saves,
      },
      null,
      2,
    ),
  );
} finally {
  original.free();
  if (restored) restored.free();
}
