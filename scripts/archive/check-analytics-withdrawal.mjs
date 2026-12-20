// Exercise the ship uploader across a real page reload without building a game or Wasm.
// Playwright serves the production modules and acknowledges uploads locally.
import assert from 'node:assert/strict';
import { fileURLToPath } from 'node:url';
import { launchBrowser } from './performance-browser.mjs';

const origin = 'https://game.test';
const browser = await launchBrowser();
try {
  const context = await browser.newContext();
  const page = await context.newPage();
  const received = [];
  await context.route(origin + '/**', async (route) => {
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

  // Two pages share the real sheet, upload code and IndexedDB. Only the Wasm consent
  // provider is replaced, so the test needs no game build.
  async function openGame(tab) {
    await tab.goto(origin);
    await tab.evaluate(async () => {
      const { PlatformSlice } = await import('./platform-slice.js');
      class ConsentHost {
        constructor(_bindings, hostJson) {
          this.answer = JSON.parse(hostJson).consent?.answer;
        }
        analytics_allowed() {
          return this.answer === 'accept';
        }
        sheet_answer(answer) {
          this.answer = answer;
          this.write = JSON.stringify({ answer });
        }
        take_consent_write() {
          const write = this.write;
          this.write = null;
          return write;
        }
        take_journal_write() {
          return null;
        }
      }
      window.game = await PlatformSlice.create({
        appId: 'two-tabs',
        HostClass: ConsentHost,
        bindings: { analytics: { endpoint: location.origin + '/events' } },
      });
    });
  }
  async function choose(tab, choice) {
    await tab.evaluate(() => window.game.sheet.show({ mode: 'privacy_options' }));
    await tab.locator('#consent-' + choice).click();
    await tab.waitForFunction(
      async (expected) => JSON.parse(await window.game.store.get('consent'))?.answer === expected,
      choice,
    );
  }
  const peer = await context.newPage();
  await openGame(page);
  await choose(page, 'accept');
  await openGame(peer);
  const queue = (tab, id) =>
    tab.evaluate(
      (id) => window.game.uploader.accept({ id, session: 'test', name: 'heartbeat' }),
      id,
    );
  const flush = (tab) => tab.evaluate(() => window.game.uploader.flush());
  await queue(peer, 'peer-before-withdrawal');
  await choose(page, 'decline');
  await flush(peer); // No intervening write or broadcast may be required to stop the send.
  await queue(peer, 'peer-after-withdrawal');
  await flush(peer);
  assert.deepEqual(received, ['after-renewal'], 'the open peer must stop uploading');
  await choose(page, 'accept');
  await queue(page, 'new-grant');
  await flush(peer);
  await openGame(peer);
  await flush(peer);
  assert.deepEqual(received, ['after-renewal', 'new-grant']);
  console.log('Two tabs: withdrawal blocks the peer and renewed consent sends only fresh events.');
} finally {
  await browser.close();
}
