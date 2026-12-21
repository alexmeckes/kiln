// Capture a guarded engine-only authored scene using existing public preview APIs.
// This source-tree tool never builds or claims a verified game publication.
import assert from 'node:assert/strict';
import { execFile } from 'node:child_process';
import { createHash } from 'node:crypto';
import { createReadStream } from 'node:fs';
import {
  lstat,
  readFile,
  readdir,
  realpath,
  mkdir,
  mkdtemp,
  rm,
  writeFile,
} from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { resolve, dirname, join, sep, isAbsolute } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';
import { promisify } from 'node:util';
import { argumentsMap, staticServer, launchBrowser } from './browser/performance-browser.mjs';
import { requireExactCaptureState } from './dev/compare-capture-state.mjs';

const execute = promisify(execFile);
const SDK = fileURLToPath(new URL('../', import.meta.url));
const MIB = 1024 * 1024;
const MAX_SOURCE = 8 * MIB;
const MAX_NATIVE = 128 * MIB;
const MAX_RESOURCES = 256 * MIB;
const hash = (bytes) => createHash('sha256').update(bytes).digest('hex');
const HELP = `Usage: node scripts/capture-scene.mjs --project ROOT --request FILE --output NEW_DIRECTORY
  [--backend webgpu|webgl] [--width 1280] [--height 720]
  [--engine PATH] [--web DIRECTORY] [--timeout-ms 120000] [--executable CHROMIUM] [--software]

FILE is the existing engine effects preview_scene request, including original
document_revision and validation_catalog guards, ticks (0..600) and optional u32 seed.
Observe guards with engine effects action inspect first. This tool supports one
engine-only scene in a manifest-free fixture, with no prefab/world/recipe sources.
It runs no build/export, uses shared player UI/rendering and produces capture.png,
native.json and capture.json after exact complete native/Wasm state verification.
Audio and live device input are disabled. Run each GPU backend separately.`;

function integer(value, min, max, name) {
  assert.ok(Number.isSafeInteger(value) && value >= min && value <= max, `Invalid ${name}`);
  return value;
}
export function validateSceneCaptureRequest(request) {
  assert.ok(request && typeof request === 'object' && !Array.isArray(request), 'Invalid request');
  const keys = new Set([
    'action',
    'scene',
    'ticks',
    'seed',
    'document_revision',
    'validation_catalog',
  ]);
  assert.ok(
    Object.keys(request).every((key) => keys.has(key)),
    'Unknown preview request field',
  );
  assert.equal(request.action, 'preview_scene', 'Capture requires effects preview_scene');
  assert.ok(
    typeof request.scene === 'string' &&
      request.scene.length <= 4096 &&
      !isAbsolute(request.scene) &&
      !request.scene.split(/[\\/]/).includes('..') &&
      request.scene.endsWith('.json'),
    'scene must be a project-relative JSON path',
  );
  integer(request.ticks, 0, 600, 'preview ticks');
  integer(request.seed ?? 1, 0, 0xffffffff, 'preview seed');
  for (const name of ['document_revision', 'validation_catalog'])
    assert.match(request[name] ?? '', /^[0-9a-f]{64}$/, `Original ${name} required`);
}

async function boundedFile(path, maximum) {
  const info = await lstat(path);
  assert.ok(info.isFile() && info.size <= maximum, `Oversized, linked or non-file input: ${path}`);
  const bytes = await readFile(path);
  assert.ok(bytes.length <= maximum, `Input grew beyond bound: ${path}`);
  return bytes;
}

async function executableHash(path) {
  const info = await lstat(path);
  assert.ok(info.isFile() && info.size <= 512 * MIB, 'Engine executable exceeds 512 MiB');
  const digest = createHash('sha256');
  let bytes = 0;
  for await (const chunk of createReadStream(path)) {
    bytes += chunk.length;
    assert.ok(bytes <= 512 * MIB, 'Engine executable grew beyond bound');
    digest.update(chunk);
  }
  return digest.digest('hex');
}

