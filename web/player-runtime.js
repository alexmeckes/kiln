import { prepareMeasuredUiFonts } from './game-host-ui.js';

// Runtime-only helpers shared by the exported player and evidence capture.
// No project service, source editing or Studio modules are imported here.
export async function loadRenderAssets(
  renderer,
  simulation,
  assetUrl = (id) => `./assets/${id}`,
  options = {},
) {
  const checkCurrent = () => {
    if (options.signal?.aborted || (options.isCurrent && !options.isCurrent()))
      throw new DOMException('The runtime installation was superseded', 'AbortError');
  };
  checkCurrent();
  await prepareMeasuredUiFonts(simulation, options);
  checkCurrent();
  // Programs declare texture dependencies. Resolve textures only after program
  // admission so an exported material never relies on an unrelated cache entry.
  const groups = [
    ['missing_assets', 'import_glb', 'mesh'],
    ['missing_material_programs', 'import_material_program', 'material_program'],
    ['missing_textures', 'import_texture', 'texture'],
  ];
  for (const [missing, method, kind] of groups) {
    if (!renderer[missing]) continue;
    for (const id of JSON.parse(renderer[missing](simulation))) {
      if (!/^[0-9a-f]{64}$/.test(id)) throw new Error('Invalid content-addressed render asset');
      checkCurrent();
      const bytes = await loadAssetBytes(id, assetUrl(id), options.signal);
      checkCurrent();
      const metadata = JSON.parse((await renderer[method](id, new Uint8Array(bytes))) || '{}');
      checkCurrent();
      options.onImport?.({
        id,
        kind,
        metadata,
        bytes: bytes.byteLength,
      });
    }
  }
  if (renderer.prepare_scene_render_pipeline) {
    await renderer.prepare_scene_render_pipeline(simulation);
    checkCurrent();
  }
}

export async function loadAssetBytes(id, url, signal) {
  if (!/^[0-9a-f]{64}$/.test(id)) throw new Error('Invalid content-addressed render asset');
  const response = await fetch(url, { signal });
  if (!response.ok) throw new Error(`Asset ${id.slice(0, 12)} failed to load (${response.status})`);
  const bytes = await readBounded(response, 32 * 1024 * 1024);
  if (!globalThis.crypto?.subtle)
    throw new Error('Asset integrity verification requires HTTPS or localhost');
  const hash = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes));
  const actual = Array.from(hash, (byte) => byte.toString(16).padStart(2, '0')).join('');
  if (actual !== id) throw new Error(`Asset ${id.slice(0, 12)} failed its SHA256 integrity check`);
  return bytes;
}

// The export manifest pins the complete world read set. Content hashes provide
// package coherence, not authenticity against a party replacing both files.
export async function verifyWorldPayload(bytes, manifest) {
  const entries = manifest.payloads?.filter((entry) => entry.path === 'world.json');
  if (
    manifest.entry_kind !== 'world' ||
    manifest.entry_world !== 'world.json' ||
    entries?.length !== 1 ||
    !/^[0-9a-f]{64}$/.test(entries[0].sha256) ||
    entries[0].bytes !== bytes.byteLength ||
    !/^[0-9a-f]{64}$/.test(manifest.world_revision)
  )
    throw new Error('World export manifest has an invalid payload identity');
  const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes));
  const actual = Array.from(digest, (byte) => byte.toString(16).padStart(2, '0')).join('');
  if (actual !== entries[0].sha256)
    throw new Error('World payload failed its SHA256 integrity check');
}

export function verifyWorldIdentity(simulation, manifest) {
  if (manifest.entry_kind !== 'world') return;
  const status = sessionStatus(simulation);
  if (
    !simulation.is_world() ||
    status.world_id !== manifest.world_id ||
    status.world_revision !== manifest.world_revision
  )
    throw new Error('World runtime identity differs from the exported manifest');
}

