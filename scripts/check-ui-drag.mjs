// No builds: compare the current native oracle and matching browser Wasm.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { execFileSync } from 'node:child_process';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { initSync, WasmSimulation } from '../web/pkg/engine_web.js';
const root = fileURLToPath(new URL('../', import.meta.url));
const output = resolve(process.argv[2] || 'test-results/ui-drag');
mkdirSync(output, { recursive: false });
const hash = (path) =>
  createHash('sha256')
    .update(readFileSync(resolve(root, path)))
    .digest('hex');
const report = {
  passed: false,
  cases: [],
  native_sha256: hash('target/debug/examples/ui_drag'),
  wasm_sha256: hash('web/pkg/engine_web_bg.wasm'),
  fixture_sha256: hash('examples/ui-drag.scene.json'),
};
let sim;
try {
  const native = JSON.parse(
    execFileSync(resolve(root, 'target/debug/examples/ui_drag'), [], {
      cwd: root,
      encoding: 'utf8',
      timeout: 30000,
      maxBuffer: 32 * 1024 * 1024,
    }),
  );
  assert.equal(native.passed, true);
  writeFileSync(resolve(output, 'native.json'), JSON.stringify(native, null, 2));
  initSync({ module: readFileSync(resolve(root, 'web/pkg/engine_web_bg.wasm')) });
  sim = new WasmSimulation(JSON.stringify(native.scene), 17);
  for (const step of native.steps) {
    sim.restore_checkpoint(JSON.stringify(step.before));
    const layout = JSON.parse(sim.ui_layout(JSON.stringify({ viewport: [800, 600], scroll: {} })));
    assert.deepEqual(layout, step.layout, step.name + ': layout');
    const observation = {
      elements: Object.fromEntries(
        Object.entries(layout.elements).map(([id, e]) => [
          id,
          {
            rect: e.rect,
            clip: e.clip,
            z_index: e.z_index,
            visible: e.visible,
            interactive: e.interactive,
            eligible: layout.routing.eligible_controls.includes(id),
            generation: layout.routing.lifetimes[id] ?? 0,
            source: e.drag_source ?? null,
            target: e.drop_target ?? null,
          },
        ]),
      ),
    };
    const actual = JSON.parse(
      sim.ui_drag(
        JSON.stringify({ report: observation, state: step.state_before, command: step.command }),
      ),
    );
    assert.deepEqual(
      actual,
      { state: step.state_after, messages: step.output.messages, events: step.output.events },
      step.name + ': shared recognition',
    );
    assert.deepEqual(
      JSON.parse(sim.checkpoint_json()),
      step.before,
      'Recognition must remain read-only',
    );
    if (actual.messages.length)
      sim.action_step(1, JSON.stringify({ actions: {}, messages: actual.messages }));
    assert.deepEqual(JSON.parse(sim.checkpoint_json()), step.after, step.name + ': complete state');
    report.cases.push({ name: step.name, events: actual.events.map((e) => e.kind) });
  }
  for (const name of ['continuation', 'duplicate']) {
    const sample = native[name];
    sim.restore_checkpoint(JSON.stringify(sample.before));
    sim.action_step(1, JSON.stringify(sample.input));
    assert.deepEqual(
      JSON.parse(sim.checkpoint_json()),
      sample.after,
      name + ': complete checkpoint',
    );
  }
  report.passed = true;
  report.scope =
    'Exact native/Wasm drag recognition, fixed-tick delivery, duplicate rejection and saved semantic continuation. Device capture is transient; physical browser/native checks are separate.';
} catch (error) {
  report.failure = String(error.stack || error);
  process.exitCode = 1;
} finally {
  sim?.free();
  writeFileSync(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
}
console.log(JSON.stringify(report));
