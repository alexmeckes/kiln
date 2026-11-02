// Real GPU camera-only compensation; existing primitive fixture and shared UI host.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { argumentsMap, launchBrowser, staticServer } from './performance-browser.mjs';
const options = argumentsMap();
assert(options.has('output'), 'Use --output NEW_DIRECTORY [--software] [--headed]');
const output = resolve(String(options.get('output')));
await mkdir(output, { recursive: false });
const fixture = JSON.parse(await readFile('scripts/fixtures/camera-compensation.json', 'utf8'));
const owner = 'e5000000-0000-4000-8000-000000000001';
const sha = (bytes) => createHash('sha256').update(bytes).digest('hex');
const web = resolve(String(options.get('web') || 'web'));
const artifactFiles = [
  'pkg/engine_web.js',
  'pkg/engine_web_bg.wasm',
  'player-runtime.js',
  'game-host-ui.js',
  'game-host-ui-masks.js',
  'game-host-ui-stylized.js',
  'game-host-ui-images.js',
  'game-host-widgets.js',
  'player.css',
];
const identities = async () =>
  Object.fromEntries(
    await Promise.all(
      artifactFiles.map(async (path) => [path, sha(await readFile(resolve(web, path)))]),
    ),
  );
const identity = await identities();
const server = await staticServer(web, {
  routes: new Map([
    [
      '/__compensation.html',
      {
        type: 'text/html',
        body: '<!doctype html><link rel="icon" href="data:,"><link rel="stylesheet" href="/player.css"><style>body{margin:0}#surface{position:relative;width:192px;height:192px}canvas{display:block}#layer{position:absolute;inset:0;display:none}</style><div id="surface"><canvas width="192" height="192"></canvas><div id="layer"></div></div>',
      },
    ],
  ]),
});
const report = {
  passed: false,
  build_identity: identity,
  harness_sha256: sha(await readFile(new URL(import.meta.url))),
  fixture_sha256: sha(await readFile('scripts/fixtures/camera-compensation.json')),
  scope:
    'Actual WebGPU/WebGL2 compensated pans at integer4x; exact surface-pixel translation and edge coverage, source camera/query agreement, unchanged authoritative checkpoints and restored pixels. Shared GameHostUi stays in surface coordinates; perspective and secondary views checked separately. No frame-time claim.',
  results: [],
};
let browser;
try {
  browser = await launchBrowser({
    software: options.has('software'),
    headed: options.has('headed'),
  });
  for (const backend of ['webgpu', 'webgl']) {
    const page = await browser.newPage();
    const errors = [];
    page.on('pageerror', (e) => errors.push(e.message));
    await page.goto(server.url + '/__compensation.html');
    await page.evaluate(async (backend) => {
      const wasm = await import('/pkg/engine_web.js');
      await wasm.default();
      wasm.initialize();
      const { loadRenderAssets } = await import('/player-runtime.js');
      const { GameHostUi } = await import('/game-host-ui.js');
      const canvas = document.querySelector('canvas');
      const layer = document.querySelector('#layer');
      const renderer = await wasm.ArenaRenderer.create(canvas, backend);
      renderer.set_grid(false);
      renderer.set_gizmos(false);
      const ui = new GameHostUi(layer, {
        pulse() {},
        unlock() {},
        onError(error) {
          throw error;
        },
      });
      let simulation, saved, state, last;
      const pure = () => {
        if (saved !== simulation.checkpoint_json() || state !== simulation.state_json())
          throw Error('Presentation changed complete authoritative checkpoint/state');
      };
      const observe = () => {
        const sourceCamera = JSON.parse(renderer.camera_json());
        const query = Math.abs(sourceCamera.target[0]) > 1000 ? sourceCamera.target : [0, 0, 0];
        const projected = JSON.parse(renderer.project_world_points(JSON.stringify([query])))[0];
        return {
          projected,
          pick: renderer.pick(simulation, projected[0], projected[1]),
          ray: JSON.parse(renderer.pointer_ray(projected[0], projected[1])),
          mapping: JSON.parse(renderer.viewport_mapping_json()),
          camera: JSON.parse(renderer.camera_json()),
          capabilities: JSON.parse(renderer.capabilities_json()),
          checkpoint_state_unchanged: true,
        };
      };
      window.pointerReceipts = [];
      canvas.addEventListener('pointerdown', (event) => {
        const rect = canvas.getBoundingClientRect();
        const x = (event.clientX - rect.left) / rect.width,
          y = (event.clientY - rect.top) / rect.height;
        window.pointerReceipts.push({
          x,
          y,
          pick: renderer.pick(simulation, x, y),
          ray: JSON.parse(renderer.pointer_ray(x, y)),
        });
      });
      window.compensationLab = {
        async render({
          scene,
          target = 0,
          targetY = 0,
          targetZ = 0,
          yaw = 0,
          pitch = 0,
          orthoHeight = 4,
          projection = 'orthographic',
          surface = [192, 192],
          showUi = false,
        }) {
          ui.reset();
          simulation?.free();
          canvas.width = surface[0];
          canvas.height = surface[1];
          Object.assign(document.querySelector('#surface').style, {
            width: surface[0] + 'px',
            height: surface[1] + 'px',
          });
          renderer.resize(...surface);
          layer.style.display = showUi ? 'block' : 'none';
          simulation = wasm.WasmSimulation.editor(JSON.stringify(scene), 17);
          saved = simulation.checkpoint_json();
          state = simulation.state_json();
          await loadRenderAssets(renderer, simulation);
          renderer.set_camera(
            JSON.stringify({
              projection,
              target: [target, targetY, targetZ],
              yaw,
              pitch,
              distance: 8,
              ortho_height: orthoHeight,
              fov_y: 0.8,
              near: 0.05,
              far: 100,
            }),
          );
          renderer.draw(simulation);
          if (showUi) ui.render(JSON.parse(simulation.game_host_state_json()).scene, simulation);
          pure();
          last = { ...observe(), surface, showUi };
          return last;
        },
        restore() {
          simulation.restore_checkpoint(saved);
          renderer.draw(simulation);
          pure();
          return { ...observe(), surface: [canvas.width, canvas.height], showUi: false };
        },
        async reject(scene) {
          const before = renderer.capabilities_json();
          const mapping = renderer.viewport_mapping_json();
          let candidate;
          let rejection;
          try {
            candidate = wasm.WasmSimulation.editor(JSON.stringify(scene), 17);
            await loadRenderAssets(renderer, candidate);
          } catch (error) {
            rejection = String(error);
          } finally {
            candidate?.free();
          }
          if (!rejection) throw Error('Overscan target budget was accepted');
          const after = renderer.capabilities_json();
          const first = JSON.parse(before),
            second = JSON.parse(after);
          if (
            JSON.stringify(first.render_targets) !== JSON.stringify(second.render_targets) ||
            first.render_pipeline.active_target_bytes !==
              second.render_pipeline.active_target_bytes ||
            mapping !== renderer.viewport_mapping_json()
          )
            throw Error('Rejected overscan candidate changed admitted targets/mapping');
          renderer.draw(simulation);
          pure();
          return { ...last, ...observe(), rejection };
        },
        free() {
          ui.reset();
          simulation?.free();
          renderer.free();
        },
      };
    }, backend);
    const run = { backend, cases: [] };
    report.results.push(run);
    async function capture(name, result) {
      const png = await page
        .locator(result.showUi ? '#surface' : 'canvas')
        .screenshot({ path: resolve(output, `${backend}-${name}.png`) });
      const pixels = await page.evaluate(async (bytes) => {
        const image = await createImageBitmap(
          await (await fetch('data:image/png;base64,' + bytes)).blob(),
        );
        const canvas = document.createElement('canvas');
        canvas.width = image.width;
        canvas.height = image.height;
        const ctx = canvas.getContext('2d');
        ctx.drawImage(image, 0, 0);
        return [...ctx.getImageData(0, 0, image.width, image.height).data];
      }, png.toString('base64'));
      const entry = { name, pixel_sha256: sha(Buffer.from(pixels)), ...result };
      run.cases.push(entry);
      return { ...entry, pixels };
    }
    async function render(name, { scene = fixture, ...settings } = {}) {
      return capture(
        name,
        await page.evaluate((input) => compensationLab.render(input), { scene, ...settings }),
      );
    }
    const pipeline = (scene) => scene.entities[owner].components['engine.render_pipeline@1'];
    const pixel = (frame, x, y) =>
      frame.pixels.slice((y * frame.surface[0] + x) * 4, (y * frame.surface[0] + x + 1) * 4);
    const origin = await render('origin');
    const restored = await capture(
      'restored-origin',
      await page.evaluate(() => compensationLab.restore()),
    );
    assert.equal(origin.pixel_sha256, restored.pixel_sha256);
    await page.mouse.click(96, 96);
    const pointer = await page.evaluate(() => window.pointerReceipts.at(-1));
    assert.equal(pointer.pick, owner);
    assert.deepEqual(pointer.ray, origin.ray);
    run.pointer_receipt = pointer;
    const background = pixel(origin, 0, 0);
    assert(background[1] > background[0] && background[1] > background[2]);
    for (let step = -6; step <= 6; step++) {
      const target = step / 48;
      const frame = await render(`pan-${step}`, { target });
      for (let y = 0; y < 192; y++)
        for (let x = 0; x < 192; x++) {
          const sx = x + step;
          if (sx >= 0 && sx < 192)
            for (let channel = 0; channel < 4; channel++)
              assert.equal(
                frame.pixels[(y * 192 + x) * 4 + channel],
                origin.pixels[(y * 192 + sx) * 4 + channel],
                `${backend} pan${step} at${x},${y}`,
              );
        }
      for (const [x, y] of [
        [0, 0],
        [191, 0],
        [0, 191],
        [191, 191],
      ])
        assert.deepEqual(pixel(frame, x, y), background, 'Overscan exposed an empty edge');
      assert.deepEqual(
        frame.capabilities.render_targets,
        origin.capabilities.render_targets,
        'Camera movement allocated targets',
      );
      assert.deepEqual(frame.mapping.internal, [48, 48]);
      assert.deepEqual(frame.mapping.target, [52, 52]);
      assert(Math.abs(frame.camera.target[0] - target) < 1e-8);
      assert(Math.abs(frame.projected[0] - (0.5 - target / 4)) < 1e-6);
      assert.equal(frame.pick, owner);
      assert(Math.abs(frame.ray.origin[0]) < 1e-5 && Math.abs(frame.ray.origin[1]) < 1e-5);
    }
    for (let step = -3; step <= 3; step++) {
      const frame = await render(`pan-y-${step}`, { targetY: step / 48 });
      for (let y = 0; y < 192; y++) {
        const sy = y - step;
        if (sy >= 0 && sy < 192)
          for (let x = 0; x < 192; x++)
            for (let channel = 0; channel < 4; channel++)
              assert.equal(
                frame.pixels[(y * 192 + x) * 4 + channel],
                origin.pixels[(sy * 192 + x) * 4 + channel],
                `Y pan${step} sign/translation`,
              );
      }
      assert.deepEqual(frame.capabilities.render_targets, origin.capabilities.render_targets);
    }
    const rotated = await render('rotated-origin', { yaw: 0.5, pitch: 0.3 });
    const right = [Math.cos(0.5), 0, -Math.sin(0.5)],
      up = [-Math.sin(0.5) * Math.sin(0.3), Math.cos(0.3), -Math.cos(0.5) * Math.sin(0.3)];
    for (const [axis, basis] of [
      ['right', right],
      ['up', up],
    ])
      for (const step of [-3, 3]) {
        const target = basis.map((v) => (v * step) / 48);
        const frame = await render(`rotated-${axis}-${step}`, {
          target: target[0],
          targetY: target[1],
          targetZ: target[2],
          yaw: 0.5,
          pitch: 0.3,
        });
        for (let y = 0; y < 192; y++)
          for (let x = 0; x < 192; x++) {
            const sx = x + (axis === 'right' ? step : 0),
              sy = y - (axis === 'up' ? step : 0);
            if (sx >= 0 && sx < 192 && sy >= 0 && sy < 192)
              for (let channel = 0; channel < 4; channel++)
                assert.equal(
                  frame.pixels[(y * 192 + x) * 4 + channel],
                  rotated.pixels[(sy * 192 + sx) * 4 + channel],
                  `Rotated ${axis}${step}`,
                );
          }
        assert.deepEqual(frame.capabilities.render_targets, rotated.capabilities.render_targets);
        assert.equal(frame.pick, owner);
        const a = frame.ray.origin,
          b = frame.ray.direction;
        assert(
          Math.hypot(
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
          ) < 1e-4,
        );
      }
    const linear = structuredClone(fixture);
    pipeline(linear).resolution.filter = 'linear';
    const linearOrigin = await render('linear-origin', { scene: linear });
    const linearPan = await render('linear-pan', { scene: linear, target: 1 / 48 });
    assert.notEqual(linearOrigin.pixel_sha256, origin.pixel_sha256);
    for (let y = 0; y < 192; y++)
      for (let x = 0; x < 191; x++)
        for (let channel = 0; channel < 4; channel++)
          assert(
            Math.abs(
              linearPan.pixels[(y * 192 + x) * 4 + channel] -
                linearOrigin.pixels[(y * 192 + x + 1) * 4 + channel],
            ) <= 1,
            'Linear shifted reference exceeds output8 rounding',
          );
    const outlined = structuredClone(fixture);
    pipeline(outlined).resolution.overscan = 1;
    outlined.entities[owner].components['engine.material@1'].outline = {
      width: 2,
      color: [1, 0, 1],
    };
    const outlinedA = await render('outlined-guard-step1', { scene: outlined, target: 1 / 48 });
    const outlinedB = await render('outlined-guard-step2', { scene: outlined, target: 2 / 48 });
    for (let y = 0; y < 192; y++)
      for (let x = 0; x < 191; x++)
        for (let channel = 0; channel < 4; channel++)
          assert.equal(
            outlinedB.pixels[(y * 192 + x) * 4 + channel],
            outlinedA.pixels[(y * 192 + x + 1) * 4 + channel],
            'Outlined guard1 must move one surface pixel across snap boundary',
          );
    assert.equal(outlinedA.pick, owner);
    assert.equal(outlinedB.pick, owner);
    assert.deepEqual(outlinedA.capabilities.render_targets, outlinedB.capabilities.render_targets);
    const integer = structuredClone(fixture);
    pipeline(integer).resolution.fit = 'integer';
    const fallback = await render('integer-fallback', {
      scene: integer,
      target: 1 / 48,
      surface: [36, 32],
    });
    assert.equal(fallback.mapping.integer_fallback, true);
    assert.deepEqual(fallback.mapping.viewport, [2, 0, 32, 32]);
    assert.equal(fallback.pick, owner);
    for (const [x, y] of [
      [2, 0],
      [33, 0],
      [2, 31],
      [33, 31],
    ])
      assert.deepEqual(pixel(fallback, x, y), background);
    const guard1 = structuredClone(fixture);
    pipeline(guard1).resolution.overscan = 1;
    const one = await render('one-guard', { scene: guard1, target: 1 / 48 });
    const two = await render('two-guard', { target: 1 / 48 });
    assert.equal(one.pixel_sha256, two.pixel_sha256);
    const disabled = structuredClone(fixture);
    pipeline(disabled).resolution.subpixel_compensation = false;
    const disabledPadded = await render('disabled-padded', { scene: disabled, target: 0.01 });
    pipeline(disabled).resolution.overscan = 0;
    const disabledZero = await render('disabled-zero-guard', { scene: disabled, target: 0.01 });
    assert.equal(disabledPadded.pixel_sha256, disabledZero.pixel_sha256);
    delete pipeline(disabled).resolution.subpixel_compensation;
    delete pipeline(disabled).resolution.overscan;
    const omitted = await render('omitted-default', { scene: disabled, target: 0.01 });
    assert.equal(omitted.pixel_sha256, disabledZero.pixel_sha256);
    const perspective = await render('perspective-padded', {
      target: 0.013,
      projection: 'perspective',
    });
    const perspectiveScene = structuredClone(fixture);
    Object.assign(pipeline(perspectiveScene).resolution, {
      subpixel_compensation: false,
      overscan: 0,
    });
    const perspectiveZero = await render('perspective-zero-guard', {
      scene: perspectiveScene,
      target: 0.013,
      projection: 'perspective',
    });
    assert.equal(perspective.pixel_sha256, perspectiveZero.pixel_sha256);
    assert.deepEqual(perspective.projected, perspectiveZero.projected);
    assert.deepEqual(perspective.ray, perspectiveZero.ray);
    const resized = await render('resized', { target: 3 / 48, surface: [240, 192] });
    assert.deepEqual(resized.mapping.viewport, [24, 0, 192, 192]);
    assert.equal(resized.pick, owner);
    assert(Math.abs(resized.ray.origin[0]) < 1e-5);
    const secondary = structuredClone(fixture);
    pipeline(secondary).views = [
      {
        id: 'fixed',
        size: [48, 48],
        rect: [0, 0, 1, 1],
        opacity: 1,
        camera: {
          projection: 'orthographic',
          target: [0.01, 0, 0],
          yaw: 0,
          pitch: 0,
          distance: 8,
          ortho_height: 4,
          fov_y: 0.8,
          near: 0.05,
          far: 100,
        },
      },
    ];
    const secondaryA = await render('secondary-origin', { scene: secondary });
    const secondaryB = await render('secondary-panned', { scene: secondary, target: 6 / 48 });
    assert.equal(
      secondaryA.pixel_sha256,
      secondaryB.pixel_sha256,
      'Primary compensation moved secondary view',
    );
    const invalid = structuredClone(fixture);
    Object.assign(pipeline(invalid).resolution, { size: [4096, 4096], overscan: 4 });
    const retained = await capture(
      'budget-rejection-retained',
      await page.evaluate((scene) => compensationLab.reject(scene), invalid),
    );
    assert.equal(retained.pixel_sha256, secondaryB.pixel_sha256);
    const extreme = structuredClone(fixture);
    pipeline(extreme).resolution.size = [180, 180];
    const precision = await render('precision-limit', {
      scene: extreme,
      target: 99999,
      orthoHeight: 0.11,
    });
    assert.equal(precision.mapping.camera_snap.reason, 'precision_limit');
    assert.equal(precision.mapping.camera_snap.applied, false);
    assert.deepEqual(precision.mapping.crop_offset_internal, [0, 0]);
    for (const step of [1, 3]) {
      const frame = await render(`ui-pan-${step}`, { target: step / 48, showUi: true });
      for (let y = 1; y < 21; y++) {
        assert.deepEqual(pixel(frame, 1, y), [0, 255, 0, 255]);
        assert.notDeepEqual(pixel(frame, 2, y), [0, 255, 0, 255]);
      }
    }
    assert.deepEqual(errors, []);
    run.properties = {
      one_surface_pixel_per_step: true,
      negative_positive_snap_boundaries: true,
      y_sign_and_rotated_basis: true,
      linear_sampling_reference: true,
      outline_guard1_snap_boundary_exact: true,
      integer_fallback_edge_coverage: true,
      budget_rejection_retains_previous_pixels: true,
      precision_limit_zero_residual: true,
      no_camera_target_allocations: true,
      overscan_edge_coverage: true,
      source_camera_queries_agree: true,
      exact_save_restore: true,
      default_perspective_secondary_ui_preserved: true,
    };
    await page.evaluate(() => compensationLab.free());
    await page.close();
  }
  assert.deepEqual(await identities(), identity, 'Build changed during proof');
  report.passed = true;
  await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
  console.log(JSON.stringify({ passed: true, output }));
} finally {
  await browser?.close();
  await server.close();
}
