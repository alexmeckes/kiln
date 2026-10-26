// Compare captured native authored observations using Wasm's no-startup editor.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { pathToFileURL } from 'node:url';
import { checkLayout, uiPolicy } from './ui-checks.mjs';
import { same } from './verify-simulation.mjs';

const args = new Map();
for (let index = 2; index < process.argv.length; index += 2)
  args.set(process.argv[index].replace(/^--/, ''), process.argv[index + 1]);
assert(args.get('web') && args.get('captures'), 'Require --web and --captures');
const web = resolve(args.get('web'));
const { initSync, WasmSimulation } = await import(pathToFileURL(resolve(web, 'pkg/engine_web.js')));
const wasm = readFileSync(resolve(web, 'pkg/engine_web_bg.wasm'));
initSync({ module: wasm });
const captures = JSON.parse(readFileSync(args.get('captures'), 'utf8'));
assert.deepEqual(
  captures.map((capture) => capture.label),
  ['baseline', 'broken', 'repaired'],
);
const cases = [];
for (const capture of captures) {
  const source = readFileSync(capture.source);
  assert.equal(createHash('sha256').update(source).digest('hex'), capture.source_sha256);
  const sim = WasmSimulation.editor(source.toString('utf8'), 17);
  try {
    const before = sim.state_json();
    assert.equal(sim.current_tick(), 0);
    assert.equal(capture.queries.length, 3);
    assert.equal(capture.results.length, capture.queries.length);
    for (const [index, item] of capture.queries.entries()) {
      const query = item.query;
      const expected = capture.results[index];
      assert.equal(expected.document_revision, capture.source_sha256);
      assert.equal(item.document_revision, capture.source_sha256);
      const actual = JSON.parse(
        sim.ui_layout(JSON.stringify({ viewport: query.viewport, scroll: query.scroll })),
      );
      same(expected.layout, actual, `${capture.label}: complete authored layout`);
      assert.deepEqual(query.input, {
        controls: [{ entity: '10000000-0000-4000-8000-000000008100', value: [0.75, 0] }],
      });
      const mapped = JSON.parse(sim.map_ui_input(JSON.stringify(query.input)));
      same(expected.input, mapped, `${capture.label}: complete native/Wasm logical input`);
      assert.deepEqual(
        mapped.actions,
        { aim: -0.75 },
        'Existing left hold lost its action or pressure',
      );
      assert.equal(sim.state_json(), before, 'Authored query changed complete preview state');
      const policy = checkLayout(actual, uiPolicy());
      assert.equal(
        policy.passed,
        capture.label !== 'broken',
        `${capture.label}: unexpected UI policy result`,
      );
      cases.push({
        label: capture.label,
        viewport: query.viewport,
        source_sha256: capture.source_sha256,
        complete_layout_equal: true,
        complete_input_equal: true,
        mapped_input: mapped,
        unchanged_preview_state: true,
        policy,
      });
    }
  } finally {
    sim.free();
  }
}
console.log(
  JSON.stringify(
    {
      passed: true,
      scope: 'authored_ui_without_startup',
      exact_cases: cases.length,
      wasm_sha256: createHash('sha256').update(wasm).digest('hex'),
      cases,
    },
    null,
    2,
  ),
);
