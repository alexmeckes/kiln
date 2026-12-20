// Reuses the current SDK CLI/Wasm pair; never builds a game or private cache.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { initSync, WasmSimulation } from '../web/pkg/engine_web.js';

const root = fileURLToPath(new URL('../', import.meta.url));
const fixturePath = 'examples/ui-intrinsic.scene.json';
const fixtureSource = readFileSync(resolve(root, fixturePath), 'utf8');
const output = resolve(process.argv[2] || 'test-results/ui-intrinsic');
mkdirSync(output, { recursive: false });
// A manifest-free fixture uses the bundled application without a Cargo project.
const project = resolve(output, 'project');
const report = { passed: false, cases: [] };
let sim;
let restored;
try {
  mkdirSync(project);
  mkdirSync(resolve(project, 'prefabs'));
  mkdirSync(resolve(project, 'assets'));
  writeFileSync(resolve(project, 'source.scene.json'), fixtureSource);
  writeFileSync(
    resolve(project, 'instance.scene.json'),
    JSON.stringify({
      schema_version: 1,
      id: '42000000-0000-4000-8000-000000000099',
      label: 'Public intrinsic prefab instance',
      entities: {},
    }),
  );
  const originalId = (n) => `42000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
  const call = (args) => {
    const envelope = JSON.parse(
      execFileSync(resolve(root, 'target/debug/engine'), args, {
        cwd: root,
        timeout: 30000,
        maxBuffer: 8 * 1024 * 1024,
      }),
    );
    assert.equal(envelope.ok, true, JSON.stringify(envelope));
    return envelope.result;
  };
  const inspect = (scene) => call(['inspect', scene, '--project', project]);
  const prefab = (operation, payload) => {
    const path = resolve(output, `${operation}-request.json`);
    writeFileSync(path, JSON.stringify(payload));
    return call(['prefab', operation, '--project', project, '--request', path]);
  };
  const captureRequest = {
    request_id: 'intrinsic-capture',
    path: 'prefabs/intrinsic.prefab.json',
    expected_revision: null,
    scene: 'source.scene.json',
    expected_scene_revision: inspect('source.scene.json').document_revision,
    entity_ids: [originalId(1)],
    hierarchy: 'ui',
    template_id: '42000000-0000-4000-8000-000000000090',
    label: 'Intrinsic UI subtree',
  };
  const capture = prefab('capture', captureRequest);
  assert.equal(
    Object.keys(capture.template.entities).length,
    15,
    'Entire UI subtree plus transform-descendant locale catalog',
  );
  assert.deepEqual(prefab('capture', captureRequest), capture, 'Capture retry is idempotent');
  const instanceRequest = {
    request_id: 'intrinsic-instance',
    scene: 'instance.scene.json',
    expected_revision: inspect('instance.scene.json').document_revision,
    source: 'prefabs/intrinsic.prefab.json',
    instance: {
      id: '42000000-0000-4000-8000-000000000091',
      template_id: captureRequest.template_id,
    },
  };
  const instance = prefab('instantiate', instanceRequest);
  assert.deepEqual(
    prefab('instantiate', instanceRequest),
    instance,
    'Instantiation retry is idempotent',
  );
  const mapping = instance.prefab.entity_map;
  const id = (n) => {
    assert.ok(mapping[originalId(n)], `Missing remapped fixture ID ${n}`);
    return mapping[originalId(n)];
  };
  const scene = 'instance.scene.json';
  const source = readFileSync(resolve(project, scene), 'utf8');
  const emitted = JSON.parse(source);
  assert.equal(emitted.entities[id(3)].components['engine.ui_localized@1'].catalog, id(20));
  assert.equal(emitted.entities[id(4)].components['engine.ui_layout@1'].parent, id(2));
  assert.equal(
    readFileSync(resolve(project, 'source.scene.json'), 'utf8'),
    fixtureSource,
    'Prefab operations preserve the original fixture',
  );
  initSync({ module: readFileSync(resolve(root, 'web/pkg/engine_web_bg.wasm')) });
  sim = new WasmSimulation(source, 17);
  const checkpoint = sim.checkpoint_json();
  const state = sim.state_json();
  restored = WasmSimulation.from_checkpoint(source, checkpoint);
  Object.assign(report, {
    scene: resolve(project, scene),
    prefab: { capture, instance, entity_map: mapping, source_unchanged: true },
    scene_sha256: createHash('sha256').update(source).digest('hex'),
    scope:
      'Exact native/Wasm authored/live intrinsic layout, hidden-space retention, clipping and scroll; complete checkpoint restore. Browser paint is a separate check.',
  });
  for (const viewport of [
    [1280, 800],
    [320, 568],
    [740, 390],
    [375.5, 667.25],
  ]) {
    for (const offset of [0, 79.5, 100000]) {
      const query = { viewport, scroll: { [id(1)]: [0, offset] } };
      const request = resolve(output, 'query.json');
      writeFileSync(request, JSON.stringify({ scene, ...query }));
      const native = JSON.parse(
        execFileSync(
          resolve(root, 'target/debug/engine'),
          ['ui-layout', '--project', project, '--request', request],
          { cwd: root, timeout: 30000, maxBuffer: 8 * 1024 * 1024 },
        ),
      );
      assert.equal(native.ok, true);
      assert.equal(native.result.scope, 'authored_ui_without_startup');
      const layout = JSON.parse(sim.ui_layout(JSON.stringify(query)));
      assert.deepEqual(layout, native.result.layout, 'Complete native/Wasm layout');
      assert.deepEqual(
        JSON.parse(restored.ui_layout(JSON.stringify(query))),
        layout,
        'Restored layout',
      );
      const elements = layout.elements;
      assert.equal(elements[id(7)].visible, false);
      assert.ok(elements[id(7)].rect[3] > 0, 'Hidden text retains measured height');
      assert.ok(
        elements[id(8)].rect[1] >= elements[id(7)].rect[1] + elements[id(7)].rect[3],
        'Following child reserves hidden space',
      );
      assert.ok(
        elements[id(2)].rect[3] > elements[id(3)].rect[3],
        'Auto column measures descendants',
      );
      assert.ok(
        elements[id(4)].rect[2] > elements[id(5)].rect[2],
        'Auto row measures both children',
      );
      if (offset === 100000) {
        assert.ok(elements[id(1)].scroll[1] > 0, 'Intrinsic descendants overflow');
        assert.equal(elements[id(14)].visible, true, 'Last row reachable');
      }
      assert.equal(sim.state_json(), state, 'Queries preserve full state');
      assert.equal(sim.checkpoint_json(), checkpoint, 'Queries preserve full checkpoint');
      report.cases.push({ viewport, offset, layout });
    }
  }
  assert.equal(restored.checkpoint_json(), checkpoint);
  const query = JSON.stringify({ viewport: [320, 568], scroll: {} });
  const initialLocalized = JSON.parse(sim.ui_layout(query));
  assert.equal(initialLocalized.elements[id(3)].localization.selected, 'de');
  sim.action_step(
    1,
    JSON.stringify({
      actions: {},
      messages: [
        {
          channel: 'engine.ui.locale@1',
          entity: id(20),
          payload: { expected_revision: 0, selected: 'fr' },
        },
      ],
    }),
  );
  const translated = JSON.parse(sim.ui_layout(query));
  assert.equal(translated.elements[id(3)].localization.selected, 'fr');
  assert.notEqual(
    translated.elements[id(3)].localization.text,
    initialLocalized.elements[id(3)].localization.text,
  );
  const translatedSave = sim.checkpoint_json();
  restored.restore_checkpoint(translatedSave);
  assert.deepEqual(
    JSON.parse(restored.ui_layout(query)),
    translated,
    'Selected locale and intrinsic layout survive complete save restoration',
  );
  assert.equal(restored.checkpoint_json(), translatedSave);
  report.locale_restore = { initial: initialLocalized, translated };
  report.passed = true;
} catch (error) {
  report.failure = String(error.stack || error);
  throw error;
} finally {
  sim?.free();
  restored?.free();
  try {
    report.build_cleanup = JSON.parse(
      execFileSync(
        'python3',
        [
          '-c',
          'import json,sys; sys.path.insert(0,sys.argv[1]); from build_storage import finish_proof; print(json.dumps(finish_proof(sys.argv[2])))',
          resolve(root, 'scripts'),
          project,
        ],
        { cwd: root, encoding: 'utf8', timeout: 30000 },
      ),
    );
    // finish_proof explicitly skips manifest-free, never-built scene fixtures.
    report.build_cleanup.no_builds_requested = true;
  } catch (error) {
    report.build_cleanup = { cleanup_failed: String(error), retained: true };
    report.passed = false;
    process.exitCode = 1;
  }
  writeFileSync(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
}
console.log(JSON.stringify({ passed: report.passed, exact_cases: report.cases.length, output }));
