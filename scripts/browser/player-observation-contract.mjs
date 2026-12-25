// Shared by pure host checks and the real browser matrix. The browser callback
// must stay self-contained because Playwright serializes it into the page.
import assert from 'node:assert/strict';

// The complete reviewed bridge, sorted. Device entries (controller claims, input preferences,
// simulated device loss) act on the host only. Nothing here may write simulation state.
export const playerBridgeKeys = Object.freeze([
  'claimController',
  'controllers',
  'inputPreferences',
  'platform',
  'profile',
  'progress',
  'ready',
  'recording',
  'releaseController',
  'rendererRecovery',
  'report',
  'resetProfile',
  'setInputPreferences',
  'setProfiling',
  'simulateDeviceLoss',
  'snapshot',
  'uiState',
]);

export function observePlayerProfileContract(bridge = globalThis.enginePlayer) {
  const before = bridge.snapshot();
  const clockBefore = bridge.progress().clock;
  const uiBefore = structuredClone(bridge.uiState());
  // Inspection returns detached data. Mutating a caller's report must never
  // change the host's layout/input observations or expose an input bridge.
  const detachedUi = bridge.uiState();
  detachedUi.viewport[0] = -1;
  detachedUi.focus_order.push('observation-copy-probe');
  detachedUi.diagnostics.push({ code: 'observation-copy-probe' });
  const firstElement = Object.values(detachedUi.elements)[0];
  if (firstElement) firstElement.observation_copy_probe = true;
  detachedUi.elements.observation_copy_probe = {};
  detachedUi.focused = 'observation-copy-probe';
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
  const uiAfter = bridge.uiState();
  // All calls above are synchronous in one browser task. No RAF tick can
  // intervene, so a changed authoritative snapshot or clock is a real failure.
  return {
    keys: Object.keys(bridge).sort(),
    frozen: Object.isFrozen(bridge),
    before,
    after: bridge.snapshot(),
    clockBefore,
    uiBefore,
    uiAfter,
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
  assert.deepEqual(observation.keys, playerBridgeKeys);
  assert.equal(observation.frozen, true, 'Player observation bridge must be frozen');
  assert.deepEqual(
    observation.after,
    observation.before,
    'Observation controls changed authoritative state',
  );
  assert.deepEqual(
    observation.uiAfter,
    observation.uiBefore,
    'UI observation exposed mutable host state',
  );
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
    ui_observation_detached: true,
    host_sample_capacity: 240,
    lifecycle_series_capacity: 64,
    runtime_series_capacity: 128,
    runtime_sample_capacity_per_series: 240,
    scope:
      'Detached UI observations and profiling controls only; these never change game state, UI state or host time.',
  };
}
