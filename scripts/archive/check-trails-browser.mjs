// Real ribbon GPU acceptance; requires fresh matching native trails fixture and
// bundled Wasm. Uses isolated ephemeral static hosting, no project API or audio.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { argumentsMap, launchBrowser, staticServer, withTimeout } from './performance-browser.mjs';

const root = fileURLToPath(new URL('../', import.meta.url));
const options = argumentsMap();
assert.ok(options.has('output'), 'Use --output NEW_DIRECTORY [--fixture PATH] [--web PATH]');
const output = resolve(String(options.get('output')));
const web = resolve(String(options.get('web') || resolve(root, 'web')));
const fixturePath = resolve(
  String(options.get('fixture') || resolve(root, 'target/trails-native.json')),
);
const selection = String(options.get('backend') || 'all');
assert.ok(['all', 'webgpu', 'webgl'].includes(selection));
const backends = selection === 'all' ? ['webgpu', 'webgl'] : [selection];
const hash = (bytes) => createHash('sha256').update(bytes).digest('hex');
const fixtureBytes = await readFile(fixturePath);
const native = JSON.parse(fixtureBytes);
assert.equal(native.ok, true);
const fixture = native.result.browser_fixture;
assert.ok(
  fixture?.live?.cases?.length && fixture.preview?.strips && fixture.sequence?.browser_fixture,
  'Regenerate the Rust trails report',
);
const live = fixture.live;
const sequence = fixture.sequence.browser_fixture;
const moduleBytes = await readFile(resolve(root, 'scripts/fixtures/trails-browser.mjs'));
const wasmBytes = await readFile(resolve(web, 'pkg/engine_web_bg.wasm'));
const bindingsBytes = await readFile(resolve(web, 'pkg/engine_web.js'));
const harnessBytes = await readFile(fileURLToPath(import.meta.url));
await mkdir(dirname(output), { recursive: true });
await mkdir(output, { recursive: false });
const document = `<!doctype html><meta charset="utf-8"><link rel="icon" href="data:,">
<title>Trail renderer acceptance</title><style>html,body{margin:0;width:100%;height:100%;overflow:hidden}canvas{display:block;width:100%;height:100%}</style>
<canvas></canvas><script type="module" src="/__trails.mjs"></script>`;
const server = await staticServer(web, {
  compression: false,
  routes: new Map([
    ['/__trails.html', { body: document, type: 'text/html' }],
    ['/__trails.mjs', { body: moduleBytes, type: 'text/javascript' }],
  ]),
});
assert.notEqual(new URL(server.url).port, '4180');
const camera = {
  projection: 'orthographic',
  target: [0, 0, 0],
  yaw: 0,
  pitch: 0,
  distance: 20,
  ortho_height: 10,
  fov_y: 0.8,
  near: 0.05,
  far: 100,
};
const environment = {
  light_direction: [0, 0, 1],
  light_color: [1, 1, 1],
  ambient: [0.25, 0.25, 0.25],
  fog_density: 0,
  shadows: false,
  exposure: 1,
};
const report = {
  format: 'trails-browser-v2',
  started_at: new Date().toISOString(),
  passed: false,
  native_fixture: fixturePath,
  native_fixture_sha256: hash(fixtureBytes),
  harness_sha256: hash(harnessBytes),
  browser_module_sha256: hash(moduleBytes),
  wasm_sha256: hash(wasmBytes),
  bindings_sha256: hash(bindingsBytes),
  viewport: [512, 384],
  backends,
  software_forced: options.has('software'),
  scope:
    'Rust exact preview/live projections; real connected/tapered/textured ribbon pixels; mixed XY and 3D ordering, opaque depth, hidden owners, local/world frames, named views with reported HDR mode; typed sequence trail cues in ordinary and isolated playback; immutable draw and exact pending-entry, paused and draining save continuation after renderer recreation.',
  runs: [],
};
const persist = () =>
  writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
