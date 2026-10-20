// Reuse the bundled arena as a small input-wiring fixture. No game crate/cache.
import assert from 'node:assert/strict';
import { readFile, writeFile, mkdir } from 'node:fs/promises';
import { execFileSync } from 'node:child_process';
import { resolve, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { replayCase, same } from './verify-simulation.mjs';
const root = fileURLToPath(new URL('../', import.meta.url));
const output = resolve(process.argv[2] ?? 'test-results/device-scenarios');
await mkdir(output, { recursive: false });
const project = join(output, 'project');
await mkdir(project);
const scene = JSON.parse(await readFile(join(root, 'examples/arena.scene.json'), 'utf8'));
const player = Object.values(scene.entities).find((e) => e.components['game.player@1']);
assert(player);
player.components['engine.input_map@1'] = {
  bindings: [
    { kind: 'keyboard', code: 'KeyD', action: 'move_x', value: 1 },
    {
      kind: 'pointer_plane_axis',
      axis: 'z',
      normal: [0, 1, 0],
      offset: 0,
      action: 'move_z',
      min: -10,
      max: 10,
    },
    { kind: 'mouse_axis', axis: 'wheel', action: 'dash', sensitivity: 1 / 24 },
  ],
};
await writeFile(join(project, 'scene.json'), JSON.stringify(scene));
const request = {
  path: 'scene.json',
  ticks: 8,
  checkpoint_at: 3,
  seed: 1,
  device_inputs: [
    {
      sample: {
        keys: ['KeyD'],
        wheel: 24,
        pointer_ray: { origin: [0, 10, 5], direction: [0, -1, 0] },
      },
      hold: 4,
    },
  ],
  assertions: [{ path: '/tick', op: 'eq', value: 8 }],
};
async function execute(name, value, operation = 'scenario') {
  const path = join(output, name + '-request.json');
  await writeFile(path, JSON.stringify(value));
  const text = execFileSync(
    join(root, 'target/debug/engine'),
    [operation, '--project', project, '--request', path],
    { encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 },
  );
  const result = JSON.parse(text);
  await writeFile(join(output, name + '.json'), text);
  assert.equal(result.ok, true);
  assert.equal(result.result.passed, true);
  return result.result;
}
const report = { passed: false };
try {
  const native = await execute('device', request);
  const logical = await execute('logical', {
    ...request,
    device_inputs: undefined,
    actions: [
      { actions: { move_x: 1, move_z: 0.5, dash: 1 } },
      { actions: { move_x: 1, move_z: 0.5, dash: 0 }, hold: 3 },
    ],
  });
  same(logical.snapshot, native.snapshot, 'logical-device');
  const profiled = await execute(
    'profile',
    { scenario: request, runs: 1, warmup_runs: 0 },
    'profile',
  );
  assert.equal(profiled.passed, true);
  const bindings = await import(pathToFileURL(join(root, 'web/pkg/engine_web.js')));
  bindings.initSync({ module: await readFile(join(root, 'web/pkg/engine_web_bg.wasm')) });
  const artifacts = [];
  report.device = replayCase(
    bindings.WasmSimulation,
    JSON.stringify(scene),
    request,
    native,
    (name, value) => artifacts.push([name, value]),
  );
  // Also exercise the existing logical hold syntax in the actual Wasm verifier.
  report.logical = replayCase(
    bindings.WasmSimulation,
    JSON.stringify(scene),
    {
      ...request,
      device_inputs: undefined,
      actions: [
        { actions: { move_x: 1, move_z: 0.5, dash: 1 } },
        { actions: { move_x: 1, move_z: 0.5, dash: 0 }, hold: 3 },
      ],
    },
    logical,
    () => {},
  );
  for (const [name, value] of artifacts)
    await writeFile(join(output, name + '.json'), JSON.stringify(value));
  report.passed = true;
} finally {
  await writeFile(join(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
}
console.log(JSON.stringify({ passed: report.passed, report: join(output, 'report.json') }));
