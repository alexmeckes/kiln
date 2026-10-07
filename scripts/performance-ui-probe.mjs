// Served beside an immutable export only by performance-ui.mjs. No game loop,
// renderer, or shipped-module patch is installed by this component diagnostic.
import initialize, { WasmSimulation } from './pkg/engine_web.js';
import { GameHost } from './game-host.js';

const equal = (actual, expected, label) => {
  if (JSON.stringify(actual) !== JSON.stringify(expected)) throw new Error(label);
};
const parse = JSON.parse;
const sleep = () => new Promise((resolve) => setTimeout(resolve, 0));

function clockResolution() {
  let previous = performance.now();
  let smallest = Infinity;
  for (let index = 0; index < 10000; index++) {
    const now = performance.now();
    if (now > previous) smallest = Math.min(smallest, now - previous);
    previous = now;
  }
  return Number.isFinite(smallest) ? smallest : null;
}

async function measure(operation, configuration) {
  for (let index = 0; index < configuration.warmup_calls; index++) operation();
  const batches = [];
  let lastResult;
  for (let batch = 0; batch < configuration.batches; batch++) {
    await sleep();
    const start = performance.now();
    for (let index = 0; index < configuration.calls_per_batch; index++) lastResult = operation();
    batches.push(performance.now() - start);
  }
  return {
    batch_ms: batches,
    calls_per_batch: configuration.calls_per_batch,
    // Read the final result outside timing so query/parsing outputs are observable.
    result_kind: typeof lastResult,
    result_size:
      typeof lastResult === 'string'
        ? lastResult.length
        : lastResult && typeof lastResult === 'object'
          ? Object.keys(lastResult).length
          : null,
  };
}

function domState(layer) {
  return [...layer.querySelectorAll('[data-entity-id]')].map((node) => ({
    entity: node.dataset.entityId,
    tag: node.tagName,
    text: node.textContent,
    hidden: node.hidden,
    disabled: node.disabled ?? null,
    tab_index: node.tabIndex,
    classes: node.className,
    dataset: { ...node.dataset },
    style: Object.fromEntries(
      [...node.style].sort().map((key) => [key, node.style.getPropertyValue(key)]),
    ),
  }));
}

function mutationCounts(operation, layer, calls) {
  const observer = new MutationObserver(() => {});
  observer.observe(layer, {
    subtree: true,
    attributes: true,
    characterData: true,
    childList: true,
  });
  const totals = {
    attributes: 0,
    characterData: 0,
    childList: 0,
    added_nodes: 0,
    removed_nodes: 0,
  };
  for (let index = 0; index < calls; index++) {
    operation();
    for (const record of observer.takeRecords()) {
      totals[record.type]++;
      totals.added_nodes += record.addedNodes.length;
      totals.removed_nodes += record.removedNodes.length;
    }
  }
  observer.disconnect();
  return {
    calls,
    ...totals,
    scope:
      'Separate untimed MutationObserver phase; records are actual browser DOM mutation notifications.',
  };
}

function controlSamples(scene) {
  const entries = Object.entries(scene.entities);
  const stick = entries.find(
    ([, entity]) => entity.components['engine.ui_control@1']?.kind === 'stick',
  )?.[0];
  const hold = entries.find(
    ([, entity]) => entity.components['engine.ui_control@1']?.kind === 'hold',
  )?.[0];
  if (!stick || !hold) return [{ controls: [] }];
  return [
    { controls: [] },
    {
      controls: [
        { entity: stick, value: [0.37, 0.71] },
        { entity: hold, value: [1, 0] },
      ],
    },
    { controls: [{ entity: stick, value: [-0.91, -0.63] }] },
    { controls: [{ entity: stick, value: [0.01, 0.02] }] },
  ];
}

