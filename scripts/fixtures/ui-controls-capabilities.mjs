import init, { initialize, WasmSimulation, ArenaRenderer } from '/pkg/engine_web.js';
import { GameHostUi, prepareMeasuredUiFonts } from '/game-host-ui.js';
const result = document.querySelector('#result');
const live = document.querySelector('#live');
const id = (index) => `b9000000-0000-4000-8000-${String(index).padStart(12, '0')}`;
function check(condition, message) {
  if (!condition) throw new Error(message);
}
try {
  await init();
  initialize();
  const scene = await (await fetch('/ui-controls.scene.json')).json();
  const source = JSON.stringify(scene);
  const simulation = WasmSimulation.ui_preview(source, 17);
  await prepareMeasuredUiFonts(simulation);
  const backend = new URL(location.href).searchParams.get('backend') || 'webgpu';
  const renderer = await ArenaRenderer.create(document.querySelector('#canvas'), backend);
  renderer.resize(640, 540);
  renderer.set_grid(false);
  renderer.set_gizmos(false);
  await renderer.prepare_scene_render_pipeline(simulation);
  const host = new GameHostUi(document.querySelector('#layer'), {
    pulse() {},
    unlock() {},
    onError(error) {
      throw error;
    },
  });
  host.setEnabled(true);
  function readout() {
    const observation = {
      focused: host.focused,
      pending_edits: host.widgets.pending.size,
      widgets: Object.fromEntries(
        Object.entries(host.report.elements)
          .filter(([, element]) => element.widget)
          .map(([entity, element]) => [
            scene.entities[entity].label,
            { entity, ...element.widget },
          ]),
      ),
    };
    const text = JSON.stringify(observation, null, 2);
    if (live.textContent !== text) live.textContent = text;
  }
  function render() {
    const before = simulation.checkpoint_json();
    // Use the same typed, default-expanded projection as the player. The
    // authored source deliberately omits optional fields and remains unchanged.
    host.render(JSON.parse(simulation.game_host_state_json()).scene, simulation);
    renderer.draw(simulation);
    check(before === simulation.checkpoint_json(), 'Rendering mutated UI state');
    check(simulation.scene_json() === source, 'Runtime changed authored baseline');
    readout();
  }
  function tick(messages = host.widgets.messages()) {
    simulation.action_step(1, JSON.stringify({ actions: {}, messages }));
    render();
  }
  function state(index) {
    return host.report.elements[id(index)].widget;
  }
  function event(node, name, options = {}) {
    node.dispatchEvent(new Event(name, { bubbles: true, ...options }));
  }
  function edit(index, value) {
    const node = host.nodes.get(id(index));
    node.focus();
    if (index === 2 || index === 7) node.checked = value;
    else if (index === 5)
      for (const option of node.options) option.selected = value.includes(option.value);
    else node.value = value;
    event(node, 'input');
    tick();
  }
  render();
  check(host.report.focus_order.length === 6, 'Disabled widget remained focusable');
  edit(1, 'Zoë');
  edit(2, true);
  edit(3, '0.7');
  edit(4, 'high');
  edit(5, ['map', 'torch']);
  check(
    state(1).value.value === 'Zoë' &&
      state(2).value.value === true &&
      state(3).value.value === 0.7 &&
      state(4).value.value === 'high' &&
      state(5).value.value.length === 2,
    'Typed values did not commit',
  );
  const node = host.nodes.get(id(1));
  node.focus();
  event(node, 'compositionstart');
  node.value = '仮';
  event(node, 'input');
  check(host.widgets.pending.size === 0, 'IME draft leaked');
  node.value = '名前';
  event(node, 'compositionend');
  event(node, 'input');
  tick();
  check(state(1).revision === 2 && state(1).value.value === '名前', 'IME committed more than once');
  const checkpoint = simulation.checkpoint_json();
  tick([
    {
      channel: 'engine.ui.locale@1',
      entity: id(11),
      payload: { expected_revision: 0, selected: 'fr' },
    },
  ]);
  check(
    host.report.elements[id(10)].localization.text === 'Réglages pour Pilot',
    'Locale text did not resolve',
  );
  check(
    host.report.elements[id(10)].text.plain_text === 'Réglages pour Pilot',
    'Measured layout retained old locale',
  );
  const continued = simulation.checkpoint_json();
  simulation.restore_checkpoint(checkpoint);
  tick([
    {
      channel: 'engine.ui.locale@1',
      entity: id(11),
      payload: { expected_revision: 0, selected: 'fr' },
    },
  ]);
  check(continued === simulation.checkpoint_json(), 'Locale restore continuation diverged');
  tick([
    {
      channel: 'engine.ui.edit@1',
      entity: id(6),
      payload: { expected_revision: 0, value: { kind: 'text', value: 'forged' } },
    },
  ]);
  check(
    state(6).value.value === 'Fixed' && !state(6).last_edit.accepted,
    'Read-only forged edit accepted',
  );
  tick([
    {
      channel: 'engine.ui.edit@1',
      entity: id(1),
      payload: { expected_revision: 0, value: { kind: 'text', value: 'stale' } },
    },
  ]);
  check(state(1).value.value === '名前' && !state(1).last_edit.accepted, 'Stale edit accepted');
  const report = {
    passed: true,
    backend,
    actual_backend: JSON.parse(renderer.capabilities_json()).backend,
    controls: 5,
    readonly_rejection: true,
    stale_rejection: true,
    ime_commit_once: true,
    locale_restore_exact: true,
    read_only_render: true,
    audio_devices: 0,
  };
  result.textContent = JSON.stringify(report, null, 2);
  const download = document.querySelector('#download');
  let downloadUrl;
  download.addEventListener('click', () => {
    if (downloadUrl) URL.revokeObjectURL(downloadUrl);
    const proof = {
      report,
      capabilities: JSON.parse(renderer.capabilities_json()),
      live: JSON.parse(live.textContent),
      layout: host.report,
      checkpoint: JSON.parse(simulation.checkpoint_json()),
      authored: scene,
    };
    downloadUrl = URL.createObjectURL(
      new Blob([JSON.stringify(proof, null, 2)], { type: 'application/json' }),
    );
    download.href = downloadUrl;
  });
  download.hidden = false;
  window.uiControlsFixture = { report, host, simulation, render, tick, edit, id, state };
  // Real keyboard interaction after the automatic proof. The loop advances only
  // when there is a completed device edit; browser wall time is never UI state.
  function frame() {
    if (host.widgets.pending.size) tick();
    else readout();
    requestAnimationFrame(frame);
  }
  requestAnimationFrame(frame);
} catch (error) {
  result.textContent = JSON.stringify({ passed: false, error: String(error) }, null, 2);
  console.error(error);
}