// Host epochs are deliberately outside saves/checkpoints. They invalidate browser
// work after replacement even when a loaded campaign restores older Rust epochs.
export class RuntimeGeneration {
  constructor() {
    this.generation = 0;
    this.controller = null;
  }
  invalidate() {
    this.controller?.abort();
    this.controller = null;
    this.generation++;
  }
  begin(owner) {
    this.invalidate();
    const generation = this.generation;
    const controller = new AbortController();
    this.controller = controller;
    return {
      owner,
      generation,
      signal: controller.signal,
      isCurrent: () => this.generation === generation && !controller.signal.aborted,
    };
  }
}

export function sessionStatus(simulation) {
  return simulation?.session_status_json
    ? JSON.parse(simulation.session_status_json())
    : { phase: 'active', epoch: 0, pending: null, failure: null };
}

export function recoverableTransition(status) {
  return (
    status.phase === 'failed' &&
    !['session_step', 'session_context', 'world_mutated'].includes(status.failure?.code)
  );
}

export function retainRenderAssets(renderer, simulations) {
  if (!renderer?.render_asset_ids || !renderer?.retain_render_assets) return;
  const meshes = new Set(),
    textures = new Set(),
    programs = new Set();
  for (const simulation of simulations.filter(Boolean)) {
    const references = JSON.parse(renderer.render_asset_ids(simulation));
    references.meshes.forEach((id) => meshes.add(id));
    references.textures.forEach((id) => textures.add(id));
    (references.programs || []).forEach((id) => programs.add(id));
  }
  renderer.retain_render_assets(
    JSON.stringify({ meshes: [...meshes], textures: [...textures], programs: [...programs] }),
  );
}

// Admission is synchronous once bytes are available. draw() validates bindings
// and submits work; it does not prove eventual GPU completion or screen display.
export async function admitPreparedScene({
  owner,
  renderer,
  token,
  assetUrl,
  retained = [],
  onImport,
  onActivated,
  submit = (candidate) => renderer.draw(candidate),
}) {
  const status = sessionStatus(owner);
  if (status.phase !== 'prepared') return false;
  let candidate = owner.take_prepared(status.epoch);
  try {
    retainRenderAssets(renderer, [owner, candidate, ...retained]);
    await loadRenderAssets(renderer, candidate, assetUrl, { ...token, onImport });
    if (!token.isCurrent()) throw new DOMException('Superseded transition', 'AbortError');
    configureGameCamera(renderer, candidate);
    submit(candidate);
    // wasm-bindgen consumes candidate here, including when Rust rejects its ticket.
    const consumed = candidate;
    candidate = null;
    owner.activate_prepared(consumed);
  } catch (error) {
    candidate?.free();
    if (token.isCurrent()) {
      owner.cancel_transition(status.epoch);
      configureGameCamera(renderer, owner);
      retainRenderAssets(renderer, [owner, ...retained]);
    }
    throw error;
  }
  // The Rust commit is irreversible here. Cleanup/device errors must never cancel
  // the old ticket or report that the prior world was retained.
  try {
    onActivated?.();
    retainRenderAssets(renderer, [owner, ...retained]);
  } catch (error) {
    error.transitionCommitted = true;
    throw error;
  }
  return true;
}

export function resizeRenderer(canvas, renderer, pixelRatio = Math.min(devicePixelRatio || 1, 2)) {
  const bounds = canvas.getBoundingClientRect();
  const maximum = JSON.parse(renderer.capabilities_json()).max_texture_dimension || 8192;
  const width = Math.min(maximum, Math.max(1, Math.round(bounds.width * pixelRatio)));
  const height = Math.min(maximum, Math.max(1, Math.round(bounds.height * pixelRatio)));
  if (canvas.width !== width || canvas.height !== height) {
    canvas.width = width;
    canvas.height = height;
    renderer.resize(width, height);
  }
}

export function configureGameCamera(renderer, simulation) {
  simulation.set_render_interpolation?.(true);
  renderer.set_grid(false);
  renderer.set_gizmos(false);
  renderer.select('');
  // The renderer chooses flat XY framing for sprite/tilemap-only scenes.
  renderer.frame_scene(simulation);
}

