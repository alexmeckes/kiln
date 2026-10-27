import init, { initialize, WasmSimulation, ArenaRenderer } from '/pkg/engine_web.js';
import { prepareUiImages, uiImageUrl } from '/game-host-ui-images.js';
import { GameHost } from '/game-host.js';
import { resizeRenderer, loadRenderAssets } from '/player-runtime.js';
window.errors = [];
window.ready = (async () => {
  await init();
  initialize();
  const proof = await (await fetch('/proof.json')).json();
  let scene = proof.scene;
  const sim = new WasmSimulation(JSON.stringify(scene), 17);
  const canvas = document.getElementById('canvas');
  const renderer = await ArenaRenderer.create(
    canvas,
    new URL(location.href).searchParams.get('backend'),
  );
  const host = new GameHost(canvas, document.getElementById('game-ui'), {
    onError: (e) => window.errors.push(String(e)),
  });
  host.audioEnabled = false;
  host.ui.unlock = () => {};
  host.configure(scene);
  await loadRenderAssets(renderer, sim);
  let staging = false;
  function draw() {
    if (staging) return;
    resizeRenderer(canvas, renderer, 1);
    renderer.draw(sim);
    host.update(JSON.parse(sim.game_host_state_json()), {
      simulation: sim,
      running: true,
      playing: true,
      camera: JSON.parse(renderer.camera_json()),
    });
  }
  let saved;
  window.lab = {
    commit() {
      const input = host.input(sim);
      sim.action_step(1, JSON.stringify(input));
      draw();
      return input;
    },
    feedback() {
      return structuredClone(host.ui.dragFeedback);
    },
    state() {
      return {
        checkpoint: JSON.parse(sim.checkpoint_json()),
        errors: window.errors,
        ui: host.uiState(),
      };
    },
    value(id) {
      return structuredClone(host.ui.report.elements[id].widget);
    },
    save() {
      saved = sim.save_game('Collection');
      return JSON.parse(saved);
    },
    load() {
      sim.load_game(saved);
      host.configure(scene);
      draw();
    },
    async buttons() {
      staging = true;
      try {
        scene = proof.button_scene;
        sim.restore_checkpoint(JSON.stringify(proof.button_checkpoint));
        host.configure(scene);
        await prepareUiImages(sim, (id) => `/assets/${id}`);
      } finally {
        staging = false;
      }
      draw();
    },
    buttonImageAdmission(id) {
      const view = this.buttonView();
      return {
        declared: Object.hasOwn(view.collection.images, id),
        url: uiImageUrl(sim, id),
        visibleItems: view.collection.cells.map((cell) => cell.id),
      };
    },
    buttonView() {
      const entry = Object.entries(host.ui.report.elements).find(([, element]) =>
        element.collection?.cells.some((cell) => cell.buttons?.length),
      );
      return entry
        ? { owner: entry[0], rect: entry[1].rect, collection: entry[1].collection }
        : null;
    },
    activations() {
      return JSON.parse(sim.state_json()).resources['engine.ui_collection_events@1'].events;
    },
    events() {
      return JSON.parse(sim.state_json()).resources['engine.ui_drag_events@1'].events;
    },
    async stage(name, reset = true) {
      staging = true;
      try {
        sim.restore_checkpoint(JSON.stringify(proof[name]));
        if (reset) host.configure(scene);
        await prepareUiImages(sim, (id) => `/assets/${id}`);
      } finally {
        staging = false;
      }
      draw();
    },
    scrollTo(id, item) {
      const node = host.ui.nodes.get(id);
      node.focus();
      const state = host.ui.report.elements[id].widget;
      const result = JSON.parse(
        sim.ui_collection(
          JSON.stringify({
            entity: id,
            value: state.value.value,
            size: host.ui.report.elements[id].rect.slice(2),
            command: { kind: 'scroll_to', id: item },
          }),
        ),
      );
      host.ui.widgets.queueValue(id, { kind: 'collection', value: result.value });
      this.commit();
    },
  };
  const frame = () => {
    draw();
    requestAnimationFrame(frame);
  };
  frame();
})();
window.ready.catch(() => {});
