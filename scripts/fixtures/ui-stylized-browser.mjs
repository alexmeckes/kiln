import init, { initialize, WasmSimulation, ArenaRenderer } from '/pkg/engine_web.js';
import { GameHost } from '/game-host.js';
import { resizeRenderer, loadRenderAssets } from '/player-runtime.js';
window.errors = [];
window.ready = (async () => {
  await init();
  initialize();
  const proof = await (await fetch('/proof.json')).json();
  let sim = new WasmSimulation(JSON.stringify(proof.scene), 17);
  sim.restore_checkpoint(JSON.stringify(proof.initial));
  const canvas = document.getElementById('canvas');
  const renderer = await ArenaRenderer.create(
    canvas,
    new URL(location.href).searchParams.get('backend'),
  );
  const host = new GameHost(canvas, document.getElementById('game-ui'), {
    onError: (error) => window.errors.push(String(error)),
  });
  host.audioEnabled = false;
  host.ui.unlock = () => {};
  host.configure(proof.scene);
  await loadRenderAssets(renderer, sim, (id) => `/assets/${id}`);
  function draw() {
    resizeRenderer(canvas, renderer, 1);
    renderer.draw(sim);
    host.update(JSON.parse(sim.game_host_state_json()), {
      simulation: sim,
      running: true,
      playing: true,
      camera: JSON.parse(renderer.camera_json()),
    });
  }
  window.lab = {
    draw,
    state: () => ({
      ui: host.uiState(),
      state: JSON.parse(sim.state_json()),
      errors: [...window.errors],
      renderer: JSON.parse(renderer.capabilities_json()),
    }),
    price() {
      sim.restore_checkpoint(JSON.stringify(proof.updated));
      draw();
    },
    commit() {
      const input = host.input(sim);
      sim.action_step(1, JSON.stringify(input));
      draw();
      return input;
    },
    paint(id) {
      const node = host.ui.nodes.get(id);
      const paint = node?.paintNode;
      return {
        hit: node?.getBoundingClientRect().toJSON(),
        face: paint?.getBoundingClientRect().toJSON(),
        canvas: paint
          ?.querySelector('canvas')
          ?.getContext('2d')
          .getImageData(
            0,
            0,
            paint.querySelector('canvas').width,
            paint.querySelector('canvas').height,
          )
          .data.some((v) => v > 0),
        released: host.ui.released.get(id) || 0,
        now: performance.now(),
      };
    },
    async forms() {
      const scene = structuredClone(proof.scene);
      scene.entities['81000000-0000-4000-8000-000000000008'] = {
        label: 'Stable form proxy',
        components: {
          'engine.ui@1': {
            text: 'AV12',
            rect: [16, 225, 200, 32],
            font_size: 16,
            background: [0.1, 0.2, 0.3, 1],
          },
          'engine.ui_widget@1': { control: { kind: 'text_entry', initial: 'AV12', max_bytes: 32 } },
          'engine.ui_style@1': {
            overrides: {
              normal: { face_offset: [0, 2], text_shadow: { color: [0, 0, 0, 1], offset: [0, 1] } },
              focused: { border_width: 1, border_color: [1, 1, 0, 1] },
            },
          },
        },
      };
      const candidate = new WasmSimulation(JSON.stringify(scene), 17);
      await loadRenderAssets(renderer, candidate, (id) => `/assets/${id}`);
      host.configure(scene);
      sim = candidate;
      draw();
    },
    form() {
      const id = '81000000-0000-4000-8000-000000000008',
        node = host.ui.nodes.get(id),
        control = node.paintControl;
      return {
        hit: node.getBoundingClientRect().toJSON(),
        face: control.getBoundingClientRect().toJSON(),
        value: control.value,
        selection: [control.selectionStart, control.selectionEnd],
        focused: document.activeElement === control,
        widget: host.ui.report.elements[id].widget,
      };
    },
    collection() {
      const owner = '81000000-0000-4000-8000-000000000005';
      const button = host.ui.report.elements[owner].collection.cells[0].buttons[0];
      const node = host.ui.nodes
        .get(owner)
        .querySelector('[data-item-id="first"] [data-collection-button="buy"]');
      return {
        button,
        text: node?.textContent,
        rect: node?.getBoundingClientRect().toJSON(),
        pressed: host.ui.widgets.buttonPress.get(owner),
        released: host.ui.widgets.buttonReleased.get(owner),
      };
    },
  };
  const frame = () => {
    draw();
    requestAnimationFrame(frame);
  };
  draw();
  requestAnimationFrame(frame);
  return true;
})();
