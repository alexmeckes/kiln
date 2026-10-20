// Public renderer API only. Pixel differences establish exercised GPU paths,
// not artistic quality, cross-device golden images or performance claims.
import init, { initialize, WasmSimulation, ArenaRenderer } from '/pkg/engine_web.js';

const canvas = document.querySelector('#canvas');
const result = document.querySelector('#result');
const controls = document.querySelector('#controls');
const uuid = (number) => `e1000000-0000-4000-8000-${String(number).padStart(12, '0')}`;
const bytesOf = (value) => new TextEncoder().encode(JSON.stringify(value));
const camera = {
  projection: 'orthographic',
  target: [0, 0, 0],
  yaw: 0.35,
  pitch: 0.25,
  distance: 12,
  ortho_height: 6,
  fov_y: 0.8,
  near: 0.05,
  far: 100,
};
function check(condition, message) {
  if (!condition) throw new Error(message);
}
async function hash(bytes) {
  const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes));
  return [...digest].map((v) => v.toString(16).padStart(2, '0')).join('');
}
async function textureBytes() {
  const source = document.createElement('canvas');
  source.width = source.height = 32;
  const context = source.getContext('2d');
  context.fillStyle = '#ffffff';
  context.fillRect(0, 0, 32, 32);
  context.fillStyle = '#6383ae';
  context.fillRect(0, 0, 16, 16);
  context.fillRect(16, 16, 16, 16);
  return new Uint8Array(
    await (await new Promise((resolve) => source.toBlob(resolve))).arrayBuffer(),
  );
}
const surfaceSource = `fn material_effect(input: MaterialInput) -> MaterialOutput {
    var output = material_default(input);
    let pattern = sample_pattern(input.uv);
    output.base_color = vec4<f32>(input.base_color.rgb * param_tint() * pattern.rgb,
        input.base_color.a * step(param_dissolve(), fract(input.uv.x * 4.0)));
    output.emission = param_tint() * param_glow();
    return output;
}`;

