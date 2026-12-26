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
  scope: 'scratch-project-real-Studio-audio-audition-authoring-and-undo',
  checks: [],
  backends: [],
  project,
};
let browser, currentPage;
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

// Long enough that a slow software-rendered page still sees the audition playing.
function tone() {
  const rate = 22050,
    length = rate * 20;
  const bytes = Buffer.alloc(44 + length * 2);
  bytes.write('RIFF');
  bytes.writeUInt32LE(bytes.length - 8, 4);
  bytes.write('WAVEfmt ', 8);
  bytes.writeUInt32LE(16, 16);
  bytes.writeUInt16LE(1, 20);
  bytes.writeUInt16LE(1, 22);
  bytes.writeUInt32LE(rate, 24);
  bytes.writeUInt32LE(rate * 2, 28);
  bytes.writeUInt16LE(2, 32);
  bytes.writeUInt16LE(16, 34);
  bytes.write('data', 36);
  bytes.writeUInt32LE(length * 2, 40);
  for (let n = 0; n < length; n++)
    bytes.writeInt16LE(Math.round(Math.sin((n * 440 * Math.PI * 2) / rate) * 3200), 44 + n * 2);
  return bytes;
}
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
  const asset = await api('/api/assets/import', tone(), 'audio/wav');
  await api('/api/scene/create', { path: 'scenes/main.scene.json', template: 'empty' });
  let observed = await inspect();
  const mixer = {
    seed: 7,
    voice_limit: 8,
    buses: {
      master: { gain: 0.6 },
      effects: { parent: 'master' },
      music: { parent: 'master', gain: 0.5 },
    },
    cues: {
      hit: {
        bus: 'effects',
        cooldown_ticks: 3,
        variants: [{ asset: asset.asset_id, duration_ticks: 1200 }],
      },
      bed: {
        bus: 'music',
        looped: true,
        variants: [{ asset: asset.asset_id, duration_ticks: 1200 }],
      },
    },
    ducks: [
      { source_bus: 'effects', target_bus: 'music', gain: 0.3, attack_ticks: 6, release_ticks: 12 },
    ],
    music: {
      layers: { bed: { cue: 'bed' } },
      states: { calm: { bed: 0.2 }, combat: { bed: 1 } },
      initial_state: 'calm',
    },
  };
  const scene = {
    ...observed.scene,
    label: 'Studio audio authoring fixture',
    entities: {
      [id(1)]: entity('Audio mixer', [0, 0, 0], {}),
      [id(2)]: entity('Preview cube', [0, 0, 0], {
        'engine.shape@1': { kind: 'box', color: [0.2, 0.6, 0.8] },
      }),
    },
  };
  await apply(observed, [{ op: 'scene.replace', value: scene }]);
  observed = await inspect();
  const prepared = await api('/api/audio', {
    action: 'preview',
    scene: 'scenes/main.scene.json',
    entity: id(1),
    document_revision: observed.document_revision,
    validation_catalog: observed.validation_catalog,
    candidate: mixer,
    ticks: 0,
  });
  await apply(observed, prepared.operations);
  const original = await inspect();
  report.source_revision = original.document_revision;
  report.checks.push(
    'WAV and source authored through public import/create/audio-preview/apply operations',
  );
  browser = await launchBrowser({ software: options.has('software') });
  for (const backend of backends) {
    const page = await browser.newPage({
      viewport: { width: 1600, height: 1100 },
      deviceScaleFactor: 1,
    });
    currentPage = page;
    const errors = [];
    page.on('pageerror', (error) => errors.push(error.message));
    await page.goto(`${base}/?scene=scenes%2Fmain.scene.json&backend=${backend}`, {
      waitUntil: 'networkidle',
    });
    await page.waitForFunction(() => Boolean(window.engineStudio), null, { timeout: 120000 });
    await withTimeout(
      page.evaluate(() => window.engineStudio.ready),
      120000,
      'Studio audio startup',
    );
    const capabilities = await page.evaluate(() => window.engineStudio.capabilities());
    await page.locator('#play-button').click();
    await page.waitForFunction(
      () => document.querySelector('#mode-label').textContent === 'RUNNING',
    );
    await page.locator('#pause-button').click();
    await page.locator('[data-bottom="audio"]').click();
    await page.locator('[data-audio="refresh"]').click();
    await page.waitForFunction(() => !document.querySelector('[data-audio="preview"]').disabled);
    await page.locator('[data-audio="entity"]').selectOption(id(1));
    const liveBefore = await page.evaluate(() => ({
      state: window.engineStudio.state(),
      checkpoint: window.engineStudio.checkpoint(),
    }));
    const commands = [
      { action: 'play', at: 0, cue: 'hit' },
      { action: 'play', at: 1, cue: 'hit' },
      { action: 'music', at: 2, state: 'combat', quantize_ticks: 6, fade_ticks: 6 },
      { action: 'bus', at: 3, bus: 'effects', gain: 0.5, fade_ticks: 6 },
    ];
    await page.locator('[data-audio="commands"]').fill(JSON.stringify(commands));
    await page.locator('[data-audio="ticks"]').fill('12');
    await page.locator('[data-audio="preview"]').click();
    await page.waitForFunction(() => window.engineStudio.audio().report !== null);
    const preview = await page.evaluate(() => window.engineStudio.audio());
    assert.equal(preview.report.preview.mix.clock, 12);
    assert(preview.report.preview.decisions.some((decision) => decision.reason === 'cooldown'));
    assert.equal(preview.report.preview.state.music.current, 'combat');
    assert.deepEqual(
      await page.evaluate(() => ({
        state: window.engineStudio.state(),
        checkpoint: window.engineStudio.checkpoint(),
      })),
      liveBefore,
      'Preview never advances the paused live game',
    );
    assert.deepEqual((await inspect()).scene, original.scene, 'Preview never writes source');
    await page.locator('[data-audio="audition"]').click();
    await page.waitForFunction(() => {
      const device = window.engineStudio.audio().device;
      return device.audio_context === 'running' && device.audio_voices.length >= 2;
    });
    const device = await page.evaluate(() => window.engineStudio.audio().device);
    assert.deepEqual(device.audio_diagnostics, []);
    assert(device.audio_voices.some((voice) => voice.bus === 'effects'));
    assert(device.audio_voices.some((voice) => voice.bus === 'music'));
    assert.deepEqual(
      await page.evaluate(() => window.engineStudio.checkpoint()),
      liveBefore.checkpoint,
      'Real audition does not alter the live checkpoint',
    );
    await page.screenshot({ path: resolve(output, `${backend}-audio-preview.png`) });
    await page.locator('[data-audio="stop"]').click();
    assert.equal((await page.evaluate(() => window.engineStudio.audio().device)).voices, 0);
    await page.locator('#stop-button').click();
    await page.locator('[data-audio="bus"]').selectOption('effects');
    await page.locator('[data-audio="mute"]').check();
    await page.locator('[data-audio="preview"]').click();
    await page.waitForFunction(() => window.engineStudio.audio().can_apply);
    const reviewed = await page.evaluate(() => window.engineStudio.audio().report);
    assert.equal(reviewed.preview.mix.buses.effects, 0);
    await page.locator('[data-audio="apply"]').click();
    await page.waitForFunction(
      (entity) =>
        window.engineStudio.scene().entities[entity].components['engine.audio_mixer@1'].buses
          .effects.mute === true,
      id(1),
    );
    const persisted = (await inspect()).scene.entities[id(1)].components['engine.audio_mixer@1'];
    assert.deepEqual(persisted, reviewed.candidate_component['engine.audio_mixer@1']);
    assert.equal(persisted.music.initial_state, 'calm', 'Preview music transitions never persist');
    await page.locator('#undo-button').click();
    await page.waitForFunction(
      (entity) =>
        window.engineStudio.scene().entities[entity].components['engine.audio_mixer@1'].buses
          .effects.mute === false,
      id(1),
    );
    assert.deepEqual(
      (await inspect()).scene,
      original.scene,
      'Undo restores complete original authored scene',
    );
    await page.locator('[data-audio="refresh"]').click();
    await page.waitForFunction(() => !document.querySelector('[data-audio="preview"]').disabled);
    await page.locator('[data-audio="entity"]').selectOption(id(1));
    await page.locator('[data-audio="bus"]').selectOption('effects');
    await page.locator('[data-audio="gain"]').fill('0.7');
    await page.locator('[data-audio="preview"]').click();
    await page.waitForFunction(() => window.engineStudio.audio().can_apply);
    const stale = await page.evaluate(() => window.engineStudio.audio().report);
    observed = await inspect();
    const external = { ...observed.scene, label: `External edit ${backend}` };
    await apply(observed, [{ op: 'scene.replace', value: external }]);
    const response = await fetch(`${base}/api/audio`, {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({
        action: 'preview',
        scene: 'scenes/main.scene.json',
        entity: id(1),
        ticks: 0,
        candidate: stale.candidate_component['engine.audio_mixer@1'],
        document_revision: stale.document_revision,
        validation_catalog: stale.validation_catalog,
      }),
    });
    const conflict = await response.json();
    assert.equal(conflict.ok, false);
    assert.equal(conflict.error.code, 'audio_conflict');
    // This minimal fixture has no compiled-project watcher. Exercise the same
    // stale candidate through the panel, then use the ordinary project refresh.
    await page.locator('[data-audio="preview"]').click();
    await page.waitForFunction(() =>
      document.querySelector('[data-audio="status"]').textContent.includes('no longer match'),
    );
    await page.locator('#refresh-project').click();
    await page.waitForFunction(
      (label) => window.engineStudio.scene().label === label,
      external.label,
    );
    assert.equal(
      await page.evaluate(() => window.engineStudio.audio().can_apply),
      false,
      'External publication invalidates candidate without rebasing it',
    );
    assert.equal(
      (await inspect()).scene.entities[id(1)].components['engine.audio_mixer@1'].buses.effects.gain,
      1,
    );
    observed = await inspect();
    await apply(observed, [{ op: 'scene.replace', value: original.scene }]);
    assert.deepEqual(errors, []);
    report.backends.push({
      backend,
      capabilities,
      preview,
      device,
      stale_conflict: conflict.error.code,
      checks: [
        'native preview commands and decision receipts',
        'paused live state and checkpoint unchanged',
        'real isolated audio context and effect/music voice graph',
        'source mixer mute preview/apply/undo',
        'stale source guards reject without rebasing',
      ],
      page_errors: errors,
    });
    await page.close();
  }
  report.ok = true;
} catch (error) {
  report.error = error.stack || error.message;
  report.last_ui = await currentPage
    ?.evaluate(() => ({
      audio: window.engineStudio?.audio(),
      status: document.querySelector('[data-audio="status"]')?.textContent,
      candidate: document.querySelector('[data-audio="candidate"]')?.value,
    }))
    .catch(() => null);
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
