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
window.capture = async (projection, distance) => {
  const scene = {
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
  const sim = new WasmSimulation(JSON.stringify(scene), 1);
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
window.ready = true;
