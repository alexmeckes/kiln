// Real GameHost device capture and Rust UI, driven in explicit fixed-tick batches.
// Canvas shapes are only fixture visualization; all decisions and state live in Rust.
const flowMode = new URLSearchParams(location.search).has('flow');
const module = await import(
  flowMode ? '/fixture/game_flow_recipe.js' : '/fixture/interaction_recipe.js'
);
const init = module.default;
const Harness = flowMode ? module.GameFlowHarness : module.InteractionHarness;
import { GameHost, SaveSlots } from '/game-host.js';
window.ready = (async () => {
  await init();
  const runtime = new Harness();
  const canvas = document.querySelector('canvas');
  const layer = document.querySelector('#hud');
  const tape = flowMode ? JSON.parse(sessionStorage.getItem('flow-tape') || '[]') : [];
  if (tape.length) tape.push({ reload: true });
  const retainTape = () => {
    if (flowMode) sessionStorage.setItem('flow-tape', JSON.stringify(tape));
  };
  const errors = [];
  const host = new GameHost(canvas, layer, { onError: (e) => errors.push(String(e)) });
  const slots = new SaveSlots(
    flowMode ? 'game-flow-recipe-fixture' : 'interaction-recipe-fixture',
    'one-character-two-switches',
  );
  const simulation = {
    map_input(sample) {
      tape.push({ sample: JSON.parse(sample) });
      return runtime.map_input(sample);
    },
    ui_layout: (request) => runtime.ui_layout(request),
    ui_focus: (request) => runtime.ui_focus(request),
    ui_font_data: (italic) => runtime.ui_font_data(italic),
  };
  const render = () => {
    const scene = JSON.parse(runtime.scene_json());
    host.syncInputMaps(scene);
    host.renderUi(scene, simulation);
    host.enabled = true;
    const view = JSON.parse(runtime.view());
    document.querySelector('#state').textContent = JSON.stringify(view, null, 2);
    const context = canvas.getContext('2d');
    context.fillStyle = '#182230';
    context.fillRect(0, 0, canvas.width, canvas.height);
    const x = (value) => 240 + value * 150;
    const y = (value) => 190 - value * 100;
    for (const id of [
      'ca200000-0000-4000-8000-000000000010',
      'ca200000-0000-4000-8000-000000000011',
    ]) {
      const p = scene.entities[id].components['engine.transform3d@1'].translation;
      context.strokeStyle = view.interaction.selected === id ? '#ffd766' : '#aab5c5';
      context.strokeRect(x(p[0]) - 14, y(p[1]) - 14, 28, 28);
    }
    context.fillStyle = view.door.open ? '#79cf9d' : '#db8a74';
    context.fillRect(x(1.6), y(1), 20, 70);
    context.fillStyle = '#7ac7ff';
    context.beginPath();
    context.arc(x(view.actor.translation[0]), y(view.actor.translation[1]), 9, 0, 2 * Math.PI);
    context.fill();
    return view;
  };
  render();
  window.fixture = {
    advance(ticks = 1) {
      if (!Number.isInteger(ticks) || ticks < 1 || ticks > 120)
        throw new Error('Bounded fixture ticks required');
      for (let i = 0; i < ticks; i++) runtime.step(JSON.stringify(host.input(simulation)));
      retainTape();
      return render();
    },
    view: () => JSON.parse(runtime.view()),
    async save() {
      const checkpoint = JSON.parse(runtime.checkpoint());
      await slots.write(
        'mid',
        JSON.stringify({ label: flowMode ? 'Objective run' : 'Interaction halfway', checkpoint }),
      );
      tape.push({ save: true });
      retainTape();
    },
    async load() {
      const save = JSON.parse(await slots.read('mid'));
      runtime.restore(JSON.stringify(save.checkpoint));
      host.clearInput();
      tape.push({ load: true });
      retainTape();
      return render();
    },
    result: () => ({
      tape,
      checkpoint: JSON.parse(runtime.checkpoint()),
      view: JSON.parse(runtime.view()),
      errors,
    }),
    async finish() {
      await slots.remove('mid');
      if (flowMode) sessionStorage.removeItem('flow-tape');
      slots.database?.close();
      host.reset();
      runtime.free();
    },
  };
  window.fixture.ioCount = 0;
  for (const action of ['save', 'load']) {
    document.querySelector(`#${action}`)?.addEventListener('click', async () => {
      try {
        await window.fixture[action]();
        window.fixture.ioCount++;
      } catch (e) {
        errors.push(String(e));
      }
    });
  }
})();
