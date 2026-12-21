// Exact shared Rust layout/input observations, independent of DOM rendering.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { resolve } from 'node:path';
import { initSync, WasmSimulation } from '../../web/pkg/engine_web.js';

const root = fileURLToPath(new URL('../../', import.meta.url));
const scenePath = 'examples/ui.scene.json';
const bytes = readFileSync(resolve(root, scenePath));
const source = JSON.parse(bytes);
const id = (number) => `41000000-0000-4000-8000-${String(number).padStart(12, '0')}`;
const scratch = resolve(root, '.engine/scratch/ui-conformance');
mkdirSync(scratch, { recursive: true });
initSync({ module: readFileSync(resolve(root, 'web/pkg/engine_web_bg.wasm')) });
const sim = new WasmSimulation(bytes.toString(), 17);
const before = sim.state_json();
const sourceHash = createHash('sha256').update(bytes).digest('hex');
const cases = [];
const inputs = [
  { controls: [] },
  {
    controls: [
      { entity: id(41), value: [0.37, 0.71] },
      { entity: id(42), value: [1, 0] },
    ],
  },
  { controls: [{ entity: id(41), value: [-0.91, -0.63] }] },
  { controls: [{ entity: id(41), value: [0.01, 0.02] }] },
];
try {
  for (const viewport of [
    [1280, 800],
    [320, 568],
    [740, 390],
    [375.5, 667.25],
  ]) {
    for (const requestedScroll of [0, 79.5, 100000]) {
      const query = { viewport, scroll: { [id(10)]: [0, requestedScroll] } };
      for (const input of inputs) {
        const requestPath = resolve(scratch, 'query.json');
        writeFileSync(requestPath, JSON.stringify({ scene: scenePath, ...query, input }));
        const native = JSON.parse(
          execFileSync(
            resolve(root, 'target/debug/engine'),
            ['ui-layout', '--project', root, '--request', requestPath],
            { cwd: root, timeout: 30000, maxBuffer: 4 * 1024 * 1024 },
          ),
        );
        assert.equal(native.ok, true);
        assert.equal(native.result.scope, 'authored_ui_without_startup');
        const actual = JSON.parse(sim.ui_layout(JSON.stringify(query)));
        const mapped = JSON.parse(sim.map_ui_input(JSON.stringify(input)));
        assert.deepEqual(actual, native.result.layout, 'Complete native/Wasm layout mismatch');
        assert.deepEqual(
          mapped,
          native.result.input,
          'Complete native/Wasm virtual input mismatch',
        );
        assert.equal(
          sim.state_json(),
          before,
          'Read-only UI queries mutated complete runtime state',
        );
        const list = actual.elements[id(10)];
        assert.ok(list.scroll[1] >= 0 && list.scroll[1] <= requestedScroll);
        assert.ok(actual.elements[id(41)].rect[2] >= 44);
        assert.ok(actual.elements[id(42)].rect[3] >= 32);
        assert.ok(actual.focus_order.includes(id(42)), 'Hold remains focusable');
        assert.ok(!actual.focus_order.includes(id(41)), 'Stick is not a focus target');
        if (requestedScroll === 100000) {
          assert.ok(list.scroll[1] > 0, 'Overflowing list must scroll');
          assert.equal(actual.elements[id(27)].visible, true, 'Last command is reachable');
          assert.equal(
            actual.elements[id(20)].visible,
            false,
            'First command clips after scrolling',
          );
        }
        if (input === inputs[1]) {
          assert.ok(mapped.actions.move_x > 0 && mapped.actions.move_z < 0);
          assert.equal(mapped.actions.dash, 1);
        }
        if (input === inputs[3]) {
          assert.equal(mapped.actions.move_x, 0);
          assert.equal(mapped.actions.move_z, 0);
        }
        cases.push({
          viewport,
          requested_scroll: requestedScroll,
          input,
          resolved_scroll: list.scroll,
          focus_count: actual.focus_order.length,
          diagnostics: actual.diagnostics.map((d) => d.code),
        });
      }
    }
  }
  assert.throws(() => sim.ui_layout(JSON.stringify({ viewport: [0, 568] })));
  assert.throws(() =>
    sim.map_ui_input(
      JSON.stringify({
        controls: [
          { entity: id(42), value: [1, 0] },
          { entity: id(42), value: [1, 0] },
        ],
      }),
    ),
  );
  assert.equal(sim.state_json(), before, 'Rejected observations mutated complete state');
  assert.equal(
    createHash('sha256')
      .update(readFileSync(resolve(root, scenePath)))
      .digest('hex'),
    sourceHash,
  );
  console.log(
    JSON.stringify(
      {
        passed: true,
        scene: source.id,
        scene_sha256: sourceHash,
        exact_cases: cases.length,
        unchanged_runtime: true,
        cases,
      },
      null,
      2,
    ),
  );
} finally {
  sim.free();
}
