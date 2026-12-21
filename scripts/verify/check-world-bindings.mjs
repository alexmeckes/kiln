// Actual Wasm ownership/serialization checks, independent of DOM and GPU. Game
// campaign conformance separately compares complete native/Wasm input tapes.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { initSync, WasmSimulation, default_scene_json } from '../../web/pkg/engine_web.js';

initSync({ module: readFileSync(new URL('../../web/pkg/engine_web_bg.wasm', import.meta.url)) });
const id = (last) => `92000000-0000-4000-8000-${String(last).padStart(12, '0')}`;
const root = id(1),
  destination = id(2),
  outward = id(4),
  homeward = id(5);
const base = JSON.parse(default_scene_json());
const hub = { ...base, id: root, label: 'Binding hub', entities: {} };
const mission = { ...base, id: destination, label: 'Binding destination', entities: {} };
// Reuse a scene-local UUID. Reading through the owner must follow activation,
// while a prepared candidate observes its own destination immediately.
const actor = id(6);
const transform = 'engine.transform3d@1';
for (const [scene, x] of [
  [hub, 1],
  [mission, 2],
]) {
  scene.entities[actor] = {
    label: 'Probe',
    parent: null,
    components: {
      [transform]: { translation: [x, 0, 0], rotation: [0, 0, 0, 1], scale: [1, 1, 1] },
    },
  };
}
function checkActor(simulation, expected) {
  const actual = JSON.parse(simulation.component_json(actor, transform));
  assert.deepEqual(actual, expected.entities[actor].components[transform]);
}
function checkResource(simulation, snapshot, name = 'engine.session_context@1') {
  const raw = simulation.resource_json(name);
  assert.equal(typeof raw, 'string');
  assert.deepEqual(JSON.parse(raw), (snapshot.active ?? snapshot).resources[name]);
}
hub.entities[id(3)] = {
  label: 'World graph',
  parent: null,
  components: {
    'engine.world@1': {
      entry_scene: root,
      scenes: { [root]: { path: 'hub.scene.json' }, [destination]: { path: 'mission.scene.json' } },
      transitions: {
        [outward]: { label: 'Enter', from: root, to: destination, entry_anchor: null },
        [homeward]: { label: 'Return', from: destination, to: root, entry_anchor: null },
      },
    },
  },
};
const bundle = {
  format: 'engine-world',
  version: 1,
  root_scene: root,
  scenes: { [root]: hub, [destination]: mission },
};
const duplicate = JSON.stringify(bundle).replace('"version":1', '"version":1,"version":1');
assert.throws(() => new WasmSimulation(duplicate, 17), /duplicate/i);
const make = () => new WasmSimulation(JSON.stringify(bundle), 17);
const state = (simulation) => {
  const snapshot = JSON.parse(simulation.state_json());
  assert.equal(simulation.state_hash(), snapshot.state_hash);
  return snapshot;
};
const status = (simulation) => JSON.parse(simulation.session_status_json());
const owner = make(),
  foreign = make();
