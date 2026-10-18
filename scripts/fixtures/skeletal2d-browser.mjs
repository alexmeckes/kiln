import init, { initialize, WasmSimulation, ArenaRenderer } from '/pkg/engine_web.js';
import { loadRenderAssets, configureGameCamera } from '/player-runtime.js';
async function run() {
  await init();
  initialize();
  const { scene, owner } = await (await fetch('/fixture.json')).json();
  const simulation = new WasmSimulation(JSON.stringify(scene), 51);
  simulation.set_render_interpolation(true);
  const renderer = await ArenaRenderer.create(
    document.querySelector('canvas'),
    new URL(location.href).searchParams.get('backend'),
  );
  renderer.resize(512, 256);
  await loadRenderAssets(renderer, simulation);
  configureGameCamera(renderer, simulation);
  const sample = (x, y) => renderer.pick(simulation, (x - 0.7) / 6 + 0.5, 0.5 - (y - 0.4) / 3);
  window.renderPose = async (ticks) => {
    if (ticks) simulation.action_step(ticks, '{"actions":{}}');
    const state = simulation.state_json();
    renderer.draw_interpolated(simulation, 1);
    await new Promise(requestAnimationFrame);
    if (simulation.state_json() !== state) throw new Error('Rendering changed authoritative state');
    return {
      old: sample(1.7, 0),
      bent: sample(1.5, 0.6),
      bounds: JSON.parse(renderer.entity_bounds_json(simulation, owner)),
    };
  };
  window.checkContinuation = () => {
    const saved = simulation.save_game('skeletal2d');
    const restored = simulation.saved_candidate(saved);
    for (let i = 0; i < 10; i++) {
      simulation.action_step(1, '{"actions":{}}');
      restored.action_step(1, '{"actions":{}}');
      if (simulation.state_json() !== restored.state_json())
        throw new Error('Skeletal browser save continuation diverged');
    }
    const state = simulation.state_json();
    renderer.draw_interpolated(simulation, 0.5);
    if (simulation.state_json() !== state) throw new Error('Interpolated skin changed simulation');
    restored.free();
    return true;
  };
  window.weightedRenderer = renderer;
  window.weightedSimulation = simulation;
  return {
    passed: true,
    owner,
    renderer: JSON.parse(renderer.capabilities_json()),
    pose: await window.renderPose(0),
  };
}
window.ready = run();