try {
  await init();
  initialize();
  const backend = new URL(location.href).searchParams.get('backend') || 'webgpu';
  const renderer = await ArenaRenderer.create(canvas, backend);
  renderer.resize(800, 500);
  renderer.set_grid(false);
  renderer.set_gizmos(false);
  renderer.set_camera(JSON.stringify(camera));
  renderer.set_environment(
    JSON.stringify({
      light_direction: [0.4, 0.8, 1],
      light_color: [1.4, 1.4, 1.4],
      ambient: [0.3, 0.3, 0.3],
      fog_density: 0,
      shadows: true,
      exposure: 1,
    }),
  );
  const texture = await textureBytes();
  const textureId = await hash(texture);
  const program = {
    format: 'engine-material-program',
    version: 1,
    label: 'Portable diagnostic surface',
    parameters: {
      tint: { type: 'vec3', default: [1, 1, 1] },
      glow: { type: 'float', default: 0 },
      dissolve: { type: 'float', default: 0 },
    },
    textures: { pattern: { asset: textureId, role: 'color' } },
    source: surfaceSource,
  };
  const programBytes = bytesOf(program);
  const programId = await hash(programBytes);
  const imports = await Promise.all([
    renderer.import_material_program(programId, programBytes),
    renderer.import_material_program(programId, programBytes),
  ]);
  check(imports[0] === imports[1], 'Concurrent same-asset imports must share an admission');
  renderer.import_texture(textureId, texture);
  const readback = document.createElement('canvas');
  readback.width = 800;
  readback.height = 500;
  const context = readback.getContext('2d', { willReadFrequently: true });

  function scene({
    effect = false,
    sprite = false,
    pipeline = {},
    parameters = {},
    intense = false,
    kind = 'box',
    floor = false,
    debugDraw = null,
  } = {}) {
    const components = {
      'engine.transform3d@1': { translation: [0, 0, 0], scale: [2, 2, 2], rotation: [0, 0, 0, 1] },
    };
    if (pipeline !== null) components['engine.render_pipeline@1'] = pipeline;
    if (sprite) components['engine.sprite@1'] = { texture: textureId, size: [2, 2] };
    else {
      components['engine.shape@1'] = { kind, color: [0.8, 0.8, 0.8] };
      components['engine.material@1'] = {
        color: [0.8, 0.8, 0.8],
        roughness: 0.65,
        metallic: 0,
        alpha_mode: 'mask',
        alpha_cutoff: 0.5,
      };
    }
    if (effect) components['engine.surface@1'] = { program: programId, parameters };
    if (debugDraw) components['engine.debug_draw@1'] = debugDraw;
    return {
      schema_version: 1,
      id: uuid(999),
      label: 'Renderer proof',
      entities: {
        [uuid(1)]: { label: 'Diagnostic surface', parent: null, components },
        ...(floor
          ? {
              [uuid(3)]: {
                label: 'Shadow receiver',
                parent: null,
                components: {
                  'engine.transform3d@1': {
                    translation: [0, -1.2, 0],
                    scale: [8, 0.1, 8],
                    rotation: [0, 0, 0, 1],
                  },
                  'engine.shape@1': { kind: 'box', color: [0.8, 0.8, 0.8] },
                },
              },
            }
          : {}),
        ...(intense
          ? {
              [uuid(2)]: {
                label: 'Extreme radiance',
                parent: null,
                components: {
                  'engine.transform3d@1': {
                    translation: [0, 0, 1.1],
                    scale: [1, 1, 1],
                    rotation: [0, 0, 0, 1],
                  },
                  'engine.light@1': {
                    kind: 'point',
                    color: [1, 1, 1],
                    intensity: 100000,
                    range: 10,
                    inner_cone: 0,
                    outer_cone: 0.5,
                    enabled: true,
                  },
                },
              },
            }
          : {}),
      },
    };
  }
  async function drawCase(name, options) {
    const simulation = WasmSimulation.editor(JSON.stringify(scene(options)), 17);
    try {
      const before = simulation.state_json();
      const checkpoint = simulation.checkpoint_json();
      await renderer.prepare_scene_render_pipeline(simulation);
      renderer.set_camera(JSON.stringify(camera));
      const pixels = await new Promise((resolve, reject) =>
        requestAnimationFrame(() => {
          try {
            renderer.draw(simulation);
            context.clearRect(0, 0, 800, 500);
            context.drawImage(canvas, 0, 0);
            resolve(context.getImageData(0, 0, 800, 500).data);
          } catch (error) {
            reject(error);
          }
        }),
      );
      check(before === simulation.state_json(), `${name}: rendering changed simulation state`);
      check(checkpoint === simulation.checkpoint_json(), `${name}: rendering changed checkpoint`);
      simulation.restore_checkpoint(checkpoint);
      check(before === simulation.state_json(), `${name}: restore changed presentation components`);
      check(checkpoint === simulation.checkpoint_json(), `${name}: restore changed checkpoint`);
      let luminance = 0;
      for (let i = 0; i < pixels.length; i += 4)
        luminance += pixels[i] + pixels[i + 1] + pixels[i + 2];
      check(luminance > 0, `${name}: browser canvas readback is empty`);
      const evidence = {
        name,
        unchanged_state: true,
        unchanged_checkpoint: true,
        exact_restore: true,
        pixel_sha256: await hash(pixels),
        mean_rgb: luminance / ((pixels.length / 4) * 3),
        capabilities: (() => {
          const value = JSON.parse(renderer.capabilities_json());
          return {
            backend: value.backend,
            render_pipeline: value.render_pipeline,
            material_programs: value.material_programs,
          };
        })(),
      };
      result.textContent = JSON.stringify(evidence, null, 2);
      return evidence;
    } finally {
      simulation.free();
    }
  }
  const authoredEnvironment = {
    light_direction: [0.4, 0.8, 1],
    light_color: [1.4, 1.4, 1.4],
    ambient: [0.3, 0.3, 0.3],
    fog_density: 0,
    exposure: 1,
    shadows: true,
  };
  const diagnosticLine = { start: [-0.4, 0, 0], end: [0.4, 0, 0], color: [1, 0, 0] };
  const diagnosticCircle = { center: [0, 0, 0], normal: [0, 0, 1], radius: 0.3, color: [0, 1, 0] };
  const cases = [
    ['3D baseline', {}],
    ['3D authored tint', { effect: true, parameters: { tint: [0.15, 0.8, 0.35] } }],
    ['3D dissolve', { effect: true, parameters: { dissolve: 0.55 } }],
    ['2D baseline', { sprite: true }],
    ['2D authored tint', { sprite: true, effect: true, parameters: { tint: [0.8, 0.1, 0.4] } }],
    ['2D dissolve', { sprite: true, effect: true, parameters: { dissolve: 0.55 } }],
    ['HDR emission', { effect: true, parameters: { glow: 8 } }],
    [
      'HDR bloom',
      {
        effect: true,
        parameters: { glow: 8 },
        pipeline: { post: { bloom: { enabled: true, strength: 1, radius: 6 } } },
      },
    ],
    [
      'Color adjustment',
      { pipeline: { post: { saturation: 0, contrast: 1.3, tint: [0.7, 0.9, 1.2] } } },
    ],
    ['FXAA', { pipeline: { post: { fxaa: true } } }],
    [
      'Secondary camera',
      {
        pipeline: {
          views: [
            {
              id: 'side',
              size: [320, 240],
              camera: { ...camera, yaw: 1.5 },
              rect: [0.6, 0.05, 0.35, 0.4],
            },
          ],
        },
      },
    ],
    ['LDR explicit', { pipeline: { hdr: 'off' } }],
    ['Extreme HDR light', { intense: true }],
    ['2D HDR emission', { sprite: true, effect: true, parameters: { glow: 8 } }],
    [
      '2D HDR bloom',
      {
        sprite: true,
        effect: true,
        parameters: { glow: 8 },
        pipeline: { post: { bloom: { enabled: true, strength: 1, radius: 6 } } },
      },
    ],
    ['Capsule geometry', { kind: 'capsule' }],
    ['Cylinder geometry', { kind: 'cylinder' }],
    ['Ring geometry', { kind: 'ring' }],
    ['Authored environment baseline', { pipeline: { environment: authoredEnvironment } }],
    [
      'Authored sun',
      { pipeline: { environment: { ...authoredEnvironment, light_color: [4, 0.1, 0.1] } } },
    ],
    [
      'Authored ambient',
      { pipeline: { environment: { ...authoredEnvironment, ambient: [0.1, 2, 0.1] } } },
    ],
    [
      'Authored fog',
      {
        pipeline: {
          environment: { ...authoredEnvironment, fog_color: [0.2, 0.8, 0.1], fog_density: 1 },
        },
      },
    ],
    [
      'Authored clear',
      { pipeline: { environment: { ...authoredEnvironment, clear_color: [0.7, 0.1, 0.2] } } },
    ],
    ['Authored exposure', { pipeline: { environment: { ...authoredEnvironment, exposure: 0.2 } } }],
    ['Host environment restored', {}],
    ['Authored shadows enabled', { floor: true, pipeline: { environment: authoredEnvironment } }],
    [
      'Authored shadows disabled',
      { floor: true, pipeline: { environment: { ...authoredEnvironment, shadows: false } } },
    ],

    [
      'Depth-tested debug inside solid',
      { debugDraw: { lines: [diagnosticLine], circles: [diagnosticCircle] } },
    ],
    ['Overlay debug line', { debugDraw: { depth_test: false, lines: [diagnosticLine] } }],
    ['Overlay debug circle', { debugDraw: { depth_test: false, circles: [diagnosticCircle] } }],
    ['Explicitly empty debug geometry', { debugDraw: {} }],
  ];
  async function runAll() {
    for (const button of controls.children) button.disabled = true;
    try {
      const observations = [];
      for (const [name, options] of cases) observations.push(await drawCase(name, options));
      const different = (a, b) =>
        check(
          observations[a].pixel_sha256 !== observations[b].pixel_sha256,
          `${observations[a].name} and ${observations[b].name} rendered identically`,
        );
      for (const pair of [
        [0, 1],
        [1, 2],
        [3, 4],
        [4, 5],
        [0, 8],
        [0, 9],
        [0, 10],
      ])
        different(...pair);
      different(25, 26);
      check(
        observations[0].pixel_sha256 === observations[27].pixel_sha256,
        'Depth-tested interior debug geometry must be occluded by the solid',
      );
      different(0, 28);
      different(0, 29);
      check(
        observations[0].pixel_sha256 === observations[30].pixel_sha256,
        'Cleared debug geometry must not leave retained GPU lines',
      );
      const ring = WasmSimulation.editor(JSON.stringify(scene({ kind: 'ring' })), 17);
      try {
        const before = ring.state_json();
        renderer.set_camera(JSON.stringify({ ...camera, yaw: 0, pitch: 1.54 }));
        check(renderer.pick(ring, 0.5, 0.5) === '', 'Ring center picked bounding geometry');
        check(
          renderer.pick(ring, 0.573, 0.5) === uuid(1),
          'Ring tube was not geometrically picked',
        );
        check(before === ring.state_json(), 'Geometric picking changed simulation state');
      } finally {
        ring.free();
      }
      for (const index of [15, 16, 17]) different(0, index);
      for (const index of [19, 20, 21, 22, 23]) different(18, index);
      check(
        observations[0].pixel_sha256 === observations[24].pixel_sha256,
        'Authored environment leaked into a later host-owned scene',
      );
      if (observations[7].capabilities.render_pipeline.bloom_active) different(6, 7);
      else
        check(
          observations[7].capabilities.render_pipeline.fallback,
          'Disabled HDR bloom must report its fallback',
        );
      check(
        observations[10].capabilities.render_pipeline.views.length === 1,
        'Secondary view was not rendered',
      );
      check(
        observations[11].capabilities.render_pipeline.hdr_active === false,
        'Explicit LDR was not honored',
      );
      check(
        observations[12].mean_rgb > observations[0].mean_rgb,
        'Extreme HDR radiance turned dark',
      );
      if (observations[14].capabilities.render_pipeline.bloom_active) different(13, 14);
      const before = await drawCase('Valid shader before rejection', cases[1][1]);
      let rejected = false;
      try {
        await renderer.import_material_program(
          programId,
          bytesOf({ ...program, source: 'invalid shader' }),
        );
      } catch {
        rejected = true;
      }
      check(rejected, 'Malformed replacement was accepted');
      const invalidSource = bytesOf({ ...program, source: 'invalid shader' });
      let sourceRejected = false;
      try {
        await renderer.import_material_program(await hash(invalidSource), invalidSource);
      } catch {
        sourceRejected = true;
      }
      check(sourceRejected, 'Correctly hashed invalid shader was accepted');
      const after = await drawCase('Valid shader retained after rejection', cases[1][1]);
      check(
        before.pixel_sha256 === after.pixel_sha256,
        'Rejected shader replacement changed valid material',
      );
      let pipelineRejected = false;
      try {
        await renderer.configure_render_pipeline(
          JSON.stringify({ views: [{ id: 'bad', size: [99999, 99999], rect: [0, 0, 1, 1] }] }),
        );
      } catch {
        pipelineRejected = true;
      }
      check(pipelineRejected, 'Invalid target allocation was accepted');
      await renderer.configure_render_pipeline('{}');
      const pending = renderer.configure_render_pipeline(
        JSON.stringify({ post: { saturation: 0.13, contrast: 1.19 } }),
      );
      const newer = renderer.configure_render_pipeline('{}');
      const selections = await Promise.allSettled([pending, newer]);
      check(selections[0].status === 'rejected', 'A stale uncached pipeline was admitted');
      check(selections[1].status === 'fulfilled', 'The newer cached pipeline was rejected');
      const selected = await drawCase('Newer cached configuration wins', { pipeline: null });
      check(
        selected.pixel_sha256 === observations[0].pixel_sha256,
        'An older configuration overwrote the newer cached selection',
      );
      // A configured manual selection remains usable even if an authored scene
      // stages different targets before that manual selection's first draw.
      const manualPipeline = { post: { saturation: 0, tint: [0.7, 0.9, 1.2], contrast: 1.3 } };
      await renderer.configure_render_pipeline(JSON.stringify(manualPipeline));
      const canceledCandidate = WasmSimulation.editor(
        JSON.stringify(scene({ pipeline: { post: { exposure: 0.73 } } })),
        17,
      );
      const manualScene = WasmSimulation.editor(JSON.stringify(scene({ pipeline: null })), 17);
      try {
        await renderer.prepare_scene_render_pipeline(canceledCandidate);
        check(
          renderer.render_pipeline_ready(manualScene),
          'An authored candidate evicted the accepted manual pipeline before its first draw',
        );
      } finally {
        canceledCandidate.free();
        manualScene.free();
      }
      const retainedManual = await drawCase('Manual configuration survives candidate', {
        pipeline: null,
      });
      check(
        retainedManual.pixel_sha256 === observations[8].pixel_sha256,
        'The retained manual configuration produced a different image',
      );
      result.textContent = JSON.stringify(
        {
          passed: true,
          backend,
          cases: observations,
          failed_shader_retained: true,
          shader_source_rejected: true,
          invalid_pipeline_rejected: true,
          cached_configuration_supersedes_pending: true,
          concurrent_program_imports_shared: true,
          manual_configuration_survives_candidate: true,
          scope:
            'Real GPU pixel counterfactuals and complete unchanged simulation state; no performance or cross-device pixel guarantee',
        },
        null,
        2,
      );
    } finally {
      for (const button of controls.children) button.disabled = false;
    }
  }
  function button(label, callback) {
    const control = document.createElement('button');
    control.textContent = label;
    control.addEventListener('click', () =>
      callback().catch((error) => {
        result.textContent = JSON.stringify({ passed: false, error: String(error) });
        console.error(error);
      }),
    );
    controls.append(control);
  }
  button('Run full suite', runAll);
  button('Download result JSON', async () => {
    const anchor = document.createElement('a');
    anchor.download = `render-extensibility-${backend}.json`;
    anchor.href = URL.createObjectURL(new Blob([result.textContent], { type: 'application/json' }));
    anchor.click();
    URL.revokeObjectURL(anchor.href);
  });
  for (const [name, options] of cases) button(name, () => drawCase(name, options));
  await drawCase(...cases[1]);
} catch (error) {
  result.textContent = JSON.stringify({ passed: false, error: String(error) });
  console.error(error);
}
