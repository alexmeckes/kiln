// Isolated renderer fixture. All map construction and expected frame selection
// come from the Rust fixture; this module supplies device pixels and observations.
import init, { initialize, WasmSimulation, ArenaRenderer } from '/pkg/engine_web.js';

const input = JSON.stringify({ actions: {}, messages: [] });

async function digest(bytes) {
  const value = await crypto.subtle.digest('SHA-256', bytes);
  return Array.from(new Uint8Array(value), (byte) => byte.toString(16).padStart(2, '0')).join('');
}

async function createAtlas(colors) {
  const atlas = document.createElement('canvas');
  atlas.width = colors.length * 32;
  atlas.height = 32;
  const context = atlas.getContext('2d');
  for (const [index, color] of colors.entries()) {
    context.fillStyle = `rgb(${color.join(',')})`;
    context.fillRect(index * 32, 0, 32, 32);
  }
  const blob = await new Promise((resolve) => atlas.toBlob(resolve, 'image/png'));
  const bytes = new Uint8Array(await blob.arrayBuffer());
  return { texture: await digest(bytes), bytes };
}

async function start() {
  await init();
  initialize();
  const backend = new URL(location.href).searchParams.get('backend');
  const renderer = await ArenaRenderer.create(document.querySelector('canvas'), backend);
  renderer.resize(512, 256);
  renderer.set_grid(false);
  renderer.set_gizmos(false);

  async function drawImmutable(simulation) {
    const state = simulation.state_json();
    const checkpoint = simulation.checkpoint_json();
    if (JSON.parse(renderer.missing_textures(simulation)).length !== 0) {
      throw new Error('The tile atlas was not admitted');
    }
    renderer.draw(simulation);
    await new Promise(requestAnimationFrame);
    renderer.draw_interpolated(simulation, 0.37);
    renderer.draw(simulation);
    if (simulation.state_json() !== state || simulation.checkpoint_json() !== checkpoint) {
      throw new Error('Tile drawing changed authoritative state or checkpoint');
    }
    return {
      state: JSON.parse(state),
      checkpoint: JSON.parse(checkpoint),
      state_sha256: await digest(new TextEncoder().encode(state)),
      checkpoint_sha256: await digest(new TextEncoder().encode(checkpoint)),
      renderer: JSON.parse(renderer.capabilities_json()),
      immutable_draw: true,
    };
  }

  window.tileLab = {
    async configure({ colors, camera, environment }) {
      const atlas = await createAtlas(colors);
      renderer.import_texture(atlas.texture, atlas.bytes);
      renderer.set_camera(JSON.stringify(camera));
      renderer.set_environment(JSON.stringify(environment));
      return { texture: atlas.texture, renderer: JSON.parse(renderer.capabilities_json()) };
    },

    async render({ source, ticks }) {
      const simulation = new WasmSimulation(JSON.stringify(source), 17);
      try {
        simulation.action_step(ticks, input);
        return await drawImmutable(simulation);
      } finally {
        simulation.free();
      }
    },

    async save(source) {
      const simulation = new WasmSimulation(JSON.stringify(source), 17);
      let restored;
      try {
        simulation.action_step(2, input);
        const checkpoint = JSON.parse(simulation.checkpoint_json());
        restored = simulation.saved_candidate(simulation.save_game('Animated tile continuation'));
        if (
          restored.state_json() !== simulation.state_json() ||
          restored.checkpoint_json() !== simulation.checkpoint_json()
        ) {
          throw new Error('Tile saved candidate differs at admission');
        }
        for (let tick = 0; tick < 30; tick++) {
          simulation.action_step(1, input);
          restored.action_step(1, input);
          if (
            restored.state_json() !== simulation.state_json() ||
            restored.checkpoint_json() !== simulation.checkpoint_json()
          ) {
            throw new Error(`Tile saved continuation differs at update ${tick}`);
          }
        }
        return {
          start_tick: 2,
          continued_ticks: 30,
          checkpoint,
          after: await drawImmutable(restored),
        };
      } finally {
        restored?.free();
        simulation.free();
      }
    },
  };
  return JSON.parse(renderer.capabilities_json());
}

window.ready = start();
window.ready.catch(() => {});
