// Device-side fixture only. The driver owns assertions and native oracle phases;
// Rust owns popup geometry, eligibility and delay decisions.
import init, { initialize, WasmSimulation, ArenaRenderer } from '/pkg/engine_web.js';
import { GameHost } from '/game-host.js';
import { resizeRenderer, loadRenderAssets } from '/player-runtime.js';

const SWORD_ID = '44000000-0000-4000-8000-000000000101';
window.errors = [];

async function initializeFixture() {
  await init();
  initialize();
  const proof = await (await fetch('/proof.json')).json();
  const { scene, phases } = proof.browser_popups;
  const simulation = new WasmSimulation(JSON.stringify(scene), 17);
  const canvas = document.getElementById('canvas');
  const backend = new URL(location.href).searchParams.get('backend');
  const renderer = await ArenaRenderer.create(canvas, backend);
  const host = new GameHost(canvas, document.getElementById('game-ui'), {
    onError: (error) => window.errors.push(String(error)),
  });
  host.audioEnabled = false;
  host.ui.unlock = () => {};
  host.configure(scene);
  await loadRenderAssets(renderer, simulation);

  function draw() {
    resizeRenderer(canvas, renderer, 1);
    renderer.draw(simulation);
    host.update(JSON.parse(simulation.game_host_state_json()), {
      simulation,
      running: true,
      playing: true,
      camera: JSON.parse(renderer.camera_json()),
    });
  }

  let savedEnvelope;
  let detachedAnchor;
  window.lab = {
    stage(name, reset = false) {
      const phase = phases.find((phase) => phase.name === name);
      if (!phase) throw new Error('Missing phase ' + name);
      simulation.restore_checkpoint(JSON.stringify(phase.checkpoint));
      if (reset) host.configure(scene);
      draw();
    },
    observation() {
      return {
        ui: host.uiState(),
        checkpoint: JSON.parse(simulation.checkpoint_json()),
        errors: window.errors,
      };
    },
    save() {
      savedEnvelope = simulation.save_game('Popup inventory');
      return JSON.parse(savedEnvelope);
    },
    load() {
      simulation.load_game(savedEnvelope);
      host.configure(scene);
      draw();
      return JSON.parse(simulation.checkpoint_json());
    },
    remember() {
      detachedAnchor = host.nodes.get(SWORD_ID);
    },
    detached() {
      detachedAnchor.dispatchEvent(
        new PointerEvent('pointerenter', { pointerId: 77, bubbles: false }),
      );
    },
    blur() {
      window.dispatchEvent(new Event('blur'));
      draw();
    },
  };

  // Keep painting device time without stepping simulation: the driver asserts
  // that hover/focus and tooltip visibility leave the full checkpoint unchanged.
  function frame() {
    draw();
    requestAnimationFrame(frame);
  }
  frame();
  return true;
}

window.ready = initializeFixture();
// The driver awaits this promise and reports errors with its retained evidence.
window.ready.catch(() => {});