const checks = ['Duplicate world keys are rejected before deserialization'];
try {
  assert(owner.is_world());
  const before = state(owner);
  assert.equal(before.active_scene, root);
  assert.equal(before.session_tick, 0);
  checkActor(owner, hub);
  assert.equal(owner.component_json(id(3), transform), undefined);
  assert.throws(() => owner.component_json(id(7), transform), /Unknown entity/);
  assert.throws(() => owner.component_json(actor, 'unknown.probe@1'), /Unknown component/);
  checkResource(owner, before);
  assert.throws(() => owner.resource_json('unknown.probe@1'), /Unknown resource/);
  assert.deepEqual(state(owner), before, 'Reading live state must leave the owner untouched');
  owner.prepare_transition(outward, status(owner).epoch);
  assert.deepEqual(state(owner), before, 'Preparation cannot mutate active authoritative state');
  const pending = status(owner),
    candidate = owner.take_prepared(pending.epoch);
  assert.equal(JSON.parse(candidate.host_state_json()).scene.id, destination);
  checkActor(candidate, mission);
  checkResource(candidate, state(candidate));
  checkActor(owner, hub);
  checkResource(owner, before);
  assert.throws(() => candidate.action_step(1, '{"actions":{}}'), /read-only/);
  assert.throws(() => candidate.save_game('invalid'), /independently/);
  assert.throws(() => owner.save_game('pending'), /pending|active|transition/i);
  const stopped = JSON.parse(owner.action_step_report(12, '{"actions":{}}'));
  assert.equal(stopped.consumed_ticks, 0);
  assert.deepEqual(state(owner), before);
  checks.push('Prepared destination is read-only; pending worlds freeze stepping and saves');

  assert.throws(() => foreign.activate_prepared(candidate), /owner|session|candidate|ticket/i);
  assert.equal(state(foreign).active_scene, root);
  owner.cancel_transition(pending.epoch);
  assert.deepEqual(state(owner), before);
  checks.push(
    'A prepared candidate cannot activate in another session; cancel preserves source state',
  );

  owner.prepare_transition(outward, status(owner).epoch);
  owner.activate_prepared(owner.take_prepared(status(owner).epoch));
  const activated = state(owner);
  assert.equal(activated.active_scene, destination);
  checkActor(owner, mission);
  checkResource(owner, activated);
  assert.throws(() => owner.component_json(id(3), transform), /Unknown entity/);
  assert.deepEqual(state(owner), activated);
  assert.equal(activated.transition_sequence, 1);
  assert.equal(activated.session_tick, 0);
  const stepped = JSON.parse(owner.action_step_report(7, '{"actions":{}}'));
  assert.equal(stepped.consumed_ticks, 7);
  const saved = owner.save_game('mission'),
    complete = state(owner);
  assert.equal(JSON.parse(saved).format, 'engine-session-save');
  checks.push('Activation changes scene/sequence once; reports count admitted session ticks');

  owner.prepare_transition(homeward, status(owner).epoch);
  const late = owner.take_prepared(status(owner).epoch);
  checkActor(late, hub);
  owner.load_game(saved);
  checkActor(owner, mission);
  checkResource(owner, complete);
  assert.deepEqual(state(owner), complete);
  assert.throws(() => owner.activate_prepared(late), /epoch|ticket|stale|candidate|prepared/i);
  assert.deepEqual(state(owner), complete);
  checks.push(
    'Loading a campaign invalidates externally held candidates without changing saved state',
  );

  const corrupt = JSON.parse(saved);
  corrupt.active_scene = root;
  assert.throws(() => owner.load_game(JSON.stringify(corrupt)), /checksum|save|identity/i);
  assert.deepEqual(state(owner), complete);
  owner.action_step(3, '{"actions":{}}');
  owner.restore_checkpoint(JSON.stringify(JSON.parse(saved)));
  assert.deepEqual(state(owner), complete);
  assert.equal(JSON.parse(owner.checkpoint_json()).format, 'engine-session-save');
  checks.push('Campaign load/checkpoint restores full state and rejects corrupt input atomically');

  const restoredWorld = WasmSimulation.from_session_save(JSON.stringify(bundle), saved);
  try {
    assert.deepEqual(state(restoredWorld), complete);
    checkActor(restoredWorld, mission);
    checkResource(restoredWorld, complete);
    assert.equal(status(restoredWorld).active_scene, destination);
    restoredWorld.action_step(1, '{"actions":{}}');
    assert.equal(state(restoredWorld).session_tick, complete.session_tick + 1);
    assert.deepEqual(state(owner), complete, 'Restored owner must be independent');
    assert.throws(
      () => WasmSimulation.from_session_save(JSON.stringify(bundle), JSON.stringify(corrupt)),
      /checksum|save|identity/i,
    );
    assert.throws(() => WasmSimulation.from_session_save(duplicate, saved), /duplicate/i);
  } finally {
    restoredWorld.free();
  }
  checks.push(
    'Static campaign restoration admits the exact active scene into an independent owner',
    'Component reads check presence and follow the selected scene across preparation, activation and restoration',
    'Resource reads match the active or prepared scene and reject unknown names without changing state',
  );

  const single = new WasmSimulation(JSON.stringify(mission), 17);
  try {
    assert.equal(single.is_world(), false);
    const initial = state(single);
    assert.equal(initial.tick, 0);
    checkResource(single, initial);
    assert.equal(JSON.parse(single.save_game('legacy')).format, 'engine-save');
    single.action_step(1, '{"actions":{}}');
    const stepped = state(single);
    assert.equal(stepped.tick, 1);
    const checkpoint = single.checkpoint_json();
    const restoredScene = WasmSimulation.from_checkpoint(JSON.stringify(mission), checkpoint);
    try {
      assert.deepEqual(state(restoredScene), stepped);
      checkActor(restoredScene, mission);
      checkResource(restoredScene, stepped);
      restoredScene.action_step(2, '{"actions":{}}');
      assert.equal(state(restoredScene).tick, 3);
      assert.equal(state(single).tick, 1);
      assert.throws(
        () => WasmSimulation.from_checkpoint(JSON.stringify(hub), checkpoint),
        /scene|revision|checkpoint/i,
      );
    } finally {
      restoredScene.free();
    }
  } finally {
    single.free();
  }
  checks.push('Single-scene snapshot, tick, and save envelopes remain compatible');
  const backgroundBundle = structuredClone(bundle);
  backgroundBundle.scenes[root].entities[id(3)].components['engine.world_background@1'] = {
    regions: {
      [destination]: {
        model: 'engine.rates@1',
        period_ticks: 4,
        initial: { channels: { stock: { value: 0, per_tick: 2, minimum: 0, maximum: 100 } } },
      },
    },
  };
  const background = new WasmSimulation(JSON.stringify(backgroundBundle), 17);
  try {
    background.action_step(3, '{"actions":{}}');
    const before = state(background);
    checkResource(background, before, 'engine.background_state@1');
    const record = before.active.resources['engine.background_state@1'].regions[destination];
    assert.equal(record.pending_ticks, 3);
    assert.equal(record.value.channels.stock.value, 0);
    background.prepare_transition(outward, status(background).epoch);
    const prepared = background.take_prepared(status(background).epoch);
    background.activate_prepared(prepared);
    const after = state(background);
    checkResource(background, after, 'engine.background_state@1');
    assert.equal(
      after.active.resources['engine.background_state@1'].regions[destination].value.channels.stock
        .value,
      6,
    );
    const saved = background.save_game('offscreen model');
    background.action_step(5, '{"actions":{}}');
    assert.equal(
      state(background).active.resources['engine.background_state@1'].regions[destination].value
        .channels.stock.value,
      6,
    );
    background.load_game(saved);
    checkResource(background, after, 'engine.background_state@1');
    assert.deepEqual(state(background), after);
  } finally {
    background.free();
  }
  checks.push(
    'Actual Wasm world binding admits offscreen models, flushes entry and restores exact saves',
  );

  const arenaBundle = structuredClone(bundle);
  for (const scene of Object.values(arenaBundle.scenes)) {
    Object.assign(scene.entities, structuredClone(base.entities));
  }
  const arena = new WasmSimulation(JSON.stringify(arenaBundle), 17);
  let resumedArena;
  try {
    arena.action_step(1, '{"actions":{}}');
    resumedArena = WasmSimulation.from_session_save(
      JSON.stringify(arenaBundle),
      arena.save_game('Arena compatibility'),
    );
    assert.deepEqual(state(arena), state(resumedArena));
    arena.action_step(1, '{"actions":{}}');
    resumedArena.action_step(1, '{"actions":{}}');
    assert.deepEqual(state(arena), state(resumedArena));
  } finally {
    resumedArena?.free();
    arena.free();
  }
  const mixedBundle = structuredClone(bundle);
  Object.assign(mixedBundle.scenes[root].entities, structuredClone(base.entities));
  assert.throws(() => {
    const unexpected = new WasmSimulation(JSON.stringify(mixedBundle), 17);
    unexpected.free();
  }, /Mixed legacy-arena and generic scenes require a custom application/);
  checks.push('Bundled arena worlds retain saved continuation; mixed worlds require a factory');

  console.log(
    JSON.stringify(
      {
        passed: true,
        checks,
        final_state_hash: complete.state_hash,
        scope: 'Actual Wasm binding ownership; no browser/GPU claim',
      },
      null,
      2,
    ),
  );
} finally {
  owner.free();
  foreign.free();
}
