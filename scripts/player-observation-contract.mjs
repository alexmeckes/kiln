// Shared by pure host checks and the real browser matrix. The browser callback
// must stay self-contained because Playwright serializes it into the page.
import assert from 'node:assert/strict';

export function observePlayerProfileContract(bridge = globalThis.enginePlayer) {
  const before = bridge.snapshot();
  const clockBefore = bridge.progress().clock;
  const initial = bridge.profile();
  let enabled, reset, retained;
  try {
    bridge.setProfiling(true);
    enabled = bridge.profile();
    retained = bridge.profile({ samples: true });
    bridge.resetProfile();
    reset = bridge.profile({ samples: true });
  } finally {
    bridge.setProfiling(initial.enabled);
  }
  // All calls above are synchronous in one browser task. No RAF tick can
  // intervene, so a changed authoritative snapshot or clock is a real failure.
  return {
    keys: Object.keys(bridge).sort(),
    frozen: Object.isFrozen(bridge),
    before,
    after: bridge.snapshot(),
    clockBefore,
    clockAfter: bridge.progress().clock,
    initial,
    enabled,
    retained,
    reset,
    restoredEnabled: bridge.profile().enabled,
  };
}

function assertBoundedProfile(profile) {
  assert.equal(profile.sample_capacity, 240);
  assert.equal(profile.lifecycle_series_capacity, 64);
  assert(Object.keys(profile.lifecycle).length <= 64, 'Unbounded lifecycle series');
  assert((profile.samples?.length ?? 0) <= 240, 'Unbounded host frame samples');
  for (const entry of [...Object.values(profile.series), ...Object.values(profile.lifecycle)])
    assert(Number.isInteger(entry.retained) && entry.retained >= 0 && entry.retained <= 240);
  assert(profile.runtime, 'Missing runtime profiler observation');
  assert.equal(profile.runtime.sample_capacity_per_series, 240);
  assert.equal(profile.runtime.series_capacity, 128);
  assert(Object.keys(profile.runtime.series).length <= 128, 'Unbounded runtime series');
  for (const entry of Object.values(profile.runtime.series))
    assert(Number.isInteger(entry.retained) && entry.retained >= 0 && entry.retained <= 240);
}

export function assertPlayerProfileContract(observation) {
  assert.deepEqual(observation.keys, [
    'profile',
    'progress',
    'ready',
    'report',
    'resetProfile',
    'setProfiling',
    'snapshot',
  ]);
  assert.equal(observation.frozen, true, 'Player observation bridge must be frozen');
  assert.deepEqual(observation.after, observation.before, 'Profiling changed authoritative state');
  assert.deepEqual(
    observation.clockAfter,
    observation.clockBefore,
    'Profiling reset the host clock',
  );
  assert.equal(observation.enabled.enabled, true);
  assert.equal(observation.enabled.runtime.enabled, true);
  assert.equal(observation.restoredEnabled, observation.initial.enabled);
  for (const report of [
    observation.initial,
    observation.enabled,
    observation.retained,
    observation.reset,
  ])
    assertBoundedProfile(report);
  assert.equal(Object.hasOwn(observation.initial, 'samples'), false);
  assert.equal(Object.hasOwn(observation.enabled, 'samples'), false);
  assert.equal(observation.reset.observed_frames, 0);
  assert.deepEqual(observation.reset.samples, []);
  assert.deepEqual(observation.reset.runtime.series, {});
  return {
    keys: observation.keys,
    authoritative_state_unchanged: true,
    host_clock_unchanged: true,
    host_sample_capacity: 240,
    lifecycle_series_capacity: 64,
    runtime_series_capacity: 128,
    runtime_sample_capacity_per_series: 240,
    scope: 'Observation controls only; profiling resets telemetry, never game state or host time.',
  };
}
