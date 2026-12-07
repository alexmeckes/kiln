// Device-side evidence only. Recording never drives simulation or owns saves.
export const PLAYTEST_LIMITS = Object.freeze({ frames: 3600, pauses: 256, bytes: 8 * 1024 * 1024 });
const encoder = new TextEncoder();
const bytes = (value) => encoder.encode(JSON.stringify(value)).length;
const reportReason = 'reported moment';
const noImage = { screenshot: null, screenshot_scope: 'Unavailable: capture byte limit' };
const appendBytes = (array, value) => bytes(value) + (array.length === 0 ? 0 : 1);
const copy = (value) => structuredClone(value);
const stateOf = (simulation) => JSON.parse(simulation.state_json());

// Older pinned publications provide the same digest in the full snapshot.
export function playtestStateHash(simulation) {
  return simulation.state_hash?.() ?? stateOf(simulation).state_hash;
}

export class PlaytestRecorder {
  constructor({ onStatus = () => {}, limits = PLAYTEST_LIMITS } = {}) {
    this.onStatus = onStatus;
    this.limits = limits;
    this.active = false;
    this.tape = null;
  }
  start(simulation, metadata = {}) {
    if (!simulation || simulation.is_world?.())
      throw new Error('Playtest recording currently requires a running single scene.');
    if (simulation.visual_overrides_json && JSON.parse(simulation.visual_overrides_json()).active)
      throw new Error('Revert visual preview overrides before recording.');
    if (simulation.needs_chunk_pages?.())
      throw new Error('Admit scene pages before starting a recording.');
    const snapshot = stateOf(simulation);
    const checkpoint = JSON.parse(simulation.checkpoint_json());
    const tape = {
      format: 'engine-playtest',
      version: 1,
      captured_at: new Date().toISOString(),
      metadata: copy(metadata),
      scene: JSON.parse(simulation.scene_json()),
      initial_snapshot: snapshot,
      final_snapshot: snapshot,
      checkpoint,
      actions: [],
      hashes: [snapshot.state_hash],
      pauses: [],
      timings_ms: [],
      stop_reason: null,
    };
    // Count stable fields once. Include a small no-image report so the last
    // admitted prefix can always be exported, even when a screenshot cannot fit.
    const fixedBytes =
      bytes({
        ...tape,
        final_snapshot: null,
        stop_reason: reportReason,
        note: '',
        presentation: noImage,
      }) - bytes(null);
    const snapshotBytes = bytes(snapshot);
    if (fixedBytes + snapshotBytes > this.limits.bytes)
      throw new Error('Initial playtest state exceeds the recording budget.');
    this.owner = simulation;
    this.tape = tape;
    this.fixedBytes = fixedBytes;
    this.snapshotBytes = snapshotBytes;
    this.active = true;
    this.onStatus('Recording — report the moment when you see an issue.');
  }
  stop(reason = 'stopped') {
    this.active = false;
    if (this.tape) {
      const total = this.fixedBytes + this.snapshotBytes - bytes(reportReason) + bytes(reason);
      this.tape.stop_reason = total <= this.limits.bytes ? reason : 'budget reached';
    }
    this.onStatus(`Recording stopped: ${reason}`);
  }
  // Replace the prior final snapshot; only input, hash, timing and pause arrays grow.
  admitBoundary(snapshot, growth) {
    const snapshotBytes = bytes(snapshot);
    if (this.fixedBytes + growth + snapshotBytes > this.limits.bytes) {
      this.stop('recording byte budget reached; previous boundary retained');
      return false;
    }
    this.fixedBytes += growth;
    this.snapshotBytes = snapshotBytes;
    this.tape.final_snapshot = snapshot;
    return true;
  }
  observe(simulation) {
    if (!this.active) return false;
    if (simulation !== this.owner) {
      this.stop('runtime replaced; previous recording retained');
      return false;
    }
    if (simulation.visual_overrides_json && JSON.parse(simulation.visual_overrides_json()).active) {
      this.stop('visual preview is not recorded; previous recording retained');
      return false;
    }
    if (playtestStateHash(simulation) !== this.tape.hashes.at(-1)) {
      this.stop('state changed outside recorded inputs; previous recording retained');
      return false;
    }
    return true;
  }
  guard(operation) {
    try {
      return operation();
    } catch (error) {
      this.stop(`recorder error: ${String(error?.message || error).slice(0, 300)}`);
      return false;
    }
  }
  step(simulation, input) {
    if (!this.active) return simulation.action_step(1, JSON.stringify(input));
    const recording = this.guard(() => this.observe(simulation));
    if (
      recording &&
      (this.tape.actions.length >= this.limits.frames || bytes(input) > this.limits.bytes)
    )
      this.stop('input budget reached; recorded prefix retained');
    const frame = this.active && recording ? copy(input) : null;
    const started = performance.now();
    try {
      simulation.action_step(1, JSON.stringify(input));
    } catch (error) {
      if (frame) {
        const failure = {
          input: frame,
          boundary: this.tape.actions.length,
          error: String(error).slice(0, 300),
        };
        const fieldBytes = ',"failure":'.length;
        const remaining = this.limits.bytes - this.fixedBytes - this.snapshotBytes - fieldBytes;
        if (bytes(failure) > remaining) failure.error = '';
        const size = bytes(failure);
        if (size <= remaining) {
          this.tape.failure = failure;
          this.fixedBytes += fieldBytes + size;
        } else {
          this.stop('failed input exceeded recording budget; previous boundary retained');
        }
      }
      if (this.active) this.stop(`runtime step failed: ${String(error).slice(0, 300)}`);
      throw error;
    }
    const elapsed = performance.now() - started;
    if (frame)
      this.guard(() => {
        const snapshot = stateOf(simulation);
        const growth =
          appendBytes(this.tape.actions, frame) +
          appendBytes(this.tape.hashes, snapshot.state_hash) +
          appendBytes(this.tape.timings_ms, elapsed);
        if (!this.admitBoundary(snapshot, growth)) return;
        this.tape.actions.push(frame);
        this.tape.hashes.push(snapshot.state_hash);
        this.tape.timings_ms.push(elapsed);
      });
  }
  pause(simulation, paused) {
    const recording = this.guard(() => this.observe(simulation));
    if (recording && this.tape.pauses.length >= this.limits.pauses)
      this.stop('pause-control budget reached; recorded prefix retained');
    simulation.set_player_paused(paused);
    if (recording && this.active)
      this.guard(() => {
        const snapshot = stateOf(simulation);
        const pause = { at: this.tape.actions.length, paused };
        const growth =
          appendBytes(this.tape.pauses, pause) +
          bytes(snapshot.state_hash) -
          bytes(this.tape.hashes[pause.at]);
        if (!this.admitBoundary(snapshot, growth)) return;
        this.tape.pauses.push(pause);
        this.tape.hashes[pause.at] = snapshot.state_hash;
      });
  }
  capture(note = '', presentation = {}) {
    if (!this.tape) throw new Error('Start a recording first.');
    const noteText = String(note).slice(0, 2000);
    // The report panel stamps an active capture with this stop reason before export.
    const envelope = {
      ...this.tape,
      stop_reason: this.tape.stop_reason ?? reportReason,
      note: noteText,
      presentation: null,
    };
    const available = this.limits.bytes - (bytes(envelope) - bytes(null));
    let selected = presentation;
    if (bytes(selected) > available && presentation && Object.hasOwn(presentation, 'screenshot')) {
      selected = { ...presentation, ...noImage, screenshot_matches_recorded_state: false };
      if (bytes(selected) > available) selected = noImage;
    }
    if (bytes(selected) > available)
      throw new Error('Capture exceeds the recording budget; shorten the note or presentation.');
    return copy({ ...this.tape, note: noteText, presentation: selected });
  }
}

