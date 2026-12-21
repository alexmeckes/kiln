import { distribution } from '../browser/performance-browser.mjs';

export function clockDelta(before, after) {
  if (!before || !after) return null;
  const keys = [
    'wall_accepted_seconds',
    'simulated_ticks',
    'consumed_seconds',
    'clamp_discarded_seconds',
    'overload_discarded_seconds',
    'reset_discarded_seconds',
    'excluded_wall_seconds',
    'reset_count',
  ];
  return Object.fromEntries(keys.map((key) => [key, after[key] - before[key]]));
}

export function clockConservation(clock) {
  if (!clock) return null;
  const residual =
    clock.wall_accepted_seconds -
    clock.consumed_seconds -
    clock.accumulator_seconds -
    clock.overload_discarded_seconds -
    clock.reset_discarded_seconds;
  return {
    residual_seconds: residual,
    reported_residual_seconds: clock.reconciliation_error_seconds,
    // This is floating-point reconciliation tolerance, not allowed time loss.
    passed:
      Number.isFinite(residual) &&
      Number.isFinite(clock.reconciliation_error_seconds) &&
      Math.abs(residual) <= 1e-6 &&
      Math.abs(clock.reconciliation_error_seconds) <= 1e-6,
  };
}

export function independentSegments(frames) {
  const segments = [];
  let segment = null;
  function finish() {
    if (segment && segment.elapsed_ms >= 1000) {
      segment.observed_ticks = segment.end_ticks - segment.start_ticks;
      segment.expected_ticks = segment.elapsed_ms * 0.06;
      segment.error_ticks = segment.observed_ticks - segment.expected_ticks;
      segment.passed = Math.abs(segment.error_ticks) <= 2;
      segments.push(segment);
    }
    segment = null;
  }
  for (let index = 1; index < frames.length; index++) {
    const frame = frames[index];
    if (!frame.active) {
      finish();
      continue;
    }
    segment ??= {
      first_frame: index,
      last_frame: index,
      elapsed_ms: 0,
      start_ticks: frames[index - 1].completed_ticks,
      end_ticks: frame.completed_ticks,
    };
    segment.last_frame = index;
    segment.elapsed_ms += frame.interval_ms;
    segment.end_ticks = frame.completed_ticks;
  }
  finish();
  return segments;
}

export function evaluateCampaign(observation) {
  const active = observation.frames.filter((frame) => frame.active);
  const inclusive = observation.frames.filter((frame) => frame.measured);
  const timing = {
    active: distribution(active.map((frame) => frame.interval_ms)),
    inclusive: distribution(inclusive.map((frame) => frame.interval_ms)),
  };
  const lateFraction = active.filter((frame) => frame.interval_ms > 33.4).length / active.length;
  const clock = clockDelta(observation.clockStart?.clock, observation.clockEnd?.clock);
  const observedTicks =
    observation.clockEnd && observation.clockStart
      ? observation.clockEnd.completed_ticks - observation.clockStart.completed_ticks
      : null;
  const progressError = clock ? observedTicks - clock.wall_accepted_seconds * 60 : null;
  const independentExpectedTicks = active.reduce((sum, frame) => sum + frame.interval_ms, 0) * 0.06;
  const independentError = observedTicks === null ? null : observedTicks - independentExpectedTicks;
  const discarded = clock
    ? clock.clamp_discarded_seconds +
      clock.overload_discarded_seconds +
      clock.reset_discarded_seconds
    : null;
  // Observer RAF callbacks can precede the player in the same browser frame.
  // Their timestamps cannot label already-completed player work. Require the
  // explicitly paired post-callback evidence; old reports keep their recorded
  // verdicts, but this current evaluator never falls back to the old endpoints.
  const pacingEvidence =
    observation.pacingFrameSchema === 'post-player-raf-v1' &&
    Array.isArray(observation.pacingFrames) &&
    observation.pacingFrames.length > 1;
  const segments = independentSegments(pacingEvidence ? observation.pacingFrames : []);
  const conservation = {
    start: clockConservation(observation.clockStart?.clock),
    end: clockConservation(observation.clockEnd?.clock),
  };
  const budget = {
    p95: timing.active.p95 !== null && timing.active.p95 <= 17,
    active_stalls: timing.active.max !== null && timing.active.max < 100,
    inclusive_stalls: timing.inclusive.max !== null && timing.inclusive.max < 100,
    pacing: lateFraction < 0.01,
    discarded: discarded === null ? null : Math.abs(discarded) < 1e-9,
    progress: progressError === null ? null : Math.abs(progressError) <= 2,
    independent_segments: segments.length > 0 && segments.every((segment) => segment.passed),
    clock_matches_actual_steps: clock === null ? null : clock.simulated_ticks === observedTicks,
    clock_conservation: conservation.start?.passed === true && conservation.end?.passed === true,
  };
  return {
    timing,
    fraction_active_over_33_4_ms: lateFraction,
    clock: {
      delta: clock,
      observed_ticks: observedTicks,
      progress_error_ticks: progressError,
      independent_expected_ticks: independentExpectedTicks,
      global_boundary_proxy_error_ticks: independentError,
      global_boundary_proxy_scope:
        'Diagnostic only: whole-frame exclusions do not allocate initiating transition ticks.',
      independent_segments: segments,
      independent_pacing_evidence: {
        schema: observation.pacingFrameSchema ?? null,
        complete: pacingEvidence,
        frame_count: pacingEvidence ? observation.pacingFrames.length : 0,
        scope:
          'Post-player callback tick endpoints and independent native RAF timestamps. No fallback to earlier observer-frame alignment.',
      },
      conservation,
      total_discarded_seconds: discarded,
    },
    budget,
    // Inclusive stalls are shown independently: declared load/save suspensions
    // are allowed outside the active-frame gate but never disappear from evidence.
    active_budget_passed: [
      'p95',
      'active_stalls',
      'pacing',
      'discarded',
      'progress',
      'clock_matches_actual_steps',
      'clock_conservation',
      'independent_segments',
    ].every((key) => budget[key] === true),
  };
}
