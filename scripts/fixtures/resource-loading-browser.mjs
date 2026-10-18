import { checkResourceUploads } from '/__uploads.mjs';
import init, {
  initialize,
  WasmSimulation,
  WasmResourceLedger,
  ArenaRenderer,
} from '/pkg/engine_web.js';
import {
  WorldAssetPreloader,
  RuntimeGeneration,
  admitPreparedScene,
  loadRenderAssets,
  configureGameCamera,
  sessionStatus,
  retainRenderAssets,
} from '/player-runtime.js';
const check = (value, message) => {
  if (!value) throw new Error(message);
};
const factory = (a, b, c) => new WasmResourceLedger(a, b, c);
window.ready = (async () => {
  await init();
  initialize();
  const source = await (await fetch('/world.json')).text();
  let simulation = new WasmSimulation(source, 1);
  const renderer = await ArenaRenderer.create(
    document.querySelector('canvas'),
    new URL(location.href).searchParams.get('backend'),
  );
  const cache = new WorldAssetPreloader({
    createResourceLedger: factory,
    programDependencies: (bytes) => JSON.parse(WasmSimulation.material_program_dependencies(bytes)),
  });
  const generation = new RuntimeGeneration();
  const assetUrl = (id) => `/assets/${id}`;
  await loadRenderAssets(renderer, simulation, assetUrl, { preloader: cache });
  configureGameCamera(renderer, simulation);
  renderer.draw(simulation);
  const state = () => ({
    checkpoint: JSON.parse(simulation.checkpoint_json()).checkpoint,
    snapshot: JSON.parse(simulation.state_json()).active,
    session: JSON.parse(simulation.state_json()),
  });
  let saved;
  window.fixture = {
    async uploads() {
      const result = await checkResourceUploads(renderer, simulation, WasmSimulation);
      retainRenderAssets(renderer, [simulation]);
      return result;
    },
    async replay(trace) {
      const states = [],
        memory = [];
      for (const entry of trace) {
        const op = entry.operation;
        if (op.op === 'travel') {
          simulation.prepare_transition(op.transition, sessionStatus(simulation).epoch);
          if (op.cancel) {
            simulation.cancel_transition(sessionStatus(simulation).epoch);
            cache.cancel();
          } else
            await admitPreparedScene({
              owner: simulation,
              renderer,
              token: generation.begin(simulation),
              preloader: cache,
              assetUrl,
            });
        } else if (op.op === 'step') {
          if (!op.host_paused) simulation.action_step(1, JSON.stringify(op.input));
        } else if (op.op === 'pause') {
          if (JSON.parse(simulation.player_controls_json()))
            simulation.set_player_paused(op.paused);
        } else if (op.op === 'save') saved = simulation.save_game('Quick save');
        else if (op.op === 'load') {
          const candidate = simulation.saved_candidate(saved);
          if (JSON.parse(candidate.player_controls_json())) candidate.set_player_paused(true);
          await loadRenderAssets(renderer, candidate, assetUrl, { preloader: cache });
          simulation.free();
          simulation = candidate;
          retainRenderAssets(renderer, [simulation]);
        } else throw new Error(`Unexpected operation ${op.op}`);
        states.push(state());
        const before = simulation.checkpoint_json();
        await cache.refresh(simulation);
        check(before === simulation.checkpoint_json(), 'Resource loading changed checkpoint');
        renderer.draw(simulation);
        const status = cache.status();
        check(
          status.resources.resident_encoded + status.resources.reserved_encoded <= status.max_bytes,
          'Cache exceeded budget',
        );
        memory.push(status);
      }
      return { states, memory, renderer: JSON.parse(renderer.capabilities_json()) };
    },
    async faults(id) {
      // Uses the actual Rust/Wasm ledger, streamed fetch/hash validation and
      // independent browser owners. The harness delays or corrupts HTTP replies.
      const before = state();
      const tiny = new WorldAssetPreloader({
        createResourceLedger: factory,
        maxBytes: 64,
        maxAssetBytes: 32,
      });
      const plan = {
        assets: [{ kind: 'texture', id }],
        active_scene: 'fault',
        world_revision: 'fault',
      };
      const loading = tiny.start(plan);
      const reader = tiny.read(id, assetUrl(id));
      const status = tiny.status();
      tiny.cancel({ clear: true });
      const bytes = await reader;
      await loading;
      check(bytes.byteLength === 8, 'Independent reader lost shared payload');
      check(tiny.status().resources.started === 1, 'Shared owner fetched twice');
      tiny.cancel({ clear: true });
      check(tiny.status().resident_bytes === 0, 'Released cache remained resident');
      const abandoned = tiny.start(plan);
      const held = tiny.status().reserved_bytes;
      tiny.cancel({ clear: true });
      check(
        tiny.status().reserved_bytes === held,
        'Cancel released producer reservation before settlement',
      );
      await abandoned;
      // A cancelled plan stops waiting as soon as its first reader settles; drain
      // every outstanding worker before checking teardown and disposing the page.
      await Promise.all([...tiny.pending.values()]);
      check(
        tiny.status().resident_bytes === 0 && tiny.status().reserved_bytes === 0,
        'Late cancellation repopulated cache',
      );
      check(JSON.stringify(before) === JSON.stringify(state()), 'IO faults changed simulation');
      return { shared: status, final: tiny.status() };
    },
    async failure(id) {
      const cache = new WorldAssetPreloader({
        createResourceLedger: factory,
        assetUrl: (id) => `/assets/${id}?corrupt=1`,
        maxBytes: 64,
        maxAssetBytes: 32,
      });
      await cache.start({ assets: [{ kind: 'texture', id }] });
      check(
        cache.status().phase === 'partial' && cache.status().errors.length === 1,
        `Corrupt response accepted: ${JSON.stringify(cache.status())}`,
      );
      check(
        cache.status().resident_bytes === 0 && cache.status().reserved_bytes === 0,
        'Failure leaked capacity',
      );
      return cache.status();
    },
    dispose() {
      cache.cancel({ clear: true });
      simulation.free();
      renderer.free();
    },
  };
})();
