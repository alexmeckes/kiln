// Capture a pinned checkpoint only after the matching Wasm build reproduces its
// state hash. This is evidence capture, not a mutable debugger transport.
import { readFile, writeFile, mkdir, realpath } from 'node:fs/promises';
import { resolve, dirname, join } from 'node:path';
import { createHash } from 'node:crypto';
import assert from 'node:assert/strict';
import {
  argumentsMap,
  boundedInteger,
  staticServer,
  launchBrowser,
  withTimeout,
} from './performance-browser.mjs';

const options = argumentsMap();
if (!options.has('bundle') || !options.has('output'))
  throw new Error(
    'Usage: node scripts/capture-debug-session.mjs --bundle FILE --output NEW_DIRECTORY [--backend auto|webgpu|webgl]',
  );
const bundlePath = resolve(String(options.get('bundle')));
const bundleBytes = await readFile(bundlePath);
assert.ok(bundleBytes.length <= 32 * 1024 * 1024, 'Debug bundle exceeds32MiB');
const bundle = JSON.parse(bundleBytes);
assert.equal(bundle.format, 'engine-debug-bundle');
assert.equal(bundle.version, 1);
assert.ok(bundle.identity?.state_hash && bundle.scene && bundle.checkpoint);
assert.ok(
  Number.isSafeInteger(bundle.seed) && bundle.seed >= 0 && bundle.seed <= 0xffffffff,
  'Browser seed must be an unsigned32bit value',
);
const backend = String(options.get('backend') || 'auto');
assert.ok(['auto', 'webgpu', 'webgl'].includes(backend));
assert.equal(
  typeof bundle.web_root,
  'string',
  'This experiment has no matching retained browser build; rebuild and start an independent game project',
);
const web = await realpath(bundle.web_root);
if (bundle.identity.build_id) {
  const provenance = JSON.parse(await readFile(join(web, '..', 'provenance.json'), 'utf8'));
  assert.equal(
    provenance.build_id,
    bundle.identity.build_id,
    'Selected web bundle build differs from debug identity',
  );
  const wasmBytes = await readFile(join(web, 'pkg/engine_web_bg.wasm'));
  assert.equal(
    createHash('sha256').update(wasmBytes).digest('hex'),
    provenance.payloads.wasm,
    'Selected Wasm payload differs from build provenance',
  );
}
const assets = await realpath(join(bundle.project_root, 'assets')).catch(() => null);
const width = boundedInteger(options, 'width', 1280, 320, 4096);
const height = boundedInteger(options, 'height', 720, 240, 2160);
const output = resolve(String(options.get('output')));
await mkdir(dirname(output), { recursive: true });
await mkdir(output); // Never replace existing evidence.
const pageSource = `<!doctype html><meta charset="utf-8"><title>Pinned engine state</title>
<style>html,body{margin:0;background:#090f18;width:100%;height:100%;overflow:hidden}canvas{width:100%;height:100%;display:block}#ui{position:absolute;inset:0;pointer-events:none;overflow:hidden}.game-ui-element{position:absolute;white-space:pre-wrap;font-family:system-ui,sans-serif;line-height:1.1;border:0;padding:0;margin:0}[hidden]{display:none!important}</style>
<canvas id="canvas"></canvas><div id="ui"></div>
<script type="module">
import {GameHost} from '/game-host.js';
import {loadRenderAssets,resizeRenderer,configureGameCamera} from '/__capture-runtime.js';
window.captureReady=(async()=>{
  const bundle=await(await fetch('/__bundle.json')).json();
  const module=await import('/pkg/engine_web.js');
  await module.default();module.initialize();
  const simulation=new module.WasmSimulation(JSON.stringify(bundle.scene),bundle.seed);
  simulation.restore_checkpoint(JSON.stringify(bundle.checkpoint));
  const restored=JSON.parse(simulation.state_json());
  if(restored.state_hash!==bundle.identity.state_hash || restored.tick!==bundle.identity.tick)throw new Error('Pinned checkpoint state/hash mismatch');
  const catalog=JSON.parse(simulation.catalog_json());
  if(bundle.identity.application_identity && catalog.application_identity!==bundle.identity.application_identity)throw new Error('Application identity mismatch');
  const canvas=document.getElementById('canvas');
  const renderer=await module.ArenaRenderer.create(canvas,${JSON.stringify(backend)});
  resizeRenderer(canvas,renderer,1);await loadRenderAssets(renderer,simulation,(id)=>'/assets/'+id);
  configureGameCamera(renderer,simulation);
  if(bundle.camera)renderer.set_camera(JSON.stringify(bundle.camera));
  const host=new GameHost(canvas,document.getElementById('ui'));host.audioEnabled=false;
  host.configure(restored.scene);host.update(JSON.parse(simulation.host_state_json()),{running:false,playing:true,camera:JSON.parse(renderer.camera_json())});
  renderer.draw(simulation);
  await new Promise(requestAnimationFrame);await new Promise(requestAnimationFrame);
  const after=JSON.parse(simulation.state_json());
  if(after.state_hash!==bundle.identity.state_hash || after.tick!==bundle.identity.tick)throw new Error('Capture advanced or modified the pinned world');
  return {state_hash:after.state_hash,tick:after.tick,catalog,renderer:JSON.parse(renderer.capabilities_json()),camera:JSON.parse(renderer.camera_json()),canvas:{width:canvas.width,height:canvas.height}};
})();window.captureReady.catch(()=>{});
</script>`;
const routes = new Map([
  ['/__capture.html', { body: pageSource, type: 'text/html' }],
  ['/__bundle.json', { body: bundleBytes, type: 'application/json' }],
  [
    '/__capture-runtime.js',
    { body: await readFile(join(web, 'player-runtime.js')), type: 'text/javascript' },
  ],
]);
const server = await staticServer(web, { routes, assets, verifyAssetHashes: true });
let browser;
try {
  browser = await launchBrowser({
    executable: options.get('executable'),
    software: options.has('software'),
  });
  const context = await browser.newContext({ viewport: { width, height }, deviceScaleFactor: 1 });
  const page = await context.newPage();
  await page.goto(`${server.url}/__capture.html`, { waitUntil: 'domcontentloaded' });
  const verified = await withTimeout(
    page.evaluate(() => window.captureReady),
    120000,
    'Pinned checkpoint capture',
  );
  if (backend === 'webgpu') assert.equal(verified.renderer.backend, 'BrowserWebGpu');
  if (backend === 'webgl') assert.equal(verified.renderer.backend, 'Gl');
  const imagePath = join(output, 'capture.png');
  await page.screenshot({ path: imagePath });
  const image = await readFile(imagePath);
  const record = {
    format: 'engine-debug-capture',
    version: 1,
    captured_at: new Date().toISOString(),
    identity: bundle.identity,
    verified: {
      state_hash: verified.state_hash,
      tick: verified.tick,
      application_identity: verified.catalog.application_identity,
    },
    backend: verified.renderer,
    camera: verified.camera,
    dimensions: verified.canvas,
    browser: browser.version(),
    software_forced: options.has('software'),
    bundle_sha256: createHash('sha256').update(bundleBytes).digest('hex'),
    image: {
      path: 'capture.png',
      sha256: createHash('sha256').update(image).digest('hex'),
      bytes: image.length,
    },
    scope:
      'Matching Wasm checkpoint restored and hash checked before/after rendering; no simulation ticks executed; audio disabled',
  };
  await writeFile(join(output, 'capture.json'), JSON.stringify(record, null, 2) + '\n');
  await context.close();
  console.log(JSON.stringify({ ok: true, output, capture: record }, null, 2));
} catch (error) {
  if (server.integrityErrors.length)
    throw new Error('Asset SHA256 integrity check failed before capture', { cause: error });
  throw error;
} finally {
  await browser?.close();
  await server.close();
}
