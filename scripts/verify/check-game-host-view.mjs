// The device projection must match its fields in the retained complete host view
// without advancing state or changing checkpoint/native-Wasm contracts.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { initSync, WasmSimulation, default_scene_json } from '../../web/pkg/engine_web.js';

initSync({ module: readFileSync(new URL('../../web/pkg/engine_web_bg.wasm', import.meta.url)) });
const scene = JSON.parse(default_scene_json());
const id = '50000000-0000-4000-8000-000000000001';
scene.entities[id] = {
  label: 'Device contract fixture',
  parent: null,
  components: {
    'engine.input_map@1': {
      bindings: [{ kind: 'keyboard', code: 'KeyW', action: 'move_x', value: 0.5 }],
    },
    'engine.ui@1': { text: 'Host view', color: [0.1, 0.2, 0.3, 1] },
    'engine.audio_source@1': { asset: 'a'.repeat(64), gain: 0.3, autoplay: true },
  },
};
const names = [
  'engine.input_map@1',
  'engine.ui@1',
  'engine.ui_state@1',
  'engine.audio_source@1',
  'engine.audio_state@1',
];
const sim = new WasmSimulation(JSON.stringify(scene), 17);
const observations = [];
try {
  for (const steps of [0, 1, 19]) {
    sim.action_step(steps, '{"actions":{}}');
    const before = sim.state_json();
    const full = JSON.parse(sim.host_state_json());
    const projected = JSON.parse(sim.game_host_state_json());
    const expected = { entities: {} };
    for (const [entityId, entity] of Object.entries(full.scene.entities)) {
      const components = Object.fromEntries(
        Object.entries(entity.components).filter(([name]) => names.includes(name)),
      );
      if (Object.keys(components).length) expected.entities[entityId] = { components };
    }
    assert.deepEqual(projected, {
      tick: full.tick,
      scene: expected,
      entities: full.entities,
      events: full.events,
    });
    assert.equal(sim.state_json(), before, 'Read-only host projection advanced or changed state');
    assert.ok(
      Object.keys(full.scene.entities).length > Object.keys(projected.scene.entities).length,
    );
    observations.push({
      tick: projected.tick,
      projected_bytes: Buffer.byteLength(sim.game_host_state_json()),
      complete_host_bytes: Buffer.byteLength(sim.host_state_json()),
    });
  }
  const mapped = JSON.parse(sim.map_input('{"keys":["KeyW"]}'));
  assert.equal(mapped.actions.move_x, 0.5);
  console.log(
    JSON.stringify(
      {
        passed: true,
        checks: [
          'all live device components equal complete host view',
          'complete presentation and events retained',
          'observations preserve complete state',
          'shared physical input mapping',
        ],
        observations,
      },
      null,
      2,
    ),
  );
} finally {
  sim.free();
}

// The audio director is projected as bounded resolved voices, not cloned source
// definitions or admission history. This observation must also survive restore.
const mixerId = '50000000-0000-4000-8000-000000000002';
scene.entities[mixerId] = {
  label: 'Mixer device projection',
  parent: null,
  components: {
    'engine.audio_mixer@1': {
      buses: { master: {}, music: { parent: 'master', gain: 0.3 } },
      cues: {
        bed: {
          bus: 'music',
          looped: true,
          variants: [{ asset: 'b'.repeat(64), duration_ticks: 120 }],
        },
      },
      music: {
        layers: { bed: { cue: 'bed' } },
        states: { explore: { bed: 1 } },
        initial_state: 'explore',
      },
    },
  },
};
const mixed = new WasmSimulation(JSON.stringify(scene), 17);
let restored;
try {
  mixed.action_step(7, '{"actions":{}}');
  const before = mixed.state_json();
  const view = JSON.parse(mixed.game_host_state_json());
  assert.equal(view.audio_mix.clock, 7);
  assert.equal(view.audio_mix.voices.length, 1);
  assert.equal(view.audio_mix.voices[0].position_ticks, 7);
  assert.equal(view.audio_mix.voices[0].gain, Math.fround(0.3));
  assert.equal(view.audio_mix.voices[0].asset, 'b'.repeat(64));
  assert.equal(view.scene.entities[mixerId], undefined);
  assert.equal(view.audio_mix_error, undefined);
  assert.equal(mixed.state_json(), before);
  restored = mixed.saved_candidate(mixed.save_game('Audio projection restore'));
  assert.equal(restored.game_host_state_json(), mixed.game_host_state_json());
  mixed.action_step(19, '{"actions":{}}');
  restored.action_step(19, '{"actions":{}}');
  assert.equal(restored.game_host_state_json(), mixed.game_host_state_json());
  assert.equal(restored.state_json(), mixed.state_json());
  console.log(
    'Compact typed mixer observation, immutable reads and exact saved continuation passed',
  );
} finally {
  restored?.free();
  mixed.free();
}
