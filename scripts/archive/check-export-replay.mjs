// Compare complete authoritative snapshots across two retained exports. Timings
// here are deliberately not performance evidence: observation is exhaustive.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFile, writeFile, mkdir } from 'node:fs/promises';
import { join, resolve, dirname } from 'node:path';
import { pathToFileURL } from 'node:url';
import { isDeepStrictEqual } from 'node:util';
import { argumentsMap } from './performance-browser.mjs';

const options = argumentsMap();
for (const name of ['before', 'after', 'scenario', 'output'])
  assert(options.has(name), `Required --${name}`);
const output = resolve(String(options.get('output')));
await mkdir(dirname(output), { recursive: true });
// Reserve evidence before work so a failed comparison cannot overwrite a run.
await writeFile(output, '{}\n', { flag: 'wx' });
const sha = (bytes) => createHash('sha256').update(bytes).digest('hex');
const requestBytes = await readFile(resolve(String(options.get('scenario'))));
const request = JSON.parse(requestBytes);
assert(Number.isInteger(request.ticks) && request.ticks > 0 && request.ticks <= 10000);
assert.equal(request.mode, 'session');
assert.equal(request.actions.length, request.ticks);
const report = {
  format: 'engine-export-replay-comparison-v1',
  passed: false,
  scope:
    'Complete per-tick snapshot equality; no fields removed or numeric tolerances. No cross-build save migration or performance claim.',
  workload_sha256: sha(requestBytes),
  harness_sha256: sha(await readFile(new URL(import.meta.url))),
  compared_ticks: 0,
  serialization_differences: 0,
};
const owners = [];
const stateDigest = createHash('sha256');
async function load(name) {
  const directory = resolve(String(options.get(name)));
  const manifestBytes = await readFile(join(directory, 'export-manifest.json'));
  const manifest = JSON.parse(manifestBytes);
  assert.equal(manifest.package_kind, 'standalone_player');
  assert.equal(manifest.entry_kind, 'world');
  const payload = async (path) => {
    const entry = manifest.payloads.find((entry) => entry.path === path);
    assert(entry, `Manifest is missing ${path}`);
    const bytes = await readFile(join(directory, path));
    assert.equal(bytes.length, entry.bytes, `${name}/${path} size differs`);
    assert.equal(sha(bytes), entry.sha256, `${name}/${path} hash differs`);
    return bytes;
  };
  const source = await payload(manifest.entry_world);
  const wasm = await payload('pkg/engine_web_bg.wasm');
  const bindingsBytes = await payload('pkg/engine_web.js');
  const bindings = await import(pathToFileURL(join(directory, 'pkg/engine_web.js')));
  bindings.initSync({ module: wasm });
  const simulation = new bindings.WasmSimulation(source.toString(), request.seed);
  owners.push(simulation);
  report[name] = {
    directory,
    build_id: manifest.application_build.build_id,
    manifest_sha256: sha(manifestBytes),
    wasm_sha256: sha(wasm),
    bindings_sha256: sha(bindingsBytes),
    world_sha256: sha(source),
  };
  return { source: JSON.parse(source), simulation };
}
function step(simulation, input) {
  simulation.action_step(1, JSON.stringify(input));
  const status = JSON.parse(simulation.session_status_json());
  assert.notEqual(status.phase, 'failed', JSON.stringify(status));
  if (status.phase === 'prepared')
    simulation.activate_prepared(simulation.take_prepared(status.epoch));
}
async function compare(before, after, tick) {
  const expected = before.state_json();
  const actual = after.state_json();
  if (expected !== actual) {
    report.serialization_differences++;
    if (!isDeepStrictEqual(JSON.parse(expected), JSON.parse(actual))) {
      const stem = output.replace(/\.json$/, '');
      await writeFile(`${stem}-tick${tick}-before.json`, expected, { flag: 'wx' });
      await writeFile(`${stem}-tick${tick}-after.json`, actual, { flag: 'wx' });
      throw new Error(`Complete snapshot mismatch at tick ${tick}; both states retained`);
    }
  }
  stateDigest.update(String(tick)).update('\n').update(expected).update('\n');
  report.compared_ticks = tick;
}
try {
  const before = await load('before');
  const after = await load('after');
  assert.deepEqual(after.source, before.source, 'Exports must contain the same complete world');
  await compare(before.simulation, after.simulation, 0);
  for (let tick = 0; tick < request.ticks; tick++) {
    const input = request.actions[tick];
    step(before.simulation, input);
    step(after.simulation, input);
    await compare(before.simulation, after.simulation, tick + 1);
  }
  report.complete_reference_states_sha256 = stateDigest.digest('hex');
  report.passed = true;
} catch (error) {
  report.error = String(error);
  process.exitCode = 1;
} finally {
  for (const simulation of owners) simulation.free();
  await writeFile(output, JSON.stringify(report, null, 2) + '\n');
}
console.log(JSON.stringify(report, null, 2));
