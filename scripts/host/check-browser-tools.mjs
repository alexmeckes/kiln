import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { mkdtempSync, mkdirSync, writeFileSync, symlinkSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { loadBrowserTools } from '../browser/browser-tools.mjs';

const root = mkdtempSync(join(tmpdir(), 'engine-browser-tools-'));
try {
  assert.equal(typeof loadBrowserTools().chromium.launch, 'function');
  const external = join(root, 'external');
  mkdirSync(external);
  writeFileSync(join(external, 'package.json'), '{"private":true}');
  symlinkSync(
    fileURLToPath(new URL('../../node_modules', import.meta.url)),
    join(external, 'node_modules'),
    process.platform === 'win32' ? 'junction' : 'dir',
  );
  assert.equal(typeof loadBrowserTools(external).chromium.launch, 'function');
  const wrong = join(root, 'wrong');
  mkdirSync(join(wrong, 'node_modules/playwright'), { recursive: true });
  writeFileSync(join(wrong, 'package.json'), '{}');
  writeFileSync(
    join(wrong, 'node_modules/playwright/package.json'),
    '{"name":"playwright","version":"0.0.1"}',
  );
  assert.throws(() => loadBrowserTools(wrong), /Expected Playwright .*found 0.0.1/);
  assert.throws(() => loadBrowserTools(join(root, 'absent')), /ENGINE_BROWSER_TOOLS/);
  const previous = process.env.ENGINE_BROWSER_TOOLS;
  try {
    process.env.ENGINE_BROWSER_TOOLS = wrong;
    const { captureScreenshot, distribution, launchBrowser, withPageStartup } =
      await import('../browser/performance-browser.mjs');
    assert.equal(distribution([3, 1, 2]).median, 2);
    await assert.rejects(launchBrowser(), /Expected Playwright .*found 0.0.1/);
    const page = new EventEmitter();
    const pending = () => new Promise(() => {});
    const trap = new WebAssembly.RuntimeError('memory access out of bounds');
    const crashed = withPageStartup(
      page,
      () => {
        page.emit('pageerror', trap);
        return pending();
      },
      1000,
      'boot',
    );
    await assert.rejects(crashed, (error) => error === trap);
    assert.equal(page.listenerCount('pageerror'), 0);
    await assert.rejects(withPageStartup(page, pending, 10, 'boot'), /boot exceeded 10ms/);
    assert.equal(page.listenerCount('pageerror'), 0);
    assert.equal(await withPageStartup(page, async () => 42, 1000, 'boot'), 42);
    assert.equal(page.listenerCount('pageerror'), 0);
    // Only a capture with no picture is retried, and only twice.
    const captures = async (message, failures) => {
      let calls = 0;
      const screenshot = async () => {
        if (++calls <= failures) throw new Error(message);
      };
      const retries = await captureScreenshot({ screenshot }, {}, { delay: 0 }).catch(String);
      return { calls, retries };
    };
    const empty = 'Protocol error (Page.captureScreenshot): Unable to capture screenshot';
    assert.deepEqual(await captures(empty, 0), { calls: 1, retries: 0 });
    assert.deepEqual(await captures(empty, 2), { calls: 3, retries: 2 });
    assert.deepEqual(await captures(empty, 3), { calls: 3, retries: `Error: ${empty}` });
    assert.deepEqual(await captures('Target crashed', 1), {
      calls: 1,
      retries: 'Error: Target crashed',
    });
  } finally {
    if (previous === undefined) delete process.env.ENGINE_BROWSER_TOOLS;
    else process.env.ENGINE_BROWSER_TOOLS = previous;
  }
  console.log('Browser tools: SDK and external roots resolve; missing/wrong versions reject.');
} finally {
  rmSync(root, { recursive: true, force: true });
}
