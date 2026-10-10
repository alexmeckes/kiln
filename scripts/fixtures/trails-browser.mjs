// All motion/history/curve sampling comes from Rust. This module only owns an
// isolated device, authored fixture variations and immutable state observations.
import init, {
  initialize,
  WasmSimulation,
  ArenaRenderer,
  preview_trails_json,
} from '/pkg/engine_web.js';

const input = JSON.stringify({ actions: {}, messages: [] });
const width = 512;
const height = 384;
let renderer;
let backend;
let camera;
let environment;
let textures;

async function digest(bytes) {
  const hash = await crypto.subtle.digest('SHA-256', bytes);
  return Array.from(new Uint8Array(hash), (byte) => byte.toString(16).padStart(2, '0')).join('');
}
async function texture(colors) {
  const canvas = document.createElement('canvas');
  canvas.width = 128;
  canvas.height = 32;
  const context = canvas.getContext('2d');
  for (const [index, color] of colors.entries()) {
    context.fillStyle = `rgb(${color.join(',')})`;
    context.fillRect(
      (index * canvas.width) / colors.length,
      0,
      canvas.width / colors.length,
      canvas.height,
    );
  }
  const blob = await new Promise((resolve) => canvas.toBlob(resolve, 'image/png'));
  const bytes = new Uint8Array(await blob.arrayBuffer());
  return { id: await digest(bytes), bytes };
}
async function createRenderer() {
  renderer = await ArenaRenderer.create(document.querySelector('canvas'), backend);
  renderer.resize(width, height);
  renderer.set_grid(false);
  renderer.set_gizmos(false);
  if (camera) renderer.set_camera(JSON.stringify(camera));
  if (environment) renderer.set_environment(JSON.stringify(environment));
  if (textures)
    for (const entry of Object.values(textures)) renderer.import_texture(entry.id, entry.bytes);
}
async function draw(simulation) {
  const checkpoint = simulation.checkpoint_json();
  const state = simulation.state_json();
  const strips = JSON.parse(simulation.trails_json());
  await renderer.prepare_scene_render_pipeline(simulation);
  renderer.draw(simulation);
  await new Promise(requestAnimationFrame);
  renderer.draw_interpolated(simulation, 0.37);
  renderer.draw(simulation);
  if (checkpoint !== simulation.checkpoint_json() || state !== simulation.state_json()) {
    throw new Error('Drawing mutated trail simulation or checkpoint');
  }
  return {
    checkpoint: JSON.parse(checkpoint),
    state: JSON.parse(state),
    strips,
    checkpoint_sha256: await digest(new TextEncoder().encode(checkpoint)),
    state_sha256: await digest(new TextEncoder().encode(state)),
    renderer: JSON.parse(renderer.capabilities_json()),
    immutable_draw: true,
  };
}
async function start() {
  await init();
  initialize();
  backend = new URL(location.href).searchParams.get('backend');
  await createRenderer();
  window.trailLab = {
    async configure(request) {
      camera = request.camera;
      environment = request.environment;
      renderer.set_camera(JSON.stringify(camera));
      renderer.set_environment(JSON.stringify(environment));
      textures = {
        white: await texture([[255, 255, 255]]),
        split: await texture([
          [255, 0, 0],
          [0, 255, 0],
        ]),
      };
      for (const entry of Object.values(textures)) renderer.import_texture(entry.id, entry.bytes);
      return {
        textures: Object.fromEntries(
          Object.entries(textures).map(([key, value]) => [key, value.id]),
        ),
        renderer: JSON.parse(renderer.capabilities_json()),
      };
    },
    preview({ scene, emitter, request }) {
      return JSON.parse(
        preview_trails_json(JSON.stringify(scene), emitter, JSON.stringify(request)),
      );
    },
    async render({ scene, ticks, view }) {
      renderer.set_camera(JSON.stringify(view || camera));
      const simulation = new WasmSimulation(JSON.stringify(scene), 17);
      try {
        simulation.action_step(ticks, input);
        return await draw(simulation);
      } finally {
        simulation.free();
      }
    },
    async sequencePreview({ scene, owner, ticks }) {
      renderer.set_camera(JSON.stringify(camera));
      const simulation = WasmSimulation.sequence_preview(JSON.stringify(scene), owner, ticks, 17);
      try {
        return await draw(simulation);
      } finally {
        simulation.free();
      }
    },
    async detached({ strips, view }) {
      renderer.set_camera(JSON.stringify(view || camera));
      renderer.draw_trails_preview_json(JSON.stringify(strips));
      await new Promise(requestAnimationFrame);
      renderer.draw_trails_preview_json(JSON.stringify(strips));
      return { strips, renderer: JSON.parse(renderer.capabilities_json()) };
    },
    project(points) {
      return JSON.parse(renderer.project_world_points(JSON.stringify(points))).map(
        (point) => point && [Math.round(point[0] * width), Math.round(point[1] * height)],
      );
    },
    async save({ scene, start, end, sequenceOwner }) {
      const simulation = sequenceOwner
        ? WasmSimulation.sequence_preview(JSON.stringify(scene), sequenceOwner, 0, 17)
        : new WasmSimulation(JSON.stringify(scene), 17);
      let restored;
      try {
        simulation.action_step(start, input);
        const before = simulation.checkpoint_json();
        if (sequenceOwner) {
          // Preview instances deliberately reject game-save admission. Restore
          // into another preview carrying the exact same immutable owner.
          restored = WasmSimulation.sequence_preview(JSON.stringify(scene), sequenceOwner, 0, 17);
          restored.restore_checkpoint(before);
        } else {
          const saved = simulation.save_game('Ribbon browser continuation');
          restored = simulation.saved_candidate(saved);
        }
        if (before !== restored.checkpoint_json())
          throw new Error('Trail save admission changed checkpoint');
        for (let tick = start; tick < end; tick++) {
          simulation.action_step(1, input);
          restored.action_step(1, input);
          if (
            simulation.state_json() !== restored.state_json() ||
            simulation.checkpoint_json() !== restored.checkpoint_json() ||
            simulation.trails_json() !== restored.trails_json()
          ) {
            throw new Error(`Trail continuation diverged at tick ${tick + 1}`);
          }
        }
        renderer.free();
        await createRenderer();
        return {
          start_tick: start,
          end_tick: end,
          renderer_recreated: true,
          restore_route: sequenceOwner ? 'preview_checkpoint' : 'game_save',
          after: await draw(restored),
        };
      } finally {
        restored?.free();
        simulation.free();
      }
    },
    async pipeline(configuration) {
      await renderer.configure_render_pipeline(JSON.stringify(configuration));
    },
  };
  return JSON.parse(renderer.capabilities_json());
}
window.ready = start();
window.ready.catch(() => {});
