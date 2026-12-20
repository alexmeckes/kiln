// Real GPU acceptance with a Rust-derived map and expected sampled frames.
// Requires fresh matching web/pkg and verify_tile_animation.mjs output. Serves
// only static files on an ephemeral loopback port and never opens an audio device.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { argumentsMap, launchBrowser, staticServer, withTimeout } from './performance-browser.mjs';

const root = fileURLToPath(new URL('../', import.meta.url));
const options = argumentsMap();
assert.ok(options.has('output'), 'Use --output NEW_DIRECTORY [--fixture PATH] [--web PATH]');
const output = resolve(String(options.get('output')));
const web = resolve(String(options.get('web') || resolve(root, 'web')));
const fixturePath = resolve(
  String(options.get('fixture') || resolve(root, 'target/tile_animation-native.json')),
);
const selection = String(options.get('backend') || 'all');
assert.ok(['all', 'webgpu', 'webgl'].includes(selection));
const backends = selection === 'all' ? ['webgpu', 'webgl'] : [selection];
const fixtureBytes = await readFile(fixturePath);
const native = JSON.parse(fixtureBytes);
assert.equal(native.ok, true, 'The native tile report must pass');
const fixture = native.result.browser_fixture;
assert.ok(fixture?.scene && fixture?.cases?.length, 'Regenerate the Rust tile fixture first');
const actor = fixture.entity;
const colors = [
  [255, 0, 0],
  [0, 255, 0],
  [0, 0, 255],
  [0, 255, 255],
  [255, 0, 255],
  [255, 255, 0],
  [255, 128, 0],
  [255, 255, 255],
];
const camera = {
  projection: 'orthographic',
  target: [5, 2.5, 0],
  yaw: 0,
  pitch: 0,
  distance: 12,
  ortho_height: 4,
  fov_y: 0.8,
  near: 0.05,
  far: 100,
};
const environment = {
  light_direction: [0, 0, 1],
  light_color: [1, 1, 1],
  ambient: [0.05, 0.05, 0.05],
  fog_density: 0,
  shadows: false,
  exposure: 1,
};
const pageModule = await readFile(resolve(root, 'scripts/fixtures/tile-animation-browser.mjs'));
const document = `<!doctype html>
<meta charset="utf-8">
<link rel="icon" href="data:,">
<title>Animated tile acceptance</title>
<style>
  html, body { margin: 0; width: 100%; height: 100%; overflow: hidden; background: #101824; }
  canvas { display: block; width: 100%; height: 100%; }
</style>
<canvas></canvas>
<script type="module" src="/__tile-animation.mjs"></script>`;
const hash = (bytes) => createHash('sha256').update(bytes).digest('hex');
// Read required artifacts before binding a server. A missing build should fail
// immediately without leaving an unobserved HTTP listener alive.
const wasmBytes = await readFile(resolve(web, 'pkg/engine_web_bg.wasm'));
const bindingsBytes = await readFile(resolve(web, 'pkg/engine_web.js'));
const harnessBytes = await readFile(fileURLToPath(import.meta.url));
await mkdir(dirname(output), { recursive: true });
await mkdir(output, { recursive: false });
const server = await staticServer(web, {
  compression: false,
  routes: new Map([
    ['/__tile-animation.html', { body: document, type: 'text/html' }],
    ['/__tile-animation.mjs', { body: pageModule, type: 'text/javascript' }],
  ]),
});
assert.notEqual(new URL(server.url).port, '4180', 'Reserved user service is never used');
const report = {
  format: 'tile-animation-browser-v2',
  started_at: new Date().toISOString(),
  passed: false,
  fixture: fixturePath,
  native_fixture_sha256: hash(fixtureBytes),
  input_sha256: hash(JSON.stringify(fixture)),
  harness_sha256: hash(harnessBytes),
  browser_module_sha256: hash(pageModule),
  wasm_sha256: hash(wasmBytes),
  bindings_sha256: hash(bindingsBytes),
  viewport: [512, 256],
  backends,
  software_forced: options.has('software'),
  scope:
    'Actual frame-color pixels compared with independently authored static tile references, Rust terrain/animation samples, unequal durations, loop/hold-last, immutable draw/source/collision and exact 30-tick saved continuation on the selected backends.',
  runs: [],
};
const persist = () =>
  writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
const stateHashes = new Map();
const component = (result, name) => result.checkpoint.scene.entities[actor].components[name];
const closeColor = (actual, expected) =>
  actual.every((channel, index) => Math.abs(channel - expected[index]) <= 3);
