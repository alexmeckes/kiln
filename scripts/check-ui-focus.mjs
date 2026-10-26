// Uses the current SDK fixture executable and matching browser Wasm; never builds.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { initSync, WasmSimulation } from '../web/pkg/engine_web.js';
const root = fileURLToPath(new URL('../', import.meta.url));
const output = resolve(process.argv[2] || 'test-results/ui-focus');
mkdirSync(output, { recursive: false });
const hash = (path) =>
  createHash('sha256')
    .update(readFileSync(resolve(root, path)))
    .digest('hex');
const report = {
  passed: false,
  cases: [],
  native_sha256: hash('target/debug/examples/ui_focus'),
  wasm_sha256: hash('web/pkg/engine_web_bg.wasm'),
  fixture_sha256: hash('examples/ui-focus.scene.json'),
};
let sim;
try {
  const native = JSON.parse(
    execFileSync(resolve(root, 'target/debug/examples/ui_focus'), [], {
      cwd: root,
      encoding: 'utf8',
      timeout: 30000,
      maxBuffer: 16 * 1024 * 1024,
    }),
  );
  assert.equal(native.passed, true);
  writeFileSync(resolve(output, 'native.json'), JSON.stringify(native, null, 2));
  initSync({ module: readFileSync(resolve(root, 'web/pkg/engine_web_bg.wasm')) });
  sim = new WasmSimulation(JSON.stringify(native.scene), 17);
  for (const phase of native.phases) {
    sim.restore_checkpoint(JSON.stringify(phase.checkpoint));
    const layout = JSON.parse(sim.ui_layout(JSON.stringify({ viewport: [800, 600], scroll: {} })));
    assert.deepEqual(layout, phase.layout, phase.name + ': exact layout');
    const focus = JSON.parse(
      sim.ui_focus(
        JSON.stringify({
          report: {
            focus_order: layout.focus_order,
            routing: layout.routing,
            rectangles: Object.fromEntries(
              Object.entries(layout.elements).map(([id, element]) => [id, element.rect]),
            ),
          },
          state: phase.before,
          command: phase.command,
        }),
      ),
    );
    assert.deepEqual(
      focus,
      { focused: phase.focused, state: phase.focus_state },
      phase.name + ': exact shared focus',
    );
    assert.deepEqual(
      JSON.parse(sim.checkpoint_json()),
      phase.checkpoint,
      'Queries preserve checkpoint',
    );
    report.cases.push({ name: phase.name, focused: focus.focused });
  }
  sim.restore_checkpoint(JSON.stringify(native.continuation.before));
  sim.action_step(1, JSON.stringify(native.continuation.input));
  assert.deepEqual(
    JSON.parse(sim.checkpoint_json()),
    native.continuation.after,
    'Exact saved widget continuation',
  );
  report.passed = true;
  report.scope =
    'Exact native/Wasm layout and transient shared focus decisions; modal widget rejection and complete save continuation. Browser/native device input checked separately.';
} catch (error) {
  report.failure = String(error.stack || error);
  process.exitCode = 1;
} finally {
  sim?.free();
  writeFileSync(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
}
console.log(JSON.stringify(report));
