import init, { initialize, WasmSimulation, ArenaRenderer } from '/pkg/engine_web.js';

await init();
initialize();
const proof = await (await fetch('/__transform-proof.json')).json();
const renderer = await ArenaRenderer.create(
  document.querySelector('canvas'),
  new URL(location.href).searchParams.get('backend'),
);
renderer.resize(640, 360);
renderer.set_grid(false);
renderer.set_gizmos(false);
const canonical = (value) =>
  JSON.stringify(value, (_key, item) =>
    item && typeof item === 'object' && !Array.isArray(item)
      ? Object.fromEntries(Object.entries(item).sort(([a], [b]) => a.localeCompare(b)))
      : item,
  );
const same = (actual, expected, message) => {
  if (canonical(actual) !== canonical(expected)) throw new Error(message);
};

// All phases are complete Rust-produced checkpoints. JavaScript never edits a
// component or synthesizes constraint samples, incarnation pins or solver output.
window.captureTransformConstraints = async (phase) => {
  const expected = proof.phases[phase];
  const simulation = WasmSimulation.from_checkpoint(
    JSON.stringify(proof.scene),
    JSON.stringify(expected.checkpoint),
  );
  let restored;
  try {
    same(
      JSON.parse(simulation.checkpoint_json()),
      expected.checkpoint,
      `${phase}: restore differs`,
    );
    await renderer.prepare_scene_render_pipeline(simulation);
    simulation.set_render_interpolation(true);
    const before = simulation.checkpoint_json();
    renderer.frame_scene(simulation);
    renderer.set_scene_camera(simulation);
    renderer.draw(simulation);
    const turret = expected.observation.transforms[proof.ids.turret].translation;
    const projected = JSON.parse(renderer.project_world_points(JSON.stringify([turret])))[0];
    const damped = expected.observation.transforms[proof.ids.damped].translation;
    const projectedDamped = JSON.parse(renderer.project_world_points(JSON.stringify([damped])))[0];
    const projectedBarrel = JSON.parse(
      renderer.project_world_points(JSON.stringify([expected.observation.barrel_probe])),
    )[0];
    if (phase === 'paused') {
      // Host suspension deliberately makes no fixed-tick calls.
      for (let frame = 0; frame < 8; frame++) {
        renderer.set_scene_camera_interpolated(simulation, 1);
        renderer.draw_interpolated(simulation, 1);
      }
    }
    if (simulation.checkpoint_json() !== before) throw new Error(`${phase}: drawing mutated state`);
    restored = simulation.saved_candidate(simulation.save_game(`Transform proof ${phase}`));
    simulation.action_step(1, JSON.stringify({ actions: {} }));
    same(
      JSON.parse(simulation.checkpoint_json()),
      expected.next,
      `${phase}: native/Wasm next differs`,
    );
    simulation.action_step(expected.continuation_ticks, JSON.stringify({ actions: {} }));
    restored.action_step(1 + expected.continuation_ticks, JSON.stringify({ actions: {} }));
    same(
      JSON.parse(simulation.checkpoint_json()),
      expected.continuation,
      `${phase}: native future differs`,
    );
    same(
      JSON.parse(restored.checkpoint_json()),
      expected.continuation,
      `${phase}: saved future differs`,
    );
    // The selected historical phase remains on screen; advancing does not draw.
    return {
      phase,
      observation: expected.observation,
      projected_turret: projected,
      projected_damped: projectedDamped,
      projected_barrel: projectedBarrel,
      next_tick: expected.next.tick,
      continuation_tick: expected.continuation.tick,
      draw_readonly: true,
      native_next: true,
      native_continuation: true,
      save_continuation: true,
      pause_frozen: phase === 'paused',
      frame_count: renderer.frame_count(),
    };
  } finally {
    restored?.free();
    simulation.free();
  }
};
window.ready = true;
