// Isolated real-GPU effects acceptance. Every scene is an immutable, in-memory
// fixture admitted by the public Wasm constructor; no project source is changed.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { checkpointDigest } from '../dev/character-evaluation-helpers.mjs';
import {
  argumentsMap,
  distribution,
  launchBrowser,
  staticServer,
  withTimeout,
} from './performance-browser.mjs';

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
const id = (number) => `96000000-0000-4000-8000-${String(number).padStart(12, '0')}`;
const transform = (translation = [0, 0, 0], scale = [1, 1, 1]) => ({
  translation,
  scale,
  rotation: [0, 0, 0, 1],
});
const scene = (...entities) => ({
  schema_version: 1,
  id: id(900),
  label: 'Particle GPU fixture',
  entities: Object.fromEntries(entities),
});
function box(number, material = {}, z = 0) {
  return [
    id(number),
    {
      label: 'Occlusion surface',
      parent: null,
      components: {
        'engine.transform3d@1': transform([0, 0, z], [4, 4, 0.1]),
        'engine.shape@1': { kind: 'box', color: [1, 1, 1] },
        'engine.material@1': { color: [0.03, 0.05, 0.3], roughness: 1, metallic: 0, ...material },
      },
    },
  ];
}
function emitter(number, color = [1, 0, 0, 1], z = 0, changes = {}) {
  return [
    id(number),
    {
      label: 'Effects fixture',
      parent: null,
      components: {
        'engine.transform3d@1': transform([0, 0, z]),
        'engine.particle_emitter@1': {
          capacity: 8,
          autoplay: true,
          burst: 1,
          dimension: 'billboard',
          lifetime_ticks: [600, 600],
          position_min: [0, 0, 0],
          position_max: [0, 0, 0],
          velocity_min: [0, 0, 0],
          velocity_max: [0, 0, 0],
          acceleration: [0, 0, 0],
          size: [
            { time: 0, value: 2 },
            { time: 1, value: 2 },
          ],
          color: [
            { time: 0, value: color },
            { time: 1, value: color },
          ],
          ...changes,
        },
      },
    },
  ];
}
function sprite(number, texture, layer) {
  return [
    id(number),
    {
      label: '2D layer reference',
      parent: null,
      components: {
        'engine.transform3d@1': transform(),
        'engine.sprite@1': {
          texture,
          layer,
          size: [4, 4],
          uv_rect: [0.5, 0, 1, 0.5],
          filter: 'nearest',
        },
      },
    },
  ];
}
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
  light_color: [2, 2, 2],
  ambient: [0.05, 0.05, 0.05],
  fog_density: 0,
  shadows: false,
  exposure: 1,
};
const document = `<!doctype html><meta charset="utf-8"><link rel="icon" href="data:,"><title>Particle acceptance</title>
<style>html,body { margin:0; width:100%; height:100%; overflow:hidden; background:#101824; } canvas { width:100%;height:100%;display:block; }</style><canvas id="canvas"></canvas>
<script type="module">
import init, { initialize, WasmSimulation, ArenaRenderer } from '/pkg/engine_web.js';
window.ready = (async () => {
  const wasm = await init(); initialize();
  const canvas = document.querySelector('canvas');
  const renderer = await ArenaRenderer.create(canvas,new URL(location.href).searchParams.get('backend'));
  renderer.resize(512,512); renderer.set_grid(false); renderer.set_gizmos(false);
  const atlas = document.createElement('canvas'); atlas.width=32; atlas.height=32;
  const context=atlas.getContext('2d');
  for(const [color,x,y] of [['#ff0000',0,0],['#00ff00',16,0],['#0000ff',0,16],['#ffffff',16,16]]) {
    context.fillStyle=color; context.fillRect(x,y,16,16);
  }
  const bytes = new Uint8Array(await (await new Promise(resolve=>atlas.toBlob(resolve,'image/png'))).arrayBuffer());
  const texture = Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256',bytes)), b=>b.toString(16).padStart(2,'0')).join('');
  renderer.import_texture(texture,bytes);
  const digest = async (text) => Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256',new TextEncoder().encode(text))), b=>b.toString(16).padStart(2,'0')).join('');
  const invariant = (sim,state,checkpoint) => {
    if(sim.state_json()!==state || sim.checkpoint_json()!==checkpoint) throw new Error('Read-only presentation changed authoritative state/checkpoint');
  };
  const draw = async(sim) => {
    renderer.draw(sim); await new Promise(requestAnimationFrame); renderer.draw(sim);
  };
  window.particleLab = {
    checkpoint({source,ticks=1}) {
      const sim=new WasmSimulation(JSON.stringify(source),17);
      try { sim.action_step(ticks,JSON.stringify({actions:{}})); return JSON.parse(sim.checkpoint_json()); }
      finally { sim.free(); }
    },
    async render({source,camera,environment,ticks=1,checkpoint:restoredCheckpoint=null}) {
      const sim = new WasmSimulation(JSON.stringify(source),17);
      try {
        if(restoredCheckpoint) sim.restore_checkpoint(JSON.stringify(restoredCheckpoint));
        sim.action_step(ticks,JSON.stringify({actions:{}}));
        renderer.set_camera(JSON.stringify(camera)); renderer.set_environment(JSON.stringify(environment));
        const state=sim.state_json(),checkpoint=sim.checkpoint_json();
        const missing=JSON.parse(renderer.missing_textures(sim));
        if(missing.length) throw new Error('Fixture texture unavailable: '+missing.join(','));
        await draw(sim); renderer.draw_interpolated(sim,0.37); await draw(sim);
        const summary=JSON.parse(sim.particles_state_json());
        invariant(sim,state,checkpoint);
        return {state_sha256:await digest(state), checkpoint_sha256:await digest(checkpoint), summary,
          renderer:JSON.parse(renderer.capabilities_json()), references:JSON.parse(renderer.render_asset_ids(sim)),
          state_unchanged:true, checkpoint_unchanged:true};
      } finally { sim.free(); }
    },
    async preview({particles,camera,environment}) {
      renderer.set_camera(JSON.stringify(camera)); renderer.set_environment(JSON.stringify(environment));
      renderer.draw_particles_preview_json(JSON.stringify(particles));
      await new Promise(requestAnimationFrame);
      renderer.draw_particles_preview_json(JSON.stringify(particles));
      return {renderer:JSON.parse(renderer.capabilities_json())};
    },
    async save({source}) {
      const sim=new WasmSimulation(JSON.stringify(source),17);
      let candidate;
      try {
        sim.action_step(7,JSON.stringify({actions:{}}));
        const saved=sim.save_game('Live particle continuation');
        candidate=sim.saved_candidate(saved);
        if(candidate.state_json()!==sim.state_json() || candidate.checkpoint_json()!==sim.checkpoint_json()) throw new Error('Live particle save differs');
        const start=JSON.parse(sim.particles_state_json());
        for(let i=0;i<60;i++) {
          sim.action_step(1,JSON.stringify({actions:{}})); candidate.action_step(1,JSON.stringify({actions:{}}));
          if(candidate.state_json()!==sim.state_json() || candidate.checkpoint_json()!==sim.checkpoint_json()) throw new Error('Particle save continuation differs at '+i);
        }
        return {ticks:60,start,end:JSON.parse(sim.particles_state_json()),state_sha256:await digest(sim.state_json()),checkpoint_sha256:await digest(sim.checkpoint_json())};
      } finally { candidate?.free(); sim.free(); }
    },
    async workload({source,camera,environment}) {
      const sim=new WasmSimulation(JSON.stringify(source),17);
      try {
        renderer.set_camera(JSON.stringify(camera)); renderer.set_environment(JSON.stringify(environment));
        const input=JSON.stringify({actions:{}});
        for(let i=0;i<10;i++) {sim.action_step(1,input);renderer.draw(sim);await new Promise(requestAnimationFrame);}
        const memoryBefore=wasm.memory.buffer.byteLength;
        const step=[],draw=[];
        for(let i=0;i<60;i++) {
          const a=performance.now();sim.action_step(1,input);const b=performance.now();renderer.draw(sim);const c=performance.now();
          step.push(b-a);draw.push(c-b);await new Promise(requestAnimationFrame);
        }
        const memoryAfterWorkload=wasm.memory.buffer.byteLength;
        const state=sim.state_json(),checkpoint=sim.checkpoint_json();
        for(let i=0;i<8;i++) {renderer.draw(sim);JSON.parse(sim.particles_state_json());}
        invariant(sim,state,checkpoint);
        return {step_ms:step,draw_submission_ms:draw,memory_before_bytes:memoryBefore,memory_after_bytes:memoryAfterWorkload,memory_after_observation_bytes:wasm.memory.buffer.byteLength,
          summary:JSON.parse(sim.particles_state_json()),renderer:JSON.parse(renderer.capabilities_json()),state_sha256:await digest(state),checkpoint_sha256:await digest(checkpoint)};
      } finally { sim.free(); }
    },
    rejectedPreview() {
      const value={emitter:'invalid',serial:0,position:[0,0,0],size:1,rotation:0,color:[1,1,1,1],uv_rect:[0,0,1,1],texture:null,dimension:'billboard',blend:'alpha',layer:0};
      const cases=[Array.from({length:2049},()=>value),[{...value,size:-1}],[{...value,uv_rect:[1,0,0,1]}],[{...value,texture:'invalid'}]];
      return cases.map(values=>{try{renderer.draw_particles_preview_json(JSON.stringify(values));return false;}catch{return true;}});
    }
  };
  return {texture,renderer:JSON.parse(renderer.capabilities_json())};
})();window.ready.catch(()=>{});
</script>`;
const server = await staticServer(web, {
  compression: false,
  routes: new Map([['/__particles.html', { body: document, type: 'text/html' }]]),
});
const report = {
  format: 'particles-browser-v1',
  profile: String(options.get('profile') || 'unspecified'),
  started_at: new Date().toISOString(),
  passed: false,
  wasm_sha256: hash(await readFile(resolve(web, 'pkg/engine_web_bg.wasm'))),
  bindings_sha256: hash(await readFile(resolve(web, 'pkg/engine_web.js'))),
  harness_sha256: hash(await readFile(fileURLToPath(import.meta.url))),
  viewport: [512, 512],
  backends,
  software_forced: options.has('software'),
  scope:
    'Actual WebGPU/WebGL2 pixels from bounded immutable fixtures. Exact read-only state/checkpoint and active-effect save continuation. CPU update/draw submission timings from 8192 particles; no GPU completion, mobile, cold-loading or game performance SLO claim.',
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
    async function capture(name, result) {
      const bytes = await page.screenshot();
      const image = resolve(output, `${backend}-${name}.png`);
      const state = resolve(output, `${backend}-${name}.json`);
      await writeFile(image, bytes);
      await writeFile(state, JSON.stringify(result, null, 2) + '\n');
      run.captures.push({
        name,
        image,
        image_sha256: hash(bytes),
        state,
        state_sha256: hash(await readFile(state)),
      });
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
      assert.equal(result.renderer.backend, backend === 'webgpu' ? 'BrowserWebGpu' : 'Gl');
      if (result.state_sha256) {
        if (stateHashes.has(name))
          assert.equal(
            result.state_sha256,
            stateHashes.get(name),
            `${name}: backend state equality`,
          );
        else stateHashes.set(name, result.state_sha256);
      }
      return {
        pixels,
        result,
        center: pixels.slice((256 * 512 + 256) * 4, (256 * 512 + 256) * 4 + 4),
      };
    }
    async function render(name, source, extras = {}) {
      const result = await page.evaluate((request) => particleLab.render(request), {
        source,
        camera,
        environment,
        ...extras,
      });
      return capture(name, result);
    }
    function delta(a, b) {
      let sum = 0;
      for (let y = 210; y < 302; y++)
        for (let x = 210; x < 302; x++)
          for (let c = 0; c < 3; c++)
            sum += Math.abs(a.pixels[(y * 512 + x) * 4 + c] - b.pixels[(y * 512 + x) * 4 + c]);
      return sum / (92 * 92 * 3);
    }
    function check(name, condition, details = {}) {
      run.checks.push({ name, ...details });
      assert.ok(condition, `${backend}: ${name}: ${JSON.stringify(details)}`);
    }
    try {
      await page.goto(`${server.url}/__particles.html?backend=${backend}`, {
        waitUntil: 'networkidle',
      });
      const ready = await withTimeout(
        page.evaluate(() => window.ready),
        120000,
        'Particle renderer startup',
      );
      run.adapter = ready.renderer.adapter;
      const dimWhite = await render(
        'particle-white-low-exposure',
        scene(emitter(2, [1, 1, 1, 1])),
        {
          environment: { ...environment, exposure: 0.34 },
        },
      );
      const hdrWhite = await render('particle-hdr-low-exposure', scene(emitter(2, [4, 4, 4, 1])), {
        environment: { ...environment, exposure: 0.34 },
      });
      check(
        'HDR particle radiance survives low exposure on both GPU backends',
        hdrWhite.center
          .slice(0, 3)
          .every((channel, index) => channel > dimWhite.center[index] + 25),
        { ordinary: dimWhite.center, hdr: hdrWhite.center },
      );
      await render('bootstrap', scene(box(1)));
      const baseline = await render('opaque-baseline', scene(box(1)));
      check('baseline visibly painted', baseline.center[2] > 80, { center: baseline.center });
      const behind = await render('opaque-behind', scene(box(1), emitter(2, [1, 0, 0, 1], -1)));
      check('opaque mesh depth occludes billboard', delta(baseline, behind) < 0.1, {
        difference: delta(baseline, behind),
      });
      const front = await render('opaque-front', scene(box(1), emitter(2, [1, 0, 0, 1], 1)));
      check('foreground billboard is visible', front.center[0] > 230 && front.center[2] < 10, {
        center: front.center,
      });
      const empty = await render('empty', scene());
      const hiddenEmitter = emitter(2, [1, 0, 0, 1], 0);
      hiddenEmitter[1].components['engine.presentation@1'] = { active: false, role: 'object' };
      const hiddenSource = scene(hiddenEmitter);
      // The SDK's legacy ArenaTypes startup decorates every entity active=true.
      // Seed a legitimate runtime visibility change through the fully validated
      // public checkpoint boundary, without changing particles or bypassing it.
      const hiddenCheckpoint = await page.evaluate(
        (source) => particleLab.checkpoint({ source }),
        hiddenSource,
      );
      assert.equal(checkpointDigest(hiddenCheckpoint), hiddenCheckpoint.checksum);
      hiddenCheckpoint.scene.entities[id(2)].components['engine.presentation@1'].active = false;
      hiddenCheckpoint.checksum = checkpointDigest(hiddenCheckpoint);
      const hidden = await render('hidden-emitter', hiddenSource, { checkpoint: hiddenCheckpoint });
      check(
        'hidden emitter simulates without drawing particles',
        delta(empty, hidden) < 0.1 &&
          hidden.result.summary.totals.active === 1 &&
          hidden.result.summary.emitters[0].elapsed_ticks === 2 &&
          hidden.result.renderer.particles.hidden_count === 1 &&
          hidden.result.renderer.particles.culled_count === 0,
        { difference: delta(empty, hidden), particles: hidden.result.renderer.particles },
      );
      const blendMaterial = {
        color: [0, 1, 0],
        emissive: [0, 0.8, 0],
        opacity: 0.8,
        alpha_mode: 'blend',
      };
      const blendBehind = await render(
        'blend-behind',
        scene(box(1, blendMaterial), emitter(2, [0, 0, 1, 1], -1)),
      );
      const blendFront = await render(
        'blend-front',
        scene(box(1, blendMaterial), emitter(2, [0, 0, 1, 1], 1)),
      );
      check(
        'particles interleave with blended mesh centers',
        blendBehind.center[1] > blendBehind.center[2] &&
          blendFront.center[2] > 230 &&
          blendFront.center[1] < 10,
        { behind: blendBehind.center, front: blendFront.center },
      );
      const alpha = await render('alpha', scene(box(1), emitter(2, [1, 0, 0, 0.5], 1)));
      const additive = await render(
        'additive',
        scene(box(1), emitter(2, [1, 0, 0, 0.5], 1, { blend: 'additive' })),
      );
      check('additive preserves destination energy', additive.center[2] > alpha.center[2] + 20, {
        alpha: alpha.center,
        additive: additive.center,
      });
      const xyBehind = await render(
        'xy-behind',
        scene(
          sprite(1, ready.texture, 2),
          emitter(2, [1, 0, 0, 1], 0, { dimension: 'xy', layer: 1 }),
        ),
      );
      const xyFront = await render(
        'xy-front',
        scene(
          sprite(1, ready.texture, 2),
          emitter(2, [1, 0, 0, 1], 0, { dimension: 'xy', layer: 3 }),
        ),
      );
      check(
        'XY particles share sprite layer order',
        xyBehind.center[1] > 230 &&
          xyBehind.center[0] < 10 &&
          xyFront.center[0] > 230 &&
          xyFront.center[1] < 10,
        { behind: xyBehind.center, front: xyFront.center },
      );
      const atlasSource = scene(
        emitter(1, [1, 1, 1, 1], 0, {
          texture: { asset: ready.texture, columns: 2, rows: 2, frame_ticks: 1, looped: true },
        }),
      );
      const atlasRed = await render('atlas-red', atlasSource, { ticks: 1 });
      const atlasGreen = await render('atlas-green', atlasSource, { ticks: 2 });
      check(
        'atlas frames advance with fixed particle age',
        atlasRed.center[0] > 230 &&
          atlasRed.center[1] < 10 &&
          atlasGreen.center[1] > 230 &&
          atlasGreen.center[0] < 10,
        { red: atlasRed.center, green: atlasGreen.center },
      );
      const dormant = scene(
        emitter(1, [1, 1, 1, 1], 0, {
          autoplay: false,
          burst: 0,
          texture: { asset: ready.texture, columns: 2, rows: 2, frame_ticks: 1, looped: true },
        }),
      );
      const dormantView = await render('dormant-texture', dormant);
      check(
        'dormant emitter retains atlas reference',
        dormantView.result.references.textures.includes(ready.texture),
      );
      const previewParticle = {
        emitter: id(1),
        serial: 0,
        position: [0, 0, 0],
        size: 2,
        rotation: 0,
        color: [1, 0, 0, 1],
        uv_rect: [0, 0, 1, 1],
        texture: null,
        dimension: 'billboard',
        blend: 'alpha',
        layer: 0,
      };
      const preview = await capture(
        'detached-preview',
        await page.evaluate((request) => particleLab.preview(request), {
          particles: [previewParticle],
          camera,
          environment,
        }),
      );
      check(
        'detached preview shares game rendering',
        preview.center[0] > 230 && preview.center[1] < 10,
      );
      const negative = await page.evaluate(() => particleLab.rejectedPreview());
      check('preview rejects count geometry UV and asset violations', negative.every(Boolean), {
        rejected: negative,
      });
      run.save = await page.evaluate((source) => particleLab.save({ source }), atlasSource);
      check(
        'save starts with active particles and continues exactly',
        run.save.start.totals.active > 0 && run.save.ticks === 60,
      );
      const workload = scene(
        ...Array.from({ length: 4 }, (_, index) =>
          emitter(index + 1, [0.1, 0.3, 1, 0.2], 0, {
            seed: index + 1,
            capacity: 2048,
            burst: 2048,
            lifetime_ticks: [3600, 3600],
            position_min: [-3, -3, -1],
            position_max: [3, 3, 1],
            blend: 'additive',
            size: [
              { time: 0, value: 0.04 },
              { time: 1, value: 0.04 },
            ],
          }),
        ),
      );
      const measured = await page.evaluate((request) => particleLab.workload(request), {
        source: workload,
        camera,
        environment,
      });
      await capture('8192-particles', measured);
      run.performance = {
        update_ms: distribution(measured.step_ms),
        draw_submission_ms: distribution(measured.draw_submission_ms),
        wasm_linear_memory_before_bytes: measured.memory_before_bytes,
        wasm_linear_memory_after_bytes: measured.memory_after_bytes,
        wasm_linear_memory_after_observation_bytes: measured.memory_after_observation_bytes,
        renderer: measured.renderer.particles,
        active_particles: measured.summary.totals.active,
        measured_ticks: 60,
        warmup_ticks: 10,
      };
      check(
        'shared XY reported limit covers drawn quads',
        measured.renderer.sprites.maximum_quads >= measured.renderer.sprites.quad_count &&
          measured.renderer.sprites.maximum_quads ===
            measured.renderer.sprites.maximum_sprite_tile_quads +
              measured.renderer.sprites.maximum_particle_quads,
      );
      check(
        'full declared particle budget remains active',
        measured.summary.totals.active === 8192 &&
          measured.renderer.particles.active_count === 8192,
      );
      check(
        'compatible billboard particles use one ordered instanced batch',
        measured.renderer.particles.billboard_batch_count === 1,
      );
      check(
        'billboard GPU instance buffer is bounded',
        // Shared sprite instances include model (64), UV (16), tint (16),
        // 2D lighting (16), skeletal triangle UV fields (32), and pixel sprite
        // metadata (16), even when this particular particle uses an unlit quad.
        measured.renderer.particles.billboard_instance_capacity === 8192 &&
          measured.renderer.particles.billboard_instance_buffer_bytes === 8192 * 160,
        measured.renderer.particles,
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
