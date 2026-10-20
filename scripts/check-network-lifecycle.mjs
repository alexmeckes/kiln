// One SDK fixture, one warm Cargo target; never create a disposable game/cache.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { createHash } from 'node:crypto';
import { createServer } from 'node:http';
import { mkdirSync, readFileSync, writeFileSync, statfsSync } from 'node:fs';
import { resolve, extname, sep } from 'node:path';
import { fileURLToPath } from 'node:url';
import { loadBrowserTools } from './browser-tools.mjs';

const { chromium, webkit } = loadBrowserTools();
const root = fileURLToPath(new URL('../', import.meta.url));
if (process.argv.length !== 3)
  throw new Error('Usage: node scripts/check-network-lifecycle.mjs NEW_OUTPUT');
const output = resolve(process.argv[2]);
mkdirSync(output, { recursive: false });
const report = {
  passed: false,
  scope:
    'Exact native/browser-Wasm authority, actual HTTP preloading, peer projections, restore and terrain unloading. No GPU rendering or network transport claim.',
  browsers: {},
};
let server;
let browser;
const run = (program, args, capture = false) =>
  execFileSync(program, args, {
    cwd: root,
    encoding: 'utf8',
    stdio: capture ? ['ignore', 'pipe', 'inherit'] : 'inherit',
    timeout: 600_000,
    maxBuffer: 64 * 1024 * 1024,
  });
try {
  const disk = statfsSync(root);
  assert(disk.bavail * disk.bsize >= 12 * 1024 ** 3, 'At least 12 GiB free required');
  const common = ['--locked', '-p', 'engine_runtime', '--example', 'network_lifecycle'];
  const nativeText = run('cargo', ['run', '--quiet', ...common], true);
  writeFileSync(resolve(output, 'native.json'), nativeText);
  const native = JSON.parse(nativeText);
  run('cargo', ['build', ...common, '--release', '--target', 'wasm32-unknown-unknown']);
  const wasm = resolve(
    root,
    'target/wasm32-unknown-unknown/release/examples/network_lifecycle.wasm',
  );
  run(process.env.WASM_BINDGEN || resolve(root, '.tools/bin/wasm-bindgen'), [
    wasm,
    '--target',
    'web',
    '--out-dir',
    resolve(output, 'pkg'),
  ]);
  report.wasm_sha256 = createHash('sha256').update(readFileSync(wasm)).digest('hex');
  report.native_sha256 = createHash('sha256')
    .update(readFileSync(resolve(root, 'target/debug/examples/network_lifecycle')))
    .digest('hex');
  const requests = [];
  const assets = new Map(
    Object.entries(native[0].assets).map(([id, bytes]) => [id, Buffer.from(bytes)]),
  );
  server = createServer((req, res) => {
    try {
      const path = new URL(req.url, 'http://localhost').pathname;
      res.setHeader('Cache-Control', 'no-store');
      if (path === '/') {
        res.setHeader('Content-Type', 'text/html');
        res.end('<!doctype html><title>Engine lifecycle fixture</title>');
        return;
      }
      if (path.startsWith('/assets/')) {
        const id = path.slice('/assets/'.length);
        const data = assets.get(id);
        if (!data) {
          res.writeHead(404).end();
          return;
        }
        requests.push(id);
        res.setHeader('Content-Type', 'image/png');
        res.end(data);
        return;
      }
      let file;
      if (path === '/fixture.mjs')
        file = resolve(root, 'scripts/fixtures/network-lifecycle-browser.mjs');
      else {
        const base = path.startsWith('/pkg/')
          ? resolve(output, 'pkg')
          : path.startsWith('/web/')
            ? resolve(root, 'web')
            : null;
        if (!base) {
          res.writeHead(404).end();
          return;
        }
        file = resolve(base, path.slice(5));
        if (!file.startsWith(base + sep)) {
          res.writeHead(404).end();
          return;
        }
      }
      res.setHeader(
        'Content-Type',
        extname(file) === '.wasm' ? 'application/wasm' : 'text/javascript',
      );
      res.end(readFileSync(file));
    } catch {
      res.writeHead(404).end();
    }
  });
  await new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', resolve);
  });
  for (const [name, engine] of Object.entries({ chromium, webkit })) {
    browser = await engine.launch({ headless: true });
    const page = await browser.newPage();
    const errors = [];
    page.on('pageerror', (error) => errors.push(String(error)));
    await page.goto(`http://127.0.0.1:${server.address().port}/`);
    const start = requests.length;
    const result = await page.evaluate(async () => (await import('/fixture.mjs')).run());
    writeFileSync(resolve(output, `${name}.json`), JSON.stringify(result, null, 2));
    assert.deepEqual(result.tape, native, `${name}: complete native/Wasm lifecycle equality`);
    assert.deepEqual(errors, [], `${name}: no browser exceptions`);
    assert.deepEqual(
      requests.slice(start),
      [native[0].preload.assets[0].id, native[2].preload.assets[0].id],
      `${name}: shared foreground fetch, no terrain manifest downloads`,
    );
    report.browsers[name] = {
      passed: true,
      asset_requests: requests.slice(start),
      cache: result.cache,
    };
    await browser.close();
    browser = null;
  }
  report.passed = true;
} catch (error) {
  report.error = String(error.stack || error);
  throw error;
} finally {
  try {
    await browser?.close();
  } finally {
    if (server?.listening) await new Promise((resolve) => server.close(resolve));
    writeFileSync(resolve(output, 'report.json'), JSON.stringify(report, null, 2));
  }
}
console.log(JSON.stringify({ passed: true, report: resolve(output, 'report.json') }));
