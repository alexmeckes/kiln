// Negative controls for the accounting gate; independent of a browser or game.
import assert from 'node:assert/strict';
import { evaluateCampaign, independentSegments } from '../dev/performance-campaign-metrics.mjs';
import { observePlayerRAF, postPlayerPacingFrame } from '../dev/performance-campaign-raf.mjs';

function observation(ticks = 600, stall = 0) {
  const zero = {
    wall_accepted_seconds: 0,
    simulated_ticks: 0,
    consumed_seconds: 0,
    accumulator_seconds: 0,
    reconciliation_error_seconds: 0,
    clamp_discarded_seconds: 0,
    overload_discarded_seconds: 0,
    reset_discarded_seconds: 0,
    excluded_wall_seconds: 0,
    reset_count: 0,
  };
  const frames = Array.from({ length: 600 }, (_, index) => ({
    completed_ticks: Math.floor(((index + 1) * ticks) / 600),
    interval_ms: 1000 / 60,
    active: true,
    measured: true,
  }));
  if (stall) frames[300].interval_ms = stall;
  return {
    frames,
    pacingFrameSchema: 'post-player-raf-v1',
    pacingFrames: frames.map((frame) => ({ ...frame })),
    clockStart: { clock: zero, completed_ticks: 0 },
    clockEnd: {
      clock: { ...zero, wall_accepted_seconds: 10, simulated_ticks: 600, consumed_seconds: 10 },
      completed_ticks: ticks,
    },
  };
}
assert.equal(evaluateCampaign(observation()).active_budget_passed, true);
const halfRate = evaluateCampaign(observation(300));
assert.equal(halfRate.budget.p95, true);
assert.equal(halfRate.budget.progress, false);
assert.equal(halfRate.budget.clock_matches_actual_steps, false);
assert.equal(halfRate.active_budget_passed, false);
// A self-consistent half-speed host clock must still fail external elapsed time.
const slowClock = observation(300);
Object.assign(slowClock.clockEnd.clock, {
  wall_accepted_seconds: 5,
  simulated_ticks: 300,
  consumed_seconds: 5,
});
const slowResult = evaluateCampaign(slowClock);
assert.equal(slowResult.budget.progress, true);
assert.equal(slowResult.budget.clock_matches_actual_steps, true);
assert.equal(slowResult.budget.independent_segments, false);
assert.equal(slowResult.active_budget_passed, false);
const frozen = evaluateCampaign(observation(600, 2000));
assert.equal(frozen.budget.p95, true);
assert.equal(frozen.budget.active_stalls, false);
assert.equal(frozen.active_budget_passed, false);
const resetLoss = observation();
resetLoss.clockEnd.clock.reset_discarded_seconds = 0.01;
assert.equal(evaluateCampaign(resetLoss).budget.discarded, false);
const unbalanced = observation();
unbalanced.clockEnd.clock.accumulator_seconds = 0.25;
assert.equal(evaluateCampaign(unbalanced).budget.clock_conservation, false);
assert.equal(evaluateCampaign(unbalanced).active_budget_passed, false);
const unknown = observation();
unknown.clockStart = null;
assert.equal(evaluateCampaign(unknown).active_budget_passed, false);

// Simulate actual registration order: the independent observer queues first,
// observes the preceding completed player frame, and then the player runs.
// A 50ms boundary frame followed by ordinary high-refresh frames exposes the
// old pairing's >2-tick error even though player time/ticks are exactly 60Hz.
function registrationOrderFixture(halfRate = false) {
  let queue = [];
  let sequence = 0;
  let completed = 0;
  let previousObserver = null;
  let previousPlayer = null;
  let index = 0;
  const frames = [];
  const pacingFrames = [];
  const spans = [{ start_ms: 0, end_ms: 50 }];
  const nativeRAF = (callback) => {
    queue.push(callback);
    return ++sequence;
  };
  const observedRAF = observePlayerRAF(
    nativeRAF,
    (now, supplied) => {
      const frame = postPlayerPacingFrame(
        previousPlayer,
        {
          now_ms: now,
          player_timestamp_ms: supplied,
          completed_ticks: completed,
          measured: index >= 2,
          running: true,
          saving: false,
        },
        spans,
      );
      pacingFrames.push(frame);
      previousPlayer = frame;
    },
    (now) => (halfRate ? now / 2 : now),
  );
  function observer(now) {
    frames.push({
      now_ms: now,
      interval_ms: previousObserver === null ? 0 : now - previousObserver,
      completed_ticks: completed,
      active: index >= 2,
      measured: index >= 2,
    });
    previousObserver = now;
    nativeRAF(observer);
  }
  function player(now) {
    completed = Math.floor(now * 0.06);
    observedRAF(player);
  }
  nativeRAF(observer);
  assert.equal(observedRAF(player), 2, 'RAF request IDs are preserved');
  const timestamps = [0, 50, ...Array.from({ length: 241 }, (_, i) => 75 + i * (1000 / 120))];
  for (const now of timestamps) {
    const callbacks = queue;
    queue = [];
    for (const callback of callbacks) callback(now);
    index++;
  }
  return { ...observation(), frames, pacingFrames };
}
const registered = registrationOrderFixture();
assert.equal(
  independentSegments(registered.frames)[0].passed,
  false,
  'The old observer endpoint alignment reproduces the reported false failure',
);
assert.equal(independentSegments(registered.pacingFrames)[0].passed, true);
assert.equal(
  evaluateCampaign(registered).budget.independent_segments,
  true,
  'The gate must use matching post-player callback endpoints',
);
const independentHalfRate = registrationOrderFixture(true);
assert.equal(evaluateCampaign(independentHalfRate).budget.independent_segments, false);
assert.equal(
  independentHalfRate.pacingFrames[20].now_ms,
  independentHalfRate.pacingFrames[20].player_timestamp_ms * 2,
  'Half-rate injection cannot scale the independent clock',
);

// A paused or loading interval breaks a pacing segment. The first resumed frame
// is retained but excluded until both endpoints are running. Open transition
// spans remain suspended; source observation bounds do not erase inclusive RAFs.
const base = { now_ms: 100, completed_ticks: 6, measured: true, running: true, saving: false };
const suspended = postPlayerPacingFrame(base, { ...base, now_ms: 110 }, [{ start_ms: 105 }]);
assert.equal(suspended.active, false);
assert.equal(suspended.suspended, true);
const paused = postPlayerPacingFrame(base, { ...base, now_ms: 130, running: false }, []);
assert.equal(paused.active, false);
const resumed = postPlayerPacingFrame(paused, { ...base, now_ms: 170 }, []);
assert.equal(resumed.active, false);
assert.equal(postPlayerPacingFrame(resumed, { ...base, now_ms: 190 }, []).active, true);
assert.equal(postPlayerPacingFrame(base, { ...base, now_ms: 120, saving: true }, []).active, false);
assert.throws(() => postPlayerPacingFrame(base, { ...base, now_ms: 99 }, []), /backward/);
assert.throws(() => postPlayerPacingFrame(base, { ...base, now_ms: NaN }, []), /nonfinite/);
for (const patch of [{ pacingFrames: [] }, { pacingFrameSchema: null }, { pacingFrames: null }]) {
  assert.equal(
    evaluateCampaign({ ...observation(), ...patch }).budget.independent_segments,
    false,
    'Missing current-schema pacing data must never fall back to observer endpoints',
  );
}
console.log(
  'Campaign performance gate: registration order, irregular boundary catch-up, lifecycle endpoints, half-rate, foreground freeze, reset loss, unbalanced ledger and missing evidence controls passed',
);