const close = (a, b) => a.every((value, index) => Math.abs(value - b[index]) <= 3);
const separation = (a, b) => Math.max(...a.map((value, index) => Math.abs(value - b[index])));
const id = (n) => `c8800000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const transform = (translation, scale = [1, 1, 1]) => ({
  translation,
  rotation: [0, 0, 0, 1],
  scale,
});
const entity = (components) => ({ label: 'Renderer reference', parent: null, components });
function blank() {
  const scene = structuredClone(live.scene);
  scene.entities = {};
  return scene;
}
function emitter(scene) {
  return scene.entities[live.emitter].components['engine.trail_emitter@1'];
}
function constantScene(dimension = 'xy', color = [0, 0, 1, 1]) {
  const scene = structuredClone(live.scene);
  const source = emitter(scene);
  source.dimension = dimension;
  source.width = [
    { time: 0, value: 0.5 },
    { time: 1, value: 0.5 },
  ];
  source.color = [
    { time: 0, value: color },
    { time: 1, value: color },
  ];
  return scene;
}
function addSprite(scene, texture, color, layer, center = [-3, 0, 0], size = [1, 1]) {
  scene.entities[id(1)] = entity({
    'engine.transform3d@1': transform(center),
    'engine.sprite@1': { texture, size, anchor: [0.5, 0.5], tint: color, layer },
  });
}
function addParticle(scene, dimension, z, layer = 0) {
  scene.entities[id(2)] = entity({
    'engine.transform3d@1': transform([-3, 0, z]),
    'engine.particle_emitter@1': {
      capacity: 1,
      autoplay: true,
      burst: 1,
      dimension,
      layer,
      lifetime_ticks: [600, 600],
      position_min: [0, 0, 0],
      position_max: [0, 0, 0],
      velocity_min: [0, 0, 0],
      velocity_max: [0, 0, 0],
      acceleration: [0, 0, 0],
      size: [
        { time: 0, value: 1 },
        { time: 1, value: 1 },
      ],
      color: [
        { time: 0, value: [1, 0, 0, 1] },
        { time: 1, value: [1, 0, 0, 1] },
      ],
    },
  });
}
function addBox(scene, z, opacity = 1) {
  scene.entities[id(3)] = entity({
    'engine.transform3d@1': transform([-3, 0, z], [1, 1, 0.1]),
    'engine.shape@1': { kind: 'box', color: [0, 1, 0] },
    'engine.material@1': {
      color: [0, 1, 0],
      roughness: 1,
      metallic: 0,
      opacity,
      alpha_mode: opacity < 1 ? 'blend' : 'opaque',
    },
  });
}
async function capture(page, run, name, observation, points = [[-3, 0, 0]], screenPoints = null) {
  const positions =
    screenPoints || (await page.evaluate((points) => window.trailLab.project(points), points));
  assert.ok(positions.every(Boolean), `${name}: probes must be in front of camera`);
  const bytes = await page.screenshot();
  const image = resolve(output, `${run.backend}-${name}.png`);
  const state = resolve(output, `${run.backend}-${name}.json`);
  await writeFile(image, bytes);
  await writeFile(state, JSON.stringify(observation, null, 2) + '\n');
  const pixels = await page.evaluate(
    async ({ encoded, positions }) => {
      const image = new Image();
      image.src = 'data:image/png;base64,' + encoded;
      await image.decode();
      const canvas = document.createElement('canvas');
      canvas.width = image.width;
      canvas.height = image.height;
      const context = canvas.getContext('2d');
      context.drawImage(image, 0, 0);
      return positions.map(([x, y]) =>
        Array.from(context.getImageData(x, y, 1, 1).data).slice(0, 3),
      );
    },
    { encoded: bytes.toString('base64'), positions },
  );
  run.captures.push({ name, image, image_sha256: hash(bytes), state, positions, pixels });
  return pixels;
}

function sequenceObservation(result) {
  const entities = result.checkpoint.scene.entities;
  return {
    tick: result.checkpoint.tick,
    trail: entities[sequence.emitter].components['engine.trail_state@1'],
    sequence: entities[sequence.owner].components['engine.sequence_state@1'],
    cues: result.checkpoint.resources['engine.sequence_cues@1'],
    strips: result.strips,
    other_trail: entities[sequence.other_emitter].components['engine.trail_state@1'],
    ambient_trail: entities[sequence.ambient_emitter].components['engine.trail_state@1'],
  };
}

async function verifySequenceTrails(page, run, check, background, references, backendStates) {
  const completeFrames = new Map();
  for (const mode of ['live', 'preview']) {
    const phases = new Map();
    for (const sample of sequence.cases) {
      const result = await page.evaluate(
        async ({ mode, scene, owner, ticks }) => {
          if (mode === 'preview') return window.trailLab.sequencePreview({ scene, owner, ticks });
          return window.trailLab.render({ scene, ticks });
        },
        { mode, scene: sequence.scene, owner: sequence.owner, ticks: sample.ticks },
      );
      const observation = sequenceObservation(result);
      assert.deepEqual(observation, sample[mode]);
      assert.equal(result.immutable_draw, true);
      if ([0, 1, 38, 40, 76].includes(sample.ticks)) {
        check(
          `${mode} tick ${sample.ticks} emits no stale ribbon geometry`,
          result.renderer.trails.vertex_count === 0,
        );
      }
      phases.set(sample.ticks, observation);
      completeFrames.set(`${mode}-${sample.ticks}`, result);
      const key = `sequence-${mode}-${sample.ticks}`;
      const hashes = [result.state_sha256, result.checkpoint_sha256];
      if (backendStates.has(key)) assert.deepEqual(hashes, backendStates.get(key));
      else backendStates.set(key, hashes);
      const pixels = await capture(
        page,
        run,
        key,
        result,
        sample.probes.map((probe) => probe.position),
      );
      for (const [index, probe] of sample.probes.entries()) {
        check(
          `${key} ${probe.visible ? 'retains visible history' : 'leaves expected gap clear'} ${index}`,
          close(pixels[index], probe.visible ? references.blue : background),
          { world: probe.position, pixel: pixels[index] },
        );
      }
      check(`${key} matches native clocks, cue receipts, strips and immutable draw`, true);
    }
    for (const [pause, later] of [
      [8, 13],
      [48, 51],
    ]) {
      assert.deepEqual(phases.get(pause).trail, phases.get(later).trail);
      assert.deepEqual(phases.get(pause).strips, phases.get(later).strips);
      check(`${mode} pause ${pause} freezes complete trail history through tick ${later}`, true);
    }
    assert.equal(phases.get(0).trail.points.length, 0);
    assert.equal(phases.get(38).trail.points.length, 0);
    assert.equal(phases.get(40).trail.generation, 1);
    assert.equal(phases.get(40).trail.points.length, 1);
    assert.equal(phases.get(46).trail.points[0].serial, 0);
    assert.equal(phases.get(76).trail.points.length, 0);
    check(`${mode} starts empty, drains, restarts a fresh generation and drains again`, true);

    for (const range of sequence.saves) {
      const saved = await page.evaluate((request) => window.trailLab.save(request), {
        scene: sequence.scene,
        start: range.start,
        end: range.end,
        sequenceOwner: mode === 'preview' ? sequence.owner : null,
      });
      const expected = completeFrames.get(`${mode}-${range.end}`);
      assert.ok(expected, 'Save endpoint requires an independently uninterrupted reference');
      assert.deepEqual(saved.after.state, expected.state);
      assert.deepEqual(saved.after.checkpoint, expected.checkpoint);
      assert.deepEqual(saved.after.strips, expected.strips);
      assert.equal(saved.restore_route, mode === 'preview' ? 'preview_checkpoint' : 'game_save');
      const endpoint = sequence.cases.find((sample) => sample.ticks === range.end);
      assert.ok(endpoint, 'Save endpoint requires authored pixel probes');
      const pixels = await capture(
        page,
        run,
        `sequence-${mode}-save-${range.start}-${range.end}`,
        saved,
        endpoint.probes.map((probe) => probe.position),
      );
      for (const [index, probe] of endpoint.probes.entries()) {
        check(
          `${mode} recreated renderer at ${range.end} preserves endpoint pixel ${index}`,
          close(pixels[index], probe.visible ? references.blue : background),
          { world: probe.position, pixel: pixels[index], visible: probe.visible },
        );
      }
      check(
        `${mode} saved continuation ${range.start}..${range.end} preserves complete state and strips`,
        saved.renderer_recreated && saved.after.immutable_draw,
      );
    }
  }
}
let browser;
const backendStates = new Map();
try {
  browser = await launchBrowser({
    software: options.has('software'),
    headed: options.has('headed'),
  });
  report.browser = browser.version();
  for (const backend of backends) {
    const context = await browser.newContext({
      viewport: { width: 512, height: 384 },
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
    const render = (scene, ticks = 20, view) =>
      page.evaluate((request) => window.trailLab.render(request), { scene, ticks, view });
    const detached = (strips) =>
      page.evaluate((strips) => window.trailLab.detached({ strips }), strips);
    try {
      await page.goto(`${server.url}/__trails.html?backend=${backend}`, {
        waitUntil: 'networkidle',
      });
      await withTimeout(
        page.evaluate(() => window.ready),
        120000,
        'Trail renderer startup',
      );
      const ready = await page.evaluate((request) => window.trailLab.configure(request), {
        camera,
        environment,
      });
      assert.equal(ready.renderer.backend, backend === 'webgpu' ? 'BrowserWebGpu' : 'Gl');
      run.adapter = ready.renderer.adapter;
      run.textures = ready.textures;
      const backgroundResult = await render(blank(), 0);
      const [background] = await capture(page, run, 'background', backgroundResult);
      const references = {};
      for (const [name, color] of Object.entries({
        red: [1, 0, 0, 1],
        green: [0, 1, 0, 1],
        blue: [0, 0, 1, 1],
        white: [1, 1, 1, 1],
      })) {
        const source = blank();
        addSprite(source, ready.textures.white, color, 0, [0, 0, 0], [12, 8]);
        const result = await render(source, 0);
        [references[name]] = await capture(page, run, `reference-${name}`, result);
        check(
          `${name} reference differs from background`,
          separation(references[name], background) >= 64,
        );
      }
      const preview = await page.evaluate((request) => window.trailLab.preview(request), {
        scene: fixture.scene,
        emitter: fixture.emitter,
        request: fixture.request,
      });
      assert.deepEqual(preview, fixture.preview);
      check('isolated Rust preview matches exact native output', true);
      const previewDraw = await detached(preview.strips);
      await capture(page, run, 'rust-preview', previewDraw);
      check('isolated preview emits ribbon vertices', previewDraw.renderer.trails.vertex_count > 0);

      let final;
      for (const sample of live.cases) {
        const result = await render(live.scene, sample.ticks);
        assert.deepEqual(result.strips, sample.strips);
        assert.equal(result.immutable_draw, true);
        await capture(page, run, `live-${sample.ticks}`, result);
        const key = String(sample.ticks);
        const hashes = [result.state_sha256, result.checkpoint_sha256];
        if (backendStates.has(key)) assert.deepEqual(hashes, backendStates.get(key));
        else backendStates.set(key, hashes);
        check(`tick ${sample.ticks} exact native projection and immutable draw`, true);
        if (sample.ticks === live.end_tick) final = result;
      }
      const curve = structuredClone(live.cases[0].strips[0]);
      curve.points = [curve.points[0], curve.points.at(-1)];
      for (const point of curve.points) {
        point.width = 0.25;
        point.color = [1, 0, 0, 1];
      }
      const a = curve.points[0].position;
      const b = curve.points[1].position;
      const along = (fraction) => a.map((value, index) => value + (b[index] - value) * fraction);
      const center = along(0.5);
      const connected = await detached([curve]);
      const [connectedPixel] = await capture(page, run, 'sparse-connected', connected, [center]);
      check(
        'two sparse endpoints draw a connected ribbon between them',
        close(connectedPixel, references.red),
        { pixel: connectedPixel },
      );
      check(
        'adjacent ranges batch without changing ordering',
        final.renderer.trails.draw_count < final.renderer.trails.vertex_count / 6,
      );
      curve.points[0].width = 0.1;
      curve.points[1].width = 1;
      const taper = await detached([curve]);
      const thin = along(0.15);
      thin[1] += 0.25;
      const thick = along(0.85);
      thick[1] += 0.25;
      const taperedPixels = await capture(page, run, 'tapered', taper, [thin, thick]);
      check('narrow tail leaves the outside pixel clear', close(taperedPixels[0], background));
      check('wide head covers the same offset', close(taperedPixels[1], references.red));
      curve.points[0].color = [1, 0, 0, 1];
      curve.points[1].color = [0, 0, 1, 1];
      const gradient = await detached([curve]);
      const [gradientPixel] = await capture(page, run, 'gradient', gradient, [center]);
      check(
        'point colors interpolate across connected triangles',
        gradientPixel[0] > 64 && gradientPixel[2] > 64 && gradientPixel[1] < 16,
        { pixel: gradientPixel },
      );
      curve.texture = ready.textures.split;
      for (const point of curve.points) {
        point.width = 0.5;
        point.color = [1, 1, 1, 1];
      }
      const textured = await detached([curve]);
      const texturedPixels = await capture(page, run, 'texture-uv', textured, [
        along(0.25),
        along(0.75),
      ]);
      check(
        'whole texture U reaches red then green',
        close(texturedPixels[0], references.red) && close(texturedPixels[1], references.green),
        { pixels: texturedPixels },
      );

      const blueScene = constantScene();
      const blue = await render(blueScene, 80);
      const gaps = await capture(page, run, 'teleport-gap', blue, [
        [0.5, 0, 0],
        [-3, 0, 0],
      ]);
      check(
        'teleport starts separate strips and leaves its gap clear',
        blue.strips.length === 2 && close(gaps[0], background),
      );
      check('live history remains visible beside the break', close(gaps[1], references.blue));
      const hidden = structuredClone(blueScene);
      hidden.entities[live.emitter].components['engine.presentation@1'] = {
        active: false,
        role: 'object',
      };
      const hiddenResult = await render(hidden, 80);
      const [hiddenPixel] = await capture(page, run, 'hidden-owner', hiddenResult);
      check(
        'hidden emitter suppresses drawing without clearing history',
        close(hiddenPixel, background) && hiddenResult.renderer.trails.hidden_strips === 2,
      );
      assert.deepEqual(
        hiddenResult.checkpoint.scene.entities[live.emitter].components['engine.trail_state@1'],
        blue.checkpoint.scene.entities[live.emitter].components['engine.trail_state@1'],
      );

      for (const layer of [-1, 1]) {
        const source = constantScene();
        addSprite(source, ready.textures.white, [0, 1, 0, 1], layer);
        const result = await render(source);
        const [pixel] = await capture(page, run, `sprite-layer-${layer}`, result);
        check(
          `sprite layer ${layer} interleaves with ribbon`,
          close(pixel, layer < 0 ? references.blue : references.green),
          { pixel },
        );
        const particle = constantScene();
        addParticle(particle, 'xy', 0, layer);
        const particleResult = await render(particle);
        const [particlePixel] = await capture(page, run, `particle-layer-${layer}`, particleResult);
        check(
          `XY particle layer ${layer} interleaves with ribbon`,
          close(particlePixel, layer < 0 ? references.blue : references.red),
          { pixel: particlePixel },
        );
      }
      for (const z of [-1, 1]) {
        const source = constantScene('billboard');
        addParticle(source, 'billboard', z);
        const result = await render(source);
        const [pixel] = await capture(page, run, `billboard-depth-${z}`, result);
        check(
          `billboard particle depth ${z} shares transparent order`,
          close(pixel, z < 0 ? references.blue : references.red),
          { pixel },
        );
        const surface = blank();
        addBox(surface, z);
        const reference = await render(surface, 0);
        const [referencePixel] = await capture(page, run, `box-reference-${z}`, reference);
        const occlusion = constantScene('billboard');
        addBox(occlusion, z);
        const occluded = await render(occlusion);
        const [occludedPixel] = await capture(page, run, `opaque-depth-${z}`, occluded);
        check(
          `opaque depth ${z} clips ribbon correctly`,
          close(occludedPixel, z < 0 ? references.blue : referencePixel),
          { pixel: occludedPixel },
        );
      }
      const transparentPixels = [];
      for (const z of [-1, 1]) {
        const source = constantScene('billboard');
        addBox(source, z, 0.5);
        const result = await render(source);
        const [pixel] = await capture(page, run, `transparent-mesh-${z}`, result);
        transparentPixels.push(pixel);
      }
      check(
        'transparent mesh center order crosses the ribbon',
        transparentPixels[1][1] > transparentPixels[0][1] + 32 &&
          transparentPixels[1][2] < transparentPixels[0][2] - 16,
        { pixels: transparentPixels },
      );
      const additiveScene = constantScene('xy', [1, 0, 0, 1]);
      emitter(additiveScene).blend = 'additive';
      addSprite(additiveScene, ready.textures.white, [0, 0, 1, 1], -1);
      const additive = await render(additiveScene);
      const [additivePixel] = await capture(page, run, 'additive', additive);
      check(
        'additive ribbon retains destination energy',
        additivePixel[0] > 128 && additivePixel[2] > 128 && additivePixel[1] < 16,
        { pixel: additivePixel },
      );

      const localScene = constantScene();
      emitter(localScene).space = 'local';
      const local = await render(localScene);
      check(
        'moving local owner alone creates no false history',
        local.strips.length === 0 &&
          local.checkpoint.scene.entities[live.emitter].components['engine.trail_state@1'].points
            .length === 1,
      );
      const movedCamera = { ...camera, yaw: 0.65, pitch: 0.35 };
      const billboard = await render(constantScene('billboard'), 40, movedCamera);
      const [cameraPixel] = await capture(page, run, 'camera-facing', billboard, [[-3, 0, 0]]);
      check(
        'billboard geometry remains visible after camera rotation',
        close(cameraPixel, references.blue),
      );
      await page.evaluate((configuration) => window.trailLab.pipeline(configuration), {
        hdr: 'auto',
        post: {},
        views: [
          {
            id: 'ribbon_detail',
            size: [192, 144],
            camera: { ...camera, target: [-3, 0, 0], ortho_height: 4 },
            rect: [0.65, 0, 0.35, 0.35],
            order: 0,
            opacity: 1,
          },
        ],
      });
      const named = await render(constantScene('billboard'), 20);
      const [namedPixel] = await capture(page, run, 'named-view-post', named, [], [[422, 67]]);
      check(
        'named offscreen view extrudes and composes ribbons',
        close(namedPixel, references.blue),
        { pixel: namedPixel },
      );
      const pipeline = named.renderer.render_pipeline;
      check(
        'named view reports the actual attachment mode',
        pipeline.hdr_requested === 'auto' &&
          pipeline.hdr_selected === (pipeline.hdr_active ? 'rgba16float' : 'rgba8unorm') &&
          pipeline.hdr_active === pipeline.hdr_supported &&
          (pipeline.hdr_active
            ? pipeline.fallback === null
            : typeof pipeline.fallback === 'string'),
        { pipeline },
      );
      check(
        'named view receipt confirms the offscreen draw',
        pipeline.views.some((view) => view.id === 'ribbon_detail'),
      );
      run.named_view_mode = {
        requested: pipeline.hdr_requested,
        selected: pipeline.hdr_selected,
        hdr_active: pipeline.hdr_active,
        hdr_supported: pipeline.hdr_supported,
        fallback: pipeline.fallback,
      };
      run.named_view_renderer = named.renderer;
      await page.evaluate(() => window.trailLab.pipeline({ hdr: 'auto', post: {}, views: [] }));
      const saved = await page.evaluate((request) => window.trailLab.save(request), {
        scene: live.scene,
        start: live.save_tick,
        end: live.end_tick,
      });
      assert.deepEqual(saved.after.state, final.state);
      assert.deepEqual(saved.after.checkpoint, final.checkpoint);
      assert.deepEqual(saved.after.strips, final.strips);
      await capture(page, run, 'saved-continuation', saved);
      check(
        'exact restored continuation survives renderer recreation',
        saved.renderer_recreated && saved.after.immutable_draw,
      );
      run.save = {
        start_tick: saved.start_tick,
        end_tick: saved.end_tick,
        state_sha256: saved.after.state_sha256,
        checkpoint_sha256: saved.after.checkpoint_sha256,
      };
      await verifySequenceTrails(page, run, check, background, references, backendStates);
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
  if (backends.length === 2) assert.deepEqual(report.runs[0].save, report.runs[1].save);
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
  JSON.stringify({ passed: report.passed, report: resolve(output, 'report.json') }, null, 2),
);
