// Exercise the ship uploader across a real page reload without building a game or Wasm.
// Playwright serves the production modules and acknowledges uploads locally.
import assert from 'node:assert/strict';
import { fileURLToPath } from 'node:url';
import { launchBrowser } from './performance-browser.mjs';

const origin = 'https://game.test';
const browser = await launchBrowser();
try {
  const page = await browser.newPage();
  const received = [];
  await page.route(origin + '/**', async (route) => {
    const path = new URL(route.request().url()).pathname;
    if (path === '/')
      return route.fulfill({ contentType: 'text/html', body: '<title>Game</title>' });
    if (path === '/events') {
      const ids = route
        .request()
        .postDataJSON()
        .events.map((event) => event.id);
      received.push(...ids);
      return route.fulfill({ json: { accepted: ids } });
    }
    if (['/platform-slice.js', '/analytics-uploader.js'].includes(path)) {
      return route.fulfill({
        path: fileURLToPath(new URL('../web/ship' + path, import.meta.url)),
        contentType: 'text/javascript',
      });
    }
    return route.abort();
  });
  async function openUploader() {
    await page.evaluate(async () => {
      const { PlatformStore } = await import('./platform-slice.js');
      const { AnalyticsUploader } = await import('./analytics-uploader.js');
      window.allowed = true;
      window.uploader = new AnalyticsUploader({
        endpoint: location.origin + '/events',
        installId: 'test',
        store: new PlatformStore('withdrawal'),
        isAllowed: () => window.allowed,
      });
      await window.uploader.load();
    });
  }
  await page.goto(origin);
  await openUploader();
  await page.evaluate(async () => {
    const accept = (id) => window.uploader.accept({ id, session: 'test', name: 'heartbeat' });
    await accept('stored');
    const inFlight = accept('writing');
    await Promise.resolve(); // Submit its IndexedDB write, without waiting for completion.
    const pending = accept('pending');
    window.allowed = false;
    const cleared = window.uploader.clear();
    window.allowed = true;
    const fresh = accept('after-renewal');
    await Promise.all([inFlight, pending, cleared, fresh]);
  });
  await page.reload();
  await openUploader();
  await page.evaluate(() => window.uploader.flush());
  assert.deepEqual(received, ['after-renewal']);
  console.log('Withdrawal and reload passed: only the event recorded after renewal was sent.');
} finally {
  await browser.close();
}
