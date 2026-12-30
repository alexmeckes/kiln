// Only logical, single-scene inputs can be repeated without consulting live state.
// Boundaries are input frames, not simulation ticks (which can stop while paused).
import assert from 'node:assert/strict';

export function planReplayBatches(request, tape, mode = 'batched') {
  assert(['single', 'batched'].includes(mode), 'Invalid replay mode');
  const fallback =
    mode === 'single'
      ? 'single_requested'
      : tape.device_inputs
        ? 'live_device_mapping'
        : request.mode === 'session'
          ? 'world_transition_admission'
          : request.invariants?.length
            ? 'per_boundary_invariants'
            : request.playtest?.hashes
              ? 'per_frame_hashes'
              : request.playtest?.checkpoint
                ? 'checkpoint_tick_budget'
                : null;
  // A checkpoint can start near MAX_TICK. Multi-tick admission reserves its
  // whole tick budget even if pause suppresses ticks; retain one-frame semantics.
  const boundaries = new Set([
    request.checkpoint_at,
    ...(request.ui_observations ?? []).map((row) => row.at),
    ...(request.playtest?.pauses ?? []).map((row) => row.at),
  ]);
  const batches = [];
  let previous;
  for (let frame = 0; frame < request.ticks; frame++) {
    const input = tape.device_inputs ? null : (tape.actions[frame] ?? { actions: {} });
    const json = input === null ? null : JSON.stringify(input);
    // Keep message delivery explicit even when consecutive payloads are equal.
    // Rust clears messages after the first tick of a multi-tick call.
    const repeatable = !fallback && (!input.messages || input.messages.length === 0);
    if (
      repeatable &&
      previous?.repeatable &&
      !boundaries.has(frame) &&
      previous.json === json &&
      previous.ticks < 3600
    ) {
      previous.ticks++;
    } else {
      previous = { frame, ticks: 1, json, repeatable };
      batches.push(previous);
    }
  }
  return { batches, fallback };
}
