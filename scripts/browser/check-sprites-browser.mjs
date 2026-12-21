// Real GPU sprite acceptance through public Wasm construction, saves and drawing.
// Fixtures are immutable in-memory scenes; this harness never writes project content.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { checkpointDigest } from '../dev/character-evaluation-helpers.mjs';
import { argumentsMap, launchBrowser, staticServer, withTimeout } from './performance-browser.mjs';

const root = fileURLToPath(new URL('../../', import.meta.url));
const options = argumentsMap();
assert.ok(
  options.has('output'),
  'Use --output NEW_DIRECTORY [--web PATH] [--backend all|webgpu|webgl]',
);
const output = resolve(String(options.get('output')));
const web = resolve(String(options.get('web') || resolve(root, 'web')));
const selected = String(options.get('backend') || 'all');
assert.ok(['all', 'webgpu', 'webgl'].includes(selected));
const backends = selected === 'all' ? ['webgpu', 'webgl'] : [selected];
await mkdir(dirname(output), { recursive: true });
await mkdir(output, { recursive: false });
const hash = (bytes) => createHash('sha256').update(bytes).digest('hex');
const actor = '99500000-0000-4000-8000-000000000001';
const sourceScene = (
  texture,
  { flipX = false, flipY = false, pivot = [0.25, 0.75], filter = 'nearest' } = {},
) => ({
  schema_version: 1,
  id: '99500000-0000-4000-8000-000000000000',
  label: 'Sprite GPU fixture',
  entities: {
    [actor]: {
      label: 'Asymmetric atlas actor',
      parent: null,
      components: {
        'engine.transform3d@1': {
          translation: [0, 0, 0],
          rotation: [0, 0, 0, 1],
          scale: [1, 1, 1],
        },
        'engine.sprite@1': { texture, size: [4, 4], anchor: [0.5, 0.5], filter },
        'engine.sprite_animation@1': {
          frames: {
            first: { uv_rect: [0, 0, 0.5, 1], pivot, flip_x: flipX, flip_y: flipY },
            second: { uv_rect: [0.5, 0, 1, 1], pivot, flip_x: flipX, flip_y: flipY },
          },
          clips: {
            walk: {
              frames: [
                { frame: 'first', duration_ticks: 4, marker: 'left' },
                { frame: 'second', duration_ticks: 5, marker: 'right' },
              ],
              looped: true,
            },
          },
          initial_clip: 'walk',
          autoplay: true,
        },
      },
    },
  },
});
const camera = {
  projection: 'orthographic',
  target: [0, 0, 0],
  yaw: 0,
  pitch: 0,
  distance: 12,
  ortho_height: 8,
  fov_y: 0.8,
  near: 0.05,
  far: 100,
};
const environment = {
  light_direction: [0, 0, 1],
  light_color: [1, 1, 1],
  ambient: [0.05, 0.05, 0.05],
  fog_density: 0,
  shadows: false,
  exposure: 1,
};
const document = `<!doctype html><meta charset="utf-8"><link rel="icon" href="data:,"><title>Sprite acceptance</title>
<style>html,body { margin:0; width:100%; height:100%; overflow:hidden; background:#101824; } canvas { width:100%;height:100%;display:block; }</style><canvas id="canvas"></canvas>
<script type="module">
import init, { initialize, WasmSimulation, ArenaRenderer } from '/pkg/engine_web.js';
window.ready = (async () => {
  await init(); initialize();
  const renderer = await ArenaRenderer.create(document.querySelector('canvas'), new URL(location.href).searchParams.get('backend'));
  renderer.resize(512,512); renderer.set_grid(false); renderer.set_gizmos(false);
  const atlas=document.createElement('canvas'); atlas.width=64; atlas.height=32;
  const context=atlas.getContext('2d');
  for(const [color,x,y] of [['#ff0000',0,0],['#00ff00',16,0],['#0000ff',0,16],['#ffffff',16,16],['#ff00ff',32,0],['#00ffff',48,0],['#ffff00',32,16],['#ff8000',48,16]]) {
    context.fillStyle=color; context.fillRect(x,y,16,16);
  }
  const bytes=new Uint8Array(await (await new Promise(resolve=>atlas.toBlob(resolve,'image/png'))).arrayBuffer());
  const digest=async bytes=>Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256',bytes)),b=>b.toString(16).padStart(2,'0')).join('');
  const texture=await digest(bytes); renderer.import_texture(texture,bytes);
  window.spriteLab={
    checkpoint(source) { const sim=new WasmSimulation(JSON.stringify(source),17); try {sim.action_step(3,JSON.stringify({actions:{}}));return JSON.parse(sim.checkpoint_json());} finally {sim.free();} },
    async render({source,camera,environment,ticks=0,checkpoint=null}) {
      const sim=new WasmSimulation(JSON.stringify(source),17);
      try {
        if(checkpoint) sim.restore_checkpoint(JSON.stringify(checkpoint));
        sim.action_step(ticks,JSON.stringify({actions:{}}));
        renderer.set_camera(JSON.stringify(camera)); renderer.set_environment(JSON.stringify(environment));
        const state=sim.state_json(),saved=sim.checkpoint_json();
        if(JSON.parse(renderer.missing_textures(sim)).length) throw new Error('Fixture atlas unavailable');
        renderer.draw(sim); await new Promise(requestAnimationFrame); renderer.draw_interpolated(sim,0.37); renderer.draw(sim);
        if(sim.state_json()!==state || sim.checkpoint_json()!==saved) throw new Error('Draw mutated sprite state/checkpoint');
        return {state:JSON.parse(state),checkpoint:JSON.parse(saved),state_sha256:await digest(new TextEncoder().encode(state)),checkpoint_sha256:await digest(new TextEncoder().encode(saved)),renderer:JSON.parse(renderer.capabilities_json()),state_unchanged:true,checkpoint_unchanged:true};
      } finally {sim.free();}
    },
    async save(source) {
      const sim=new WasmSimulation(JSON.stringify(source),17);let restored;
      try {
        sim.action_step(3,JSON.stringify({actions:{}}));
        const checkpoint=JSON.parse(sim.checkpoint_json());
        const saved=sim.save_game('Midclip sprite continuation'); restored=sim.saved_candidate(saved);
        if(restored.state_json()!==sim.state_json() || restored.checkpoint_json()!==sim.checkpoint_json()) throw new Error('Midclip saved candidate differs at admission');
        for(let tick=0;tick<60;tick++) {
          sim.action_step(1,JSON.stringify({actions:{}}));restored.action_step(1,JSON.stringify({actions:{}}));
          if(restored.state_json()!==sim.state_json() || restored.checkpoint_json()!==sim.checkpoint_json()) throw new Error('Midclip continuation differs at '+tick);
          renderer.draw(restored);
        }
        return {ticks:60,checkpoint,after:JSON.parse(sim.state_json()),after_checkpoint:JSON.parse(sim.checkpoint_json())};
      } finally {restored?.free();sim.free();}
    }
  };
  return {texture,renderer:JSON.parse(renderer.capabilities_json())};
})();window.ready.catch(()=>{});
</script>`;
const server = await staticServer(web, {
  compression: false,
  routes: new Map([['/__sprites.html', { body: document, type: 'text/html' }]]),
});
const report = {
  format: 'sprites-browser-v1',
  started_at: new Date().toISOString(),
  passed: false,
  wasm_sha256: hash(await readFile(resolve(web, 'pkg/engine_web_bg.wasm'))),
  bindings_sha256: hash(await readFile(resolve(web, 'pkg/engine_web.js'))),
  harness_sha256: hash(await readFile(fileURLToPath(import.meta.url))),
  viewport: [512, 512],
  backends,
  software_forced: options.has('software'),
  scope:
    'Actual backend pixels for named atlas frames, independent X/Y flips, noncentral pivot, filtering and hidden output; exact immutable drawing and 60-tick midclip save continuation. No performance, mobile or platform-wide readiness claim.',
  runs: [],
};
const persist = () =>
  writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
