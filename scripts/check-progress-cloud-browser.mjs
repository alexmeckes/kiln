// Authenticated HTTPS proxy + production cloud server, real Chromium/WebKit
// IndexedDB and shared progress controls. Migration callback is a fixture; Rust
// server validates the original envelopes. No new game or private build cache.
import assert from 'node:assert/strict';
import { spawn, execFileSync } from 'node:child_process';
import { createServer } from 'node:https';
import { request as httpRequest } from 'node:http';
import { createHash, randomBytes } from 'node:crypto';
import { readFile, writeFile, mkdir, rm } from 'node:fs/promises';
import { resolve } from 'node:path';
import { loadBrowserTools } from './browser-tools.mjs';
const { chromium, webkit } = loadBrowserTools();
if (process.argv.length !== 4)
  throw new Error('Usage: node scripts/check-progress-cloud-browser.mjs NEW_OUTPUT SAVES_JSON');
const output = resolve(process.argv[2]);
const savesPath = resolve(process.argv[3]);
// Validate inputs before creating private material or opening a local server.
const saves = JSON.parse(await readFile(savesPath, 'utf8'));
assert(
  Array.isArray(saves) && saves.length >= 4 && saves.every((save) => typeof save === 'string'),
  'SAVES_JSON must contain at least four progress envelope strings from cloud_progress_fixture',
);
await mkdir(output, { recursive: false });
const privateDir = resolve(output, 'private');
await mkdir(privateDir, { mode: 0o700 });
const key = resolve(privateDir, 'key.pem'),
  cert = resolve(privateDir, 'cert.pem');
let child,
  server,
  upstream,
  origin,
  dropNext = false;
