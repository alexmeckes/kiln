// Reuse an existing native experiment; no edits, builds or duplicated sessions.
import assert from 'node:assert/strict';
import { mkdir, writeFile } from 'node:fs/promises';
import { resolve, join } from 'node:path';
import { argumentsMap, launchBrowser, withTimeout } from './performance-browser.mjs';

const options = argumentsMap();
for (const key of ['url', 'session', 'output']) assert(options.has(key), `Missing --${key}`);
const output = resolve(String(options.get('output')));
await mkdir(output); // Preserve earlier evidence.
const report = {
  passed: false,
  cases: [],
  scope:
    'Warm Studio frame handoff; exact native state, canvas and DOM UI. No publication provenance or physical display claim.',
};
let browser;
try {
  browser = await launchBrowser();
  for (const backend of ['webgpu', 'webgl']) {
    const page = await browser.newPage({ viewport: { width: 1280, height: 800 } });
    const errors = [];
    page.on('pageerror', (error) => errors.push(String(error)));
    const url = new URL(String(options.get('url')));
    url.searchParams.set('backend', backend);
    await page.goto(url.href);
    await page.waitForFunction(() => window.engineStudio?.ready);
    await withTimeout(
      page.evaluate(() => engineStudio.ready),
      120000,
      'Studio ready',
    );
    const observation = await page.evaluate(
      async (sessionId) => {
        async function debug(request) {
          const response = await fetch('/api/debug', {
            method: 'POST',
            headers: { 'Content-Type': 'application/json' },
            body: JSON.stringify(request),
          });
          const envelope = await response.json();
          if (!envelope.ok) throw new Error(JSON.stringify(envelope));
          return envelope.result;
        }
        const sessionsBefore = await debug({ operation: 'list' });
        const started = performance.now();
        const response = await fetch('/api/debug/frame', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json' },
          body: JSON.stringify({ session_id: sessionId }),
        });
        const envelope = await response.json();
        if (!envelope.ok) throw new Error(JSON.stringify(envelope));
        const frame = envelope.result;
        const fetchMs = performance.now() - started;
        const authoredBefore = engineStudio.scene();
        const samples = [];
        let receipt;
        for (let n = 0; n < 5; n++) {
          const start = performance.now();
          receipt = await engineStudio.previewDebugFrame(frame);
          samples.push(performance.now() - start);
        }
        const snapshot = engineStudio.state();
        const negative = structuredClone(frame);
        negative.snapshot.state_hash = 'incorrect';
        let mismatchRejected = false;
        try {
          await engineStudio.previewDebugFrame(negative);
        } catch {
          mismatchRejected = true;
        }
        const afterRejected = engineStudio.state();
        // Finish with a successful receipt immediately followed by the screenshot.
        receipt = await engineStudio.previewDebugFrame(frame);
        const uiNodes = [...document.querySelectorAll('#game-ui [data-entity-id]')].map((node) => ({
          entity: node.dataset.entityId,
          text: node.textContent,
          visible: getComputedStyle(node).visibility !== 'hidden',
          rect: {
            width: node.getBoundingClientRect().width,
            height: node.getBoundingClientRect().height,
          },
        }));
        return {
          frame: { identity: frame.identity, snapshot: frame.snapshot },
          receipt,
          snapshot,
          afterRejected,
          mismatchRejected,
          authoredBefore,
          authoredAfter: engineStudio.scene(),
          sessionsBefore,
          sessionsAfter: await debug({ operation: 'list' }),
          fetch_ms: fetchMs,
          warm_preview_ms: samples,
          uiNodes,
          renderer: engineStudio.capabilities().renderer,
        };
      },
      String(options.get('session')),
    );
    assert.equal(observation.renderer.backend, backend === 'webgpu' ? 'BrowserWebGpu' : 'Gl');
    assert.deepEqual(observation.snapshot, observation.frame.snapshot);
    assert.deepEqual(observation.afterRejected, observation.snapshot);
    assert(observation.mismatchRejected);
    assert.deepEqual(observation.authoredBefore, observation.authoredAfter);
    assert.deepEqual(
      observation.sessionsBefore,
      observation.sessionsAfter,
      'Preview cannot create or mutate native experiments',
    );
    assert.equal(observation.receipt.identity.session_id, String(options.get('session')));
    const uiElements = Object.values(observation.receipt.ui.elements);
    assert(
      uiElements.some((element) => element.visible),
      'Fixture needs visible UI',
    );
    assert(
      observation.uiNodes.some(
        (node) => node.visible && node.text && node.rect.width > 0 && node.rect.height > 0,
      ),
      'DOM UI must be present',
    );
    await page.locator('#viewport').screenshot({ path: join(output, `${backend}.png`) });
    const afterCapture = await page.evaluate(() => ({
      snapshot: engineStudio.state(),
      exact: engineStudio.progress().exact_preview,
    }));
    assert.deepEqual(afterCapture.snapshot, observation.frame.snapshot);
    assert(afterCapture.exact);
    assert.deepEqual(errors, []);
    // Keep compact observations, not redundant copies of solver state.
    report.cases.push({
      backend,
      identity: observation.frame.identity,
      fetch_ms: observation.fetch_ms,
      warm_preview_ms: observation.warm_preview_ms,
      receipt: observation.receipt,
      ui_nodes: observation.uiNodes,
      checks: {
        complete_native_state: true,
        unchanged_after_capture: true,
        mismatch_rejected: true,
        authored_unchanged: true,
        no_new_native_session: true,
      },
    });
    await page.close();
  }
  report.passed = true;
} catch (error) {
  report.error = String(error.stack || error);
  process.exitCode = 1;
} finally {
  await browser?.close();
  await writeFile(join(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
}
console.log(JSON.stringify({ passed: report.passed, output, error: report.error }));
