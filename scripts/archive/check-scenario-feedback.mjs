// Existing combined-effects fixture: guarded UI/VFX edits, compact native checks,
// full native/Wasm continuation and exact browser frames. No game/build/export.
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
import { spawnSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { argumentsMap, staticServer, launchBrowser } from './performance-browser.mjs';
import { fullEvidenceRequest, replayCase } from './verify-simulation.mjs';
import { initSync, WasmSimulation } from '../web/pkg/engine_web.js';

const options = argumentsMap();
assert(
  options.has('fixture') && options.has('output'),
  'Use --fixture EXISTING_UI_VFX_FIXTURE --output NEW_DIRECTORY',
);
const fixture = resolve(String(options.get('fixture'))),
  output = resolve(String(options.get('output')));
mkdirSync(output);
const project = join(output, 'fixture');
mkdirSync(project);
copyFileSync(join(fixture, 'effects/scene.json'), join(project, 'scene.json'));
const sourceAssets = join(fixture, 'resources/player/assets');
mkdirSync(join(project, 'assets'));
const assetNames = readdirSync(sourceAssets);
assert(assetNames.length <= 32, 'Fixture asset count exceeds bound');
let assetBytes = 0;
for (const name of assetNames) {
  assert(
    /^[a-f0-9]{64}\.(png|jpg|wav|glb)$/.test(name),
    'Expected content-addressed fixture asset',
  );
  assetBytes += statSync(join(sourceAssets, name)).size;
  assert(assetBytes <= 16 * 1024 * 1024, 'Fixture assets exceed 16 MiB');
  copyFileSync(join(sourceAssets, name), join(project, 'assets', name));
}
const engine = resolve('target/debug/engine');
const fx = 'd5000000-0000-4000-8000-000000000005',
  header = '41000000-0000-4000-8000-000000000001';
const emitter = 'engine.particle_emitter@1',
  ui = 'engine.ui@1',
  layout = 'engine.ui_layout@1';
const pointer = (id, component, suffix) =>
  `/scene/entities/${id}/components/${component}/${suffix}`;
const timings = [];
const write = (name, data) => {
  const path = join(output, `${name}.json`);
  writeFileSync(path, JSON.stringify(data, null, 2) + '\n');
  return path;
};
function call(name, args) {
  const started = performance.now();
  const child = spawnSync(engine, args, { maxBuffer: 32 * 1024 * 1024, timeout: 120000 });
  const bytes = child.stdout ?? Buffer.from('');
  writeFileSync(join(output, `${name}.stdout`), bytes);
  writeFileSync(join(output, `${name}.stderr`), child.stderr ?? '');
  assert(!child.error, String(child.error));
  timings.push({ name, elapsed_ms: performance.now() - started, stdout_bytes: bytes.length });
  const envelope = JSON.parse(bytes);
  assert(envelope.ok && child.status === 0, JSON.stringify(envelope));
  write(name, envelope);
  return envelope.result;
}
function apply(name, operations) {
  const observed = call(`${name}-inspect`, ['inspect', 'scene.json', '--project', project]);
  const validationCatalog =
    observed.validation_catalog ?? call(`${name}-schema`, ['schema']).validation_catalog;
  const request = {
    protocol_version: '1.0',
    request_id: name,
    method: 'project.apply',
    params: {
      documents: { [observed.document_id]: observed.document_revision },
      validation_catalog: validationCatalog,
      operations: operations.map((op) => ({ ...op, document_id: observed.document_id })),
    },
  };
  return call(name, [
    'apply',
    'scene.json',
    '--project',
    project,
    '--request',
    write(`${name}-request`, request),
  ]);
}
const sourceUi = JSON.parse(readFileSync('examples/ui.scene.json')).entities[header];
apply('setup-existing-header', [{ op: 'entity.create', entity_id: header, entity: sourceUi }]);
const targetColor = [1, 0.125, 0.0625, 0.5];
const selected = [
  pointer(fx, emitter, 'color/0/value'),
  pointer(fx, emitter, 'size/0/value'),
  pointer(header, ui, 'text'),
  '/fault',
  '/missing',
];
const request = {
  path: 'scene.json',
  ticks: 30,
  seed: 17,
  checkpoint_at: 30,
  assertions: [
    { path: '/tick', op: 'eq', value: 30 },
    { path: '/fault', op: 'eq', value: null },
    { path: selected[0], op: 'eq', value: targetColor },
    { path: selected[1], op: 'eq', value: 0.875 },
    { path: selected[2], op: 'eq', value: 'VFX / warm sparks / tick 30' },
    { path: pointer(header, layout, 'height/value'), op: 'eq', value: 64 },
  ],
  response: { mode: 'compact', paths: selected },
};
const frames = {};
function observe(side) {
  const source = JSON.parse(readFileSync(join(project, 'scene.json')));
  const compact = call(`${side}-compact`, [
    'scenario',
    '--project',
    project,
    '--request',
    write(`${side}-request`, request),
  ]);
  const full = call(`${side}-full`, [
    'scenario',
    '--project',
    project,
    '--request',
    write(`${side}-full-request`, fullEvidenceRequest(request)),
  ]);
  assert.equal(compact.passed, full.passed);
  assert.equal(compact.state_hash, full.state_hash);
  assert.equal(compact.continuation.passed, full.continuation.passed);
  assert.equal(compact.response.truncated, false);
  for (const row of compact.assertions) {
    const { index, ...value } = row;
    assert.deepEqual(value, full.assertions[index]);
  }
  assert.equal(compact.fields.at(-1).exists, false);
  assert.equal(compact.fields.at(-2).exists, true);
  const save = full.continuation.save;
  frames[side] = { scene: source, checkpoint: save.checkpoint, snapshot: full.snapshot };
  return { compact, full };
}
const before = observe('before');
assert.equal(before.compact.passed, false);
const initial = frames.before.scene.entities[fx].components[emitter];
const operations = [];
for (const index of [0, 1]) {
  operations.push({
    op: 'component.set',
    entity_id: fx,
    component: emitter,
    pointer: `/color/${index}/value`,
    expected: initial.color[index].value,
    value: targetColor,
  });
  operations.push({
    op: 'component.set',
    entity_id: fx,
    component: emitter,
    pointer: `/size/${index}/value`,
    expected: initial.size[index].value,
    value: 0.875,
  });
}
operations.push({
  op: 'component.set',
  entity_id: header,
  component: ui,
  pointer: '/text',
  expected: sourceUi.components[ui].text,
  value: 'VFX / warm sparks / tick 30',
});
operations.push({
  op: 'component.set',
  entity_id: header,
  component: layout,
  pointer: '/height/value',
  expected: 48,
  value: 64,
});
apply('ui-vfx-edit', operations);
const after = observe('after');
assert.equal(after.compact.passed, true);
const parityRequest = fullEvidenceRequest({ ...request, checkpoint_at: 15 });
const parityNative = call('parity-native', [
  'scenario',
  '--project',
  project,
  '--request',
  write('parity-request', parityRequest),
]);
initSync({ module: readFileSync('web/pkg/engine_web_bg.wasm') });
const parity = replayCase(
  WasmSimulation,
  JSON.stringify(frames.after.scene),
  parityRequest,
  parityNative,
  write,
);
const html = `<!doctype html><link rel="icon" href="data:,"><link rel="stylesheet" href="/player.css"><style>
html,body{margin:0;width:100%;height:100%;overflow:hidden}#canvas,#game-ui{position:absolute;inset:0;width:100%;height:100%}</style>
<canvas id="canvas"></canvas><div id="game-ui"></div><script type="module">
import init,{initialize,WasmSimulation,ArenaRenderer} from '/pkg/engine_web.js';
import {GameHost} from '/game-host.js';import {loadRenderAssets,resizeRenderer} from '/player-runtime.js';
window.ready=(async()=>{await init();initialize();const canvas=document.querySelector('#canvas');
const renderer=await ArenaRenderer.create(canvas,new URL(location.href).searchParams.get('backend'));
const host=new GameHost(canvas,document.querySelector('#game-ui'));host.audioEnabled=false;
let sim;window.preview=async(side)=>{const frame=await(await fetch('/'+side+'.json')).json();
sim?.free();sim=WasmSimulation.from_checkpoint(JSON.stringify(frame.scene),JSON.stringify(frame.checkpoint));
await loadRenderAssets(renderer,sim);resizeRenderer(canvas,renderer,1);renderer.frame_scene(sim);renderer.draw(sim);
host.configure(frame.scene);host.update(JSON.parse(sim.game_host_state_json()),{simulation:sim,running:false,playing:true,camera:JSON.parse(renderer.camera_json())});
return {snapshot:JSON.parse(sim.state_json()),ui:host.uiState(),renderer:JSON.parse(renderer.capabilities_json())};};
window.state=()=>JSON.parse(sim.state_json());return true;})();window.ready.catch(()=>{});</script>`;
let server, browser;
const report = {
  passed: false,
  timings,
  parity,
  browsers: [],
  scope:
    'Existing UI/VFX fixture; exact state and visible effects before/after guarded edits. Local wall-time and response-size observations, not general performance or GPU completion claims.',
};
try {
  server = await staticServer(resolve('web'), {
    assets: join(fixture, 'resources/player/assets'),
    verifyAssetHashes: true,
    routes: new Map([
      ['/feedback.html', { body: html, type: 'text/html' }],
      ...Object.entries(frames).map(([side, frame]) => [
        `/${side}.json`,
        { body: JSON.stringify(frame), type: 'application/json' },
      ]),
    ]),
  });
  browser = await launchBrowser();
  for (const backend of ['webgpu', 'webgl']) {
    const page = await browser.newPage({ viewport: { width: 640, height: 520 } });
    const errors = [];
    page.on('pageerror', (error) => errors.push(String(error)));
    await page.goto(`${server.url}/feedback.html?backend=${backend}`);
    await page.evaluate(() => window.ready);
    const observations = {},
      pixels = {};
    for (const side of ['before', 'after']) {
      const started = performance.now();
      const seen = await page.evaluate((side) => window.preview(side), side);
      const previewMs = performance.now() - started;
      assert.deepEqual(seen.snapshot, frames[side].snapshot);
      assert.equal(seen.renderer.backend, backend === 'webgpu' ? 'BrowserWebGpu' : 'Gl');
      assert.equal(seen.ui.elements[header].rect[3], side === 'after' ? 64 : 48);
      const label = page.locator(`[data-entity-id="${header}"]`);
      assert.equal(
        await label.innerText(),
        side === 'after' ? 'VFX / warm sparks / tick 30' : sourceUi.components[ui].text,
      );
      await page.screenshot({ path: join(output, `${backend}-${side}.png`) });
      // Exclude the UI so a text-only change cannot pass the visual effects check.
      pixels[side] = await page.screenshot({ clip: { x: 0, y: 100, width: 640, height: 420 } });
      assert.deepEqual(await page.evaluate(() => window.state()), frames[side].snapshot);
      observations[side] = {
        preview_ms: previewMs,
        state_hash: seen.snapshot.state_hash,
        ui_rect: seen.ui.elements[header].rect,
      };
    }
    assert.notEqual(
      createHash('sha256').update(pixels.before).digest('hex'),
      createHash('sha256').update(pixels.after).digest('hex'),
      'VFX pixels must change below the UI',
    );
    assert.deepEqual(errors, []);
    report.browsers.push({
      backend,
      observations,
      exact_state: true,
      vfx_pixels_changed: true,
      ui_checked: true,
    });
    await page.close();
  }
  report.passed = true;
} catch (error) {
  report.error = String(error.stack || error);
  process.exitCode = 1;
} finally {
  await browser?.close();
  await server?.close();
  write('report', report);
}
console.log(JSON.stringify({ passed: report.passed, output, error: report.error }));
