// Real browser renderer reconstruction with one generic shape; no game or build.
import assert from 'node:assert/strict';
import { createServer } from 'node:http';
import { createHash } from 'node:crypto';
import { readFile, writeFile, mkdir } from 'node:fs/promises';
import { resolve, extname } from 'node:path';
import { argumentsMap, launchBrowser } from './performance-browser.mjs';
const options = argumentsMap();
const output = resolve(String(options.get('output') || 'test-results/device-recovery'));
await mkdir(output, { recursive: true });
const root = resolve('web');
const artifacts = [
  'web/pkg/engine_web_bg.wasm',
  'web/pkg/engine_web.js',
  'web/renderer-recovery.js',
  'web/player-runtime.js',
];
const hashes = async () =>
  Object.fromEntries(
    await Promise.all(
      artifacts.map(async (path) => [
        path,
        createHash('sha256')
          .update(await readFile(path))
          .digest('hex'),
      ]),
    ),
  );
const sourceSha256 = await hashes();
const server = createServer(async (request, response) => {
  try {
    const path = new URL(request.url, 'http://localhost').pathname;
    if (path === '/') {
      response.setHeader('content-type', 'text/html');
      response.end('<canvas width="128" height="96"></canvas>');
      return;
    }
    const file = resolve(root, '.' + path);
    assert.ok(file.startsWith(root + '/'));
    response.setHeader(
      'content-type',
      extname(file) === '.wasm' ? 'application/wasm' : 'text/javascript',
    );
    response.end(await readFile(file));
  } catch {
    response.statusCode = 404;
    response.end();
  }
});
let browser;
try {
  await new Promise((resolve) => server.listen(0, '127.0.0.1', resolve));
  browser = await launchBrowser({
    headed: options.has('headed'),
    software: options.has('software'),
  });
  const results = [];
  for (const backend of ['webgpu', 'webgl']) {
    const page = await browser.newPage();
    const errors = [];
    page.on('pageerror', (error) => errors.push(error.message));
    await page.goto(`http://127.0.0.1:${server.address().port}/`);
    const result = await page.evaluate(async (backend) => {
      const wasm = await import('/pkg/engine_web.js');
      await wasm.default();
      wasm.initialize();
      const { RendererRecovery } = await import('/renderer-recovery.js');
      const { loadRenderAssets } = await import('/player-runtime.js');
      const canvas = document.querySelector('canvas');
      let captureResets = 0;
      const recovery = new RendererRecovery(canvas, { onContextLost: () => captureResets++ });
      const scene = {
        schema_version: 1,
        id: 'd1000000-0000-4000-8000-000000000001',
        label: 'Recovery fixture',
        entities: {
          'd1000000-0000-4000-8000-000000000002': {
            label: 'Cube',
            parent: null,
            components: {
              'engine.transform3d@1': {
                translation: [0, 0, 0],
                rotation: [0, 0, 0, 1],
                scale: [1, 1, 1],
              },
              'engine.shape@1': { kind: 'box', color: [0.3, 0.7, 0.9] },
            },
          },
        },
      };
      const simulation = new wasm.WasmSimulation(JSON.stringify(scene), 1);
      let renderer = await wasm.ArenaRenderer.create(canvas, backend);
      await loadRenderAssets(renderer, simulation);
      renderer.frame_scene(simulation);
      renderer.draw(simulation);
      const camera = renderer.camera_json();
      const before = simulation.checkpoint_json();
      const capabilities = JSON.parse(renderer.capabilities_json());
      if (backend === 'webgl') {
        const extension = canvas.getContext('webgl2').getExtension('WEBGL_lose_context');
        if (!extension) throw Error('WEBGL_lose_context unavailable');
        extension.loseContext();
        await new Promise((resolve, reject) => {
          canvas.addEventListener(
            'webglcontextlost',
            () =>
              setTimeout(() => {
                extension.restoreContext();
                resolve();
              }, 50),
            { once: true },
          );
          setTimeout(() => reject(Error('context loss event timed out')), 2000);
        });
      } else {
        renderer.simulate_device_loss();
        const deadline = performance.now() + 2000;
        while (!recovery.lost(renderer)) {
          if (performance.now() > deadline) throw Error('device loss callback timed out');
          await new Promise((resolve) => setTimeout(resolve, 10));
        }
      }
      const old = renderer;
      await recovery.recover({
        create: () => wasm.ArenaRenderer.create(canvas, backend),
        admit: async (candidate) => {
          await loadRenderAssets(candidate, simulation);
          candidate.set_camera(camera);
          candidate.draw(simulation);
        },
        publish: (candidate) => {
          renderer = candidate;
          old.free();
        },
      });
      if (before !== simulation.checkpoint_json())
        throw Error('GPU recovery mutated exact checkpoint');
      await new Promise(requestAnimationFrame);
      await new Promise(requestAnimationFrame);
      renderer.draw(simulation);
      const frames = renderer.frame_count();
      const status = JSON.parse(renderer.render_status_json());
      renderer.free();
      simulation.free();
      return {
        backend,
        capabilities,
        status,
        frames,
        attempts: recovery.attempts,
        captureResets,
        checkpoint_unchanged: true,
      };
    }, backend);
    assert.equal(result.status.status, 'ready');
    assert.ok(result.frames >= 2);
    assert.equal(result.attempts, 1);
    if (backend === 'webgl') assert.equal(result.captureResets, 1);
    assert.deepEqual(errors, []);
    results.push(result);
    await page.close();
  }
  assert.deepEqual(
    await hashes(),
    sourceSha256,
    'Browser proof artifacts changed during execution',
  );
  await writeFile(
    resolve(output, 'report.json'),
    JSON.stringify(
      {
        passed: true,
        scope:
          'Real WebGPU/WebGL renderer reconstruction and exact checkpoint preservation; no pixel-parity or game claim',
        source_sha256: sourceSha256,
        results,
      },
      null,
      2,
    ) + '\n',
  );
  console.log(
    JSON.stringify({ passed: true, output, backends: results.map((r) => r.capabilities.backend) }),
  );
} finally {
  await browser?.close();
  await new Promise((resolve) => server.close(resolve));
}