export async function readBounded(response, maximum) {
  if (Number(response.headers.get('content-length')) > maximum)
    throw new Error('Runtime asset exceeds its byte limit');
  if (!response.body) throw new Error('Runtime asset has no response body');
  const reader = response.body.getReader();
  const chunks = [];
  let length = 0;
  try {
    while (true) {
      const { done, value } = await reader.read();
      if (done) break;
      length += value.byteLength;
      if (length > maximum) throw new Error('Runtime asset exceeds its byte limit');
      chunks.push(value);
    }
  } catch (error) {
    await reader.cancel().catch(() => {});
    throw error;
  }
  const result = new Uint8Array(length);
  let offset = 0;
  for (const chunk of chunks) {
    result.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return result.buffer;
}

// Presentation clock
// ------------------
// A visual clock is separate from simulation time. Pause/loading/visibility and
// owner changes snap once; resuming cannot briefly rewind into an old bracket.
export class PresentationClock {
  constructor() {
    this.owner = null;
    this.active = false;
    this.lastAlpha = 1;
    this.boundarySnaps = 0;
  }
  sample(owner, accumulatorSeconds, active) {
    active = Boolean(active);
    if (owner !== this.owner || active !== this.active) {
      owner?.snap_render_interpolation?.();
      this.owner = owner;
      this.active = active;
      this.boundarySnaps++;
    }
    this.lastAlpha =
      active && Number.isFinite(accumulatorSeconds)
        ? Math.max(0, Math.min(accumulatorSeconds * 60, 1))
        : 1;
    return this.lastAlpha;
  }
  status() {
    return { enabled: this.active, alpha: this.lastAlpha, boundary_snaps: this.boundarySnaps };
  }
}

// Bounded timing observations
// ---------------------------
const FRAME_TIMINGS = Object.freeze([
  'interval_ms',
  'simulation_ms',
  'host_query_ms',
  'host_update_ms',
  'camera_ms',
  'render_submit_ms',
  'total_cpu_ms',
]);

// Bounded CPU observations. Quantiles summarize the retained window, not a
// whole-session latency distribution. This never reports GPU/physical-present time.
export class BrowserProfiler {
  constructor(capacity = 240) {
    if (!Number.isInteger(capacity) || capacity < 1 || capacity > 7200)
      throw new Error('Profiler capacity requires 1..7200 frames');
    this.capacity = capacity;
    this.enabled = false;
    this.reset();
  }
  setEnabled(enabled) {
    if (this.enabled !== Boolean(enabled)) this.generation++;
    this.enabled = Boolean(enabled);
  }
  reset() {
    this.generation = (this.generation ?? 0) + 1;
    this.crossBoundarySpans = 0;
    this.frames = [];
    this.cursor = 0;
    this.observed = 0;
    this.invalid = 0;
    this.steps = 0;
    this.submissions = 0;
    this.droppedSeconds = 0;
    this.cumulative = {};
    this.lifecycle = new Map();
    this.droppedSpans = 0;
  }
  record(frame) {
    if (!this.enabled) return;
    const keys = FRAME_TIMINGS;
    const sample = {};
    for (const key of keys) {
      const value = frame[key] ?? 0;
      if (!Number.isFinite(value) || value < 0) {
        this.invalid++;
        return;
      }
      sample[key] = value;
    }
    for (const key of ['steps', 'submissions', 'dropped_seconds']) {
      const value = frame[key] ?? 0;
      if (!Number.isFinite(value) || value < 0) {
        this.invalid++;
        return;
      }
      sample[key] = value;
    }
    this.observed++;
    for (const key of keys) {
      const summary = (this.cumulative[key] ??= { total_ms: 0, max_ms: 0 });
      summary.total_ms += sample[key];
      summary.max_ms = Math.max(summary.max_ms, sample[key]);
    }
    this.steps += sample.steps;
    this.submissions += sample.submissions;
    this.droppedSeconds += sample.dropped_seconds;
    if (this.frames.length < this.capacity) this.frames.push(sample);
    else {
      this.frames[this.cursor] = sample;
      this.cursor = (this.cursor + 1) % this.capacity;
    }
  }
  recordSpan(name, milliseconds, failed) {
    if (!Number.isFinite(milliseconds) || milliseconds < 0) {
      this.invalid++;
      return;
    }
    if (
      typeof name !== 'string' ||
      name.length > 192 ||
      (!this.lifecycle.has(name) && this.lifecycle.size >= 64)
    ) {
      this.droppedSpans++;
      return;
    }
    if (!this.lifecycle.has(name))
      this.lifecycle.set(name, {
        observed: 0,
        failures: 0,
        total_ms: 0,
        max_ms: 0,
        values: [],
        cursor: 0,
      });
    const series = this.lifecycle.get(name);
    series.observed++;
    series.failures += Number(failed);
    series.total_ms += milliseconds;
    series.max_ms = Math.max(series.max_ms, milliseconds);
    if (series.values.length < this.capacity) series.values.push(milliseconds);
    else {
      series.values[series.cursor] = milliseconds;
      series.cursor = (series.cursor + 1) % this.capacity;
    }
  }
  span(name, operation) {
    if (!this.enabled) return operation();
    const started = performance.now();
    const generation = this.generation;
    let failed = true;
    try {
      const result = operation();
      failed = false;
      return result;
    } finally {
      if (this.enabled && generation === this.generation)
        this.recordSpan(name, performance.now() - started, failed);
      else this.crossBoundarySpans++;
    }
  }
  async spanAsync(name, operation) {
    if (!this.enabled) return operation();
    const started = performance.now();
    const generation = this.generation;
    let failed = true;
    try {
      const result = await operation();
      failed = false;
      return result;
    } finally {
      if (this.enabled && generation === this.generation)
        this.recordSpan(name, performance.now() - started, failed);
      else this.crossBoundarySpans++;
    }
  }
  report({ samples = false } = {}) {
    const ordered =
      this.frames.length === this.capacity
        ? [...this.frames.slice(this.cursor), ...this.frames.slice(0, this.cursor)]
        : this.frames;
    const lifecycle = Object.fromEntries(
      [...this.lifecycle].map(([name, entry]) => {
        const sorted = [...entry.values].sort((a, b) => a - b);
        return [
          name,
          {
            observed: entry.observed,
            failures: entry.failures,
            retained: sorted.length,
            cumulative_total_ms: entry.total_ms,
            cumulative_mean_ms: entry.total_ms / entry.observed,
            cumulative_max_ms: entry.max_ms,
            p50_ms: sorted[Math.ceil(sorted.length * 0.5) - 1],
            p95_ms: sorted[Math.ceil(sorted.length * 0.95) - 1],
          },
        ];
      }),
    );
    const series = {};
    for (const key of FRAME_TIMINGS) {
      const values = ordered.map((sample) => sample[key]).sort((a, b) => a - b);
      const at = (fraction) => values[Math.max(0, Math.ceil(values.length * fraction) - 1)] ?? null;
      series[key] = {
        observed: this.observed,
        retained: values.length,
        cumulative_total_ms: this.cumulative[key]?.total_ms ?? 0,
        cumulative_mean_ms: this.observed ? this.cumulative[key].total_ms / this.observed : null,
        cumulative_max_ms: this.cumulative[key]?.max_ms ?? null,
        mean_ms: values.length ? values.reduce((a, b) => a + b, 0) / values.length : null,
        p50_ms: at(0.5),
        p95_ms: at(0.95),
        max_ms: values.at(-1) ?? null,
      };
    }
    return {
      enabled: this.enabled,
      observation_generation: this.generation,
      discarded_cross_boundary_spans: this.crossBoundarySpans,
      aggregate_scope:
        'Host frames and lifecycle spans across runtime installs since reset; spans crossing reset or enable boundaries are excluded',
      sample_capacity: this.capacity,
      observed_frames: this.observed,
      invalid_samples: this.invalid,
      lifecycle,
      lifecycle_series_capacity: 64,
      lifecycle_scope:
        'Synchronous spans are elapsed around CPU work including preemption; async asset/storage spans are wall elapsed and may overlap RAF work',
      dropped_lifecycle_spans: this.droppedSpans,
      steps: this.steps,
      submissions: this.submissions,
      dropped_seconds: this.droppedSeconds,
      quantiles: 'nearest-rank over retained frames',
      cumulative_scope:
        'All valid enabled frames since reset; quantiles and unprefixed mean/max describe retained window',
      scope:
        'Monotonic elapsed around CPU work/submission, including preemption; not process CPU accounting, GPU duration or physical presentation',
      series,
      ...(samples ? { samples: ordered.map((sample) => ({ ...sample })) } : {}),
    };
  }
}

// Fixed-step clock accounting
// ---------------------------
// Host clock ledger. It observes the same accumulator operations as the fixed
// step loop; no simulation state or wall time enters an authoritative snapshot.
export class FixedStepAccounting {
  constructor() {
    this.accepted = 0;
    this.ticks = 0;
    this.clamped = 0;
    this.overloaded = 0;
    this.resetDiscarded = 0;
    this.excluded = 0;
    this.resets = 0;
    this.reasons = {};
  }
  admit(elapsedSeconds, acceptedSeconds) {
    this.accepted += Math.max(0, acceptedSeconds);
    this.clamped += Math.max(0, elapsedSeconds - acceptedSeconds);
  }
  consume() {
    this.ticks++;
  }
  exclude(seconds) {
    this.excluded += Math.max(0, seconds);
  }
  discard(seconds, reason, boundary = true) {
    seconds = Math.max(0, seconds);
    const allowed = [
      'pause',
      'visibility',
      'transition',
      'load',
      'runtime',
      'stop',
      'fault',
      'inactive',
      'assets',
      'overload',
    ];
    if (!allowed.includes(reason)) reason = 'runtime';
    if (reason === 'overload') this.overloaded += seconds;
    else this.resetDiscarded += seconds;
    if (boundary || seconds > 0) {
      this.resets++;
      const record = (this.reasons[reason] ??= { count: 0, discarded_seconds: 0 });
      record.count++;
      record.discarded_seconds += seconds;
    }
  }
  report(accumulatorSeconds) {
    const consumed = this.ticks / 60;
    const remainder = Math.max(0, accumulatorSeconds);
    return {
      scope: 'RAF fixed-step loop only; direct tool/manual steps are excluded',
      wall_accepted_seconds: this.accepted,
      simulated_ticks: this.ticks,
      consumed_seconds: consumed,
      accumulator_seconds: remainder,
      clamp_discarded_seconds: this.clamped,
      overload_discarded_seconds: this.overloaded,
      reset_discarded_seconds: this.resetDiscarded,
      excluded_wall_seconds: this.excluded,
      reset_count: this.resets,
      reset_reasons: Object.fromEntries(
        Object.entries(this.reasons).map(([key, value]) => [key, { ...value }]),
      ),
      reconciliation_error_seconds:
        this.accepted - consumed - remainder - this.overloaded - this.resetDiscarded,
    };
  }
}

// Session preparation can fail after the authoritative fixed tick succeeded.
// Account that tick even when action_step throws; validation-only failures consume none.
export function observeFixedTick(simulation, step, consumed) {
  const before = simulation.current_tick?.();
  let succeeded = false;
  try {
    const result = step();
    succeeded = true;
    return result;
  } finally {
    const after = simulation.current_tick?.();
    if (
      Number.isSafeInteger(before) && Number.isSafeInteger(after) ? after === before + 1 : succeeded
    )
      consumed();
  }
}
