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

window.pointerLockState = () => host.deviceState();
window.enablePointerLock = () =>
  host.syncInputMaps({
    entities: {
      input: {
        components: {
          'engine.input_map@1': {
            ...inputScene.entities[id(1)].components['engine.input_map@1'],
            pointer_lock: true,
          },
        },
      },
    },
  });
window.rawPointerSample = () => host.sample();
window.clearPointerCapture = () => host.clearInput();
window.pausePointerDevice = (paused) => {
  host.enabled = !paused;
};

// The existing camera fixture also exercises camera-projected world UI.
let worldUiFixture;
window.captureWorldUi = async (width, height, pan = 0) => {
  worldUiFixture?.host.reset();
  worldUiFixture?.simulation.free();
  worldUiFixture?.layer.remove();
  const canvas = document.querySelector('canvas');
  canvas.style.width = `${width}px`;
  canvas.style.height = `${height}px`;
  renderer.resize(width, height);
  const layer = document.createElement('div');
  Object.assign(layer.style, {
    position: 'absolute',
    left: '0',
    top: '0',
    width: `${width}px`,
    height: `${height}px`,
    overflow: 'hidden',
    pointerEvents: 'none',
  });
  document.body.append(layer);
  const scene = cameraScene('orthographic', 7);
  scene.entities[id(4)] = {
    label: 'World label',
    parent: null,
    components: {
      'engine.ui@1': {
        kind: 'panel',
        text: 'World label',
        rect: [0, -12, 160, 40],
        background: [0, 0, 1, 1],
      },
      'engine.ui_layout@1': { padding: [4, 4, 4, 4] },
      'engine.ui_text@1': { vertical_align: 'center' },
      'engine.ui_progress@1': { value: 0.25, color: [1, 0, 0, 1] },
      'engine.ui_world_anchor@1': { target: id(1), offset: [0, 1, 0] },
    },
  };
  scene.entities[id(5)] = {
    label: 'World child',
    parent: null,
    components: {
      'engine.ui@1': { kind: 'panel', rect: [0, 44, 80, 8], background: [0, 0, 0, 1] },
      'engine.ui_layout@1': { parent: id(4) },
      'engine.ui_progress@1': { value: 0.5, color: [0, 1, 0, 1] },
    },
  };
  const simulation = new WasmSimulation(JSON.stringify(scene), 1);
  simulation.set_render_interpolation(true);
  simulation.action_step(1, JSON.stringify({ actions: {} }));
  const { prepareMeasuredUiFonts } = await import('/game-host-ui.js');
  await prepareMeasuredUiFonts(simulation);
  await renderer.prepare_scene_render_pipeline(simulation);
  renderer.frame_scene(simulation);
  renderer.set_scene_camera_interpolated(simulation, 0.5);
  if (pan) renderer.pan(pan, 0);
  renderer.draw_interpolated(simulation, 0.5);
  const host = new GameHost(canvas, layer, {
    projectWorldPoints: (points) =>
      JSON.parse(renderer.project_world_points(JSON.stringify(points))),
    onError: (error) => {
      throw error;
    },
  });
  host.audioEnabled = false;
  const checkpoint = simulation.checkpoint_json();
  host.update(JSON.parse(simulation.game_host_state_json()), {
    simulation,
    playing: true,
    running: false,
    alpha: 0.5,
  });
  if (simulation.checkpoint_json() !== checkpoint)
    throw new Error('World UI query mutated checkpoint');
  const saved = simulation.save_game('World UI');
  const restored = simulation.saved_candidate(saved);
  let continuation;
  try {
    simulation.action_step(2, JSON.stringify({ actions: {} }));
    restored.action_step(2, JSON.stringify({ actions: {} }));
    continuation = simulation.checkpoint_json() === restored.checkpoint_json();
    if (!continuation) throw new Error('World UI save continuation differs');
  } finally {
    restored.free();
  }
  const points = JSON.parse(simulation.ui_world_anchor_points(1));
  const projected = JSON.parse(renderer.project_world_points(JSON.stringify([points[id(4)]])))[0];
  const node = layer.querySelector(`[data-entity-id="${id(4)}"]`);
  const rect = node.getBoundingClientRect();
  const report = host.uiState();
  const result = {
    width,
    height,
    pan,
    projected,
    rect: [rect.x, rect.y, rect.width, rect.height],
    root: report.elements[id(4)],
    child: report.elements[id(5)],
    text: node.textContent,
    continuation,
    checkpoint_readonly: true,
  };
  worldUiFixture = { simulation, host, layer };
  return result;
};

