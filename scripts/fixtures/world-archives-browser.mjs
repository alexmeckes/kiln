import init, { WasmSimulation } from '/pkg/engine_web.js';
window.ready = (async () => {
  await init();
  const source = await (await fetch('/world.json')).text();
  const sim = new WasmSimulation(source, 41);
  let restored;
  function state(world, json = world.state_json()) {
    const snapshot = JSON.parse(json);
    if (world.state_hash() !== snapshot.state_hash)
      throw new Error('Session digest differs from the full archive snapshot');
    return snapshot;
  }
  function travel(world, edge) {
    const before = world.state_json();
    world.prepare_transition(
      `da000000-0000-4000-8000-${String(edge).padStart(12, '0')}`,
      JSON.parse(world.session_status_json()).epoch,
    );
    if (world.state_json() !== before)
      throw new Error('Preparation mutated active state or archives');
    const candidate = world.take_prepared(JSON.parse(world.session_status_json()).epoch);
    world.activate_prepared(candidate);
  }
  try {
    sim.action_step(3, '{"actions":{}}');
    const before = state(sim);
    travel(sim, 7);
    sim.action_step(40, '{"actions":{}}');
    const dormant = state(sim);
    restored = sim.saved_candidate(sim.save_game('archives'));
    if (state(restored).state_hash !== dormant.state_hash)
      throw new Error('Dormant archive digest changed during restore');
    travel(sim, 8);
    travel(restored, 8);
    const returned = state(sim);
    for (let index = 0; index < 12; index++) {
      sim.action_step(1, '{"actions":{}}');
      restored.action_step(1, '{"actions":{}}');
      const raw = sim.state_json();
      if (raw !== restored.state_json()) throw new Error(`Continuation diverged at ${index}`);
      const current = state(sim, raw);
      if (current.active.tick !== returned.active.tick + index + 1)
        throw new Error(`Continuation stalled at ${index}`);
      if (current.state_hash !== restored.state_hash())
        throw new Error(`Continuation digest diverged at ${index}`);
    }
    return { before, dormant, returned, continued: state(sim) };
  } finally {
    restored?.free();
    sim.free();
  }
})();