export async function verifyOriginalScene(path, expected) {
  assert.ok(
    (await boundedFile(path, MAX_SOURCE)).equals(expected),
    'Original scene source changed',
  );
}

async function requireFixtureRoot(root) {
  try {
    await lstat(join(root, 'engine.toml'));
  } catch (error) {
    if (error.code === 'ENOENT') return;
    throw error;
  }
  throw new Error('Scene capture requires a manifest-free fixture; use debugger capture for games');
}

function requireSingleScene(scene) {
  assert.ok(
    scene.entities && Object.keys(scene.entities).length <= 512,
    'Invalid scene entity bound',
  );
  for (const entity of Object.values(scene.entities)) {
    for (const component of Object.keys(entity.components ?? {})) {
      assert.ok(
        !/^engine\.(?:prefab|world|recipe)/.test(component),
        'Scene capture does not support prefab, world or recipe read sets',
      );
    }
  }
}

// Freeze all fixture content-addressed assets, rather than guess component paths.
// Native preview validates declared dependencies; every served byte also verifies
// its content ID. Recording/rechecking the complete bounded directory is a safe
// conservative read set for this deliberately small fixture mode.
async function fixtureAssets(root) {
  const assets = new Map();
  let entries;
  try {
    const assetRoot = join(root, 'assets');
    assert.ok((await lstat(assetRoot)).isDirectory(), 'Asset directory may not be a symlink');
    entries = await readdir(assetRoot, { withFileTypes: true });
  } catch (error) {
    if (error.code === 'ENOENT') return assets;
    throw error;
  }
  assert.ok(entries.length <= 2048, 'Fixture asset directory exceeds 2048 entries');
  let total = 0;
  for (const entry of entries.sort((a, b) => a.name.localeCompare(b.name))) {
    const match = /^([0-9a-f]{64})\.([a-z]+)$/.exec(entry.name);
    if (!match) continue;
    assert.ok(entry.isFile(), 'Content assets must be regular files');
    assert.ok(!assets.has(match[1]), 'Ambiguous asset extensions for content ID');
    const bytes = await boundedFile(join(root, 'assets', entry.name), 32 * MIB);
    total += bytes.length;
    assert.ok(
      total <= MAX_RESOURCES && assets.size < 512,
      'Fixture assets exceed 256 MiB/512 files',
    );
    assert.equal(hash(bytes), match[1], `Asset SHA256 integrity check failed: ${entry.name}`);
    assets.set(match[1], { name: entry.name, bytes });
  }
  return assets;
}

async function freezeWeb(root) {
  const files = new Map();
  const names = (await readdir(root)).filter((name) => /\.(?:js|css)$/.test(name)).sort();
  names.push('pkg/engine_web.js', 'pkg/engine_web_bg.wasm');
  assert.ok(names.length <= 256, 'Web runtime file count exceeds bound');
  let total = 0;
  for (const name of names) {
    const bytes = await boundedFile(join(root, name), 64 * MIB);
    total += bytes.length;
    assert.ok(total <= MAX_RESOURCES, 'Web runtime exceeds 256 MiB');
    files.set('/' + name, {
      body: bytes,
      type: name.endsWith('.wasm')
        ? 'application/wasm'
        : name.endsWith('.css')
          ? 'text/css'
          : 'text/javascript',
    });
  }
  return files;
}

export async function verifySceneCaptureState(actual, native, { output, phase }) {
  for (const field of ['snapshot', 'checkpoint'])
    await requireExactCaptureState(actual[field], native.preview[field], {
      output,
      name: `${phase}-${field}`,
    });
}

