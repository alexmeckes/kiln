// Expand authoring shorthand only. Rust owns physical-to-logical mapping and
// validates registered actions and device bounds on every replayed runtime.
import assert from 'node:assert/strict';

export function expandScenarioInputs(request, { worker = false } = {}) {
  assert(request.platform == null, 'Replay the resolved_request from engine scenario');
  const device = request.device_inputs != null;
  assert(!device || !request.actions?.length, 'Device inputs replace logical actions');
  assert(!device || !request.playtest, 'Playtests contain logical input');
  const source = device ? request.device_inputs : (request.actions ?? []);
  const frames = [];
  let bytes = 0;
  for (const authored of source) {
    // Worker envelopes already contain admitted, fully expanded raw samples.
    const hold = worker ? 1 : (authored.hold ?? 1);
    assert(Number.isInteger(hold) && hold >= 1 && hold <= 100000, 'Invalid input hold');
    assert(frames.length + hold <= Math.min(request.ticks, 100000), 'Excess input frames');
    const first = device
      ? worker
        ? authored
        : authored.sample
      : {
          actions: authored.actions,
          ...(authored.messages ? { messages: authored.messages } : {}),
        };
    assert(first && typeof first === 'object' && !Array.isArray(first), 'Expected input sample');
    const held = device
      ? { ...first, mouse_delta: [0, 0], wheel: 0 }
      : { actions: first.actions, messages: [] };
    const firstBytes = Buffer.byteLength(JSON.stringify(first));
    if (device) assert(firstBytes <= 64 * 1024, 'Device sample exceeds 64 KiB');
    bytes += firstBytes + (hold - 1) * Buffer.byteLength(JSON.stringify(held));
    assert(bytes <= 16 * 1024 * 1024, 'Expanded input exceeds 16 MiB');
    frames.push(first);
    for (let index = 1; index < hold; index++) frames.push(held);
  }
  return device ? { device_inputs: frames } : { actions: frames };
}
export function scenarioInputAt(simulation, tape, index) {
  if (tape.device_inputs)
    return JSON.parse(simulation.map_input(JSON.stringify(tape.device_inputs[index] ?? {})));
  return tape.actions[index] ?? { actions: {} };
}
