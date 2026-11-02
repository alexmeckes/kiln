// Shared runtime triangle, real GPU pixels; no project or build cache creation.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { argumentsMap, launchBrowser, staticServer } from './performance-browser.mjs';
const options = argumentsMap();
assert(
  options.has('output'),
  'Use --output NEW_DIRECTORY [--baseline] [--reference BASELINE/report.json]',
);
const output = resolve(String(options.get('output')));
await mkdir(output, { recursive: false });
const fixture = JSON.parse(await readFile('scripts/fixtures/unlit-material.json', 'utf8'));
const owner = Object.keys(fixture.entities)[0];
const sha = (bytes) => createHash('sha256').update(bytes).digest('hex');
const web = resolve(String(options.get('web') || 'web'));
const artifacts = ['pkg/engine_web.js', 'pkg/engine_web_bg.wasm', 'player-runtime.js'];
const identities = async () =>
  Object.fromEntries(
    await Promise.all(artifacts.map(async (p) => [p, sha(await readFile(resolve(web, p)))])),
  );
const identity = await identities();
const reference = options.has('reference')
  ? JSON.parse(await readFile(String(options.get('reference')), 'utf8'))
  : null;
const texture = await readFile('test-assets/environment/warm.png');
const textureId = sha(texture);
const coolTexture = await readFile('test-assets/environment/cool.png');
const coolId = sha(coolTexture);
const server = await staticServer(web, {
  routes: new Map([
    [`/assets/${coolId}`, { type: 'image/png', body: coolTexture }],
    [`/assets/${textureId}`, { type: 'image/png', body: texture }],
    [
      '/__unlit.html',
      {
        type: 'text/html',
        body: '<!doctype html><link rel="icon" href="data:,"><style>body{margin:0}canvas{display:block}</style><canvas width="192" height="192"></canvas>',
      },
    ],
  ]),
});
const colors = [
  [0.001, 0.004, 0.01],
  [0.03, 0.18, 0.5],
  [0.8, 0.02, 0.01],
  [0.01, 0.8, 0.02],
  [0.02, 0.01, 0.8],
  [0.2, 0.4, 0.7],
];
const encode = (x) => 255 * (x <= 0.0031308 ? 12.92 * x : 1.055 * x ** (1 / 2.4) - 0.055);
let browser;
const report = {
  passed: false,
  harness_sha256: sha(await readFile(new URL(import.meta.url))),
  build_identity: identity,
  texture_identity: { warm: textureId, cool: coolId },
  fixture_sha256: sha(await readFile('scripts/fixtures/unlit-material.json')),
  scope:
    'Actual GPU triangle pixels and checkpoint equality. Authored factors linear; sRGB output encode. HDR error budget includes binary16 radiance rounding plus final8-bit sRGB rounding; LDR error additionally includes linear UNORM8 rounding. No photometry or GPU timing claim.',
  results: [],
};
try {
  browser = await launchBrowser({
    software: options.has('software'),
    headed: options.has('headed'),
  });
  for (const backend of ['webgpu', 'webgl']) {
    const page = await browser.newPage();
    const errors = [];
    page.on('pageerror', (e) => errors.push(e.message));
    await page.goto(server.url + '/__unlit.html');
    await page.evaluate(async (backend) => {
      const wasm = await import('/pkg/engine_web.js');
      await wasm.default();
      wasm.initialize();
      const { loadRenderAssets } = await import('/player-runtime.js');
      const renderer = await wasm.ArenaRenderer.create(document.querySelector('canvas'), backend);
      renderer.resize(192, 192);
      renderer.set_grid(false);
      renderer.set_gizmos(false);
      renderer.set_camera(
        JSON.stringify({
          projection: 'orthographic',
          target: [0, 0, 0],
          yaw: 0,
          pitch: 0,
          distance: 8,
          ortho_height: 4,
          fov_y: 0.8,
          near: 0.05,
          far: 100,
        }),
      );
      window.lab = {
        async render(scene) {
          const sim = wasm.WasmSimulation.editor(JSON.stringify(scene), 17);
          try {
            await loadRenderAssets(renderer, sim);
            const saved = sim.checkpoint_json();
            const state = sim.state_json();
            renderer.draw(sim);
            const pick = renderer.pick(sim, 0.5, 0.5);
            const ray = renderer.pointer_ray(0.5, 0.5);
            if (saved !== sim.checkpoint_json() || state !== sim.state_json())
              throw Error('Draw/pick changed authoritative state');
            sim.restore_checkpoint(saved);
            renderer.draw(sim);
            if (saved !== sim.checkpoint_json()) throw Error('Restore changed checkpoint');
            return {
              pick,
              ray: JSON.parse(ray),
              capabilities: JSON.parse(renderer.capabilities_json()),
              checkpoint_exact: true,
            };
          } finally {
            sim.free();
          }
        },
        free() {
          renderer.free();
        },
      };
    }, backend);
    const run = { backend, cases: [] };
    report.results.push(run);
    async function render(name, mutate = () => {}) {
      const scene = structuredClone(fixture);
      mutate(scene.entities[owner].components, scene);
      const result = await page.evaluate((scene) => lab.render(scene), scene);
      const png = await page
        .locator('canvas')
        .screenshot({ path: resolve(output, `${backend}-${name}.png`) });
      const rgba = await page.evaluate(async (bytes) => {
        const image = await createImageBitmap(
          await (await fetch('data:image/png;base64,' + bytes)).blob(),
        );
        const c = document.createElement('canvas');
        c.width = c.height = 192;
        const ctx = c.getContext('2d');
        ctx.drawImage(image, 0, 0);
        return [...ctx.getImageData(0, 0, 192, 192).data];
      }, png.toString('base64'));
      const center = rgba.slice((96 * 192 + 96) * 4, (96 * 192 + 96) * 4 + 3);
      const entry = { name, center, pixel_sha256: sha(Buffer.from(rgba)), ...result };
      run.cases.push(entry);
      return { rgba, ...entry };
    }
    const baseline = await render('default-omitted');
    if (reference)
      assert.equal(
        baseline.pixel_sha256,
        reference.results.find((r) => r.backend === backend).cases[0].pixel_sha256,
        'Omitted legacy rendering changed from pre-feature baseline',
      );
    if (!options.has('baseline')) {
      const neutral = (c, shading = 'unlit', hdr = 'required') => {
        c['engine.material@1'].shading = shading;
        Object.assign(c['engine.render_pipeline@1'], {
          hdr,
          post: { tone_mapping: 'none', exposure: 1, fxaa: false, bloom: { enabled: false } },
        });
      };
      const explicit = await render('explicit-defaults', (c) => {
        c['engine.material@1'].shading = 'pbr';
        c['engine.render_pipeline@1'].post = { tone_mapping: 'aces' };
      });
      assert.equal(explicit.pixel_sha256, baseline.pixel_sha256);
      for (const [i, color] of colors.entries())
        for (const hdr of ['required', 'off']) {
          const swatch = await render(`swatch-${i}-${hdr}`, (c) => {
            neutral(c, 'unlit', hdr);
            c['engine.material@1'].color = color;
          });
          const expected = color.map(encode);
          const errors = color.map((v, k) => {
            // Conservative one-ULP half rounding (relative2^-10), or half a linear8 step;
            // plus half an output8 step and one output step for portable transfer approximation.
            const linearError = hdr === 'off' ? 0.5 / 255 : Math.max(v * 2 ** -10, 2 ** -24);
            const bound =
              Math.max(
                encode(Math.min(1, v + linearError)) - encode(v),
                encode(v) - encode(Math.max(0, v - linearError)),
              ) + 1.5;
            const error = Math.abs(swatch.center[k] - expected[k]);
            assert(
              error <= bound,
              `${backend} ${hdr} swatch${i} channel${k} error${error}>format bound${bound}`,
            );
            return { error, bound };
          });
          swatch.quantization_errors = errors;
          run.cases.at(-1).quantization_errors = errors;
        }
      const unlit = await render('unlit', (c) => neutral(c));
      const dark = await render('unlit-dark-lights', (c) => {
        neutral(c);
        Object.assign(c['engine.render_pipeline@1'].environment, {
          light_color: [0, 0, 0],
          ambient: [0, 0, 0],
        });
      });
      assert.equal(unlit.pixel_sha256, dark.pixel_sha256);
      const pbr = await render('pbr', (c) => neutral(c, 'pbr'));
      const pbrDark = await render('pbr-dark', (c) => {
        neutral(c, 'pbr');
        Object.assign(c['engine.render_pipeline@1'].environment, {
          light_color: [0, 0, 0],
          ambient: [0, 0, 0],
        });
      });
      assert.notEqual(pbr.pixel_sha256, pbrDark.pixel_sha256);
      for (const [name, change] of [
        ['exposure', (c) => (c['engine.render_pipeline@1'].post.exposure = 0.25)],
        [
          'fog',
          (c) =>
            Object.assign(c['engine.render_pipeline@1'].environment, {
              fog_density: 0.15,
              fog_color: [1, 0, 0],
            }),
        ],
        [
          'bloom',
          (c) =>
            Object.assign(c['engine.render_pipeline@1'].post, {
              bloom: { enabled: true, threshold: 0, strength: 1, radius: 2 },
            }),
        ],
        ['aces', (c) => (c['engine.render_pipeline@1'].post.tone_mapping = 'aces')],
      ]) {
        const changed = await render(name, (c) => {
          neutral(c);
          change(c);
        });
        assert.notEqual(changed.pixel_sha256, unlit.pixel_sha256);
        assert.equal(changed.pick, unlit.pick);
        assert.deepEqual(changed.ray, unlit.ray);
      }
      const asShape = (c) => {
        neutral(c);
        delete c['engine.procedural_mesh@1'];
        c['engine.shape@1'] = { kind: 'box', color: [1, 1, 1] };
      };
      const shape = await render('shape-unlit', asShape);
      for (const shading of ['unlit', 'pbr']) {
        const basic = await render(`${shading}-local-reference`, (c) => {
          asShape(c);
          c['engine.material@1'].shading = shading;
        });
        const occluded = await render(`${shading}-occlusion`, (c) => {
          asShape(c);
          Object.assign(c['engine.material@1'], {
            shading,
            occlusion_texture: coolId,
            occlusion_strength: 1,
          });
        });
        const point = await render(`${shading}-point-light`, (c, scene) => {
          asShape(c);
          c['engine.material@1'].shading = shading;
          scene.entities['e5000000-0000-4000-8000-000000000003'] = {
            label: 'Point light',
            parent: null,
            components: {
              'engine.transform3d@1': {
                translation: [0, 0, 3],
                rotation: [0, 0, 0, 1],
                scale: [1, 1, 1],
              },
              'engine.light@1': { kind: 'point', color: [1, 1, 1], intensity: 20, range: 10 },
            },
          };
        });
        if (shading === 'unlit') {
          assert.equal(basic.pixel_sha256, occluded.pixel_sha256);
          assert.equal(basic.pixel_sha256, point.pixel_sha256);
        } else {
          assert.notEqual(basic.pixel_sha256, occluded.pixel_sha256);
          assert.notEqual(basic.pixel_sha256, point.pixel_sha256);
        }
      }

      const bypass = await render('shape-lighting-bypass', (c) => {
        asShape(c);
        c['engine.environment_lighting@1'] = { texture: coolId, intensity: 8 };
        c['engine.lightmap@1'] = { texture: coolId, intensity: 8 };
        Object.assign(c['engine.material@1'], { occlusion_texture: coolId, occlusion_strength: 1 });
      });
      assert.equal(shape.pixel_sha256, bypass.pixel_sha256);
      const emission = await render('emission', (c) => {
        neutral(c);
        c['engine.material@1'].emissive = [0.2, 0, 0];
      });
      assert(emission.center[0] > unlit.center[0]);
      assert.equal(emission.center[1], unlit.center[1]);
      const textureFrame = await render('textured', (c) => {
        neutral(c);
        c['engine.material@1'].color_texture = textureId;
      });
      const textureDark = await render('textured-dark', (c) => {
        neutral(c);
        c['engine.material@1'].color_texture = textureId;
        Object.assign(c['engine.render_pipeline@1'].environment, {
          light_color: [0, 0, 0],
          ambient: [0, 0, 0],
        });
      });
      assert.notEqual(textureFrame.pixel_sha256, unlit.pixel_sha256);
      assert.equal(textureFrame.pixel_sha256, textureDark.pixel_sha256);
      for (const mode of ['opaque', 'mask', 'blend']) {
        const depth = await render(`depth-${mode}`, (c, scene) => {
          neutral(c);
          Object.assign(c['engine.material@1'], {
            alpha_mode: mode,
            opacity: 0.25,
            alpha_cutoff: 0.5,
          });
          const behind = structuredClone(scene.entities[owner]);
          delete behind.components['engine.render_pipeline@1'];
          behind.components['engine.transform3d@1'].translation = [0, 0, -0.5];
          behind.components['engine.material@1'] = {
            color: [0, 1, 0],
            roughness: 0.8,
            metallic: 0,
            shading: 'unlit',
          };
          scene.entities['e5000000-0000-4000-8000-000000000002'] = behind;
        });
        assert.equal(depth.pick, unlit.pick);
        assert.deepEqual(depth.ray, unlit.ray);
        if (mode === 'opaque') assert.equal(depth.pixel_sha256, unlit.pixel_sha256);
        if (mode === 'mask') assert.deepEqual(depth.center, [0, 255, 0]);
        if (mode === 'blend')
          assert(depth.center[1] > unlit.center[1] && depth.center[0] < unlit.center[0]);
      }
      const mixed = await render('mixed-shading', (c, scene) => {
        neutral(c);
        Object.assign(c['engine.render_pipeline@1'].environment, {
          light_color: [0, 0, 0],
          ambient: [0, 0, 0],
        });
        const foreground = structuredClone(scene.entities[owner]);
        delete foreground.components['engine.render_pipeline@1'];
        foreground.components['engine.material@1'].shading = 'pbr';
        foreground.components['engine.transform3d@1'].translation = [0, 0, 0.5];
        scene.entities['e5000000-0000-4000-8000-000000000002'] = foreground;
      });
      assert.deepEqual(mixed.center, [0, 0, 0]);
      assert.notEqual(mixed.pixel_sha256, dark.pixel_sha256);
      for (const mode of ['opaque', 'mask', 'blend']) {
        const alpha = await render(`alpha-${mode}`, (c) => {
          neutral(c);
          Object.assign(c['engine.material@1'], {
            alpha_mode: mode,
            opacity: 0.25,
            alpha_cutoff: 0.5,
          });
        });
        assert.equal(alpha.pick, unlit.pick);
        assert.deepEqual(alpha.ray, unlit.ray);
        if (mode === 'opaque') assert.equal(alpha.pixel_sha256, unlit.pixel_sha256);
        else assert.notEqual(alpha.pixel_sha256, unlit.pixel_sha256);
      }
    }
    assert.deepEqual(errors, []);
    await page.evaluate(() => lab.free());
    await page.close();
  }
  assert.deepEqual(await identities(), identity, 'Artifacts changed during proof');
  report.passed = true;
  await writeFile(resolve(output, 'report.json'), JSON.stringify(report, null, 2) + '\n');
  console.log(JSON.stringify({ passed: true, output, baseline: options.has('baseline') }));
} finally {
  await browser?.close();
  await server.close();
}