const colorSeparation = (first, second) =>
  Math.max(...first.map((channel, index) => Math.abs(channel - second[index])));

function hasAtlasChannelOrdering(actual, atlas) {
  // Post-processing changes magnitudes, but this saturated palette must retain
  // its dark/bright channels and the ordering that makes all eight frames unique.
  for (let channel = 0; channel < 3; channel++) {
    if (atlas[channel] === 0 && actual[channel] > 32) return false;
    if (atlas[channel] === 255 && actual[channel] < 128) return false;
    for (let other = 0; other < channel; other++) {
      const expectedOrder = Math.sign(atlas[channel] - atlas[other]);
      const difference = actual[channel] - actual[other];
      if (expectedOrder === 0 && Math.abs(difference) > 3) return false;
      if (expectedOrder !== 0 && difference * expectedOrder < 16) return false;
    }
  }
  return true;
}

async function capturePixels(page, backend, name, result, run) {
  const bytes = await page.screenshot();
  const image = resolve(output, `${backend}-${name}.png`);
  const state = resolve(output, `${backend}-${name}.json`);
  await writeFile(image, bytes);
  await writeFile(state, JSON.stringify(result, null, 2) + '\n');
  const pixels = await page.evaluate(async (encoded) => {
    const image = new Image();
    image.src = 'data:image/png;base64,' + encoded;
    await image.decode();
    const canvas = document.createElement('canvas');
    canvas.width = image.width;
    canvas.height = image.height;
    const context = canvas.getContext('2d');
    context.drawImage(image, 0, 0);
    // Orthographic camera centers the six one-unit cells at these pixel centers.
    return [96, 160, 224, 288, 352, 416].map((x) =>
      Array.from(context.getImageData(x, 128, 1, 1).data).slice(0, 3),
    );
  }, bytes.toString('base64'));
  run.captures.push({ name, image, image_sha256: hash(bytes), state, pixels });
  return pixels;
}

async function calibrateFrames(page, backend, source, background, run, check) {
  const references = [];
  for (const [frame, color] of colors.entries()) {
    const reference = structuredClone(source);
    const components = reference.entities[actor].components;
    // A static authored Tilemap bypasses the LevelMap/animation projection. The
    // same atlas, ancestry and camera retain identical sampling/post-processing.
    reference.entities[actor].components = Object.fromEntries(
      Object.entries(components).filter(([name]) =>
        ['engine.transform3d@1', 'engine.tilemap@1'].includes(name),
      ),
    );
    components['engine.tilemap@1'].tiles.fill(frame);
    const result = await page.evaluate(
      (source) => window.tileLab.render({ source, ticks: 0 }),
      reference,
    );
    assert.equal(result.immutable_draw, true);
    assert.equal(component(result, 'engine.level_map@1'), undefined);
    const pixels = await capturePixels(page, backend, `reference-${frame}`, result, run);
    for (const [index, pixel] of pixels.entries()) {
      check(
        `static frame ${frame}, cell ${index} retains atlas channel ordering`,
        hasAtlasChannelOrdering(pixel, color),
        { pixel, atlas: color },
      );
      check(
        `static frame ${frame}, cell ${index} differs from background`,
        colorSeparation(pixel, background[index]) >= 32,
      );
      for (const [other, previous] of references.entries()) {
        check(
          `static frames ${frame}/${other}, cell ${index} are distinguishable`,
          colorSeparation(pixel, previous[index]) >= 16,
        );
      }
    }
    references.push(pixels);
  }
  run.reference_pixels = references;
  return references;
}