const report = {
  passed: false,
  browsers: [],
  saves_sha256: createHash('sha256').update(JSON.stringify(saves)).digest('hex'),
};
try {
  execFileSync(
    'openssl',
    [
      'req',
      '-x509',
      '-newkey',
      'rsa:2048',
      '-nodes',
      '-keyout',
      key,
      '-out',
      cert,
      '-days',
      '1',
      '-subj',
      '/CN=localhost',
    ],
    { stdio: 'ignore', timeout: 30000 },
  );
  const token = randomBytes(32).toString('hex'),
    bridge = randomBytes(32).toString('hex');
  server = createServer(
    { key: await readFile(key), cert: await readFile(cert) },
    async (req, res) => {
      try {
        if (req.url === '/cloud-progress') {
          if (req.method !== 'POST') {
            res.writeHead(405).end();
            return;
          }
          const chunks = [];
          let length = 0;
          for await (const c of req) {
            length += c.length;
            if (length > 8 * 1024 * 1024) throw new Error('Request capacity');
            chunks.push(c);
          }
          const body = Buffer.concat(chunks);
          const reply = await new Promise((resolve, reject) => {
            const forward = httpRequest(
              `http://127.0.0.1:${upstream}/cloud-progress`,
              {
                method: 'POST',
                headers: {
                  Host: new URL(origin).host,
                  Origin: req.headers.origin || '',
                  Authorization: req.headers.authorization || '',
                  'Content-Type': req.headers['content-type'] || '',
                  'X-Forwarded-Proto': 'https',
                  'X-Engine-Proxy-Token': bridge,
                },
              },
              (upstreamResponse) => {
                const data = [];
                upstreamResponse.on('data', (chunk) => data.push(chunk));
                upstreamResponse.on('end', () =>
                  resolve({
                    status: upstreamResponse.statusCode,
                    ok: upstreamResponse.statusCode === 200,
                    bytes: Buffer.concat(data),
                  }),
                );
              },
            );
            forward.on('error', reject);
            forward.end(body);
          });
          const bytes = reply.bytes;
          if (dropNext && JSON.parse(body).action === 'write' && reply.ok) {
            dropNext = false;
            res.writeHead(503, { 'Content-Type': 'application/json' }).end(
              JSON.stringify({
                ok: false,
                error: { code: 'cloud_io', message: 'Proxy lost the committed receipt' },
              }),
            );
            return;
          }
          res
            .writeHead(reply.status, {
              'Content-Type': 'application/json',
              'Cache-Control': 'no-store',
            })
            .end(bytes);
          return;
        }
        if (req.url === '/') {
          res
            .writeHead(200, { 'Content-Type': 'text/html' })
            .end(
              '<!doctype html><title>Cloud progress diagnostic</title><style>body{font:16px system-ui;max-width:900px;margin:30px auto}input{display:block;width:90%;margin:8px}button{padding:8px;margin:4px}pre{white-space:pre-wrap}</style><h1>Cloud progress diagnostic</h1><section id="progress"></section>',
            );
          return;
        }
        const name = req.url.slice(1);
        if (!/^[a-z0-9-]+\.js$/.test(name)) {
          res.writeHead(404).end();
          return;
        }
        res
          .writeHead(200, { 'Content-Type': 'text/javascript' })
          .end(await readFile(resolve('web', name)));
      } catch (error) {
        res.writeHead(500).end(String(error));
      }
    },
  );
  await new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(0, '127.0.0.1', resolve);
  });
  origin = `https://127.0.0.1:${server.address().port}`;
  await writeFile(
    resolve(privateDir, 'credentials.json'),
    JSON.stringify({
      credentials: [
        {
          token_sha256: createHash('sha256').update(token).digest('hex'),
          account: 'fixture-account',
          game_id: 'fixture.progress',
        },
      ],
    }),
    { mode: 0o600 },
  );
  await writeFile(
    resolve(privateDir, 'proxy.json'),
    JSON.stringify({ origin, bridge_token: bridge }),
    { mode: 0o600 },
  );
  child = spawn(
    resolve('target/debug/engine'),
    [
      'cloud-progress-serve',
      '--store',
      resolve(output, 'store'),
      '--credentials',
      resolve(privateDir, 'credentials.json'),
      '--proxy',
      resolve(privateDir, 'proxy.json'),
      '--port',
      '0',
    ],
    { stdio: ['ignore', 'ignore', 'pipe'] },
  );
  let logs = '',
    startupError;
  child.once('error', (error) => {
    startupError = error;
  });
  child.stderr.on('data', (c) => {
    logs += c;
    const match = logs.match(/loopback port (\d+)/);
    if (match) upstream = Number(match[1]);
  });
  for (let i = 0; !upstream && i < 100; i++) {
    if (startupError) throw startupError;
    if (child.exitCode !== null) throw new Error(logs);
    await new Promise((r) => setTimeout(r, 50));
  }
  assert(upstream, logs);
  for (const [name, engine] of [
    ['chromium', chromium],
    ['webkit', webkit],
  ]) {
    const browser = await engine.launch({ headless: true });
    try {
      const contexts = await Promise.all([
        browser.newContext({ ignoreHTTPSErrors: true }),
        browser.newContext({ ignoreHTTPSErrors: true }),
      ]);
      const pages = await Promise.all(contexts.map((c) => c.newPage()));
      const errors = [];
      for (const page of pages) page.on('pageerror', (e) => errors.push(e.message));
      const slot = `${name}-progress`;
      for (const page of pages) {
        await page.goto(origin);
        await page.evaluate(
          async ({ token, saves, slot }) => {
            const { ProgressPanel } = await import('/progress-panel.js');
            globalThis.fixtureSaves = saves;
            globalThis.selectedSave = 0;
            const owner = {
              progress_catalog_json: () =>
                JSON.stringify({ game_id: 'fixture.progress', schema_version: 1 }),
              save_progress: () => fixtureSaves[selectedSave],
              prepare_progress: (json) =>
                JSON.stringify({
                  preparation_hash: JSON.parse(json).checksum,
                  changes: [],
                  steps: [],
                }),
            };
            globalThis.panel = new ProgressPanel(document.querySelector('#progress'), {
              runtime: () => owner,
              project: () => 'cloud-fixture',
              load: async () => {
                throw new Error('Sync must not load a runtime');
              },
            });
            panel.control('slot').value = slot;
            panel.cloud.control('token').value = token;
            await panel.cloud.perform('connect');
          },
          { token, saves, slot },
        );
      }
      const [a, b] = pages;
      const localSave = async (page, index) =>
        page.evaluate(async (index) => {
          selectedSave = index;
          await panel.perform('inspect');
          await panel.perform('save');
          if (panel.control('status').dataset.error === 'true')
            throw new Error(panel.control('status').textContent);
        }, index);
      for (const page of pages) await page.locator('summary').click();
      const cloud = async (page, action) => {
        await page.locator(`[data-cloud="${action}"]`).click();
        await page.waitForFunction(() => !panel.cloud.working);
        return page.locator('[data-cloud="status"]').textContent();
      };
      await localSave(a, 0);
      assert.match(await cloud(a, 'inspect'), /Copies inspected/);
      assert.match(await cloud(a, 'push'), /uploaded/);
      assert.match(await cloud(b, 'inspect'), /Copies inspected/);
      assert.match(await cloud(b, 'pull'), /saved locally/);
      assert.equal(
        await b.evaluate(
          async () =>
            JSON.parse((await panel.context().slots.inspect(panel.context().slot)).json).data.level,
        ),
        1,
      );
      await localSave(a, 1);
      await localSave(b, 2);
      assert.match(await cloud(a, 'inspect'), /Copies inspected/);
      assert.match(await cloud(b, 'inspect'), /Copies inspected/);
      assert.match(await cloud(a, 'push'), /uploaded/);
      assert.match(await cloud(b, 'push'), /changed/);
      assert.equal(
        await b.evaluate(
          async () =>
            JSON.parse((await panel.context().slots.inspect(panel.context().slot)).json).data.level,
        ),
        3,
      );
      assert.match(await cloud(b, 'inspect'), /Copies inspected/);
      assert.match(await cloud(b, 'pull'), /saved locally/);
      await localSave(a, 3);
      assert.match(await cloud(a, 'inspect'), /Copies inspected/);
      dropNext = true;
      assert.match(await cloud(a, 'push'), /uncertain/);
      assert.equal(await a.evaluate(() => Boolean(panel.cloud.client.pending)), true);
      assert.match(await cloud(a, 'retry'), /resolved/);
      assert.match(await cloud(a, 'inspect'), /Copies inspected/);
      assert.equal(
        await a.evaluate(() => JSON.parse(panel.cloud.observed.remote.json).data.level),
        4,
      );
      // UI click, real DOM and independent IndexedDB contexts all exercised.
      await a.screenshot({ path: resolve(output, `${name}.png`), fullPage: true });
      assert.deepEqual(errors, []);
      report.browsers.push({
        name,
        checks: [
          'authenticated HTTPS same-origin proxy',
          'independent IndexedDB download',
          'two-writer conflict preserves losing local copy',
          'explicit reviewed replacement',
          'lost committed response retry',
          'sync never invokes runtime load',
        ],
      });
      for (const context of contexts) await context.close();
    } finally {
      await browser.close();
    }
  }
  report.passed = true;
  report.scope =
    'Production Rust storage/auth/HTTPS proxy and browser client/controls/IndexedDB. Local self-signed TLS trust exception; fixture migration callback, no deployment or new game.';
} catch (error) {
  report.error = String(error.stack || error);
  throw error;
} finally {
  if (child?.pid && child.exitCode === null) {
    child.kill('SIGTERM');
    await new Promise((r) => child.once('exit', r));
  }
  if (server?.listening) await new Promise((r) => server.close(r));
  await rm(privateDir, { recursive: true, force: true });
  report.private_credentials_removed = true;
  await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2));
}
console.log(JSON.stringify({ passed: true, output }));
