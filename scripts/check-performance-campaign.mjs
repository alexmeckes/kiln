// Negative controls for the accounting gate; independent of a browser or game.
import assert from 'node:assert/strict';
import { evaluateCampaign } from './performance-campaign-metrics.mjs';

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
console.log(
  'Campaign performance gate: normal, half-rate, foreground freeze, reset loss, unbalanced ledger and missing accounting controls passed',
);
