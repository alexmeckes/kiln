// Real browser networking complements the device-boundary checks and native
// shell acceptance. Requires installed Playwright Chromium and WebKit browsers.
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { loadBrowserTools } from './browser-tools.mjs';

const { chromium, webkit } = loadBrowserTools();
const adapter = await readFile(new URL('../web/desktop-storage.js', import.meta.url), 'utf8');
const token = 'b'.repeat(32);
const requests = [];
let origin;
const server = createServer(async (request, response) => {
  if (request.url === `/${token}/desktop-storage.js`) {
    response.setHeader('Content-Type', 'text/javascript');
    response.end(adapter);
    return;
  }
  if (request.url === `/${token}/__desktop/saves` && request.method === 'POST') {
    const chunks = [];
    for await (const chunk of request) chunks.push(chunk);
    requests.push({
      origin: request.headers.origin ?? null,
      referer: request.headers.referer ?? null,
      request: JSON.parse(Buffer.concat(chunks).toString()),
    });
    response.setHeader('Content-Type', 'application/json');
    if (request.headers.origin !== origin) {
      response.statusCode = 403;
      response.end(JSON.stringify({ ok: false, error: { message: 'Forbidden origin' } }));
    } else {
      response.end(JSON.stringify({ ok: true, result: [] }));
    }
    return;
  }
  response.setHeader('Content-Type', 'text/html');
  // Match the native server's document policy: the adapter must explicitly
  // preserve Origin even when the enclosing document suppresses referrers.
  response.setHeader('Referrer-Policy', 'no-referrer');
  response.end('<!doctype html><html><body>Desktop storage network fixture</body></html>');
});
await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
origin = `http://127.0.0.1:${server.address().port}`;
const report = {
  passed: false,
  scope: 'Real Chromium/WebKit HTTP headers; no native shell, persistence or GPU claim',
  browsers: [],
};
try {
  for (const [name, engine] of [
    ['chromium', chromium],
    ['webkit', webkit],
  ]) {
    const browser = await engine.launch({ headless: true });
    try {
      const page = await browser.newPage();
      await page.goto(`${origin}/${token}/index.html`);
      const start = requests.length;
      const result = await page.evaluate(
        async ({ origin, token }) => {
          const { createDesktopStorage } = await import(`/${token}/desktop-storage.js`);
          const storageUrl = `${origin}/${token}/__desktop/saves`;
          const descriptor = Object.freeze({
            app_id: 'com.example.network-check',
            storage_url: storageUrl,
          });
          const items = await createDesktopStorage(descriptor, location.href).getAll();
          // This former policy reproduces WebKit's null-Origin failure and
          // protects the server-side strict check against accidental relaxation.
          const negative = await fetch(storageUrl, {
            method: 'POST',
            mode: 'same-origin',
            referrerPolicy: 'no-referrer',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify({ action: 'get_all' }),
          });
          return { items, previous_policy_status: negative.status };
        },
        { origin, token },
      );
      const observed = requests.slice(start);
      assert.deepEqual(result.items, []);
      assert.equal(observed.length, 2);
      assert.equal(observed[0].origin, origin);
      assert.equal(observed[0].referer, `${origin}/`);
      assert(!observed[0].referer.includes(token));
      if (name === 'webkit') {
        assert.equal(result.previous_policy_status, 403);
        assert.equal(observed[1].origin, 'null');
      }
      report.browsers.push({ name, passed: true, result, requests: observed });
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
