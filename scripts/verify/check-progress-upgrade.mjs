// Exact native/Wasm oracle for check-progress-upgrade.py. No browser rendering is
// claimed here; device admission and IndexedDB have separate browser checks.
import assert from 'node:assert/strict';
import { readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { hydrateRigClips } from '../dev/rig-clips.mjs';

const config = JSON.parse(readFileSync(process.argv[2], 'utf8'));
const bindings = await import(pathToFileURL(resolve(config.web, 'pkg/engine_web.js')));
bindings.initSync({ module: readFileSync(resolve(config.web, 'pkg/engine_web_bg.wasm')) });
// Match native and player startup, including the copy used for the missing
// checkpoint probe. The authored world references external rig clips by ID.
hydrateRigClips(config.source, resolve(config.output, 'project/assets'));
const source = JSON.stringify(config.source);
const owner = new bindings.WasmSimulation(source, config.scenario.seed);
const report = { passed: true, checks: [] };
const check = (message) => report.checks.push(message);

function step(simulation, input = { actions: {} }) {
  simulation.action_step(1, JSON.stringify(input));
  const status = JSON.parse(simulation.session_status_json());
  assert.notEqual(status.phase, 'failed', JSON.stringify(status));
  if (status.phase === 'prepared') {
    simulation.activate_prepared(simulation.take_prepared(status.epoch));
  }
}

try {
  if (config.mode === 'capture') {
    for (let tick = 0; tick < config.scenario.ticks; tick++) {
      step(owner, config.scenario.actions[tick]);
    }
    const save = JSON.parse(owner.save_progress('Upgrade fixture'));
    assert.deepEqual(save, JSON.parse(config.native.save_json));
    assert.equal(JSON.parse(owner.state_json()).state_hash, config.native.state_hash);
    assert.equal(save.schema_version, 1);
    if (save.game_id === 'games.signal-run') {
      assert.deepEqual(save.data.completed, ['district', 'relay_yard']);
    } else {
      assert.equal(save.data.missions_completed, 3);
    }
    writeFileSync(
      resolve(config.output, 'release-a-checkpoint.json'),
      owner.save_game('Release A checkpoint'),
    );
    check('Complete release-A scenario matches native state and durable capture exactly');
  } else {
    const before = owner.state_json();
    const preparation = JSON.parse(owner.prepare_progress(config.save_json));
    assert.deepEqual(preparation, config.preparation);
    assert.equal(owner.state_json(), before, 'Preparation mutated its owner');
    const checkpoint = readFileSync(resolve(config.output, 'release-a-checkpoint.json'), 'utf8');
    assert.throws(
      () => owner.saved_candidate(checkpoint),
      /catalog|compatible|identity|different|revision|fingerprint/i,
    );
    assert.equal(owner.state_json(), before, 'Rejected full checkpoint mutated current game');
    check('Release-A exact checkpoint rejected without weakening its compatibility rules');

    const damaged = JSON.parse(config.save_json);
    damaged.label = 'Corrupted after checksum';
    assert.throws(() => owner.prepare_progress(JSON.stringify(damaged)), /checksum/);
    assert.throws(
      () => owner.progress_candidate(config.save_json, '0'.repeat(64)),
      /progress_preparation_conflict/,
    );
    assert.equal(owner.state_json(), before);
    check('Corrupt data and unreviewed preparation cannot change current state');

    const candidate = owner.progress_candidate(config.save_json, preparation.preparation_hash);
    try {
      assert.equal(
        JSON.parse(candidate.state_json()).tick ?? JSON.parse(candidate.state_json()).session_tick,
        0,
      );
      for (let tick = 0; tick < config.native.requested_ticks; tick++) step(candidate);
      assert.deepEqual(
        JSON.parse(candidate.save_progress('Upgrade fixture')),
        JSON.parse(config.native.save_json),
      );
      assert.equal(JSON.parse(candidate.state_json()).state_hash, config.native.state_hash);
      assert.equal(owner.state_json(), before, 'Candidate admission mutated its owner');
      check('Migration receipt, typed reconstruction and continued state match native exactly');
    } finally {
      candidate.free();
    }

    const missing = structuredClone(config.source);
    if (preparation.game_id === 'games.lumen-tactics') {
      const campaign =
        missing.entities['20000000-0000-4000-8000-000000000001'].components['tactics.campaign@1'];
      const destination = campaign.levels.find((level) => level.id === preparation.data.checkpoint);
      assert(destination, 'Fixture must contain the saved checkpoint before removal');
      destination.id = '21000000-0000-4000-8000-999999999999';
    } else {
      const scenes = missing.scenes ? Object.values(missing.scenes) : [missing];
      let removed = false;
      for (const scene of scenes) {
        for (const entity of Object.values(scene.entities)) {
          if (entity.components['signal.campaign@1']?.role === 'hub') {
            delete entity.components['signal.campaign@1'];
            removed = true;
          }
        }
      }
      assert(removed, 'Fixture must have dispatch before removal');
    }
    const changed = new bindings.WasmSimulation(JSON.stringify(missing), config.scenario.seed);
    try {
      const untouched = changed.state_json();
      const reviewed = JSON.parse(changed.prepare_progress(config.save_json));
      assert.throws(
        () => changed.progress_candidate(config.save_json, reviewed.preparation_hash),
        /checkpoint.*unavailable|dispatch.*unavailable/i,
      );
      assert.equal(changed.state_json(), untouched);
      check('Removed game checkpoint fails startup without replacing the active runtime');
    } finally {
      changed.free();
    }
  }
  console.log(JSON.stringify(report));
} finally {
  owner.free();
}
