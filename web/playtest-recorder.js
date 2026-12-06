// Device-side evidence only. Recording never drives simulation or owns saves.
export const PLAYTEST_LIMITS = Object.freeze({ frames: 3600, pauses: 256, bytes: 8 * 1024 * 1024 });
const bytes = (value) => new TextEncoder().encode(JSON.stringify(value)).length;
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
    // Reserve space for the final snapshot and screenshot. Assets remain hash references.
    if (bytes(tape) > this.limits.bytes / 2)
      throw new Error('Initial playtest state exceeds the recording budget.');
    this.owner = simulation;
    this.tape = tape;
    this.used = bytes(tape);
    this.active = true;
    this.onStatus('Recording — report the moment when you see an issue.');
  }
  stop(reason = 'stopped') {
    this.active = false;
    if (this.tape) this.tape.stop_reason = reason;
    this.onStatus(`Recording stopped: ${reason}`);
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
      (this.tape.actions.length >= this.limits.frames ||
        this.used + bytes(input) + 200 > this.limits.bytes / 2)
    )
      this.stop('input budget reached; recorded prefix retained');
    const frame = this.active && recording ? copy(input) : null;
    const started = performance.now();
    try {
      simulation.action_step(1, JSON.stringify(input));
    } catch (error) {
      if (frame)
        this.tape.failure = {
          input: frame,
          boundary: this.tape.actions.length,
          error: String(error).slice(0, 300),
        };
      if (this.active) this.stop(`runtime step failed: ${String(error).slice(0, 300)}`);
      throw error;
    }
    const elapsed = performance.now() - started;
    if (frame)
      this.guard(() => {
        const snapshot = stateOf(simulation);
        if (bytes(snapshot) > this.limits.bytes / 4) {
          this.stop('snapshot budget reached; recorded prefix retained');
          return;
        }
        this.tape.actions.push(frame);
        this.tape.hashes.push(snapshot.state_hash);
        this.tape.timings_ms.push(elapsed);
        this.tape.final_snapshot = snapshot;
        this.used += bytes(frame) + 200;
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
        this.tape.pauses.push({ at: this.tape.actions.length, paused });
        this.tape.hashes[this.tape.actions.length] = snapshot.state_hash;
        this.tape.final_snapshot = snapshot;
      });
  }
  capture(note = '', presentation = {}) {
    if (!this.tape) throw new Error('Start a recording first.');
    const bundle = {
      ...copy(this.tape),
      note: String(note).slice(0, 2000),
      presentation: copy(presentation),
    };
    if (bytes(bundle) > this.limits.bytes) throw new Error('Capture exceeds the 8 MiB budget.');
    return bundle;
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
