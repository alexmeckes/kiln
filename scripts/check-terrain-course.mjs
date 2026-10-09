// Public preparation evidence plus input-only native/Wasm terrain-course replay.
// Every retained request uses the original observed guards. This check never
// publishes an edit; source/projection mutation tests use detached candidates.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const project = resolve(root, 'examples/engine-lab');
assert.ok(process.argv[2], 'Use node scripts/check-terrain-course.mjs NEW_OUTPUT_DIRECTORY');
const output = resolve(process.argv[2]);
mkdirSync(dirname(output), { recursive: true });
mkdirSync(output);
const scenePath = 'scenes/terrain.scene.json';
const mapId = '89000000-0000-4000-8000-000000000001';
const heroId = '89000000-0000-4000-8000-000000000002';
const save = (name, value) =>
  writeFileSync(resolve(output, name), JSON.stringify(value, null, 2) + '\n');
const report = { ok: false, captures: [] };

function run(executable, args) {
  const envelope = JSON.parse(
    execFileSync(executable, args, { encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 }),
  );
  assert.equal(envelope.ok, true, JSON.stringify(envelope));
  return envelope.result;
}

try {
  const status = run(resolve(root, 'target/debug/engine'), ['build-status', '--project', project]);
  assert.equal(status.status, 'ready');
  assert.equal(status.stale, false, 'Build the current Engine Lab first');
  save('build-status.json', status);
  report.build_id = status.build_id;

  function operation(command, name, request) {
    save(`${name}.request.json`, request);
    const result = run(status.native, [
      command,
      '--project',
      project,
      '--request',
      resolve(output, `${name}.request.json`),
    ]);
    save(`${name}.result.json`, result);
    return result;
  }

  const observed = operation('tiles', 'inspect', {
    action: 'inspect',
    scene: scenePath,
    map: mapId,
  });
  const before = readFileSync(resolve(project, scenePath), 'utf8');
  const prepared = operation('tiles', 'cut', {
    action: 'prepare',
    scene: scenePath,
    map: mapId,
    document_revision: observed.document_revision,
    validation_catalog: observed.validation_catalog,
    edits: [{ op: 'paint', cell: [6, 10], tile: null }],
  });
  assert.equal(
    readFileSync(resolve(project, scenePath), 'utf8'),
    before,
    'Prepare stays read-only',
  );
  const original = observed.maps[0].resolved_cells;
  const resolved = prepared.resolved_cells;
  assert.equal(original.length, 384);
  assert.equal(resolved.length, 384);
  const altered = original.filter((cell, index) => cell.frame !== resolved[index].frame);
  assert.equal(altered.length, 9, 'A central cut changes itself and eight blob neighbors');
  assert.equal(
    original.filter((cell, index) => cell.tile !== resolved[index].tile).length,
    1,
    'Only the requested semantic cell changes',
  );
  const modes = new Set(original.flatMap((cell) => (cell.terrain ? [cell.terrain.mode] : [])));
  assert.deepEqual([...modes].sort(), ['blob', 'cardinal']);
  report.preparation = {
    changed_frames: altered.length,
    changed_source_cells: 1,
    modes: [...modes],
  };

  const { initSync, WasmSimulation } = await import(
    pathToFileURL(resolve(status.web, 'pkg/engine_web.js'))
  );
  initSync({ module: readFileSync(resolve(status.web, 'pkg/engine_web_bg.wasm')) });
  const candidate = new WasmSimulation(JSON.stringify(prepared.preview.scene), 17);
  candidate.action_step(5, JSON.stringify({ actions: {} }));
  candidate.free();
  const drifted = structuredClone(prepared.preview.scene);
  const projected = drifted.entities[mapId].components['engine.tilemap@1'].tiles;
  projected[6 + 10 * 32] = 0;
  assert.throws(() => new WasmSimulation(JSON.stringify(drifted), 17), /tiles_projection_drift/);

  const simulation = new WasmSimulation(before, 17);
  const tape = [];
  const state = () => JSON.parse(simulation.state_json());
  function input(snapshot) {
    const components = snapshot.scene.entities[heroId].components;
    const [x] = components['engine.transform3d@1'].translation;
    const target = [-9, -3.5, 8, 12.5][
      Math.min(snapshot.resources['lab.course_state@1'].collected.length, 3)
    ];
    return {
      actions: {
        'lab.move': x < target - 0.12 ? 1 : x > target + 0.12 ? -1 : 0,
        'lab.jump': Number(
          components['engine.character_motor2d@1'].grounded &&
            ((x > -6.2 && x < -4.8) || (x > 1.1 && x < 3.1)),
        ),
      },
    };
  }

  function capture(label) {
    const snapshot = state();
    const native = operation('scenario', label, {
      path: scenePath,
      seed: 17,
      ticks: tape.length,
      actions: tape,
      assertions: [{ path: '/tick', op: 'eq', value: tape.length }],
    });
    assert.equal(native.passed, true);
    assert.deepEqual(native.snapshot, snapshot, `${label}: complete native/Wasm snapshot`);
    save(`${label}.wasm.json`, snapshot);
    const restored = simulation.saved_candidate(simulation.save_game(label));
    // Replay from startup so the reference has never passed through restore.
    const continuing = new WasmSimulation(before, 17);
    try {
      for (const frame of tape) continuing.action_step(1, JSON.stringify(frame));
      assert.deepEqual(JSON.parse(continuing.state_json()), snapshot);
      assert.deepEqual(
        JSON.parse(restored.checkpoint_json()),
        JSON.parse(simulation.checkpoint_json()),
      );
      save(`${label}.checkpoint.json`, JSON.parse(simulation.checkpoint_json()));
      save(`${label}.restored.checkpoint.json`, JSON.parse(restored.checkpoint_json()));
      for (let tick = 0; tick < 60; tick++) {
        const frame = JSON.stringify(input(JSON.parse(continuing.state_json())));
        continuing.action_step(1, frame);
        restored.action_step(1, frame);
        assert.deepEqual(JSON.parse(restored.state_json()), JSON.parse(continuing.state_json()));
        assert.deepEqual(
          JSON.parse(restored.checkpoint_json()),
          JSON.parse(continuing.checkpoint_json()),
        );
      }
      save(`${label}.continued.checkpoint.json`, JSON.parse(continuing.checkpoint_json()));
      save(`${label}.restored-continued.checkpoint.json`, JSON.parse(restored.checkpoint_json()));
    } finally {
      restored.free();
      continuing.free();
    }
    report.captures.push({
      label,
      tick: tape.length,
      state_hash: snapshot.state_hash,
      restored_ticks: 60,
    });
  }

  try {
    let airborne = false;
    for (let tick = 0; tick < 900; tick++) {
      const frame = input(state());
      tape.push(frame);
      simulation.action_step(1, JSON.stringify(frame));
      const snapshot = state();
      if (
        !airborne &&
        tick > 40 &&
        snapshot.scene.entities[heroId].components['engine.sprite_animation_state@1'].clip ===
          'jump'
      ) {
        airborne = true;
        capture('airborne');
      }
      if (snapshot.resources['lab.course_state@1'].won) break;
    }
    assert.equal(airborne, true);
    assert.equal(state().resources['lab.course_state@1'].won, true);
    assert.equal(state().resources['lab.course_state@1'].deaths, 0);
    assert.equal(state().resources['lab.course_state@1'].collected.length, 3);
    capture('complete');
    report.ticks = tape.length;
    report.deaths = 0;
    report.ok = true;
  } finally {
    simulation.free();
  }
} catch (error) {
  report.error = String(error.stack || error);
  throw error;
} finally {
  save('report.json', report);
  console.log(JSON.stringify(report, null, 2));
}
