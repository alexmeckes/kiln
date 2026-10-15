import init, { initialize, WasmSimulation, ArenaRenderer } from '/pkg/engine_web.js';
import { loadRenderAssets, configureGameCamera } from '/player-runtime.js';
async function run() {
  await init();
  initialize();
  const fixture = await (await fetch('/fixture.json')).json();
  const simulation = new WasmSimulation(JSON.stringify(fixture.scene), 41);
  const foreign = new WasmSimulation(JSON.stringify(fixture.scene), 41);
  const renderer = await ArenaRenderer.create(
    document.querySelector('canvas'),
    new URL(location.href).searchParams.get('backend'),
  );
  renderer.resize(512, 256);
  const before = simulation.state_json();
  if (!simulation.needs_chunk_pages()) throw new Error('Initial source pages were not deferred');
  let rejected = false;
  try {
    await loadRenderAssets(renderer, simulation, (id) => `/missing/${id}`);
  } catch {
    rejected = true;
  }
  if (!rejected || simulation.state_json() !== before)
    throw new Error('Failed fetch changed authority');
  const plan = simulation.chunk_page_plan_json();
  const needed = [...new Set(JSON.parse(plan).owners.flatMap((p) => p.assets))];
  const pages = Object.fromEntries(
    await Promise.all(needed.map(async (id) => [id, await (await fetch(`/assets/${id}`)).text()])),
  );
  const other = simulation.chunk_pages_candidate(plan, JSON.stringify(pages));
  rejected = false;
  try {
    foreign.activate_chunk_pages(other);
  } catch {
    rejected = true;
  }
  if (!rejected) throw new Error('Foreign owner accepted a page candidate');
  foreign.free();
  await loadRenderAssets(renderer, simulation);
  if (simulation.needs_chunk_pages()) throw new Error('Page admission remained incomplete');
  configureGameCamera(renderer, simulation);
  renderer.draw(simulation);
  await new Promise(requestAnimationFrame);
  const loaded = JSON.parse(simulation.state_json());
  const source = loaded.scene.entities[fixture.owner].components['engine.chunked_level_map@1'];
  const cache = loaded.scene.entities[fixture.owner].components['engine.chunk_stream_state@1'];
  if (Object.keys(source.chunks).length || Object.keys(cache.pages).length !== 3)
    throw new Error(
      'Source manifest expanded into resident authored cells or retained too many pages',
    );
  const generated = Object.values(loaded.scene.entities).filter(
    (e) => e.components['engine.level_chunk@1'],
  );
  if (generated.length !== 1) throw new Error('Expected one resident geometry chunk');
  const save = simulation.save_game('pages');
  const restored = simulation.saved_candidate(save);
  if (restored.needs_chunk_pages()) throw new Error('Save lost its verified resident payloads');
  for (let i = 0; i < 6; i++) {
    simulation.action_step(1, '{"actions":{}}');
    restored.action_step(1, '{"actions":{}}');
    if (simulation.state_json() !== restored.state_json())
      throw new Error('Saved page continuation diverged');
  }
  const stable = simulation.state_json();
  renderer.draw(simulation);
  if (stable !== simulation.state_json()) throw new Error('Rendering changed simulation');
  const result = {
    passed: true,
    renderer: JSON.parse(renderer.capabilities_json()),
    source_pages: Object.keys(source.chunk_assets).length,
    retained_pages: Object.keys(cache.pages).length,
    generated: generated.length,
    failed_fetch_retained: true,
    foreign_owner_rejected: true,
    saved_continuation: true,
  };
  restored.free();
  simulation.free();
  window.pagedRenderer = renderer;
  return result;
}
window.ready = run();
