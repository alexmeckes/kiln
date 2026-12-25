// Real Studio checks use a private scratch project, public guarded authoring, and
// the rebuilt native/Wasm application. Existing game scenes are never changed.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { mkdir, writeFile } from 'node:fs/promises';
import { createServer } from 'node:net';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { argumentsMap, launchBrowser, withTimeout } from './performance-browser.mjs';

const root = fileURLToPath(new URL('../../', import.meta.url));
const options = argumentsMap();
assert(options.has('output'), 'Use --output NEW_DIRECTORY [--backend all|webgpu|webgl]');
const output = resolve(String(options.get('output')));
await mkdir(output, { recursive: false });
const project = resolve(output, 'project');
await mkdir(project);
const web = resolve(String(options.get('web') || resolve(root, 'web')));
const engine = resolve(String(options.get('engine') || resolve(root, 'target/debug/engine')));
const selected = String(options.get('backend') || 'all');
assert(['all', 'webgpu', 'webgl'].includes(selected));
const backends = selected === 'all' ? ['webgpu', 'webgl'] : [selected];
const reservation = createServer();
await new Promise((done) => reservation.listen(0, '127.0.0.1', done));
const port = reservation.address().port;
await new Promise((done) => reservation.close(done));
const base = `http://127.0.0.1:${port}`;
let serviceLog = '';
const service = spawn(
  engine,
  ['serve', '--project', project, '--web', web, '--port', String(port)],
  { cwd: root, stdio: ['ignore', 'pipe', 'pipe'] },
);
service.stdout.on('data', (bytes) => {
  serviceLog += bytes;
});
service.stderr.on('data', (bytes) => {
  serviceLog += bytes;
});
service.on('error', (error) => {
  serviceLog += error.message;
});
const report = {
  ok: false,
  scope: 'scratch-project-real-Studio-authoring-and-undo',
  checks: [],
  backends: [],
  project,
};
let browser;
async function api(path, body, contentType = 'application/json') {
  const response = await fetch(
    `${base}${path}`,
    body === undefined
      ? {}
      : {
          method: 'POST',
          headers: { 'Content-Type': contentType },
          body: contentType === 'application/json' ? JSON.stringify(body) : body,
        },
  );
  const envelope = await response.json();
  assert(envelope.ok, JSON.stringify(envelope));
  return envelope.result;
}
async function apply(observed, operations) {
  return api('/api/apply', {
    path: 'scenes/main.scene.json',
    request: {
      protocol_version: '1.0',
      request_id: randomUUID(),
      method: 'project.apply',
      params: {
        documents: { [observed.document_id]: observed.document_revision },
        validation_catalog: observed.validation_catalog,
        operations: operations.map((operation) => ({
          ...operation,
          document_id: observed.document_id,
        })),
      },
    },
  });
}
const inspect = () => api('/api/scene?path=scenes%2Fmain.scene.json');
const id = (number) => `ac200000-0000-4000-8000-${String(number).padStart(12, '0')}`;
const transform = (translation) => ({ translation, rotation: [0, 0, 0, 1], scale: [1, 1, 1] });
const entity = (label, translation, components) => ({
  label,
  parent: null,
  components: { 'engine.transform3d@1': transform(translation), ...components },
});
try {
  const deadline = Date.now() + 15000;
  while (true) {
    try {
      await api('/api/schema');
      break;
    } catch (error) {
      if (service.exitCode !== null || Date.now() >= deadline)
        throw new Error(`Private service failed: ${serviceLog}\n${error.message}`);
      await new Promise((done) => setTimeout(done, 150));
    }
  }
  browser = await launchBrowser({ software: options.has('software') });
  const assetPage = await browser.newPage();
  const png = await assetPage.evaluate(async () => {
    const canvas = document.createElement('canvas');
    canvas.width = 64;
    canvas.height = 32;
    const context = canvas.getContext('2d');
    context.fillStyle = '#59c6c8';
    context.fillRect(0, 0, 32, 32);
    context.fillStyle = '#ffbd66';
    context.fillRect(32, 0, 32, 32);
    context.fillStyle = '#123447';
    context.fillRect(2, 2, 12, 20);
    context.fillRect(48, 4, 12, 24);
    const blob = await new Promise((done) => canvas.toBlob(done, 'image/png'));
    return Array.from(new Uint8Array(await blob.arrayBuffer()));
  });
  await assetPage.close();
  const imported = await api('/api/assets/import', Buffer.from(png), 'image/png');
  await api('/api/scene/create', { path: 'scenes/main.scene.json', template: 'empty' });
  let observed = await inspect();
  const animation = {
    frames: {
      left: { uv_rect: [0, 0, 0.5, 1], pivot: [0.25, 0.5] },
      right: { uv_rect: [0.5, 0, 1, 1], pivot: [0.75, 0.5], flip_x: true },
    },
    clips: {
      idle: {
        frames: [
          { frame: 'left', duration_ticks: 6 },
          { frame: 'right', duration_ticks: 6, marker: 'step' },
        ],
        looped: true,
      },
    },
    initial_clip: 'idle',
    autoplay: true,
  };
  const scene = {
    ...observed.scene,
    label: 'Studio 2D authoring fixture',
    entities: {
      [id(1)]: entity('Animated sprite', [0, 2, 0], {
        'engine.sprite@1': { texture: imported.asset_id, size: [1.5, 1.5] },
        'engine.sprite_animation@1': animation,
      }),
      [id(2)]: entity('Editable room', [-2, 0, 0], {}),
      [id(3)]: entity('2D camera', [0, 0, 0], { 'engine.camera2d@1': { height: 8 } }),
    },
  };
  await apply(observed, [{ op: 'scene.replace', value: scene }]);
  observed = await inspect();
  const map = {
    tileset: {
      texture: imported.asset_id,
      atlas_columns: 2,
      atlas_rows: 1,
      tiles: {
        floor: { frame: 0, solid: false, tags: ['ground'] },
        wall: { frame: 1, solid: true, tags: ['blocking'] },
      },
    },
    size: [4, 4],
    cell_size: [1, 1],
    cells: Array(16).fill('floor'),
    stamps: { corner: { size: [2, 2], cells: ['wall', null, 'wall', 'wall'] } },
  };
  const prepared = await api('/api/tiles', {
    action: 'prepare',
    scene: 'scenes/main.scene.json',
    map: id(2),
    candidate: map,
    edits: [],
    document_revision: observed.document_revision,
    validation_catalog: observed.validation_catalog,
  });
  await apply(observed, prepared.operations);
  const original = await inspect();
  report.source_revision = original.document_revision;
  report.checks.push(
    'Fixture atlas and scene authored through public import/create/apply/tiles operations',
  );
  for (const backend of backends) {
    const page = await browser.newPage({
      viewport: { width: 1600, height: 1000 },
      deviceScaleFactor: 1,
    });
    const errors = [];
    page.on('pageerror', (error) => errors.push(error.message));
    await page.goto(`${base}/?scene=scenes%2Fmain.scene.json&backend=${backend}`, {
      waitUntil: 'networkidle',
    });
    await page.waitForFunction(() => Boolean(window.engineStudio), null, { timeout: 120000 });
    await withTimeout(
      page.evaluate(() => window.engineStudio.ready),
      120000,
      'Studio 2D startup',
    );
    await page.locator('[data-bottom="sprites"]').click();
    await page.locator('[data-sprite="refresh"]').click();
    await page.waitForFunction(() => !document.querySelector('[data-sprite="preview"]').disabled);
    const previewBefore = await page.evaluate(() => window.engineStudio.state());
    await page.locator('[data-sprite="ticks"]').fill('7');
    await page.locator('[data-sprite="preview"]').click();
    await page.waitForFunction(() => window.engineStudio.sprites().can_apply);
    const spritePreview = await page.evaluate(() => window.engineStudio.sprites());
    assert.equal(spritePreview.report.preview.frame, 'right');
    assert.equal(spritePreview.report.preview.ticks, 7);
    assert.deepEqual(
      await page.evaluate(() => window.engineStudio.state()),
      previewBefore,
      'Isolated sprite preview must not step the authored/live engine',
    );
    const changedAnimation = structuredClone(animation);
    changedAnimation.clips.idle.frames[0].duration_ticks = 9;
    await page.locator('[data-sprite="candidate"]').fill(JSON.stringify(changedAnimation));
    await page.locator('[data-sprite="preview"]').click();
    await page.waitForFunction(() => window.engineStudio.sprites().can_apply);
    const reviewedAnimation = await page.evaluate(
      () => window.engineStudio.sprites().report.candidate_component['engine.sprite_animation@1'],
    );
    await page.screenshot({ path: resolve(output, `${backend}-sprites.png`) });
    await page.locator('[data-sprite="apply"]').click();
    await page.waitForFunction(
      ({ entity }) =>
        window.engineStudio.scene().entities[entity].components['engine.sprite_animation@1'].clips
          .idle.frames[0].duration_ticks === 9,
      { entity: id(1) },
    );
    assert.deepEqual(
      (await inspect()).scene.entities[id(1)].components['engine.sprite_animation@1'],
      reviewedAnimation,
      'Preview tick/clip state does not enter source',
    );
    await page.locator('#undo-button').click();
    await page.waitForFunction(
      ({ entity }) =>
        window.engineStudio.scene().entities[entity].components['engine.sprite_animation@1'].clips
          .idle.frames[0].duration_ticks === 6,
      { entity: id(1) },
    );
    assert.deepEqual((await inspect()).scene, original.scene);
    await page.locator('[data-bottom="tiles"]').click();
    await page.locator('[data-tile="refresh"]').click();
    await page.waitForFunction(() => !document.querySelector('[data-tile="preview"]').disabled);
    await page.locator('[data-tile="preview"]').click();
    await page.waitForFunction(() => window.engineStudio.tiles().report !== null);
    await page.locator('[data-tile="palette"] button[aria-label="Paint wall"]').click();
    const bounds = await page.locator('[data-tile="canvas"]').boundingBox();
    await page.mouse.click(bounds.x + 42, bounds.y + 42);
    await page.waitForFunction(
      () =>
        window.engineStudio.tiles().report?.candidate_component['engine.level_map@1'].cells[5] ===
        'wall',
    );
    const tilesPreview = await page.evaluate(() => window.engineStudio.tiles());
    assert.equal(tilesPreview.report.summary.solid_cells, 1);
    assert.deepEqual((await inspect()).scene, original.scene, 'Paint is read-only before Apply');
    await page.screenshot({ path: resolve(output, `${backend}-tiles.png`) });
    await page.locator('[data-tile="apply"]').click();
    await page.waitForFunction(
      ({ entity }) =>
        window.engineStudio.scene().entities[entity].components['engine.level_map@1'].cells[5] ===
        'wall',
      { entity: id(2) },
    );
    const persisted = (await inspect()).scene.entities[id(2)].components;
    assert.equal(persisted['engine.tilemap@1'].tiles[5], 1);
    assert.equal(persisted['engine.tile_collider2d@1'].cells[5], true);
    await page.locator('#undo-button').click();
    await page.waitForFunction(
      ({ entity }) =>
        window.engineStudio.scene().entities[entity].components['engine.level_map@1'].cells[5] ===
        'floor',
      { entity: id(2) },
    );
    assert.deepEqual((await inspect()).scene, original.scene);
    assert.deepEqual(errors, []);
    report.backends.push({
      backend,
      sprite_preview: spritePreview,
      tile_preview: tilesPreview,
      checks: [
        'isolated clip rendering and atlas',
        'sprite candidate apply and undo',
        'palette pointer paint derives visual and collision together',
        'map apply and undo restore source',
        'preview does not mutate active runtime',
      ],
      page_errors: errors,
    });
    await page.close();
  }
  report.ok = true;
} catch (error) {
  report.error = error.stack || error.message;
  process.exitCode = 1;
} finally {
  await browser?.close();
  service.kill('SIGTERM');
  await writeFile(resolve(output, 'service.log'), serviceLog);
  await writeFile(resolve(output, 'report.json'), `${JSON.stringify(report, null, 2)}\n`);
  console.log(
    JSON.stringify({ ok: report.ok, report: resolve(output, 'report.json'), error: report.error }),
  );
}
