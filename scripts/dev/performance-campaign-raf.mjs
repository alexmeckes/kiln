// Probe-only observation. The player still requests and owns every callback.
// Keep the native timestamp independent of the timestamp supplied to a deliberate
// half-rate negative control, and sample completed ticks only after the callback.
export function observePlayerRAF(requestFrame, afterCallback, timestampForPlayer = (now) => now) {
  return (callback) =>
    requestFrame((nativeTimestamp) => {
      const playerTimestamp = timestampForPlayer(nativeTimestamp);
      try {
        return callback(playerTimestamp);
      } finally {
        afterCallback(nativeTimestamp, playerTimestamp);
      }
    });
}

export function postPlayerPacingFrame(previous, current, spans) {
  const interval = previous ? current.now_ms - previous.now_ms : 0;
  if (!Number.isFinite(interval) || interval < 0)
    throw new Error('Independent player RAF clock is nonfinite or moved backward');
  const suspended =
    Boolean(previous) &&
    spans.some(
      (span) => span.start_ms < current.now_ms && (span.end_ms ?? current.now_ms) > previous.now_ms,
    );
  return {
    ...current,
    interval_ms: interval,
    active: Boolean(
      previous &&
      current.measured &&
      current.running &&
      previous.running &&
      !current.saving &&
      !suspended,
    ),
    suspended,
  };
}