// These are real, validated stock-runtime checkpoints emitted by the Rust SDK.
// JavaScript never fabricates camera state or installs a second simulation policy.
window.captureComposition = async (phase) => {
  const compositionProof = await (await fetch('/__camera-proof.json')).json();
  const sim = WasmSimulation.from_checkpoint(
    JSON.stringify(compositionProof.scene),
    JSON.stringify(compositionProof.phases[phase]),
  );
  try {
    await renderer.prepare_scene_render_pipeline(sim);
    let interpolation = null;
    if (phase === 'blend') {
      sim.set_render_interpolation(true);
      sim.action_step(1, JSON.stringify({ actions: {} }));
      const checkpoint = sim.checkpoint_json();
      const samples = [];
      for (const alpha of [0, 0.5, 1]) {
        renderer.set_scene_camera_interpolated(sim, alpha);
        renderer.draw_interpolated(sim, alpha);
        samples.push(JSON.parse(renderer.camera_json()));
      }
      if (!(
        samples[0].target[0] < samples[1].target[0] && samples[1].target[0] < samples[2].target[0]
      ))
        throw new Error('Resolved camera blend must interpolate between fixed-tick views');
      if (
        Math.abs(samples[1].target[0] - (samples[0].target[0] + samples[2].target[0]) / 2) > 0.00001
      )
        throw new Error('Camera interpolation midpoint differs');
      if (sim.checkpoint_json() !== checkpoint)
        throw new Error('Interpolated draw mutated camera state');
      interpolation = samples;
    }
    const before = sim.checkpoint_json();
    renderer.frame_scene(sim);
    renderer.set_scene_camera(sim);
    renderer.draw(sim);
    const camera = JSON.parse(renderer.camera_json());
    if (sim.checkpoint_json() !== before) throw new Error('Composition draw mutated state');
    const saved = sim.save_game('Mid-transition camera composition');
    const restored = sim.saved_candidate(saved);
    try {
      if (phase === 'paused') {
        // Host pause suspends stepping; rendering and save/load must preserve state.
        for (let frame = 0; frame < 5; frame++) {
          renderer.set_scene_camera(sim);
          renderer.draw(sim);
        }
        if (sim.checkpoint_json() !== before) throw new Error('Host-paused composition advanced');
      }
      if (phase === 'interrupted' || phase === 'paused') {
        restored.action_step(compositionProof.continuation_ticks, JSON.stringify({ actions: {} }));
        const canonical = (value) =>
          JSON.stringify(value, function (key, item) {
            return item && typeof item === 'object' && !Array.isArray(item)
              ? Object.fromEntries(Object.entries(item).sort(([a], [b]) => a.localeCompare(b)))
              : item;
          });
        if (
          canonical(JSON.parse(restored.checkpoint_json())) !==
          canonical(compositionProof.continuation)
        )
          throw new Error('Native/browser camera continuation differs');
      } else {
        sim.action_step(3, JSON.stringify({ actions: {} }));
        restored.action_step(3, JSON.stringify({ actions: {} }));
        if (sim.checkpoint_json() !== restored.checkpoint_json())
          throw new Error('Composition save continuation differs');
      }
    } finally {
      restored.free();
    }
    // Keep the originally selected camera frame on screen for pixel comparison.
    return {
      phase,
      camera,
      interpolation,
      draw_readonly: true,
      continuation: true,
      pause_frozen: phase === 'paused',
    };
  } finally {
    sim.free();
  }
};

window.captureObstruction = async (phase) => {
  const proof = (await (await fetch('/__camera-proof.json')).json()).obstruction;
  const expected = proof.phases[phase];
  const canonical = (value) =>
    JSON.stringify(value, function (key, item) {
      return item && typeof item === 'object' && !Array.isArray(item)
        ? Object.fromEntries(Object.entries(item).sort(([a], [b]) => a.localeCompare(b)))
        : item;
    });
  const same = (actual, expected, message) => {
    if (canonical(actual) !== canonical(expected)) throw new Error(`${phase}: ${message}`);
  };
  const sim = WasmSimulation.from_checkpoint(
    JSON.stringify(proof.scene),
    JSON.stringify(expected.checkpoint),
  );
  try {
    await renderer.prepare_scene_render_pipeline(sim);
    sim.set_render_interpolation(true);
    sim.action_step(1, JSON.stringify({ actions: {} }));
    same(JSON.parse(sim.checkpoint_json()), expected.next, 'Native/browser next sample differs');
    const checkpoint = sim.checkpoint_json();
    renderer.frame_scene(sim);
    const samples = [];
    // Protection is held at the current completed physics view at every alpha.
    // The first disabled bracket also snaps before normal interpolation resumes.
    for (const alpha of [0, 0.5, 1]) {
      renderer.set_scene_camera_interpolated(sim, alpha);
      renderer.draw_interpolated(sim, alpha);
      const camera = JSON.parse(renderer.camera_json());
      same(camera, expected.view, `Render alpha ${alpha} exposed an uncorrected view`);
      samples.push(camera);
    }
    if (phase === 'paused') {
      for (let frame = 0; frame < 5; frame++) {
        renderer.set_scene_camera_interpolated(sim, 0.5);
        renderer.draw_interpolated(sim, 0.5);
      }
    }
    if (sim.checkpoint_json() !== checkpoint)
      throw new Error(`${phase}: final-camera rendering mutated authoritative state`);
    const restored = sim.saved_candidate(sim.save_game(`Final camera ${phase}`));
    try {
      sim.action_step(expected.continuation_ticks, JSON.stringify({ actions: {} }));
      restored.action_step(expected.continuation_ticks, JSON.stringify({ actions: {} }));
      same(JSON.parse(sim.checkpoint_json()), expected.continuation, 'Native continuation differs');
      same(
        JSON.parse(restored.checkpoint_json()),
        expected.continuation,
        'Saved continuation differs',
      );
    } finally {
      restored.free();
    }
    return {
      phase,
      samples,
      protected: expected.protected,
      observation: expected.observation,
      draw_readonly: true,
      native_continuation: true,
      save_continuation: true,
      pause_frozen: phase === 'paused',
    };
  } finally {
    sim.free();
  }
};
