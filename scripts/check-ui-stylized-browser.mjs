// Real GameHost, admitted atlas, Wasm layout/input and both renderer backends.
import assert from 'node:assert/strict';
import { readFile, mkdir, writeFile } from 'node:fs/promises';
import { createHash } from 'node:crypto';
import { resolve } from 'node:path';
import { argumentsMap, launchBrowser, staticServer } from './performance-browser.mjs';
const args = argumentsMap();
assert.ok(
  args.has('proof') && args.has('output'),
  'Use --proof PARITY_DIRECTORY --output NEW_DIRECTORY',
);
const proof = JSON.parse(await readFile(resolve(String(args.get('proof')), 'native.json'), 'utf8'));
const output = resolve(String(args.get('output')));
await mkdir(output, { recursive: false });
const atlas = 'acc334cff17808fd40f11032eeb504c588acb22340101e2ebb46f655ae307c8e',
  button = '81000000-0000-4000-8000-000000000001';
const report = {
  passed: false,
  wasm_sha256: createHash('sha256')
    .update(await readFile('web/pkg/engine_web_bg.wasm'))
    .digest('hex'),
  sources: Object.fromEntries(
    await Promise.all(
      [
        'web/game-host-ui.js',
        'web/game-host-ui-masks.js',
        'web/game-host-ui-stylized.js',
        'web/game-host-ui-images.js',
        'web/game-host-widgets.js',
        'scripts/fixtures/ui-stylized-browser.mjs',
        'scripts/fixtures/ui-stylized-atlas.png',
      ].map(async (path) => [
        path,
        createHash('sha256')
          .update(await readFile(path))
          .digest('hex'),
      ]),
    ),
  ),
  runs: [],
};
let browser, server;
try {
  server = await staticServer(resolve('web'), {
    compression: false,
    routes: new Map([
      [
        '/stylized.html',
        { body: await readFile('scripts/fixtures/ui-stylized-browser.html'), type: 'text/html' },
      ],
      [
        '/stylized-fixture.mjs',
        {
          body: await readFile('scripts/fixtures/ui-stylized-browser.mjs'),
          type: 'text/javascript',
        },
      ],
      ['/proof.json', { body: JSON.stringify(proof), type: 'application/json' }],
      [
        `/assets/${atlas}`,
        { body: await readFile('scripts/fixtures/ui-stylized-atlas.png'), type: 'image/png' },
      ],
    ]),
  });
  browser = await launchBrowser({});
  for (const backend of ['webgpu', 'webgl']) {
    const context = await browser.newContext({
      viewport: { width: 640, height: 480 },
      deviceScaleFactor: 2,
      hasTouch: true,
    });
    try {
      const page = await context.newPage(),
        errors = [];
      page.on('pageerror', (e) => errors.push(String(e)));
      await page.goto(`${server.url}/stylized.html?backend=${backend}`);
      await page.evaluate(() => window.ready);
      const initial = await page.evaluate((id) => window.lab.paint(id), button);
      assert.equal(initial.canvas, true, 'Admitted bitmap glyphs paint actual canvas pixels');
      assert.equal(
        initial.face.y,
        initial.hit.y - 1.5,
        'Attention moves paint one UI pixel and leaves hits static',
      );
      await page.screenshot({
        path: resolve(output, `${backend}-attention-selected-disabled.png`),
      });
      await page.mouse.move(
        initial.hit.x + initial.hit.width / 2,
        initial.hit.y + initial.hit.height / 2,
      );
      await page.mouse.down();
      await page.waitForFunction((id) => {
        const p = window.lab.paint(id);
        return p.face.y === p.hit.y + 4.5;
      }, button);
      const pressed = await page.evaluate((id) => window.lab.paint(id), button);
      assert.deepEqual(pressed.hit, initial.hit);
      await page.screenshot({ path: resolve(output, `${backend}-pressed.png`) });
      await page.mouse.up();
      await page.waitForFunction((id) => {
        const p = window.lab.paint(id);
        return p.released > p.now && p.face.y === p.hit.y - 3;
      }, button);
      await page.screenshot({ path: resolve(output, `${backend}-released.png`) });
      await page.waitForTimeout(150);
      await page.mouse.move(600, 440);
      const cell = await page.evaluate(() => window.lab.collection());
      await page.mouse.move(cell.rect.x + cell.rect.width / 2, cell.rect.y + cell.rect.height / 2);
      await page.mouse.down();
      await page.waitForFunction(() => Boolean(window.lab.collection().pressed));
      await page.evaluate(() => window.lab.price());
      await page.waitForFunction(() =>
        window.lab.collection().button.presentation.texts.some((p) => p.text.plain_text === '21'),
      );
      assert.ok(
        (await page.evaluate(() => window.lab.collection())).pressed,
        'Live price update preserves captured button identity',
      );
      await page.screenshot({ path: resolve(output, `${backend}-live-price-pressed.png`) });
      await page.mouse.up();
      await page.evaluate(() => window.lab.commit());
      const state = await page.evaluate(() => window.lab.state());
      assert.equal(
        state.state.resources['engine.ui_collection_events@1'].events.length,
        1,
        'Release after live price update reaches shared fixed tick',
      );
      assert.deepEqual(state.errors, []);
      assert.deepEqual(errors, []);
      await page.evaluate(() => window.lab.forms());
      const beforeForm = await page.evaluate(() => window.lab.form());
      assert.equal(
        beforeForm.face.y,
        beforeForm.hit.y + 3,
        'Form paint moves while its input hit surface stays fixed',
      );
      await page.mouse.click(beforeForm.hit.x + 15, beforeForm.hit.y + 15);
      await page.keyboard.press('End');
      await page.keyboard.down('Shift');
      await page.keyboard.press('ArrowLeft');
      await page.keyboard.press('ArrowLeft');
      await page.keyboard.up('Shift');
      const selected = await page.evaluate(() => window.lab.form());
      assert.equal(selected.focused, true);
      assert.deepEqual(selected.selection, [2, 4], 'Real platform input keeps keyboard selection');
      await page.keyboard.type('21');
      await page.evaluate(() => window.lab.commit());
      const afterForm = await page.evaluate(() => window.lab.form());
      assert.equal(afterForm.value, 'AV21');
      assert.equal(afterForm.widget.value.value, 'AV21');
      assert.deepEqual(afterForm.hit, beforeForm.hit);
      await page.screenshot({ path: resolve(output, `${backend}-form-proxy-keyboard.png`) });
      report.runs.push({
        backend,
        grid: state.ui.grid,
        initial,
        pressed,
        input_after_price: state.state.resources['engine.ui_collection_events@1'],
        renderer: state.renderer,
        errors,
        form: { before: beforeForm, after: afterForm },
      });
    } finally {
      await context.close();
    }
  }
  report.passed = true;
} catch (error) {
  report.failure = String(error.stack || error);
  process.exitCode = 1;
} finally {
  await browser?.close();
  await server?.close();
  await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
}
console.log(
  JSON.stringify({
    passed: report.passed,
    output,
    backends: report.runs.map((r) => r.backend),
    wasm_sha256: report.wasm_sha256,
    ...(report.failure ? { failure: report.failure } : {}),
  }),
);
