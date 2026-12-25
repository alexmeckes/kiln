import assert from 'node:assert/strict';
import { assertLoadedApplicationIdentity } from '../browser/browser-runtime-identity.mjs';
import {
  assertPlayerProfileContract,
  observePlayerProfileContract,
} from '../browser/player-observation-contract.mjs';

function fixture({ sharedUiState = false, uiReadMutatesState = false } = {}) {
  let enabled = false;
  let series = { tick: { retained: 2 } };
  let frames = [{ simulation_ms: 1 }];
  const state = { tick: 7, state_hash: 'retained-authoritative-state' };
  const clock = { consumed_seconds: 7 / 60, accumulator_seconds: 0.005 };
  const ui = {
    viewport: [1280, 800],
    elements: { button: { rect: [10, 10, 100, 40], visible: true } },
    focus_order: ['button'],
    diagnostics: [],
    focused: null,
    active_pointers: 0,
    pending_controls: 0,
    rejected_controls: 0,
  };
  const bridge = Object.freeze({
    ready: Promise.resolve(),
    claimController: () => {},
    controllers: () => ({}),
    inputPreferences: () => ({}),
    platform: () => null,
    recording: () => null,
    releaseController: () => {},
    rendererRecovery: () => ({}),
    setInputPreferences: () => {},
    simulateDeviceLoss: () => {},
    snapshot: () => structuredClone(state),
    uiState: () => {
      if (uiReadMutatesState) state.tick++;
      return sharedUiState ? ui : structuredClone(ui);
    },
    report: () => ({}),
    progress: () => ({ clock: structuredClone(clock) }),
    profile: ({ samples = false } = {}) => ({
      enabled,
      sample_capacity: 240,
      lifecycle_series_capacity: 64,
      lifecycle: {},
      series: { simulation_ms: { retained: frames.length } },
      observed_frames: frames.length,
      ...(samples ? { samples: structuredClone(frames) } : {}),
      runtime: {
        enabled,
        sample_capacity_per_series: 240,
        series_capacity: 128,
        series: structuredClone(series),
      },
    }),
    setProfiling: (value) => (enabled = value),
    resetProfile: () => {
      frames = [];
      series = {};
    },
  });
  return observePlayerProfileContract(bridge);
}

const accepted = assertPlayerProfileContract(fixture());
assert.equal(accepted.authoritative_state_unchanged, true);
assert.equal(accepted.ui_observation_detached, true);
assert.throws(
  () => assertPlayerProfileContract(fixture({ sharedUiState: true })),
  /mutable host state/,
);
assert.throws(
  () => assertPlayerProfileContract(fixture({ uiReadMutatesState: true })),
  /authoritative state/,
);
const mutations = [
  (value) => value.keys.push('actionStep'),
  (value) => (value.keys = value.keys.filter((key) => key !== 'uiState')),
  (value) => (value.uiAfter.focused = 'forged-focus'),
  (value) => (value.frozen = false),
  (value) => value.after.tick++,
  (value) => (value.clockAfter.accumulator_seconds = 0),
  (value) => (value.retained.samples = Array(241).fill({})),
  (value) =>
    (value.retained.lifecycle = Object.fromEntries(
      Array.from({ length: 65 }, (_, i) => [i, { retained: 1 }]),
    )),
  (value) =>
    (value.retained.runtime.series = Object.fromEntries(
      Array.from({ length: 129 }, (_, i) => [i, { retained: 1 }]),
    )),
  (value) => (value.retained.runtime.series.tick.retained = 241),
  (value) => (value.reset.samples = [{}]),
  (value) => (value.restoredEnabled = true),
];
for (const mutate of mutations) {
  const invalid = fixture();
  mutate(invalid);
  assert.throws(() => assertPlayerProfileContract(invalid));
}
console.log(
  'Player observation contract: detached UI, bounded telemetry, unchanged state/clock, and no mutation bridge',
);

const development = { source_hash: 'a'.repeat(64), build_id: 'b'.repeat(64) };
assert.equal(
  assertLoadedApplicationIdentity('a'.repeat(64), development).application_identity,
  development.source_hash,
);
assert.throws(
  () => assertLoadedApplicationIdentity('c'.repeat(64), development),
  /Loaded Studio factory differs/,
);
assert.throws(
  () => assertLoadedApplicationIdentity(undefined, development),
  /Loaded Studio factory differs/,
);
const splitPublication = {
  ...development,
  identities: { simulation: 'c'.repeat(64) },
};
assert.equal(
  assertLoadedApplicationIdentity('c'.repeat(64), splitPublication).application_identity,
  splitPublication.identities.simulation,
);
assert.throws(
  () => assertLoadedApplicationIdentity(splitPublication.source_hash, splitPublication),
  /Loaded Studio factory differs/,
);
assert.throws(
  () =>
    assertLoadedApplicationIdentity('c'.repeat(64), {
      ...splitPublication,
      identities: { simulation: 'invalid' },
    }),
  /Invalid simulation identity/,
);
const sameSimulationPublication = { ...splitPublication, build_id: 'd'.repeat(64) };
const attributed = assertLoadedApplicationIdentity('c'.repeat(64), sameSimulationPublication);
assert.equal(attributed.attributed_build_id, sameSimulationPublication.build_id);
assert.match(attributed.scope, /not measured loaded bytes/);
console.log(
  'Browser identity: legacy and split simulation identities admitted; mismatched identities rejected; artifact attribution remains explicit',
);
