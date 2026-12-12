// Single-scene game probes share publication, replay and save checks.
// Their action tapes and expected components belong in the callers.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { argumentsMap } from './performance-browser.mjs';
import { assertLoadedApplicationIdentity } from './browser-runtime-identity.mjs';
import { componentReader, snapshotWriter } from './verification-snapshots.mjs';

const root = fileURLToPath(new URL('../', import.meta.url));
const hash = (bytes) => createHash('sha256').update(bytes).digest('hex');

export async function loadGamePublication(project) {
  const envelope = JSON.parse(
    execFileSync(resolve(root, 'target/debug/engine'), ['build-status', '--project', project], {
      encoding: 'utf8',
      maxBuffer: 4 * 1024 * 1024,
    }),
  );
  assert.equal(envelope.ok, true);
  const build = envelope.result;
  assert.equal(build.status, 'ready');
  assert.equal(build.stale, false, 'Rebuild the project before checking conformance');
  const wasm = readFileSync(resolve(build.web, 'pkg/engine_web_bg.wasm'));
  assert.equal(hash(readFileSync(build.native)), build.provenance.payloads.native);
  assert.equal(hash(wasm), build.provenance.payloads.wasm);
  const { initSync, WasmSimulation } = await import(
    pathToFileURL(resolve(build.web, 'pkg/engine_web.js'))
  );
  initSync({ module: wasm });
  return { build, WasmSimulation };
}

// Compare each uninterrupted tick with a separate restored candidate. Reload
// the original at the end so the next authored input continues the original tape.
export function verifyContinuation(simulation, label, ticks, actionsAt = () => ({})) {
  const saved = simulation.save_game(label);
  const before = JSON.parse(simulation.state_json());
  const checkpoint = simulation.checkpoint_json();
  const restored = simulation.saved_candidate(saved);
  const trace = [];
  try {
    assert.deepEqual(JSON.parse(restored.state_json()), before);
    assert.equal(restored.checkpoint_json(), checkpoint);
    let continued = before;
    for (let tick = 0; tick < ticks; tick++) {
      const input = JSON.stringify({ actions: actionsAt(tick) });
      simulation.action_step(1, input);
      restored.action_step(1, input);
      continued = JSON.parse(simulation.state_json());
      assert.deepEqual(
        JSON.parse(restored.state_json()),
        continued,
        `${label}: complete restored state at ${tick}`,
      );
      assert.equal(
        restored.checkpoint_json(),
        simulation.checkpoint_json(),
        `${label}: checkpoint bytes at ${tick}`,
      );
      trace.push({ tick: continued.tick, state_hash: continued.state_hash });
    }
    simulation.load_game(saved);
    assert.deepEqual(JSON.parse(simulation.state_json()), before);
    assert.equal(simulation.checkpoint_json(), checkpoint);
    return { saved_state: before, continued_state: continued, trace };
  } finally {
    restored.free();
  }
}

export async function runSceneCheck({ format, scene, scope }, exercise) {
  const options = argumentsMap();
  const snapshots = snapshotWriter(options);
  assert.ok(
    options.has('output'),
    'Use --output NEW_DIRECTORY [--project ROOT] [--gzip-snapshots]',
  );
  const project = resolve(String(options.get('project') || resolve(root, 'examples/action-game')));
  const output = resolve(String(options.get('output')));
  mkdirSync(dirname(output), { recursive: true });
  mkdirSync(output, { recursive: false });
  function save(name, data) {
    const path = resolve(output, name);
    writeFileSync(path, JSON.stringify(data, null, 2) + '\n');
    return path;
  }

  const { build, WasmSimulation } = await loadGamePublication(project);
  const sourcePath = resolve(project, scene);
  const source = readFileSync(sourcePath, 'utf8');
  const tape = [];
  const readers = [];
  const report = {
    format,
    started_at: new Date().toISOString(),
    passed: false,
    build_id: build.build_id,
    source_hash: build.source_hash,
    scene_sha256: hash(source),
    seed: 17,
    scope,
    snapshot_storage: snapshots.stats,
    component_observations: {},
    comparisons: [],
    saves: [],
  };
  const simulation = new WasmSimulation(source, report.seed);
  function component(entity, name) {
    const reader = componentReader(simulation, entity, name);
    readers.push(reader);
    const path = `/scene/entities/${entity}/components/${name}`;
    report.component_observations[path] = reader.stats;
    return { ...reader, path };
  }
  function step(actions = {}) {
    const frame = { actions };
    simulation.action_step(1, JSON.stringify(frame));
    tape.push(frame);
  }
  function advance(ticks, actions = {}) {
    for (let tick = 0; tick < ticks; tick++) step(actions);
  }
  function until(reader, predicate, label, limit) {
    let value;
    for (let tick = 0; tick < limit; tick++) {
      step();
      value = reader.read();
      if (predicate(value)) return;
    }
    throw new Error(`Timed out awaiting ${label} at tick ${tape.length}: ${JSON.stringify(value)}`);
  }
  function restart() {
    simulation.load_scene(source);
    tape.length = 0;
  }
  function compare(label, reader, field, expected) {
    const snapshot = JSON.parse(simulation.state_json());
    for (const observed of readers) observed.check(snapshot);
    const value = reader.fromSnapshot(snapshot);
    assert.equal(value[field], expected);
    const requestPath = save(`${label}.request.json`, {
      path: scene,
      ticks: tape.length,
      seed: report.seed,
      actions: tape,
      assertions: [{ path: reader.path + '/' + field, op: 'eq', value: expected }],
    });
    const response = JSON.parse(
      execFileSync(build.native, ['scenario', '--project', project, '--request', requestPath], {
        encoding: 'utf8',
        timeout: 120000,
        maxBuffer: 64 * 1024 * 1024,
      }),
    );
    const native = snapshots.write(resolve(output, `${label}.native.json`), response);
    const wasm = snapshots.write(resolve(output, `${label}.wasm.json`), snapshot);
    if (response.ok !== true) assert.fail(JSON.stringify(response));
    assert.equal(response.result.passed, true, JSON.stringify(response.result.assertions));
    assert.deepEqual(
      snapshot,
      response.result.snapshot,
      `${label}: complete native/Wasm snapshot differs`,
    );
    report.comparisons.push({
      label,
      native,
      wasm,
      [field]: expected,
      tick: snapshot.tick,
      state_hash: snapshot.state_hash,
    });
    save('report.json', report);
    return value;
  }
  function saveContinuation(label, ticks, actionsAt) {
    const evidence = verifyContinuation(simulation, label, ticks, actionsAt);
    const path = snapshots.write(resolve(output, `${label}.save.json`), evidence);
    report.saves.push({
      label,
      path,
      tick: evidence.saved_state.tick,
      continuation_ticks: evidence.trace.length,
    });
  }
  try {
    assertLoadedApplicationIdentity(
      JSON.parse(simulation.catalog_json()).application_identity,
      build,
    );
    exercise({ component, step, advance, until, restart, compare, saveContinuation });
    assert.equal(
      hash(readFileSync(sourcePath)),
      report.scene_sha256,
      'Authored source changed during acceptance',
    );
    report.passed = true;
  } catch (error) {
    report.failure = String(error.stack || error);
  } finally {
    simulation.free();
    report.completed_at = new Date().toISOString();
    save('report.json', report);
  }
  console.log(
    JSON.stringify(
      {
        passed: report.passed,
        report: resolve(output, 'report.json'),
        comparisons: report.comparisons.length,
        saves: report.saves.length,
      },
      null,
      2,
    ),
  );
  if (!report.passed) process.exitCode = 1;
}
