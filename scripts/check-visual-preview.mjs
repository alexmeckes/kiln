// Reuse the existing UI/VFX fixture; no game, build, export or cache copy.
import assert from 'node:assert/strict';
import {
  readFileSync,
  writeFileSync,
  mkdirSync,
  copyFileSync,
  readdirSync,
  statSync,
} from 'node:fs';
import { resolve, join } from 'node:path';
import { spawn, spawnSync } from 'node:child_process';
import { once } from 'node:events';
import { createHash } from 'node:crypto';
import { argumentsMap, launchBrowser, withTimeout } from './performance-browser.mjs';
import { replayCase } from './verify-simulation.mjs';
import { initSync, WasmSimulation } from '../web/pkg/engine_web.js';
import { PlaytestRecorder } from '../web/playtest-recorder.js';

const options = argumentsMap();
assert(
  options.has('fixture') && options.has('output'),
  'Use --fixture EXISTING_SCENARIO_FEEDBACK_OUTPUT --output NEW_DIRECTORY',
);
const input = join(resolve(String(options.get('fixture'))), 'fixture');
const output = resolve(String(options.get('output')));
mkdirSync(output);
const project = join(output, 'fixture');
mkdirSync(project);
copyFileSync(join(input, 'scene.json'), join(project, 'scene.json'));
mkdirSync(join(project, 'assets'));
let assetBytes = 0;
const files = readdirSync(join(input, 'assets'));
assert(files.length <= 32);
for (const name of files) {
  assert(/^[a-f0-9]{64}\.(png|jpg|wav|glb)$/.test(name));
  assetBytes += statSync(join(input, 'assets', name)).size;
  assert(assetBytes <= 16 * 1024 * 1024);
  copyFileSync(join(input, 'assets', name), join(project, 'assets', name));
}
const write = (name, value) => {
  const path = join(output, name + '.json');
  writeFileSync(path, JSON.stringify(value, null, 2) + '\n');
  return path;
};
const binary = resolve('target/debug/engine');
function call(name, args) {
  const child = spawnSync(binary, args, { maxBuffer: 32 * 1024 * 1024, timeout: 120000 });
  writeFileSync(join(output, name + '.stderr'), child.stderr ?? '');
  assert.equal(child.status, 0, String(child.stderr));
  const response = JSON.parse(child.stdout);
  assert.equal(response.ok, true, JSON.stringify(response));
  write(name, response.result);
  return response.result;
}
const source = JSON.parse(readFileSync(join(project, 'scene.json')));
const header = '41000000-0000-4000-8000-000000000001';
assert(source.entities[header]);
const floor = Object.keys(source.entities).find(
  (id) => source.entities[id].components['engine.shape@1']?.kind === 'box',
);
assert(floor);
const inspect = () => call('inspect', ['inspect', 'scene.json', '--project', project]);
let observed = inspect();
const catalog = observed.validation_catalog ?? call('schema', ['schema']).validation_catalog;
function apply(name, operations, guard = observed.document_revision) {
  return call(name, [
    'apply',
    'scene.json',
    '--project',
    project,
    '--request',
    write(name + '-request', {
      protocol_version: '1.0',
      request_id: name,
      method: 'project.apply',
      params: {
        documents: { [observed.document_id]: guard },
        validation_catalog: catalog,
        operations: operations.map((op) => ({ ...op, document_id: observed.document_id })),
      },
    }),
  ]);
}
if (!source.entities[floor].components['engine.material@1']) {
  apply('admit-standard-material', [
    {
      op: 'component.add',
      entity_id: floor,
      component: 'engine.material@1',
      value: { color: [0.15, 0.2, 0.3], roughness: 0.65, metallic: 0 },
    },
  ]);
}
observed = inspect();
const sceneText = readFileSync(join(project, 'scene.json'), 'utf8');
const scene = JSON.parse(sceneText);
const request = {
  path: 'scene.json',
  ticks: 30,
  seed: 17,
  checkpoint_at: 30,
  assertions: [
    { path: '/tick', op: 'eq', value: 30 },
    { path: '/fault', op: 'eq', value: null },
  ],
};
const native = call('native', [
  'scenario',
  '--project',
  project,
  '--request',
  write('native-request', request),
]);
assert(native.passed && native.continuation.passed);
const checkpoint = native.continuation.save.checkpoint;
const frame = {
  scene,
  checkpoint,
  snapshot: native.snapshot,
  identity: {
    session_id: 'visual-preview-fixture',
    generation: 0,
    tick: 30,
    state_hash: native.state_hash,
  },
};
const overrides = {
  ui: {
    [header]: {
      text: 'Live visual preview',
      color: [1, 0.5, 0.25, 1],
      font_size: 28,
      height: { kind: 'px', value: 88 },
    },
  },
  materials: { [floor]: { color: [1, 0.125, 0.0625], roughness: 0.2, emissive: [0.25, 0, 0] } },
};
write('frame', frame);
write('overrides', overrides);
const report = {
  passed: false,
  asset_bytes: assetBytes,
  browsers: [],
  scope:
    'Studio preview projection, full state/save invariance, exact continuation and original guarded authoring. No GPU completion, audio, asset hot reload or native desktop UI claim.',
};
let browser, service;
try {
  initSync({ module: readFileSync('web/pkg/engine_web_bg.wasm') });
  const sim = WasmSimulation.from_checkpoint(sceneText, JSON.stringify(checkpoint));
  const control = WasmSimulation.from_checkpoint(sceneText, JSON.stringify(checkpoint));
  try {
    const before = sim.state_json(),
      save = sim.checkpoint_json();
    sim.set_visual_overrides(JSON.stringify(overrides));
    assert.equal(sim.state_json(), before);
    assert.equal(sim.checkpoint_json(), save);
    assert.throws(() => new PlaytestRecorder().start(sim), /Revert visual/);
    assert.throws(() => sim.set_visual_overrides('{"ui":{},"ui":{}}'));
    assert.throws(() =>
      sim.set_visual_overrides(
        JSON.stringify({ materials: { [floor]: { color_texture: 'forbidden' } } }),
      ),
    );
    assert.equal(JSON.parse(sim.visual_overrides_json()).active, true);
    for (let i = 0; i < 6; i++) {
      sim.action_step(1, '{"actions":{}}');
      control.action_step(1, '{"actions":{}}');
    }
    assert.deepEqual(JSON.parse(sim.state_json()), JSON.parse(control.state_json()));
    sim.restore_checkpoint(save);
    assert.equal(JSON.parse(sim.visual_overrides_json()).active, false);
    assert.equal(sim.checkpoint_json(), save);
    report.wasm = {
      immutable_state: true,
      immutable_checkpoint: true,
      continued_ticks: 6,
      restore_clears: true,
      recorder_rejects: true,
    };
  } finally {
    sim.free();
    control.free();
  }
  const parityRequest = { ...request, checkpoint_at: 15 };
  const parityNative = call('parity-native', [
    'scenario',
    '--project',
    project,
    '--request',
    write('parity-request', parityRequest),
  ]);
  report.parity = replayCase(WasmSimulation, sceneText, parityRequest, parityNative, write);
  service = spawn(binary, ['serve', '--project', project, '--port', '0', '--web', resolve('web')], {
    stdio: ['ignore', 'ignore', 'pipe'],
  });
  let log = '';
  const url = await withTimeout(
    new Promise((accept, reject) => {
      service.on('error', reject);
      service.on('exit', (code) => reject(new Error(`Service exited ${code}: ${log}`)));
      service.stderr.on('data', (data) => {
        log += data;
        for (const line of log.split('\n')) {
          try {
            const row = JSON.parse(line);
            if (row.event === 'server_ready') accept(row.url);
          } catch {}
        }
      });
    }),
    30000,
    'project service',
  );
  browser = await launchBrowser();
  for (const backend of ['webgpu', 'webgl']) {
    const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
    const errors = [];
    page.on('pageerror', (e) => errors.push(String(e)));
    await page.goto(`${url}/?scene=scene.json&backend=${backend}`);
    await page.waitForFunction(() => window.engineStudio?.ready);
    await withTimeout(
      page.evaluate(() => engineStudio.ready),
      120000,
      'Studio ready',
    );
    const original = await page.evaluate(async (frame) => {
      await engineStudio.previewDebugFrame(frame);
      return {
        state: engineStudio.state(),
        save: engineStudio.checkpoint(),
        scene: engineStudio.scene(),
        ui: engineStudio.uiState(),
        preview: engineStudio.visualPreview(),
      };
    }, frame);
    assert.deepEqual(original.state, native.snapshot);
    const screenshot = async (name) => {
      // Locator screenshots include overlapping DOM. Exclude the header, axes
      // and changing Studio frame counter; retain the visible floor + effects.
      const bounds = await page.locator('canvas').first().boundingBox();
      assert(bounds && bounds.height > 160);
      const bytes = await page.screenshot({
        clip: { x: bounds.x, y: bounds.y + 110, width: bounds.width, height: bounds.height - 150 },
        path: join(output, `${backend}-${name}-scene.png`),
      });
      await page.screenshot({ path: join(output, `${backend}-${name}.png`) });
      return createHash('sha256').update(bytes).digest('hex');
    };
    const basePixels = await screenshot('before');
    const receipt = await page.evaluate((overrides) => {
      const observation = engineStudio.visualPreview();
      const started = performance.now();
      const receipt = engineStudio.previewVisuals({
        runtime_generation: observation.runtime_generation,
        preview_revision: observation.preview_revision,
        overrides,
      });
      return {
        receipt,
        ms: performance.now() - started,
        state: engineStudio.state(),
        save: engineStudio.checkpoint(),
        scene: engineStudio.scene(),
        ui: engineStudio.uiState(),
      };
    }, overrides);
    assert.deepEqual(receipt.state, original.state);
    assert.equal(receipt.save, original.save);
    assert.deepEqual(receipt.scene, original.scene);
    assert.equal(receipt.ui.elements[header].rect[3], 88);
    assert.equal(
      await page.locator(`#game-ui [data-entity-id="${header}"]`).innerText(),
      'Live visual preview',
    );
    assert.notEqual(await screenshot('preview'), basePixels, 'Material pixels must change');
    const negative = await page.evaluate(
      ({ overrides, original }) => {
        const before = engineStudio.visualPreview();
        let invalid = false,
          stale = false;
        try {
          engineStudio.previewVisuals({
            runtime_generation: before.runtime_generation,
            preview_revision: before.preview_revision,
            overrides: { ...overrides, materials: { missing: { color: [1, 0, 0] } } },
          });
        } catch {
          invalid = true;
        }
        try {
          engineStudio.previewVisuals({
            runtime_generation: original.runtime_generation,
            preview_revision: original.preview_revision,
            overrides,
          });
        } catch {
          stale = true;
        }
        return {
          invalid,
          stale,
          before,
          after: engineStudio.visualPreview(),
          state: engineStudio.state(),
          save: engineStudio.checkpoint(),
        };
      },
      { overrides, original: original.preview },
    );
    assert(negative.invalid && negative.stale);
    assert.deepEqual(negative.before, negative.after);
    assert.deepEqual(negative.state, original.state);
    assert.equal(negative.save, original.save);
    await page.evaluate(() => {
      const p = engineStudio.visualPreview();
      engineStudio.previewVisuals({
        runtime_generation: p.runtime_generation,
        preview_revision: p.preview_revision,
        overrides: null,
      });
    });
    assert.equal(
      await screenshot('reverted'),
      basePixels,
      'Revert must restore exact canvas pixels',
    );
    const reverted = await page.evaluate(() => ({
      state: engineStudio.state(),
      save: engineStudio.checkpoint(),
      ui: engineStudio.uiState(),
      scene: engineStudio.scene(),
    }));
    assert.deepEqual(reverted.state, original.state);
    assert.equal(reverted.save, original.save);
    assert.deepEqual(reverted.ui, original.ui);
    assert.deepEqual(reverted.scene, original.scene);
    // Replacement invalidates old generation; no overlay is carried by the checkpoint.
    await page.evaluate(
      async ({ frame, overrides }) => {
        const p = engineStudio.visualPreview();
        engineStudio.previewVisuals({
          runtime_generation: p.runtime_generation,
          preview_revision: p.preview_revision,
          overrides,
        });
        await engineStudio.previewDebugFrame(frame);
        if (engineStudio.visualPreview().active) throw new Error('Overlay survived replacement');
        let rejected = false;
        try {
          engineStudio.previewVisuals({
            runtime_generation: p.runtime_generation,
            preview_revision: engineStudio.visualPreview().preview_revision,
            overrides,
          });
        } catch {
          rejected = true;
        }
        if (!rejected) throw new Error('Old runtime generation accepted');
      },
      { frame, overrides },
    );
    const running = await page.evaluate(async (overrides) => {
      await engineStudio.play();
      const before = engineStudio.state();
      const wasRunning = engineStudio.progress().running;
      const p = engineStudio.visualPreview();
      engineStudio.previewVisuals({
        runtime_generation: p.runtime_generation,
        preview_revision: p.preview_revision,
        overrides,
      });
      const after = engineStudio.state();
      const stillRunning = engineStudio.progress().running;
      const next = engineStudio.visualPreview();
      engineStudio.previewVisuals({
        runtime_generation: next.runtime_generation,
        preview_revision: next.preview_revision,
        overrides: {},
      });
      const cleared = !engineStudio.visualPreview().active;
      engineStudio.pause();
      return { before, after, wasRunning, stillRunning, cleared };
    }, overrides);
    assert(running.wasRunning && running.stillRunning && running.cleared);
    assert.deepEqual(running.before, running.after);
    assert.deepEqual(errors, []);
    report.browsers.push({
      backend,
      preview_ms: receipt.ms,
      state_hash: original.state.state_hash,
      unchanged_full_state: true,
      unchanged_save: true,
      material_pixels_changed: true,
      revert_exact_pixels: true,
      ui_height: 88,
      stale_and_invalid_rejected: true,
      runtime_replacement_clears: true,
      running_playtest_unchanged_during_call: true,
    });
    await page.close();
  }
  assert.equal(readFileSync(join(project, 'scene.json'), 'utf8'), sceneText);
  // An explicit authored decision is separate, and uses the ORIGINAL observation.
  apply('explicit-authoring', [
    {
      op: 'component.set',
      entity_id: header,
      component: 'engine.ui@1',
      pointer: '/text',
      expected: scene.entities[header].components['engine.ui@1'].text,
      value: overrides.ui[header].text,
    },
  ]);
  assert.equal(
    JSON.parse(readFileSync(join(project, 'scene.json'))).entities[header].components['engine.ui@1']
      .text,
    overrides.ui[header].text,
  );
  assert.throws(
    () =>
      WasmSimulation.from_checkpoint(
        readFileSync(join(project, 'scene.json'), 'utf8'),
        JSON.stringify(checkpoint),
      ),
    'Changed authored scene must not silently migrate exact saves',
  );
  report.authored_commit_separate = true;
  report.passed = true;
} catch (error) {
  report.error = String(error.stack || error);
  throw error;
} finally {
  await browser?.close();
  if (service && service.exitCode === null) {
    service.kill('SIGTERM');
    await once(service, 'exit');
  }
  write('report', report);
}
console.log(JSON.stringify(report, null, 2));
