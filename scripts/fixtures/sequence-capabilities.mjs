// Public Wasm preview and renderer APIs; no project writes or audible devices.
import init, { initialize, WasmSimulation, ArenaRenderer } from '/pkg/engine_web.js';
import { GameHostUi } from '/game-host-ui.js';

const canvas = document.querySelector('#canvas');
const result = document.querySelector('#result');
const uuid = (n) => `e3000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const owner = uuid(1);
const object = uuid(2);
const panel = uuid(3);
const camera = uuid(4);
const lamp = uuid(5);
const emitter = uuid(6);
const mixer = uuid(7);
const transform = { translation: [0, 0, 0], rotation: [0, 0, 0, 1], scale: [1, 1, 1] };
const encode = (value) => new TextEncoder().encode(JSON.stringify(value));
async function hash(bytes) {
  return [...new Uint8Array(await crypto.subtle.digest('SHA-256', bytes))]
    .map((v) => v.toString(16).padStart(2, '0'))
    .join('');
}
function check(condition, message) {
  if (!condition) throw new Error(message);
}
function track(entity, property, type, from, to, parameter) {
  return {
    target: { entity_id: entity, property, ...(parameter ? { parameter } : {}) },
    keys: [
      { tick: 0, value: { type, value: from }, easing: 'smooth_step' },
      { tick: 12, value: { type, value: to } },
    ],
  };
}

try {
  await init();
  initialize();
  const backend = new URL(location.href).searchParams.get('backend') || 'webgpu';
  const renderer = await ArenaRenderer.create(canvas, backend);
  renderer.resize(800, 500);
  renderer.set_grid(false);
  renderer.set_gizmos(false);
  const textureCanvas = document.createElement('canvas');
  textureCanvas.width = textureCanvas.height = 8;
  textureCanvas.getContext('2d').fillStyle = '#ffffff';
  textureCanvas.getContext('2d').fillRect(0, 0, 8, 8);
  const texture = new Uint8Array(
    await (await new Promise((resolve) => textureCanvas.toBlob(resolve))).arrayBuffer(),
  );
  const textureId = await hash(texture);
  renderer.import_texture(textureId, texture);
  const program = encode({
    format: 'engine-material-program',
    version: 1,
    label: 'Sequence color',
    parameters: { tint: { type: 'vec3', default: [1, 1, 1] } },
    textures: {},
    source:
      'fn material_effect(input: MaterialInput) -> MaterialOutput { var output = material_default(input); output.base_color = vec4<f32>(param_tint(), 1.0); return output; }',
  });
  const programId = await hash(program);
  await renderer.import_material_program(programId, program);
  const host = new GameHostUi(document.querySelector('#ui'), {
    pulse() {},
    unlock() {},
    onError(error) {
      throw error;
    },
  });
  const readback = document.createElement('canvas');
  readback.width = 800;
  readback.height = 500;
  const context = readback.getContext('2d', { willReadFrequently: true });
  const evidence = [];

  function scene(twoD, properties) {
    const tracks = [
      track(object, 'transform.translation', 'vec3', [-1.5, 0, 0], [1.5, 0.5, 0]),
      track(object, 'surface.parameter', 'vec3', [0.9, 0.2, 0.1], [0.1, 0.4, 1], 'tint'),
      track(panel, 'ui.background', 'vec4', [0.1, 0.2, 0.4, 1], [0.5, 0.1, 0.3, 0.8]),
      track(panel, 'ui.font_size', 'scalar', 18, 30),
      track(lamp, 'light.intensity', 'scalar', 1, 10),
      ...(twoD ? [track(camera, 'camera2d.height', 'scalar', 5, 8)] : []),
    ].filter((entry) => !properties || properties.includes(entry.target.property));
    return {
      schema_version: 1,
      id: uuid(999),
      label: 'Sequence browser verification',
      entities: {
        [owner]: {
          label: 'Sequence',
          parent: null,
          components: {
            'engine.sequence@1': {
              duration_ticks: 12,
              tracks,
              sections: { arrival: { start_tick: 0, end_tick: 6 } },
              cues: [
                { tick: 3, action: { kind: 'audio', entity_id: mixer, cue: 'ping' } },
                { tick: 3, action: { kind: 'particles', entity_id: emitter, count: 4 } },
                { tick: 3, action: { kind: 'marker', name: 'arrived' } },
              ],
            },
          },
        },
        [object]: {
          label: 'Animated object',
          parent: null,
          components: {
            'engine.transform3d@1': transform,
            'engine.surface@1': { program: programId, parameters: { tint: [0.9, 0.2, 0.1] } },
            ...(twoD
              ? { 'engine.sprite@1': { texture: textureId, size: [1.5, 1.5] } }
              : {
                  'engine.shape@1': { kind: 'box', color: [1, 1, 1] },
                  'engine.material@1': { color: [1, 1, 1], roughness: 0.5, metallic: 0 },
                }),
          },
        },
        [panel]: {
          label: 'Animated UI',
          parent: null,
          components: {
            'engine.ui@1': {
              kind: 'panel',
              text: 'Sequence preview',
              rect: [16, 16, 270, 52],
              background: [0.1, 0.2, 0.4, 1],
            },
          },
        },
        [lamp]: {
          label: 'Animated light',
          parent: null,
          components: {
            'engine.transform3d@1': { ...transform, translation: [0, 2, 3] },
            'engine.light@1': {
              kind: 'point',
              color: [1, 1, 1],
              intensity: 1,
              range: 10,
              inner_cone: 0,
              outer_cone: 0.5,
              enabled: true,
            },
          },
        },
        [emitter]: {
          label: 'Cued effect',
          parent: null,
          components: {
            'engine.transform3d@1': transform,
            'engine.particle_emitter@1': { capacity: 8, autoplay: true, lifetime_ticks: [30, 30] },
          },
        },
        [mixer]: {
          label: 'Silent device intent',
          parent: null,
          components: {
            'engine.audio_mixer@1': {
              buses: { master: {} },
              cues: {
                ping: { bus: 'master', variants: [{ asset: 'a'.repeat(64), duration_ticks: 30 }] },
              },
            },
          },
        },
        ...(twoD
          ? {
              [camera]: {
                label: 'Animated camera',
                parent: null,
                components: {
                  'engine.transform3d@1': transform,
                  'engine.camera2d@1': { height: 5 },
                },
              },
            }
          : {}),
      },
    };
  }

  async function draw(source, ticks) {
    const text = JSON.stringify(source);
    const simulation = WasmSimulation.sequence_preview(text, owner, ticks, 43);
    try {
      const before = simulation.state_json();
      const state = JSON.parse(before);
      await renderer.prepare_scene_render_pipeline(simulation);
      renderer.set_camera(
        JSON.stringify({
          projection: 'orthographic',
          target: [0, 0, 0],
          yaw: 0.3,
          pitch: 0.25,
          distance: 10,
          ortho_height: 5,
          fov_y: 0.8,
          near: 0.05,
          far: 100,
        }),
      );
      renderer.set_scene_camera(simulation);
      await new Promise((resolve) => requestAnimationFrame(resolve));
      renderer.draw(simulation);
      context.clearRect(0, 0, 800, 500);
      context.drawImage(canvas, 0, 0);
      const pixels = context.getImageData(0, 0, 800, 500).data;
      host.render(state.scene, simulation);
      check(simulation.state_json() === before, 'Rendering or UI mutated sequence state');
      check(simulation.scene_json() === text, 'Preview mutated authored source');
      const checkpoint = simulation.checkpoint_json();
      simulation.action_step(5, '{"actions":{}}');
      const continued = simulation.state_json();
      simulation.restore_checkpoint(checkpoint);
      simulation.action_step(5, '{"actions":{}}');
      check(simulation.state_json() === continued, 'Browser saved continuation diverged');
      return { pixels: await hash(pixels), state, ui: host.state() };
    } finally {
      simulation.free();
    }
  }

  for (const twoD of [false, true]) {
    const source = scene(twoD);
    const start = await draw(source, 0);
    const middle = await draw(source, 6);
    const finish = await draw(source, 12);
    check(
      start.pixels !== middle.pixels && middle.pixels !== finish.pixels,
      'Sequence did not change rendered frames',
    );
    const components = middle.state.scene.entities;
    const deliveries = middle.state.resources['engine.sequence_cues@1'].deliveries;
    check(
      deliveries.map((entry) => entry.action.kind).join(',') === 'audio,particles,marker',
      'Typed cue stream lost delivery order',
    );
    check(
      components[owner].components['engine.sequence_state@1'].position_ticks === 6,
      'Wrong sequence clock',
    );
    check(components[panel].components['engine.ui@1'].font_size === 24, 'UI track did not sample');
    check(
      components[lamp].components['engine.light@1'].intensity === 5.5,
      'Light track did not sample',
    );
    check(
      components[emitter].components['engine.particle_state@1'].emitted === 4,
      'Particle cue missing',
    );
    check(
      components[mixer].components['engine.audio_mixer_state@1'].voices.length === 1,
      'Audio cue missing',
    );
    const uiNode = host.nodes.get(panel);
    check(uiNode && uiNode.getBoundingClientRect().width > 0, 'Animated UI was not painted');
    for (const property of [
      'transform.translation',
      'surface.parameter',
      ...(twoD ? ['camera2d.height'] : ['light.intensity']),
    ]) {
      const controlSource = scene(twoD, [property]);
      const first = await draw(controlSource, 0);
      const last = await draw(controlSource, 2);
      check(first.pixels !== last.pixels, `${property} had no rendered effect`);
      evidence.push({ dimension: twoD ? '2d' : '3d', property, changed_pixels: true });
    }
    evidence.push({
      dimension: twoD ? '2d' : '3d',
      coordinated_tracks: true,
      ui_painted: true,
      ordered_effects: true,
      saved_continuation: true,
      observation_read_only: true,
    });
  }
  const invalid = scene(false);
  invalid.entities[object].components['engine.rigid_body@1'] = {
    kind: 'fixed',
    mass: 1,
    restitution: 0,
    friction: 0.6,
    velocity: [0, 0, 0],
    gravity_scale: 1,
  };
  invalid.entities[object].components['engine.collider@1'] = { shape: 'box', sensor: false };
  let refused = false;
  try {
    WasmSimulation.sequence_preview(JSON.stringify(invalid), owner, 1, 43).free();
  } catch (error) {
    refused = String(error).includes('Physical movement owns this transform');
  }
  check(refused, 'Conflicting physics ownership was accepted');
  const report = {
    passed: true,
    backend,
    checks: evidence,
    physics_conflict_rejected: true,
    audio_device_created: false,
  };
  result.textContent = JSON.stringify(report, null, 2);
  const button = document.createElement('button');
  button.textContent = 'Replay coordinated preview';
  button.onclick = async () => {
    for (let tick = 0; tick <= 12; tick++) await draw(scene(false), tick);
  };
  document.querySelector('#controls').append(button);
} catch (error) {
  result.textContent = JSON.stringify(
    { passed: false, error: String(error), stack: error?.stack },
    null,
    2,
  );
}