const stateHashes = new Map();
let browser;
try {
  browser = await launchBrowser({
    software: options.has('software'),
    headed: options.has('headed'),
  });
  report.browser = browser.version();
  for (const backend of backends) {
    const context = await browser.newContext({
      viewport: { width: 512, height: 512 },
      deviceScaleFactor: 1,
    });
    const page = await context.newPage();
    const run = {
      backend,
      passed: false,
      errors: [],
      request_failures: [],
      checks: [],
      captures: [],
    };
    report.runs.push(run);
    page.on('pageerror', (error) => run.errors.push(String(error)));
    page.on('console', (message) => {
      if (message.type() === 'error') run.errors.push(message.text());
    });
    page.on('requestfailed', (request) =>
      run.request_failures.push({ url: request.url(), error: request.failure() }),
    );
    const check = (name, condition, details = {}) => {
      run.checks.push({ name, ...details });
      assert.ok(condition, `${backend}: ${name}: ${JSON.stringify(details)}`);
    };
    async function render(name, source, extras = {}) {
      const result = await page.evaluate((request) => spriteLab.render(request), {
        source,
        camera,
        environment,
        ...extras,
      });
      const bytes = await page.screenshot();
      const image = resolve(output, `${backend}-${name}.png`),
        state = resolve(output, `${backend}-${name}.json`);
      await writeFile(image, bytes);
      await writeFile(state, JSON.stringify(result, null, 2) + '\n');
      run.captures.push({
        name,
        image,
        image_sha256: hash(bytes),
        state,
        state_sha256: hash(await readFile(state)),
      });
      assert.equal(result.renderer.backend, backend === 'webgpu' ? 'BrowserWebGpu' : 'Gl');
      if (stateHashes.has(name))
        assert.equal(result.state_sha256, stateHashes.get(name), `${name}: backend exact state`);
      else stateHashes.set(name, result.state_sha256);
      const pixels = await page.evaluate(async (encoded) => {
        const image = new Image();
        image.src = 'data:image/png;base64,' + encoded;
        await image.decode();
        const canvas = document.createElement('canvas');
        canvas.width = image.width;
        canvas.height = image.height;
        const context = canvas.getContext('2d');
        context.drawImage(image, 0, 0);
        return Array.from(context.getImageData(0, 0, image.width, image.height).data);
      }, bytes.toString('base64'));
      const pixel = (x, y) => pixels.slice((y * 512 + x) * 4, (y * 512 + x) * 4 + 3);
      return {
        pixels,
        result,
        pixel,
        quadrants: [pixel(256, 256), pixel(384, 256), pixel(256, 384), pixel(384, 384)],
      };
    }
    const closeColor = (actual, expected) =>
      actual.every((channel, index) => Math.abs(channel - expected[index]) <= 3);
    const closeQuad = (actual, expected) =>
      actual.every((color, index) => closeColor(color, expected[index]));
    // Atlas bytes are sRGB, then the shared ACES post pass maps linear scene
    // color back to display sRGB. These are fixed expected output values at
    // exposure 1, not raw atlas bytes (255 -> 232 and 128 -> 154).
    const firstColors = [
      [232, 0, 0],
      [0, 232, 0],
      [0, 0, 232],
      [232, 232, 232],
    ];
    try {
      await page.goto(`${server.url}/__sprites.html?backend=${backend}`, {
        waitUntil: 'networkidle',
      });
      const ready = await withTimeout(
        page.evaluate(() => window.ready),
        120000,
        'Sprite renderer startup',
      );
      run.adapter = ready.renderer.adapter;
      const source = sourceScene(ready.texture);
      const emptySource = structuredClone(source);
      emptySource.entities = {};
      await render('bootstrap', emptySource);
      const empty = await render('empty', emptySource);
      const first = await render('first-frame', source);
      check(
        'first named frame preserves asymmetric atlas quadrants',
        closeQuad(first.quadrants, firstColors),
        { quadrants: first.quadrants },
      );
      const beforeBoundary = await render('before-boundary', source, { ticks: 3 });
      const second = await render('second-frame', source, { ticks: 4 });
      check(
        'integer clip boundary selects the next named frame',
        closeQuad(beforeBoundary.quadrants, firstColors) &&
          closeQuad(second.quadrants, [
            [232, 0, 232],
            [0, 232, 232],
            [232, 232, 0],
            [232, 154, 0],
          ]),
        { before: beforeBoundary.quadrants, after: second.quadrants },
      );
      const flippedX = await render('flip-x', sourceScene(ready.texture, { flipX: true }));
      check(
        'X flip reverses columns within the same geometry',
        closeQuad(flippedX.quadrants, [
          firstColors[1],
          firstColors[0],
          firstColors[3],
          firstColors[2],
        ]),
        { quadrants: flippedX.quadrants },
      );
      const flippedY = await render('flip-y', sourceScene(ready.texture, { flipY: true }));
      check(
        'Y flip reverses rows within the same geometry',
        closeQuad(flippedY.quadrants, [
          firstColors[2],
          firstColors[3],
          firstColors[0],
          firstColors[1],
        ]),
        { quadrants: flippedY.quadrants },
      );
      const flippedBoth = await render(
        'flip-xy-linear',
        sourceScene(ready.texture, { flipX: true, flipY: true, filter: 'linear' }),
      );
      check(
        'combined linear-filter flips retain all frame colors',
        closeQuad(flippedBoth.quadrants, [
          firstColors[3],
          firstColors[2],
          firstColors[1],
          firstColors[0],
        ]),
        { quadrants: flippedBoth.quadrants },
      );
      check(
        'flipped linear sampling clamps inside atlas frame edges',
        closeColor(flippedBoth.pixel(447, 447), firstColors[0]) &&
          closeColor(flippedBoth.pixel(193, 193), firstColors[3]),
        { bottom_right: flippedBoth.pixel(447, 447), top_left: flippedBoth.pixel(193, 193) },
      );
      const centered = await render(
        'centered-pivot',
        sourceScene(ready.texture, { pivot: [0.5, 0.5] }),
      );
      check(
        'noncentral pivot moves sampled bounds without changing authored anchor',
        closeColor(first.pixel(430, 430), firstColors[3]) &&
          closeColor(centered.pixel(430, 430), empty.pixel(430, 430)) &&
          closeColor(first.pixel(150, 150), empty.pixel(150, 150)) &&
          closeColor(centered.pixel(150, 150), firstColors[0]),
        {
          offset_bottom_right: first.pixel(430, 430),
          centered_bottom_right: centered.pixel(430, 430),
        },
      );
      check(
        'sampled presentation leaves authored Sprite anchor unchanged',
        first.result.checkpoint.scene.entities[actor].components['engine.sprite@1'].anchor[0] ===
          0.5 &&
          first.result.checkpoint.scene.entities[actor].components['engine.sprite@1'].anchor[1] ===
            0.5,
      );
      const hiddenCheckpoint = await page.evaluate(
        (source) => spriteLab.checkpoint(source),
        source,
      );
      assert.equal(checkpointDigest(hiddenCheckpoint), hiddenCheckpoint.checksum);
      // Legacy SDK startup sets active=true. This is a valid runtime visibility
      // change, admitted through its public checksummed checkpoint interface.
      hiddenCheckpoint.scene.entities[actor].components['engine.presentation@1'].active = false;
      hiddenCheckpoint.checksum = checkpointDigest(hiddenCheckpoint);
      const hidden = await render('hidden', source, { checkpoint: hiddenCheckpoint, ticks: 2 });
      const hiddenState =
        hidden.result.checkpoint.scene.entities[actor].components[
          'engine.sprite_animation_state@1'
        ];
      check(
        'hidden sprites advance while drawing no pixels',
        hiddenState.position_ticks === 5 &&
          hidden.result.renderer.sprites.quad_count === 0 &&
          hidden.pixels.every((channel, index) => channel === empty.pixels[index]),
        {
          position_ticks: hiddenState.position_ticks,
          quads: hidden.result.renderer.sprites.quad_count,
        },
      );
      const save = await page.evaluate((source) => spriteLab.save(source), source);
      const savedState =
        save.checkpoint.scene.entities[actor].components['engine.sprite_animation_state@1'];
      await writeFile(
        resolve(output, `${backend}-save-continuation.json`),
        JSON.stringify(save, null, 2) + '\n',
      );
      run.save = {
        ticks: save.ticks,
        initial_position: savedState.position_ticks,
        initial_playing: savedState.playing,
        after_state_sha256: hash(JSON.stringify(save.after)),
        after_checkpoint_sha256: hash(JSON.stringify(save.after_checkpoint)),
      };
      check(
        'midclip save restores complete state and exact 60-tick continuation',
        save.ticks === 60 && savedState.position_ticks === 3 && savedState.playing,
      );
      check(
        'all draws preserve complete state and checkpoint',
        run.captures.length >= 10 && run.captures.every((capture) => capture.state_sha256),
      );
      assert.deepEqual(run.errors, []);
      assert.deepEqual(run.request_failures, []);
      run.passed = true;
    } catch (error) {
      run.failure = String(error.stack || error);
      throw error;
    } finally {
      await persist();
      await context.close();
    }
  }
  report.backend_state_equality = backends.length === 2;
  if (report.backend_state_equality)
    assert.deepEqual(
      report.runs[0].save,
      report.runs[1].save,
      'save continuation backend equality',
    );
  report.passed = true;
} catch (error) {
  report.failure = String(error.stack || error);
  throw error;
} finally {
  report.completed_at = new Date().toISOString();
  await persist();
  await browser?.close();
  await server.close();
}
console.log(
  JSON.stringify({
    passed: report.passed,
    report: resolve(output, 'report.json'),
    checks: report.runs.reduce((sum, run) => sum + run.checks.length, 0),
  }),
);
