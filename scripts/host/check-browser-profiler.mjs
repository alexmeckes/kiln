import assert from 'node:assert/strict';
import {
  BrowserProfiler,
  PresentationClock,
  FixedStepAccounting,
  observeFixedTick,
} from '../../web/player-runtime.js';

const profiler = new BrowserProfiler(3);
profiler.record({ simulation_ms: 100 });
assert.equal(profiler.report().observed_frames, 0, 'Disabled observation stores nothing');
profiler.setEnabled(true);
for (const value of [1, 2, 3, 4, 5])
  profiler.record({ simulation_ms: value, steps: 1, submissions: 1 });
let report = profiler.report({ samples: true });
assert.deepEqual(
  report.samples.map((sample) => sample.simulation_ms),
  [3, 4, 5],
);
assert.equal(report.series.simulation_ms.p50_ms, 4);
assert.equal(report.series.simulation_ms.p95_ms, 5);
assert.equal(report.steps, 5);
assert.equal(report.series.simulation_ms.observed, 5);
assert.equal(report.series.simulation_ms.cumulative_total_ms, 15);
assert.equal(report.series.simulation_ms.cumulative_mean_ms, 3);
assert.equal(report.series.simulation_ms.cumulative_max_ms, 5);
report.samples[0].simulation_ms = 900;
assert.equal(
  profiler.report().series.simulation_ms.p50_ms,
  4,
  'Returned samples cannot change retained evidence',
);
assert.equal(
  'samples' in profiler.report(),
  false,
  'Default observation is bounded summaries only',
);
profiler.record({ simulation_ms: NaN });
profiler.record({ render_submit_ms: -1 });
assert.equal(profiler.report().invalid_samples, 2);
assert.equal(profiler.report().observed_frames, 5);
profiler.reset();
assert.equal(profiler.enabled, true);
assert.equal(profiler.report().series.simulation_ms.p95_ms, null);
assert.throws(() => new BrowserProfiler(0));
assert.throws(() => new BrowserProfiler(7201));

let snaps = 0;
const original = { snap_render_interpolation: () => snaps++ };
const replacement = { snap_render_interpolation: () => snaps++ };
const clock = new PresentationClock();
assert.equal(clock.sample(original, 1 / 120, true), 0.5);
assert.equal(snaps, 1);
clock.sample(original, 1 / 240, true);
assert.equal(snaps, 1, 'Steady RAF does not erase the fixed-tick bracket');
assert.equal(
  clock.sample(original, 0, false),
  1,
  'Paused/loading state displays exact current pose',
);
assert.equal(snaps, 2);
clock.sample(original, 0, false);
assert.equal(snaps, 2);
clock.sample(original, 0, true);
assert.equal(snaps, 3, 'Resume snaps before reusing a previous bracket');
clock.sample(replacement, 0, true);
assert.equal(snaps, 4, 'World/runtime ownership change snaps');
assert.equal(clock.sample(replacement, NaN, true), 1);
assert.equal(clock.sample(replacement, 2, true), 1);
assert.equal(clock.sample(replacement, -1, true), 0);
console.log('Browser profiling windows and interpolation lifecycle boundaries passed');

const accounting = new FixedStepAccounting();
accounting.admit(0.12, 0.1);
for (let index = 0; index < 5; index++) accounting.consume();
accounting.discard(0.1 - 5 / 60, 'transition');
accounting.exclude(0.8);
accounting.admit(0.01, 0.01);
accounting.discard(0.01, 'pause');
accounting.admit(0.02, 0.02);
accounting.consume();
const clockReport = accounting.report(0.02 - 1 / 60);
assert(Math.abs(clockReport.reconciliation_error_seconds) < 1e-15);
assert(Math.abs(clockReport.clamp_discarded_seconds - 0.02) < 1e-15);
assert.equal(clockReport.simulated_ticks, 6);
assert.equal(clockReport.excluded_wall_seconds, 0.8);
assert.equal(clockReport.reset_count, 2);
assert.equal(clockReport.reset_reasons.transition.count, 1);
clockReport.reset_reasons.pause.count = 999;
assert.equal(accounting.report(0).reset_reasons.pause.count, 1);
console.log(
  'Fixed-step clock reconciles transition/pause debt separately from clamp and excluded wall time',
);

let authoritativeTick = 0;
let consumedTicks = 0;
const clockSimulation = { current_tick: () => authoritativeTick };
assert.throws(() =>
  observeFixedTick(
    clockSimulation,
    () => {
      throw new Error('Admission');
    },
    () => consumedTicks++,
  ),
);
assert.equal(consumedTicks, 0);
assert.throws(() =>
  observeFixedTick(
    clockSimulation,
    () => {
      authoritativeTick++;
      throw new Error('Preparation');
    },
    () => consumedTicks++,
  ),
);
assert.equal(
  consumedTicks,
  1,
  'A preparation error after the fixed tick must still consume clock debt',
);
observeFixedTick(
  clockSimulation,
  () => authoritativeTick++,
  () => consumedTicks++,
);
assert.equal(consumedTicks, 2);

const lifecycle = new BrowserProfiler(2);
lifecycle.setEnabled(true);
assert.equal(
  lifecycle.span('load.construct', () => 7),
  7,
);
await lifecycle.spanAsync('load.assets', async () => 9);
assert.throws(
  () =>
    lifecycle.span('load.restore', () => {
      throw new Error('Invalid save');
    }),
  /Invalid save/,
);
for (let index = 0; index < 5; index++) lifecycle.recordSpan('load.construct', index, false);
const lifecycleReport = lifecycle.report();
assert.equal(lifecycleReport.lifecycle['load.construct'].observed, 6);
assert.equal(lifecycleReport.lifecycle['load.construct'].retained, 2);
assert.equal(lifecycleReport.lifecycle['load.restore'].failures, 1);
for (let index = 0; index < 100; index++) lifecycle.recordSpan(`bounded.${index}`, 1, false);
assert.equal(Object.keys(lifecycle.report().lifecycle).length, 64);
assert.equal(lifecycle.report().dropped_lifecycle_spans, 39);

let releaseSpan;
const pendingSpan = lifecycle.spanAsync(
  'awaiting.reset',
  () =>
    new Promise((done) => {
      releaseSpan = done;
    }),
);
lifecycle.reset();
releaseSpan();
await pendingSpan;
assert.equal('awaiting.reset' in lifecycle.report().lifecycle, false);
assert.equal(lifecycle.report().discarded_cross_boundary_spans, 1);
const disabledSpan = lifecycle.spanAsync(
  'awaiting.disable',
  () =>
    new Promise((done) => {
      releaseSpan = done;
    }),
);
lifecycle.setEnabled(false);
releaseSpan();
await disabledSpan;
assert.equal('awaiting.disable' in lifecycle.report().lifecycle, false);
assert.equal(lifecycle.report().discarded_cross_boundary_spans, 2);

const pausedLedger = new FixedStepAccounting();
pausedLedger.admit(1 / 60, 1 / 60);
observeFixedTick(
  { current_tick: () => 4 },
  () => {},
  () => pausedLedger.consume(true),
  true,
);
assert.equal(pausedLedger.report(0).simulated_ticks, 0);
assert.equal(pausedLedger.report(0).paused_domain_samples, 1);
assert.equal(pausedLedger.report(0).reconciliation_error_seconds, 0);