await initialize();
window.uiProbe = {
  async run({ scene, viewport, configuration }) {
    const canvas = document.querySelector('canvas');
    const layer = document.querySelector('#game-ui');
    Object.assign(layer.style, { width: `${viewport[0]}px`, height: `${viewport[1]}px` });
    const simulation = new WasmSimulation(JSON.stringify(scene), 17);
    const errors = [];
    const host = new GameHost(canvas, layer, { onError: (error) => errors.push(String(error)) });
    host.audioEnabled = false;
    const timings = {};
    try {
      host.configure(scene);
      const authoritative = parse(simulation.state_json());
      const query = JSON.stringify({ viewport, scroll: {} });
      const layoutText = simulation.ui_layout(query);
      const layout = parse(layoutText);
      const hostText = simulation.game_host_state_json();
      const hostView = parse(hostText);
      const samples = controlSamples(scene).map((sample) => JSON.stringify(sample));
      const mapped = samples.map((sample) => parse(simulation.map_ui_input(sample)));
      const update = () => host.update(hostView, { simulation, playing: true, running: true });
      update();
      const originalDom = domState(layer);
      const originalUi = host.uiState();
      timings.ui_layout = await measure(() => simulation.ui_layout(query), configuration);
      timings.layout_json_parse = await measure(() => parse(layoutText), configuration);
      timings.game_host_state_json = await measure(
        () => simulation.game_host_state_json(),
        configuration,
      );
      timings.host_json_parse = await measure(() => parse(hostText), configuration);
      let sampleIndex = 0;
      timings.map_ui_input = await measure(() => {
        return simulation.map_ui_input(samples[sampleIndex++ % samples.length]);
      }, configuration);
      timings.host_update = await measure(update, configuration);
      const mutations = mutationCounts(update, layer, configuration.mutation_calls);
      equal(
        parse(simulation.state_json()),
        authoritative,
        'Timed queries/DOM updates changed complete simulation state',
      );
      equal(parse(simulation.ui_layout(query)), layout, 'Repeated layout output changed');
      equal(
        parse(simulation.game_host_state_json()),
        hostView,
        'Repeated device projection changed',
      );
      equal(
        samples.map((sample) => parse(simulation.map_ui_input(sample))),
        mapped,
        'Repeated controls changed',
      );
      equal(domState(layer), originalDom, 'Repeated DOM application changed visible properties');
      equal(host.uiState(), originalUi, 'Repeated DOM application changed UI observation');

      // Untimed invalidation checks use public queries and ordinary game input.
      // They are full exact comparison evidence, never synthetic gameplay state.
      const scrollId = Object.entries(scene.entities).find(
        ([, entity]) => entity.components['engine.ui_layout@1']?.overflow === 'scroll',
      )?.[0];
      const changedQuery = JSON.stringify({
        viewport: [viewport[0] + 1, viewport[1] + 1],
        scroll: scrollId ? { [scrollId]: [0, 79.5] } : {},
      });
      const resized = parse(simulation.ui_layout(changedQuery));
      equal(
        parse(simulation.ui_layout(query)),
        layout,
        'Resize/scroll query polluted the original query',
      );
      equal(parse(simulation.state_json()), authoritative, 'Resize/scroll query changed state');
      const prefix = [
        { actions: {} },
        { actions: { move_x: 0.37, move_z: -0.63 } },
        { actions: {} },
      ];
      for (const input of prefix) simulation.action_step(1, JSON.stringify(input));
      const steppedState = parse(simulation.state_json());
      const steppedHost = parse(simulation.game_host_state_json());
      host.update(steppedHost, { simulation, playing: true, running: true });
      const steppedLayout = parse(simulation.ui_layout(query));
      equal(parse(simulation.state_json()), steppedState, 'Post-input host/query changed state');
      equal(errors, [], 'Host raised an error');
      return {
        passed: true,
        timer_resolution_ms: clockResolution(),
        timings,
        mutations,
        timing_scope: {
          host_update:
            'Composite shared host update: input-map scanning, Rust layout query/JSON parsing, DOM application, and disabled-audio admission. It is not isolated DOM cost.',
        },
        counts: {
          ui_elements: Object.keys(layout.elements).length,
          control_sample_variants: samples.length,
          authored_controls: Object.values(scene.entities).filter(
            (entity) => entity.components['engine.ui_control@1'],
          ).length,
        },
        exact: {
          authoritative,
          layout,
          hostView,
          mapped,
          originalDom,
          originalUi,
          resized,
          prefix,
          steppedState,
          steppedHost,
          steppedLayout,
          steppedDom: domState(layer),
        },
      };
    } finally {
      host.reset();
      simulation.free();
    }
  },
};
