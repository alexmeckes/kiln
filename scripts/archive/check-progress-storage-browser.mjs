// Real IndexedDB admission and DOM checks. Requires installed Playwright Chromium
// and WebKit browsers. The runtime fixture does not establish Wasm/GPU behavior.
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { loadBrowserTools } from './browser-tools.mjs';

const { chromium, webkit } = loadBrowserTools();
const modules = new Map();
for (const name of [
  'progress-storage.js',
  'progress-panel.js',
  'progress-cloud.js',
  'progress-cloud-panel.js',
  'game-host.js',
  'controller-device.js',
  'game-host-ui.js',
  'game-host-ui-masks.js',
  'game-host-ui-images.js',
  'game-host-widgets.js',
  'game-host-audio.js',
  'audio-reverb.js',
  'audio-stretch.js',
]) {
  modules.set(`/${name}`, await readFile(new URL(`../web/${name}`, import.meta.url), 'utf8'));
}
const server = createServer((request, response) => {
  if (modules.has(request.url)) {
    response.setHeader('Content-Type', 'text/javascript');
    response.end(modules.get(request.url));
  } else if (request.url === '/') {
    response.setHeader('Content-Type', 'text/html');
    response.end('<!doctype html><html><body><section id="progress"></section></body></html>');
  } else {
    response.statusCode = 404;
    response.end();
  }
});
await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
const origin = `http://127.0.0.1:${server.address().port}`;
const report = {
  passed: false,
  scope: 'Real Chromium/WebKit IndexedDB and DOM; runtime fixture, no Wasm or GPU claim',
  browsers: [],
};
try {
  for (const [name, engine] of [
    ['chromium', chromium],
    ['webkit', webkit],
  ]) {
    const browser = await engine.launch({ headless: true });
    try {
      const context = await browser.newContext();
      const page = await context.newPage();
      const errors = [];
      page.on('pageerror', (error) => errors.push(error.message));
      await page.goto(origin);
      const result = await page.evaluate(async () => {
        const { ProgressSlots, progressRevision } = await import('/progress-storage.js');
        const { SaveSlots } = await import('/game-host.js');
        const { ProgressPanel } = await import('/progress-panel.js');
        const checks = [];
        const check = (condition, message) => {
          if (!condition) throw new Error(message);
          checks.push(message);
        };
        const rejects = async (action, pattern) => {
          try {
            await action();
          } catch (error) {
            if (!pattern.test(error.message)) throw error;
            return;
          }
          throw new Error(`Expected rejection matching ${pattern}`);
        };
        const envelope = (level) =>
          JSON.stringify({
            format: 'engine-progress-save',
            version: 1,
            game_id: 'com.example.quest',
            schema_version: 1,
            label: 'progress',
            data: { level },
            seed: 17,
            provenance: { application_identity: null, catalog_hash: 'a'.repeat(64) },
            checksum: 'b'.repeat(64),
          });
        const slots = new ProgressSlots('standalone', 'com.example.quest');
        const peer = new ProgressSlots('standalone', 'com.example.quest');
        const initial = await slots.inspect('quick');
        check(initial.revision === null, 'Missing progress has an explicit empty-slot guard');
        const first = await slots.write('quick', envelope(1), initial.revision);
        check(
          (await peer.inspect('quick')).revision === first.revision,
          'A separate IndexedDB connection observes committed progress',
        );
        await rejects(() => peer.write('quick', envelope(2), null), /changed since inspection/);
        await rejects(() => peer.write('quick', envelope(2)), /Inspect/);
        const competitors = await Promise.allSettled([
          slots.write('quick', envelope(2), first.revision),
          peer.write('quick', envelope(3), first.revision),
        ]);
        check(
          competitors.filter((entry) => entry.status === 'fulfilled').length === 1 &&
            competitors.filter((entry) => entry.reason?.code === 'progress_slot_conflict')
              .length === 1,
          'Concurrent revision-guarded writes admit exactly one winner',
        );
        const race = await slots.inspect('quick');
        const db = await slots.db();
        const racing = new ProgressSlots('standalone', 'com.example.quest');
        let opens = 0;
        // Force a rival commit after the victim's readonly observation/hash but
        // before it opens its readwrite transaction, using the real database.
        racing.db = async () => {
          if (++opens === 2) await peer.write('quick', envelope(4), race.revision);
          return db;
        };
        await rejects(
          () => racing.write('quick', envelope(5), race.revision),
          /changed since inspection/,
        );
        check(
          (await slots.inspect('quick')).json === envelope(4),
          'The final transaction detects changes after the precomputed hash',
        );
        const kept = await slots.inspect('quick');
        await rejects(() => slots.remove('quick', race.revision), /changed since inspection/);
        await rejects(
          () => slots.write('quick', 'x'.repeat(1024 * 1024 + 1), kept.revision),
          /1 MiB/,
        );
        check(
          (await slots.inspect('quick')).json === kept.json,
          'Stale deletion and oversized writes preserve the exact source bytes',
        );
        await slots.write('temporary', envelope(9), null);
        await slots.remove('temporary', (await slots.inspect('temporary')).revision);
        check(
          (await slots.inspect('temporary')).revision === null,
          'Guarded deletion commits through IndexedDB',
        );
        check(
          (await new ProgressSlots('standalone', 'com.example.other').inspect('quick')).json ===
            null,
          'Different game identities use separate namespaces',
        );
        const checkpoints = new SaveSlots('standalone', 'scene-one');
        const checkpoint = JSON.stringify({
          format: 'engine-save',
          label: 'checkpoint',
          checkpoint: { tick: 8, catalog_hash: 'c'.repeat(64) },
        });
        await checkpoints.write('quick', checkpoint);
        check(
          (await checkpoints.read('quick')) === checkpoint &&
            (await slots.inspect('quick')).json === kept.json,
          'Legacy checkpoint saves coexist without changing progress',
        );

        let owner = {
          progress_catalog_json: () =>
            JSON.stringify({ game_id: 'com.example.quest', schema_version: 2 }),
          prepare_progress: (json) =>
            JSON.stringify({
              preparation_hash: 'd'.repeat(64),
              source_schema_version: 1,
              target_schema_version: 2,
              changes: [{ path: '/level', before: JSON.parse(json).data.level, after: 10 }],
            }),
          save_progress: () => envelope(10),
        };
        let loadFailure = true;
        const loads = [];
        const panel = new ProgressPanel(document.getElementById('progress'), {
          runtime: () => owner,
          project: () => 'standalone',
          load: async (json, hash, runtime) => {
            if (loadFailure) throw new Error('Injected asset admission failure');
            loads.push({ json, hash, sameOwner: runtime === owner });
          },
        });
        const control = (name) => document.querySelector(`[data-progress="${name}"]`);
        const click = async (name) => {
          control(name).click();
          while (panel.working) await new Promise((resolve) => setTimeout(resolve, 0));
        };
        control('slot').value = 'quick';
        control('slot').dispatchEvent(new Event('input'));
        await click('inspect');
        check(
          !control('load').disabled && control('preview').textContent.includes('/level'),
          'Real DOM inspection displays the migration receipt before enabling Load',
        );
        await click('load');
        check(
          control('status').textContent.includes('asset admission failure') &&
            (await slots.inspect('quick')).json === kept.json,
          'An admission failure preserves the reviewed source save',
        );
        await peer.write('quick', envelope(6), kept.revision);
        loadFailure = false;
        await click('load');
        check(
          control('status').textContent.includes('changed since review') && loads.length === 0,
          'A slot changed after preview cannot be loaded through the old review',
        );
        await click('save');
        check(
          control('status').textContent.includes('changed since inspection') &&
            (await slots.inspect('quick')).json === envelope(6),
          'Stale Save keeps the original guard instead of refreshing it silently',
        );
        await click('inspect');
        const reviewed = await slots.inspect('quick');
        await click('load');
        check(
          loads.length === 1 &&
            loads[0].json === reviewed.json &&
            loads[0].hash === 'd'.repeat(64) &&
            loads[0].sameOwner &&
            (await slots.inspect('quick')).json === reviewed.json,
          'Reviewed Load passes the original preparation guard and never rewrites its source',
        );
        await click('inspect');
        owner = { ...owner };
        panel.update();
        check(
          control('load').disabled && control('save').disabled,
          'Replacing the active runtime invalidates the previous inspection',
        );
        return {
          checks,
          persistedJson: reviewed.json,
          revision: await progressRevision(reviewed.json),
        };
      });
      // Reloading creates new clients, exercising persistence beyond a live object.
      await page.reload();
      const persisted = await page.evaluate(async () => {
        const { ProgressSlots } = await import('/progress-storage.js');
        return new ProgressSlots('standalone', 'com.example.quest').inspect('quick');
      });
      assert.equal(persisted.json, result.persistedJson);
      assert.equal(persisted.revision, result.revision);
      assert.deepEqual(errors, []);
      report.browsers.push({
        name,
        passed: true,
        checks: [...result.checks, 'Progress survives page reload'],
      });
    } finally {
      await browser.close();
    }
  }
  report.passed = true;
} finally {
  await new Promise((resolve) => server.close(resolve));
  const output = process.argv[2];
  if (output) {
    await mkdir(output, { recursive: true });
    await writeFile(`${output}/report.json`, `${JSON.stringify(report, null, 2)}\n`);
  }
  console.log(JSON.stringify(report, null, 2));
}
