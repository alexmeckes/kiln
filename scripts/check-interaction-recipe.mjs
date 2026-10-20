// Engine-only proof: the existing character fixture + two switches and a door.
// Reuses SDK caches; retains evidence and bindgen outputs, creates no game project.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createRequire } from 'node:module';
import { mkdirSync, writeFileSync, readFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { createHash } from 'node:crypto';
import { loadBrowserTools } from './browser-tools.mjs';
import { launchBrowser, staticServer } from './performance-browser.mjs';
const { webkit } = loadBrowserTools();
const root = fileURLToPath(new URL('../', import.meta.url));
const output = resolve(process.argv[2] || 'test-results/interaction-recipe');
mkdirSync(output, { recursive: false });
const run = (program, args, capture = false) =>
  execFileSync(program, args, {
    cwd: root,
    encoding: 'utf8',
    timeout: 600_000,
    maxBuffer: 64 * 1024 * 1024,
    stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit',
  });
const report = {
  passed: false,
  scope:
    'Exact native/Wasm interaction saves; real Chromium/WebKit keyboard input through shipped GameHost, Rust DOM UI and IndexedDB checkpoint roundtrip. Canvas fixture visualization, no GPU renderer or standalone-player packaging claim.',
  browsers: [],
};
let server;
let browser;
try {
  run('python3', [
    '-c',
    'import shutil; assert shutil.disk_usage(".").free >= 12*1024**3, "At least 12 GiB free required"',
  ]);
  const common = ['--locked', '-p', 'engine_runtime', '--example', 'interaction_recipe'];
  const nativeText = run('cargo', ['run', '--quiet', ...common], true);
  writeFileSync(resolve(output, 'native.json'), nativeText);
  const native = JSON.parse(nativeText);
  assert.equal(native.passed, true);
  run('cargo', ['build', ...common, '--release', '--target', 'wasm32-unknown-unknown']);
  const binary = resolve(
    root,
    'target/wasm32-unknown-unknown/release/examples/interaction_recipe.wasm',
  );
  const bindgen = process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen');
  for (const target of ['nodejs', 'web'])
    run(bindgen, [binary, '--target', target, '--out-dir', resolve(output, target)]);
  const wasmText = createRequire(import.meta.url)(
    resolve(output, 'nodejs/interaction_recipe.js'),
  ).run_interaction_recipe();
  writeFileSync(resolve(output, 'wasm.json'), wasmText);
  assert.deepEqual(JSON.parse(wasmText), native, 'Exact full native/Wasm checkpoints');
  report.wasm_sha256 = createHash('sha256').update(readFileSync(binary)).digest('hex');
  const html = `<!doctype html><meta charset="utf-8"><link rel="icon" href="data:,"><style>body{background:#111b29;color:#dce4ef;font:16px sans-serif}#fixture{position:relative;width:720px;height:360px}canvas,#hud{position:absolute;inset:0;width:720px;height:360px}#hud{pointer-events:none}pre{font-size:10px}</style><h1>Character + interaction fixture</h1><p>WASD move · E hold · Escape pause · R respawn</p><div id="fixture"><canvas width="720" height="360" tabindex="0"></canvas><div id="hud"></div></div><pre id="state"></pre><script type="module" src="/__probe.mjs"></script>`;
  server = await staticServer(resolve(root, 'web'), {
    compression: false,
    routes: new Map([
      ['/__probe.html', { body: html, type: 'text/html' }],
      [
        '/__probe.mjs',
        {
          body: readFileSync(resolve(root, 'scripts/fixtures/interaction-recipe-browser.mjs')),
          type: 'text/javascript',
        },
      ],
      [
        '/fixture/interaction_recipe.js',
        {
          body: readFileSync(resolve(output, 'web/interaction_recipe.js')),
          type: 'text/javascript',
        },
      ],
      [
        '/fixture/interaction_recipe_bg.wasm',
        {
          body: readFileSync(resolve(output, 'web/interaction_recipe_bg.wasm')),
          type: 'application/wasm',
        },
      ],
    ]),
  });
  for (const name of ['chromium', 'webkit']) {
    browser = name === 'chromium' ? await launchBrowser() : await webkit.launch({ headless: true });
    const page = await browser.newPage({ viewport: { width: 900, height: 650 } });
    const errors = [];
    page.on('pageerror', (e) => errors.push(String(e)));
    await page.goto(`${server.url}/__probe.html`);
    await page.evaluate(() => ready);
    await page.locator('canvas').focus();
    const advance = (n = 1) => page.evaluate((n) => fixture.advance(n), n);
    let v = await advance();
    assert.equal(v.interaction.selected, 'ca200000-0000-4000-8000-000000000010');
    await page.keyboard.down('e');
    v = await advance(3);
    await page.keyboard.up('e');
    assert.equal(v.interaction.progress_percent, 50);
    assert.match(await page.locator('#hud').innerText(), /Hold E: switch A \(50%\)/);
    v = await advance();
    assert.equal(v.interaction.progress_percent, 50, 'Release retains partial work');
    await page.keyboard.down('d');
    v = await advance(20);
    await page.keyboard.up('d');
    assert(v.actor.translation[0] > 0.9, 'Physical D key did not move the actor');
    assert.equal(v.interaction.status, 'unavailable');
    assert.equal(v.a.hold.progress_ticks, 0);
    assert.match(await page.locator('#hud').innerText(), /Open switch A first/);
    await page.keyboard.down('r');
    await page.keyboard.down('e');
    v = await advance();
    await page.keyboard.up('r');
    await page.keyboard.up('e');
    assert.equal(v.actor.translation[0], 0);
    assert.equal(v.a.hold.progress_ticks, 0);
    await advance();
    await page.keyboard.down('e');
    v = await advance(3);
    assert.equal(v.interaction.progress_percent, 50);
    await page.keyboard.up('e');
    await advance();
    await page.keyboard.down('Escape');
    v = await advance();
    await page.keyboard.up('Escape');
    const frozen = v.tick;
    v = await advance(5);
    assert.equal(v.tick, frozen);
    await page.evaluate(() => fixture.save());
    await page.keyboard.down('Escape');
    await advance();
    await page.keyboard.up('Escape');
    await page.keyboard.down('e');
    v = await advance(3);
    await page.keyboard.up('e');
    assert.equal(v.door.completions, 1);
    v = await page.evaluate(() => fixture.load());
    assert.equal(v.door.completions, 0);
    assert.equal(v.interaction.progress_percent, 50);
    await page.keyboard.down('Escape');
    await advance();
    await page.keyboard.up('Escape');
    await page.keyboard.down('e');
    v = await advance(3);
    assert.equal(v.door.completions, 1);
    await page.keyboard.down('d');
    v = await advance(15);
    await page.keyboard.up('d');
    assert.equal(v.interaction.status, 'release');
    assert.equal(v.b.hold.progress_ticks, 0);
    v = await advance(6);
    assert.equal(v.door.completions, 1, 'Held E chained into switch B');
    await page.keyboard.up('e');
    await advance();
    await page.keyboard.down('e');
    v = await advance(6);
    assert.equal(v.door.completions, 2);
    await advance(8);
    await page.keyboard.up('e');
    await page.evaluate(() => fixture.save());
    await page.evaluate(() => fixture.load());
    await page.keyboard.down('e');
    v = await advance(8);
    await page.keyboard.up('e');
    assert.equal(v.door.completions, 2, 'Completed restore duplicated command');
    assert.match(await page.locator('#hud').innerText(), /Complete/);
    await page.evaluate(() => document.fonts.ready);
    await page.screenshot({ path: resolve(output, `${name}.png`) });
    const result = await page.evaluate(() => fixture.result());
    assert.deepEqual(errors, []);
    assert.deepEqual(result.errors, []);
    writeFileSync(resolve(output, `${name}-tape.json`), JSON.stringify(result.tape));
    writeFileSync(resolve(output, `${name}-result.json`), JSON.stringify(result));
    const replay = JSON.parse(
      run(
        resolve(root, 'target/debug/examples/interaction_recipe'),
        ['--replay', resolve(output, `${name}-tape.json`)],
        true,
      ),
    );
    assert.deepEqual(
      result.checkpoint,
      replay.checkpoint,
      `${name} physical-input tape native replay`,
    );
    assert.deepEqual(result.view, replay.view);
    report.browsers.push({
      browser: name,
      version: browser.version(),
      passed: true,
      samples: result.tape.length,
      completion_count: v.door.completions,
    });
    await page.evaluate(() => fixture.finish());
    await browser.close();
    browser = null;
  }
  report.passed = true;
} catch (error) {
  report.error = String(error.stack || error).slice(0, 8000);
  throw error;
} finally {
  const cleanup = await Promise.allSettled([browser?.close(), server?.close()]);
  report.cleanup_errors = cleanup
    .filter((r) => r.status === 'rejected')
    .map((r) => String(r.reason));
  if (report.cleanup_errors.length) {
    report.passed = false;
    process.exitCode = 1;
  }
  writeFileSync(resolve(output, 'report.json'), JSON.stringify(report, null, 2));
}
console.log(JSON.stringify({ passed: report.passed, report: resolve(output, 'report.json') }));
