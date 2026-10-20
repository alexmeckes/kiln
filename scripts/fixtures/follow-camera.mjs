import { GameHost } from '/game-host.js';
import init, { initialize, WasmSimulation, ArenaRenderer } from '/pkg/engine_web.js';
await init();
initialize();
const id = (n) => '91000000-0000-4000-8000-' + String(n).padStart(12, '0');
const renderer = await ArenaRenderer.create(
  document.querySelector('canvas'),
  new URL(location.href).searchParams.get('backend'),
);
renderer.resize(640, 360);
renderer.set_grid(false);
renderer.set_gizmos(false);
function cameraScene(projection, distance) {
  return {
    schema_version: 1,
    id: id(0),
    label: 'Follow camera projection fixture',
    entities: {
      [id(1)]: {
        label: 'Target',
        parent: null,
        components: {
          'engine.transform3d@1': {
            translation: [0, 0, 0],
            rotation: [0, 0, 0, 1],
            scale: [1, 1, 1],
          },
          'engine.shape@1': { kind: 'box', color: [0.1, 0.7, 0.9] },
        },
      },
      [id(2)]: {
        label: 'Camera',
        parent: null,
        components: {
          'engine.follow_camera@1': {
            target: id(1),
            offset: [0, 0, 0],
            projection,
            ortho_height: 18,
            distance,
            yaw: 0,
            pitch: 1,
          },
        },
      },
    },
  };
}
window.capture = async (projection, distance) => {
  const sim = new WasmSimulation(JSON.stringify(cameraScene(projection, distance)), 1);
  try {
    sim.set_render_interpolation(true);
    sim.action_step(2, JSON.stringify({ actions: {} }));
    await renderer.prepare_scene_render_pipeline(sim);
    const before = sim.checkpoint_json();
    renderer.frame_scene(sim);
    renderer.draw(sim);
    renderer.set_scene_camera_interpolated(sim, 0.5);
    renderer.draw_interpolated(sim, 0.5);
    if (sim.checkpoint_json() !== before) throw new Error('Drawing mutated authoritative state');
    const saved = sim.save_game('Camera fixture');
    const restored = sim.saved_candidate(saved);
    try {
      sim.action_step(3, JSON.stringify({ actions: {} }));
      restored.action_step(3, JSON.stringify({ actions: {} }));
      if (sim.checkpoint_json() !== restored.checkpoint_json())
        throw new Error('Camera save continuation differs');
      renderer.set_scene_camera(restored);
      renderer.draw(restored);
    } finally {
      restored.free();
    }
    return {
      camera: JSON.parse(renderer.camera_json()),
      ground: JSON.parse(renderer.ground_point(0.75, 0.5, 0)),
      projected: JSON.parse(
        renderer.project_world_points(
          JSON.stringify([
            [0, 0, 0],
            [1, 0, 0],
          ]),
        ),
      ),
      frame_count: renderer.frame_count(),
      save_continuation: true,
    };
  } finally {
    sim.free();
  }
};
const inputScene = cameraScene('orthographic', 7);
inputScene.entities[id(1)].components['engine.input_map@1'] = {
  bindings: ['x', 'z'].map((axis) => ({
    kind: 'pointer_plane_axis',
    axis,
    normal: [0, 1, 0],
    offset: 0,
    action: `move_${axis}`,
    min: -16,
    max: 16,
  })),
};
inputScene.entities[id(1)].components['engine.input_map@1'].bindings.push({
  kind: 'mouse_axis',
  axis: 'wheel',
  action: 'dash',
  sensitivity: 0.01,
});
const inputSim = new WasmSimulation(JSON.stringify(inputScene), 1);
const host = new GameHost(document.querySelector('canvas'), document.createElement('div'), {
  onError: (error) => {
    throw error;
  },
  pointerRay: (x, y) => JSON.parse(renderer.pointer_ray(x, y)),
});
host.syncInputMaps(inputScene);
host.enabled = true;
window.beginInput = () => {
  renderer.set_scene_camera(inputSim);
  renderer.draw(inputSim);
};
window.sampleInput = () => {
  const sample = host.sample();
  const mapped = JSON.parse(inputSim.map_input(JSON.stringify(sample)));
  const before = inputSim.checkpoint_json();
  const restored = inputSim.saved_candidate(inputSim.save_game('Pointer fixture'));
  try {
    inputSim.action_step(1, JSON.stringify(mapped));
    restored.action_step(1, restored.map_input(JSON.stringify(sample)));
    if (inputSim.checkpoint_json() !== restored.checkpoint_json())
      throw new Error('Pointer save continuation differs');
    const after = inputSim.checkpoint_json();
    renderer.draw(inputSim);
    if (inputSim.checkpoint_json() !== after) throw new Error('Draw mutated pointer state');
    return { sample, mapped, advanced: before !== after, save_continuation: true };
  } finally {
    restored.free();
  }
};
window.hasWheel = () => host.wheel !== 0;
window.panInput = () => renderer.pan(0.2, 0);
window.ready = true;