export async function runSceneCapture({
  project,
  requestPath,
  output,
  engine = join(SDK, 'target/debug/engine'),
  web = join(SDK, 'web'),
  backend = 'webgpu',
  width = 1280,
  height = 720,
  timeoutMs = 120000,
  executable,
  software = false,
  signal,
}) {
  assert.ok(['webgpu', 'webgl'].includes(backend), 'Invalid backend');
  integer(width, 1, 2048, 'width');
  integer(height, 1, 2048, 'height');
  integer(timeoutMs, 100, 600000, 'timeout');
  const started = performance.now();
  project = await realpath(resolve(project));
  engine = await realpath(resolve(engine));
  web = await realpath(resolve(web));
  output = resolve(output);
  const requestBytes = await boundedFile(resolve(requestPath), MAX_SOURCE);
  const request = JSON.parse(requestBytes);
  validateSceneCaptureRequest(request);
  await requireFixtureRoot(project);
  const scenePath = await realpath(resolve(project, request.scene));
  assert.ok(scenePath.startsWith(project + sep), 'Scene escapes fixture root');
  const source = await boundedFile(scenePath, MAX_SOURCE);
  assert.equal(
    hash(source),
    request.document_revision,
    'Original document_revision differs from source',
  );
  requireSingleScene(JSON.parse(source));
  await mkdir(dirname(output), { recursive: true });
  await mkdir(output); // Admission must never replace existing evidence.
  const pinnedRequest = join(output, 'request.json');
  await writeFile(pinnedRequest, requestBytes, { flag: 'wx' });
  const controller = new AbortController();
  const abort = () => controller.abort(signal?.reason ?? new Error('Scene capture cancelled'));
  signal?.addEventListener('abort', abort, { once: true });
  if (signal?.aborted) abort();
  let browser;
  let server;
  let staging;
  let report;
  const timer = setTimeout(
    () => controller.abort(new Error('Scene capture deadline exceeded')),
    timeoutMs,
  );
  const stopBrowser = () => void browser?.close().catch(() => {});
  controller.signal.addEventListener('abort', stopBrowser);
  async function nativePreview() {
    controller.signal.throwIfAborted();
    const { stdout } = await execute(
      engine,
      ['effects', '--project', project, '--request', pinnedRequest],
      { maxBuffer: MAX_NATIVE, signal: controller.signal, encoding: 'utf8' },
    ).catch((error) => {
      // Public CLI failures already supply a structured JSON envelope.
      if (error.stdout)
        throw new Error(`Native effects preview failed: ${error.stdout.slice(0, 8192)}`);
      throw error;
    });
    const response = JSON.parse(stdout);
    assert.equal(response.ok, true, `Native preview failed: ${stdout.slice(0, 8192)}`);
    assert.equal(
      response.result.document_revision,
      request.document_revision,
      'Native scene guard changed',
    );
    assert.equal(
      response.result.validation_catalog,
      request.validation_catalog,
      'Native catalog guard changed',
    );
    assert.equal(response.result.preview?.browser_constructor, 'WasmSimulation.effects_preview');
    assert.equal(response.result.path, request.scene, 'Native scene path changed');
    assert.equal(response.result.preview.ticks, request.ticks, 'Native tick request changed');
    assert.equal(response.result.preview.seed, request.seed ?? 1, 'Native seed request changed');
    return response.result;
  }
  try {
    const harnessFiles = new Map();
    for (const name of [
      'capture-scene.mjs',
      'capture-scene-page.mjs',
      'compare-capture-state.mjs',
      'performance-browser.mjs',
      'browser-tools.mjs',
    ]) {
      const path = fileURLToPath(new URL(name, import.meta.url));
      harnessFiles.set(name, { path, bytes: await boundedFile(path, MIB) });
    }
    const engineSha = await executableHash(engine);
    const native = await nativePreview();
    requireSingleScene(native.preview.scene);
    const assets = await fixtureAssets(project);
    const routes = await freezeWeb(web);
    const webFiles = [...routes].map(([path, file]) => ({
      path,
      sha256: hash(file.body),
      bytes: file.body.length,
    }));
    const worker = harnessFiles.get('capture-scene-page.mjs').bytes;
    const html =
      Buffer.from(`<!doctype html><meta charset="utf-8"><link rel="icon" href="data:,"><link rel="stylesheet" href="/player.css">
<style>html,body{margin:0;width:100%;height:100%;overflow:hidden}canvas,#game-ui{position:absolute;inset:0;width:100%;height:100%}#game-ui{pointer-events:none}</style>
<canvas></canvas><div id="game-ui"></div><script>window.captureReady=import('/__capture.js');window.captureReady.catch(()=>{});</script>`);
    routes.set('/__capture.html', { body: html, type: 'text/html' });
    routes.set('/__capture.js', { body: worker, type: 'text/javascript' });
    const nativeBytes = Buffer.from(JSON.stringify(native));
    assert.ok(nativeBytes.length <= MAX_NATIVE, 'Native preview exceeds bound');
    routes.set('/__native.json', { body: nativeBytes, type: 'application/json' });
    for (const [id, asset] of assets)
      routes.set('/assets/' + id, { body: asset.bytes, type: 'application/octet-stream' });
    // The fallback directory is empty: only frozen routes can be served.
    staging = await mkdtemp(join(tmpdir(), 'engine-scene-capture-'));
    server = await staticServer(staging, { routes, compression: false });
    controller.signal.throwIfAborted();
    browser = await launchBrowser({ executable, software, handleSignals: false });
    controller.signal.throwIfAborted();
    const page = await browser.newPage({ viewport: { width, height }, deviceScaleFactor: 1 });
    const errors = [];
    page.on('pageerror', (error) => errors.push(String(error)));
    await page.goto(`${server.url}/__capture.html`, { waitUntil: 'domcontentloaded' });
    await page.evaluate(() => window.captureReady.then(() => true));
    await verifySceneCaptureState(await page.evaluate(() => sceneCapture.observation()), native, {
      output,
      phase: 'initial',
    });
    const frame = await page.evaluate((backend) => sceneCapture.draw(backend), backend);
    await verifySceneCaptureState(await page.evaluate(() => sceneCapture.observation()), native, {
      output,
      phase: 'drawn',
    });
    const png = await page.screenshot({ timeout: Math.min(timeoutMs, 30000) });
    assert.ok(png.length <= 32 * MIB, 'PNG exceeds 32 MiB');
    await writeFile(join(output, 'capture.png'), png, { flag: 'wx' });
    await verifySceneCaptureState(await page.evaluate(() => sceneCapture.observation()), native, {
      output,
      phase: 'captured',
    });
    assert.deepEqual(errors, [], 'Browser errors during capture');
    assert.deepEqual(frame.errors, [], 'UI errors during capture');
    assert.ok(
      server.requests.every((item) => item.status === 200),
      'Capture resource request failed',
    );
    await verifyOriginalScene(scenePath, source);
    await requireFixtureRoot(project);
    const finalNative = await nativePreview(); // Recheck the same guards; never refresh them.
    await verifyOriginalScene(scenePath, source);
    assert.equal(await executableHash(engine), engineSha, 'Engine executable changed');
    const finalAssets = await fixtureAssets(project);
    assert.deepEqual(
      [...finalAssets.keys()],
      [...assets.keys()],
      'Fixture asset inventory changed',
    );
    for (const [id, asset] of assets)
      assert.equal(finalAssets.get(id).name, asset.name, 'Fixture asset path changed');
    assert.deepEqual(finalNative, native, 'Guarded native preview changed during capture');
    assert.ok(
      (await boundedFile(pinnedRequest, MAX_SOURCE)).equals(requestBytes),
      'Pinned capture request changed',
    );
    for (const { path, bytes } of harnessFiles.values())
      assert.ok((await boundedFile(path, MIB)).equals(bytes), 'Capture harness changed');
    controller.signal.throwIfAborted();
    await writeFile(join(output, 'native.json'), nativeBytes, { flag: 'wx' });
    report = {
      format: 'engine-scene-capture',
      version: 1,
      passed: true,
      scope:
        'Single guarded engine-only scene preview; exact complete native/Wasm snapshot and checkpoint; shared player UI and GPU rendering. No game publication, live input, audible output or cross-backend pixel identity claim.',
      project,
      scene: request.scene,
      guards: {
        document_revision: request.document_revision,
        validation_catalog: request.validation_catalog,
      },
      request: { sha256: hash(requestBytes), bytes: requestBytes.length },
      engine: { path: engine, sha256: engineSha },
      web: { root: web, files: webFiles },
      harness: {
        worker_sha256: hash(worker),
        html_sha256: hash(html),
        files: [...harnessFiles].map(([path, file]) => ({
          path,
          sha256: hash(file.bytes),
          bytes: file.bytes.length,
        })),
      },
      assets: [...assets].map(([id, asset]) => ({
        id,
        path: 'assets/' + asset.name,
        bytes: asset.bytes.length,
      })),
      native: { path: 'native.json', sha256: hash(nativeBytes), bytes: nativeBytes.length },
      verification: 'exact_snapshot_and_checkpoint_before_and_after_rendering',
      tick: native.preview.snapshot.tick,
      seed: native.preview.seed,
      state_hash: native.preview.snapshot.state_hash,
      backend,
      software,
      frame,
      image: { path: 'capture.png', sha256: hash(png), bytes: png.length },
      elapsed_ms: performance.now() - started,
    };
  } finally {
    clearTimeout(timer);
    signal?.removeEventListener('abort', abort);
    controller.signal.removeEventListener('abort', stopBrowser);
    const cleaned = await Promise.allSettled([
      browser?.close(),
      server?.close(),
      staging ? rm(staging, { recursive: true, force: true }) : undefined,
    ]);
    const failures = cleaned
      .filter((result) => result.status === 'rejected')
      .map((result) => result.reason);
    if (failures.length) throw new AggregateError(failures, 'Scene capture cleanup failed');
  }
  // A passing receipt also requires successful teardown. Failed runs retain any
  // images/diagnostics for inspection, but never publish capture.json.
  const reportBytes = Buffer.from(JSON.stringify(report, null, 2) + '\n');
  assert.ok(reportBytes.length <= 16 * MIB, 'Capture report exceeds 16 MiB');
  await writeFile(join(output, 'capture.json'), reportBytes, { flag: 'wx' });
  return report;
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const options = argumentsMap();
  if (options.has('help')) {
    console.log(HELP);
  } else {
    const known = new Set([
      'project',
      'request',
      'output',
      'engine',
      'web',
      'backend',
      'width',
      'height',
      'timeout-ms',
      'executable',
      'software',
    ]);
    for (const [key, value] of options) {
      assert.ok(known.has(key), `Unknown option --${key}`);
      if (key === 'software') assert.equal(value, true, '--software takes no value');
      else assert.equal(typeof value, 'string', `--${key} requires a value`);
    }
    for (const key of ['project', 'request', 'output'])
      assert.ok(typeof options.get(key) === 'string', `--${key} required\n${HELP}`);
    const controller = new AbortController();
    const stop = () => controller.abort(new Error('Scene capture cancelled'));
    process.once('SIGINT', stop);
    process.once('SIGTERM', stop);
    try {
      const report = await runSceneCapture({
        project: options.get('project'),
        requestPath: options.get('request'),
        output: options.get('output'),
        engine: options.get('engine'),
        web: options.get('web'),
        backend: options.get('backend'),
        width: options.has('width') ? Number(options.get('width')) : undefined,
        height: options.has('height') ? Number(options.get('height')) : undefined,
        timeoutMs: options.has('timeout-ms') ? Number(options.get('timeout-ms')) : undefined,
        executable: options.get('executable'),
        software: options.has('software'),
        signal: controller.signal,
      });
      console.log(
        JSON.stringify({
          passed: report.passed,
          output: resolve(options.get('output')),
          tick: report.tick,
          backend: report.backend,
        }),
      );
    } finally {
      process.removeListener('SIGINT', stop);
      process.removeListener('SIGTERM', stop);
    }
  }
}