let browser;
try {
  browser = await launchBrowser({
    software: options.has('software'),
    headed: options.has('headed'),
  });
  report.browser = browser.version();
  for (const backend of backends) {
    const context = await browser.newContext({
      viewport: { width: 512, height: 256 },
      deviceScaleFactor: 1,
    });
    const page = await context.newPage();
    const run = {
      backend,
      passed: false,
      errors: [],
      request_failures: [],
      captures: [],
      checks: [],
    };
    report.runs.push(run);
    page.on('pageerror', (error) => run.errors.push(String(error)));
    page.on('console', (message) => {
      if (message.type() === 'error') run.errors.push(message.text());
    });
    page.on('requestfailed', (request) =>
      run.request_failures.push({ url: request.url(), error: request.failure() }),
    );
    const check = (name, condition, details = {}) => {
      run.checks.push({ name, ...details });
      assert.ok(condition, `${backend}: ${name}: ${JSON.stringify(details)}`);
    };
    try {
      await page.goto(`${server.url}/__tile-animation.html?backend=${backend}`, {
        waitUntil: 'networkidle',
      });
      await withTimeout(
        page.evaluate(() => window.ready),
        120000,
        'Tile renderer startup',
      );
      const ready = await page.evaluate((request) => window.tileLab.configure(request), {
        colors,
        camera,
        environment,
      });
      assert.equal(ready.renderer.backend, backend === 'webgpu' ? 'BrowserWebGpu' : 'Gl');
      run.adapter = ready.renderer.adapter;
      run.texture = ready.texture;
      const source = structuredClone(fixture.scene);
      // Bind the generated atlas identity in the two Rust-produced projections.
      source.entities[actor].components['engine.level_map@1'].tileset.texture = ready.texture;
      source.entities[actor].components['engine.tilemap@1'].texture = ready.texture;
      run.source_sha256 = hash(JSON.stringify(source));
      const emptySource = structuredClone(source);
      emptySource.entities = {};
      const empty = await page.evaluate(
        (source) => window.tileLab.render({ source, ticks: 0 }),
        emptySource,
      );
      const background = await capturePixels(page, backend, 'empty', empty, run);
      const references = await calibrateFrames(page, backend, source, background, run, check);
      let initial;
      let final;
      for (const sample of fixture.cases) {
        const result = await page.evaluate((request) => window.tileLab.render(request), {
          source,
          ticks: sample.ticks,
        });
        const pixels = await capturePixels(page, backend, `tick-${sample.ticks}`, result, run);
        assert.equal(result.renderer.backend, ready.renderer.backend);
        assert.equal(result.immutable_draw, true);
        for (const [index, cell] of sample.cells.entries()) {
          const expected = cell.frame === null ? background[index] : references[cell.frame][index];
          check(
            `tick ${sample.ticks}, cell ${index} displays Rust-selected frame`,
            closeColor(pixels[index], expected),
            {
              base_frame: cell.base_frame,
              frame: cell.frame,
              pixel: pixels[index],
              expected,
            },
          );
        }
        for (const name of ['engine.level_map@1', 'engine.tilemap@1']) {
          assert.deepEqual(component(result, name), source.entities[actor].components[name]);
        }
        initial ||= result;
        for (const name of [
          'engine.tile_collider2d@1',
          'engine.rigid_body2d@1',
          'engine.collider2d@1',
        ]) {
          assert.ok(component(result, name), `Missing solid map component ${name}`);
          assert.deepEqual(component(result, name), component(initial, name));
        }
        const stateKey = `tick-${sample.ticks}`;
        const hashes = [result.state_sha256, result.checkpoint_sha256];
        if (stateHashes.has(stateKey)) assert.deepEqual(hashes, stateHashes.get(stateKey));
        else stateHashes.set(stateKey, hashes);
        if (sample.ticks === 32) final = result;
      }
      check(
        'terrain frame is resolved before animation',
        fixture.cases[0].cells[1].base_frame === 2,
      );
      const saved = await page.evaluate((source) => window.tileLab.save(source), source);
      assert.deepEqual(saved.after.state, final.state);
      assert.deepEqual(saved.after.checkpoint, final.checkpoint);
      const savedPixels = await capturePixels(page, backend, 'saved-continuation', saved, run);
      const finalSamples = fixture.cases.find((sample) => sample.ticks === 32).cells;
      for (const [index, cell] of finalSamples.entries()) {
        const expected = cell.frame === null ? background[index] : references[cell.frame][index];
        check(
          `saved continuation cell ${index} retains rendered frame`,
          closeColor(savedPixels[index], expected),
        );
      }
      run.save = {
        start_tick: saved.start_tick,
        continued_ticks: saved.continued_ticks,
        state_sha256: saved.after.state_sha256,
        checkpoint_sha256: saved.after.checkpoint_sha256,
      };
      assert.deepEqual(run.errors, []);
      assert.deepEqual(run.request_failures, []);
      run.passed = true;
    } catch (error) {
      run.failure = String(error.stack || error);
      throw error;
    } finally {
      await persist();
      await context.close();
    }
  }
  if (backends.length === 2) assert.deepEqual(report.runs[0].save, report.runs[1].save);
  report.backend_state_equality = backends.length === 2;
  report.passed = true;
} catch (error) {
  report.failure = String(error.stack || error);
  throw error;
} finally {
  report.completed_at = new Date().toISOString();
  await persist();
  await browser?.close();
  await server.close();
}
console.log(
  JSON.stringify({ passed: report.passed, report: resolve(output, 'report.json') }, null, 2),
);