export function validateRecording(bundle) {
  if (
    bytes(bundle) > PLAYTEST_LIMITS.bytes ||
    bundle.format !== 'engine-playtest' ||
    bundle.version !== 1
  )
    throw new Error('Unsupported or oversized playtest recording.');
  if (
    !Array.isArray(bundle.actions) ||
    bundle.actions.length > PLAYTEST_LIMITS.frames ||
    !Array.isArray(bundle.hashes) ||
    bundle.hashes.length !== bundle.actions.length + 1 ||
    bundle.hashes.some((h) => !/^[a-f0-9]{64}$/.test(h)) ||
    !Array.isArray(bundle.pauses) ||
    bundle.pauses.length > PLAYTEST_LIMITS.pauses ||
    bundle.pauses.some(
      (p, i) =>
        !Number.isInteger(p.at) ||
        p.at < 0 ||
        p.at > bundle.actions.length ||
        typeof p.paused !== 'boolean' ||
        (i && p.at < bundle.pauses[i - 1].at),
    ) ||
    !bundle.checkpoint ||
    !bundle.scene ||
    !bundle.initial_snapshot ||
    !bundle.final_snapshot
  )
    throw new Error('Malformed playtest tape.');
  if (
    bundle.failure &&
    (bundle.failure.boundary !== bundle.actions.length ||
      !bundle.failure.input ||
      bundle.actions.length >= PLAYTEST_LIMITS.frames)
  )
    throw new Error('Malformed failed input boundary.');
  if (bundle.hashes.at(-1) !== bundle.final_snapshot.state_hash)
    throw new Error('Final recording hash does not match its snapshot.');
}

export function playtestScenario(
  bundle,
  { path, assertions, start = 'checkpoint', exact = false } = {},
) {
  validateRecording(bundle);
  if (!path || typeof path !== 'string') throw new Error('Supply the project-relative scene path.');
  if (!['checkpoint', 'fresh'].includes(start)) throw new Error('Unknown start mode.');
  if (!exact && (!Array.isArray(assertions) || assertions.length < 1 || assertions.length > 128))
    throw new Error('A regression requires explicit expected assertions.');
  if (exact && start !== 'checkpoint')
    throw new Error('Exact replay requires its original checkpoint.');
  return {
    path,
    mode: 'scene',
    ticks: bundle.actions.length + (!exact && bundle.failure ? 1 : 0),
    seed: bundle.checkpoint.seed,
    actions: copy(
      !exact && bundle.failure ? [...bundle.actions, bundle.failure.input] : bundle.actions,
    ),
    checkpoint_at: Math.floor(bundle.actions.length / 2),
    assertions: exact
      ? [{ path: '/state_hash', op: 'eq', value: bundle.hashes.at(-1) }]
      : copy(assertions),
    playtest: {
      ...(start === 'checkpoint' ? { checkpoint: copy(bundle.checkpoint) } : {}),
      ...(exact ? { hashes: copy(bundle.hashes) } : {}),
      pauses: copy(bundle.pauses),
    },
  };
}

export function playtestFailureScenario(bundle, path) {
  if (!bundle.failure) throw new Error('Recording has no failed input.');
  return playtestScenario(bundle, {
    path,
    assertions: [{ path: '/fault', op: 'eq', value: null }],
  });
}
