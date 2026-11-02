// Engine-only preview adapter. No game factory, device input loop or audio host.
import init, { initialize, WasmSimulation, ArenaRenderer } from '/pkg/engine_web.js';
import { GameHostUi } from '/game-host-ui.js';
import { loadRenderAssets, resizeRenderer, configureGameCamera } from '/player-runtime.js';

await init();
initialize();
const native = await (await fetch('/__native.json')).json();
const simulation = WasmSimulation.effects_preview(
  JSON.stringify(native.preview.scene),
  native.preview.ticks,
  native.preview.seed,
);
const observation = () => ({
  snapshot: simulation.state_json(),
  checkpoint: simulation.checkpoint_json(),
});
let renderer;
let ui;
const errors = [];

window.sceneCapture = {
  observation,
  async draw(backend) {
    const canvas = document.querySelector('canvas');
    renderer = await ArenaRenderer.create(canvas, backend);
    resizeRenderer(canvas, renderer, 1);
    await loadRenderAssets(renderer, simulation, (id) => '/assets/' + id);
    configureGameCamera(renderer, simulation);
    ui = new GameHostUi(document.querySelector('#game-ui'), {
      pulse() {},
      unlock() {},
      onError: (error) => errors.push(String(error)),
    });
    // Keep input disabled while using the player's actual shared paint adapter.
    ui.render(
      JSON.parse(simulation.game_host_state_json()).scene,
      simulation,
      (points) => JSON.parse(renderer.project_world_points(JSON.stringify(points))),
      1,
    );
    renderer.draw(simulation);
    await document.fonts.ready;
    await new Promise(requestAnimationFrame);
    await new Promise(requestAnimationFrame);
    return {
      camera: JSON.parse(renderer.camera_json()),
      renderer: JSON.parse(renderer.capabilities_json()),
      canvas: { width: canvas.width, height: canvas.height },
      layout: ui.report,
      errors,
    };
  },
};
