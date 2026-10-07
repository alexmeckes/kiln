import assert from 'node:assert/strict';
import { assertLoadedApplicationIdentity } from './browser-runtime-identity.mjs';
import {
  assertPlayerProfileContract,
  observePlayerProfileContract,
} from './player-observation-contract.mjs';

function fixture() {
  let enabled = false;
  let series = { tick: { retained: 2 } };
  let frames = [{ simulation_ms: 1 }];
  const state = { tick: 7, state_hash: 'retained-authoritative-state' };
  const clock = { consumed_seconds: 7 / 60, accumulator_seconds: 0.005 };
  const bridge = Object.freeze({
    ready: Promise.resolve(),
    snapshot: () => structuredClone(state),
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

assert.equal(assertPlayerProfileContract(fixture()).authoritative_state_unchanged, true);
const mutations = [
  (value) => value.keys.push('actionStep'),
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
  'Player observation contract: bounded telemetry, unchanged state/clock, and no mutation bridge',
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
console.log('Browser identity: correct live factory admitted; release/missing identity rejected');
