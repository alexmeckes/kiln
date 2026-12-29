// Public preparation evidence plus input-only native/Wasm terrain-course replay.
// Every retained request uses the original observed guards. This check never
// publishes an edit; source/projection mutation tests use detached candidates.
import assert from 'node:assert/strict';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { assertLoadedApplicationIdentity } from '../browser/browser-runtime-identity.mjs';
import {
  assertNativeSnapshot,
  loadGamePublication,
  replayContinuation,
  runProofCommand,
} from '../dev/game-conformance.mjs';
import { courierInput, courierReaders } from '../dev/lab-courier.mjs';
import { observationFrame } from '../dev/verification-snapshots.mjs';

const root = fileURLToPath(new URL('../../', import.meta.url));
const project = resolve(root, 'examples/engine-lab');
assert.ok(process.argv[2], 'Use node scripts/verify/check-terrain-course.mjs NEW_OUTPUT_DIRECTORY');
const output = resolve(process.argv[2]);
mkdirSync(dirname(output), { recursive: true });
mkdirSync(output);
const scenePath = 'scenes/terrain.scene.json';
const mapId = '89000000-0000-4000-8000-000000000001';
const seed = 17;
const save = (name, value) =>
  writeFileSync(resolve(output, name), JSON.stringify(value, null, 2) + '\n');
const report = { ok: false, captures: [], live_snapshot_reads: 0 };

try {
  const { build, WasmSimulation } = await loadGamePublication(project);
  save('build-status.json', build);
  report.build_id = build.build_id;

  function operation(command, name, request) {
    const file = `${name}.request.json`;
    save(file, request);
    const { result } = runProofCommand(
      build.native,
      ['--compact-json', command, '--project', project, '--request', resolve(output, file)],
      {
        label: name,
        record(reply) {
          const trace = `${name}.result.json`;
          save(trace, reply?.ok === true ? reply.result : reply);
          return resolve(output, trace);
        },
      },
    );
    return result;
  }

  const source = readFileSync(resolve(project, scenePath), 'utf8');
  const observed = operation('tiles', 'inspect', {
    action: 'inspect',
    scene: scenePath,
    map: mapId,
  });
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
    source,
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

  const candidate = new WasmSimulation(JSON.stringify(prepared.preview.scene), seed);
  try {
    candidate.action_step(5, JSON.stringify({ actions: {} }));
  } finally {
    candidate.free();
  }
  const drifted = structuredClone(prepared.preview.scene);
  const projected = drifted.entities[mapId].components['engine.tilemap@1'].tiles;
  projected[6 + 10 * 32] = 0;
  assert.throws(() => new WasmSimulation(JSON.stringify(drifted), seed), /tiles_projection_drift/);

  const simulation = new WasmSimulation(source, seed);
  const courier = courierReaders(simulation, { animation: true });
  report.courier_observations = Object.fromEntries(
    Object.entries(courier).map(([name, reader]) => [name, reader.stats]),
  );
  const tape = [];
  function liveSnapshot() {
    report.live_snapshot_reads++;
    return JSON.parse(simulation.state_json());
  }

  function capture(label, current) {
    const snapshot = current.snapshot();
    for (const reader of Object.values(courier)) current.check(reader);
    const native = operation('scenario', label, {
      path: scenePath,
      seed,
      ticks: tape.length,
      actions: tape,
      assertions: [{ path: '/tick', op: 'eq', value: tape.length }],
    });
    save(`${label}.wasm.json`, snapshot);
    assertNativeSnapshot(build, native, snapshot, label);
    const phases = [];
    const { trace } = replayContinuation({
      WasmSimulation,
      simulation,
      source,
      seed,
      tape,
      label,
      before: snapshot,
      ticks: 60,
      inputAt: (_, state) => courierInput(courier, (reader) => reader.fromSnapshot(state)),
      onCheckpoints(phase, original, restored) {
        phases.push(phase);
        const suffix = phase === 'saved' ? '' : '.continued';
        const restoredSuffix = phase === 'saved' ? '.restored' : '.restored-continued';
        save(`${label}${suffix}.checkpoint.json`, JSON.parse(original));
        save(`${label}${restoredSuffix}.checkpoint.json`, JSON.parse(restored));
      },
    });
    assert.deepEqual(phases, ['saved', 'continued']);
    assert.equal(trace.length, 60);
    report.captures.push({
      label,
      tick: tape.length,
      state_hash: snapshot.state_hash,
      restored_ticks: trace.length,
    });
  }

  try {
    assertLoadedApplicationIdentity(
      JSON.parse(simulation.catalog_json()).application_identity,
      build,
    );
    let current = observationFrame(liveSnapshot);
    let airborne = false;
    for (let tick = 0; tick < 900; tick++) {
      const frame = courierInput(courier, current.read);
      tape.push(frame);
      simulation.action_step(1, JSON.stringify(frame));
      current = observationFrame(liveSnapshot);
      // A legacy resource fallback can also serve animation and the next input.
      const course = current.read(courier.course);
      if (!airborne && tick > 40 && current.read(courier.animation).clip === 'jump') {
        airborne = true;
        capture('airborne', current);
      }
      if (course.won) break;
    }
    assert.equal(airborne, true);
    const course = current.read(courier.course);
    assert.equal(course.won, true);
    assert.equal(course.deaths, 0);
    assert.equal(course.collected.length, 3);
    capture('complete', current);
    assert.equal(
      readFileSync(resolve(project, scenePath), 'utf8'),
      source,
      'Terrain scene changed',
    );
    report.ticks = tape.length;
    report.deaths = 0;
    report.ok = true;
  } finally {
    simulation.free();
  }
} catch (error) {
  report.error = String(error.stack || error);
  if (error.diagnostic) report.diagnostic = error.diagnostic;
  throw error;
} finally {
  save('report.json', report);
  console.log(JSON.stringify(report, null, 2));
}
