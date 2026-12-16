// Compare complete JSON state without treating object key insertion order as state.
function equalState(left, right) {
  if (left === right) return true;
  if (!left || !right || typeof left !== 'object' || typeof right !== 'object') return false;
  if (Array.isArray(left) !== Array.isArray(right)) return false;
  const a = Object.keys(left).sort(),
    b = Object.keys(right).sort();
  return (
    a.length === b.length &&
    a.every((key, index) => key === b[index] && equalState(left[key], right[key]))
  );
}

// Shared by Studio and pinned-build capture. No simulation tick is allowed here.
export function verifyDebugFrame(snapshot, frame) {
  const campaign = frame.mode === 'session';
  const tick = campaign ? snapshot.session_tick : snapshot.tick;
  if (
    snapshot.state_hash !== frame.identity.state_hash ||
    tick !== frame.identity.tick ||
    (frame.snapshot && !equalState(snapshot, frame.snapshot)) ||
    (campaign &&
      (!frame.snapshot ||
        snapshot.world_id !== frame.identity.world_id ||
        snapshot.world_revision !== frame.identity.world_revision ||
        snapshot.active_scene !== frame.identity.active_scene ||
        snapshot.active.tick !== frame.identity.local_tick ||
        snapshot.transition_sequence !== frame.identity.transition_sequence))
  ) {
    throw new Error(
      'Browser state does not match the pinned debugger experiment. Reload its matching build.',
    );
  }
}

function formatMs(value) {
  return typeof value === 'number' && Number.isFinite(value) && value >= 0
    ? `${value.toFixed(2)} ms`
    : 'n/a';
}

function formatPresentationStats(profile) {
  const pres =
    profile?.runtime?.presentation ??
    profile?.runtime?.presentation_receipt ??
    profile?.presentation ??
    null;
  if (!pres || typeof pres !== 'object') return 'n/a';
  const mode = typeof pres.mode === 'string' ? pres.mode : null;
  const dirty = Number.isFinite(pres.dirty_rows_last_step) ? pres.dirty_rows_last_step : null;
  const rows = Number.isFinite(pres.rows) ? pres.rows : null;
  const patched = Number.isFinite(pres.transform_patched_last_step)
    ? pres.transform_patched_last_step
    : null;
  const full = Number.isFinite(pres.full_rebuilt_last_step) ? pres.full_rebuilt_last_step : null;
  const parts = [];
  if (mode) parts.push(mode);
  if (dirty !== null && rows !== null) parts.push(`${dirty}/${rows} dirty`);
  else if (dirty !== null) parts.push(`${dirty} dirty`);
  else if (rows !== null) parts.push(`${rows} rows`);
  if (patched !== null || full !== null) {
    parts.push(`${patched ?? 0} patch / ${full ?? 0} full`);
  }
  return parts.length ? parts.join(' · ') : 'n/a';
}

function formatValidationMode(profile) {
  const mode =
    profile?.runtime?.validation_mode ??
    profile?.runtime?.identity?.validation_mode ??
    profile?.validation_mode ??
    null;
  return typeof mode === 'string' && mode.trim() ? mode.trim() : 'n/a';
}

function formatParallelWaves(profile) {
  const waves =
    profile?.runtime?.parallel_waves ??
    profile?.runtime?.parallel_wave_stats ??
    profile?.runtime?.stage_plan ??
    profile?.parallel_waves ??
    profile?.stage_plan ??
    null;
  if (!waves || typeof waves !== 'object') return 'n/a';
  const executed = Number.isFinite(waves.waves_executed)
    ? waves.waves_executed
    : Number.isFinite(waves.wave_count)
      ? waves.wave_count
      : null;
  const parallelRun = Number.isFinite(waves.parallel_waves_run) ? waves.parallel_waves_run : null;
  const systemsParallel = Number.isFinite(waves.systems_run_in_parallel)
    ? waves.systems_run_in_parallel
    : Number.isFinite(waves.parallel_systems)
      ? waves.parallel_systems
      : null;
  const policy =
    typeof waves.parallel_enabled === 'boolean'
      ? waves.parallel_enabled
        ? 'enabled'
        : 'sequential'
      : null;
  const parts = [];
  if (executed !== null) parts.push(`${executed} waves`);
  if (parallelRun !== null) parts.push(`${parallelRun} parallel`);
  if (systemsParallel !== null) parts.push(`${systemsParallel} par-sys`);
  if (policy) parts.push(policy);
  return parts.length ? parts.join(' · ') : 'n/a';
}

/** Pure summary formatter for the Studio live frame-timing & parallel-wave profiler card. */
export function formatProfilerSnapshot(profile, { maxSamples = 60 } = {}) {
  const enabled = Boolean(profile?.enabled);
  const observedFrames =
    Number.isFinite(profile?.observed_frames) && profile.observed_frames >= 0
      ? Math.trunc(profile.observed_frames)
      : 0;
  const totalSeries = profile?.series?.total_cpu_ms ?? null;
  const simSeries = profile?.series?.simulation_ms ?? null;
  const renderSeries = profile?.series?.render_submit_ms ?? null;
  const rawSamples = Array.isArray(profile?.samples) ? profile.samples : [];
  const slice = rawSamples.slice(-Math.max(1, maxSamples));
  const frameTimesMs = [];
  for (const sample of slice) {
    const value =
      typeof sample?.total_cpu_ms === 'number' && Number.isFinite(sample.total_cpu_ms)
        ? sample.total_cpu_ms
        : typeof sample?.simulation_ms === 'number' && Number.isFinite(sample.simulation_ms)
          ? sample.simulation_ms +
            (Number.isFinite(sample?.render_submit_ms) ? sample.render_submit_ms : 0)
          : null;
    if (value !== null && value >= 0) frameTimesMs.push(value);
  }
  const p50Text = formatMs(totalSeries?.p50_ms);
  const p95Text = formatMs(totalSeries?.p95_ms);
  const maxText = formatMs(totalSeries?.max_ms);
  const simP50Text = formatMs(simSeries?.p50_ms);
  const renderP50Text = formatMs(renderSeries?.p50_ms);
  const frameSummary =
    p50Text === 'n/a' && p95Text === 'n/a'
      ? 'n/a'
      : `p50 ${p50Text} · p95 ${p95Text} · max ${maxText}`;
  const breakdownText =
    simP50Text === 'n/a' && renderP50Text === 'n/a'
      ? 'n/a'
      : `sim ${simP50Text} · render ${renderP50Text}`;
  return {
    enabled,
    observedFrames,
    frameTimesMs,
    p50Text,
    p95Text,
    maxText,
    frameSummary,
    breakdownText,
    dirtyRowsText: formatPresentationStats(profile),
    validationModeText: formatValidationMode(profile),
    parallelWaveText: formatParallelWaves(profile),
  };
}

/** Pure sparkline bar layout geometry for frame-time samples (60 Hz = 16.67 ms budget). */
export function computeSparklineBars(
  frameTimesMs,
  { width = 240, height = 44, budgetMs = 16.67 } = {},
) {
  const safeWidth = Math.max(1, Number(width) || 240);
  const safeHeight = Math.max(1, Number(height) || 44);
  const safeBudget = Math.max(1, Number(budgetMs) || 16.67);
  const samples = Array.isArray(frameTimesMs)
    ? frameTimesMs.filter((v) => typeof v === 'number' && Number.isFinite(v) && v >= 0)
    : [];
  const maxSample = samples.length ? Math.max(...samples) : 0;
  const scaleMaxMs = Math.max(safeBudget * 1.25, maxSample * 1.1);
  const budgetY = Math.max(
    1,
    Math.min(safeHeight - 1, safeHeight - (safeBudget / scaleMaxMs) * safeHeight),
  );
  const count = samples.length;
  const barWidth = count ? Math.max(1, safeWidth / Math.max(count, 30)) : 0;
  const offsetX = count ? safeWidth - count * barWidth : safeWidth;
  const bars = samples.map((value, index) => {
    const barHeight = Math.max(1, Math.min(safeHeight, (value / scaleMaxMs) * safeHeight));
    return {
      x: offsetX + index * barWidth,
      y: safeHeight - barHeight,
      width: Math.max(1, barWidth - 1),
      height: barHeight,
      value,
      overBudget: value > safeBudget,
    };
  });
  return { bars, scaleMaxMs, budgetY, budgetMs: safeBudget };
}

function drawProfilerSparkline(canvas, frameTimesMs) {
  if (!canvas || typeof canvas.getContext !== 'function') return;
  const ctx = canvas.getContext('2d');
  if (!ctx) return;
  const width = canvas.width || 240;
  const height = canvas.height || 44;
  ctx.clearRect(0, 0, width, height);
  ctx.fillStyle = '#0f141c';
  ctx.fillRect(0, 0, width, height);
  const layout = computeSparklineBars(frameTimesMs, { width, height, budgetMs: 16.67 });
  ctx.strokeStyle = '#fbbf2466';
  ctx.lineWidth = 1;
  ctx.beginPath();
  ctx.moveTo(0, Math.round(layout.budgetY) + 0.5);
  ctx.lineTo(width, Math.round(layout.budgetY) + 0.5);
  ctx.stroke();
  for (const bar of layout.bars) {
    ctx.fillStyle = bar.overBudget ? '#f87171' : bar.value > 12 ? '#fbbf24' : '#38bdf8';
    ctx.fillRect(bar.x, bar.y, bar.width, bar.height);
  }
}

// Studio is a client of the same guarded debugger operations used by coding agents.
export function mountDebugger({
  api,
  scenePath,
  sceneMode = () => 'scene',
  projectId,
  preview,
  onError,
  readProfile = null,
  setProfiling = null,
  resetProfile = null,
}) {
  const $ = (id) => document.getElementById(id);
  let session = null;
  let token = null;
  let pending = null;
  let busy = false;
  let storageWarningShown = false;
  const key = () => `engine-debug-controller:${projectId()}`;
  const report = (value) => {
    $('debug-report').textContent = JSON.stringify(value, null, 2);
  };
  const refreshProfiler = () => {
    const profile = typeof readProfile === 'function' ? readProfile() : null;
    const formatted = formatProfilerSnapshot(profile);
    const frameEl = $('debug-prof-frame');
    if (frameEl) {
      frameEl.textContent = formatted.enabled
        ? `${formatted.frameSummary} (${formatted.observedFrames} frames)`
        : formatted.observedFrames
          ? `${formatted.frameSummary} · paused`
          : 'n/a (enable profiler)';
    }
    const breakdownEl = $('debug-prof-breakdown');
    if (breakdownEl) breakdownEl.textContent = formatted.breakdownText;
    const presEl = $('debug-prof-presentation');
    if (presEl) presEl.textContent = formatted.dirtyRowsText;
    const valEl = $('debug-prof-validation');
    if (valEl) valEl.textContent = formatted.validationModeText;
    const waveEl = $('debug-prof-waves');
    if (waveEl) waveEl.textContent = formatted.parallelWaveText;
    const toggleBtn = $('debug-profiler-toggle');
    if (toggleBtn) {
      toggleBtn.textContent = formatted.enabled ? 'Disable profiler' : 'Enable profiler';
      toggleBtn.setAttribute?.('aria-pressed', formatted.enabled ? 'true' : 'false');
    }
    drawProfilerSparkline($('debug-profiler-sparkline'), formatted.frameTimesMs);
    return formatted;
  };
  const toggleBtn = $('debug-profiler-toggle');
  if (typeof toggleBtn?.addEventListener === 'function') {
    toggleBtn.addEventListener('click', () => {
      try {
        const current = typeof readProfile === 'function' ? Boolean(readProfile()?.enabled) : false;
        setProfiling?.(!current);
        refreshProfiler();
      } catch (error) {
        onError(error);
      }
    });
  }
  const resetBtn = $('debug-profiler-reset');
  if (typeof resetBtn?.addEventListener === 'function') {
    resetBtn.addEventListener('click', () => {
      try {
        resetProfile?.();
        refreshProfiler();
      } catch (error) {
        onError(error);
      }
    });
  }
  const refreshBtn = $('debug-profiler-refresh');
  if (typeof refreshBtn?.addEventListener === 'function') {
    refreshBtn.addEventListener('click', () => {
      try {
        refreshProfiler();
      } catch (error) {
        onError(error);
      }
    });
  }
  const persist = () => {
    try {
      sessionStorage.setItem(key(), JSON.stringify({ session, token, pending }));
    } catch {
      // Storage is an optional reload aid. The current tab still owns its exact
      // pending request and controller, including after an uncertain reply.
      if (!storageWarningShown) {
        storageWarningShown = true;
        onError(
          new Error('Debugger storage is unavailable; keep this tab open to retain control.'),
        );
      }
    }
  };
  const control = () => ({
    session_id: session.identity.session_id,
    generation: session.identity.generation,
    expected_tick: session.identity.tick,
    token,
    request_id: crypto.randomUUID(),
  });
  async function send(request) {
    const mutation = request.operation === 'start' || !!request.control;
    if (mutation) {
      pending = request;
      persist();
    }
    try {
      const result = await api('/api/debug', request);
      if (result.control_token) token = result.control_token;
      if (result.identity && result.status) session = result;
      if (mutation) pending = null;
      persist();
      if (session)
        $('debug-session').textContent =
          `${session.identity.session_id.slice(0, 8)} · generation ${session.identity.generation} · ${session.identity.mode === 'session' ? 'session tick' : 'tick'} ${session.identity.tick} · ${session.status}` +
          (session.identity.mode === 'session'
            ? ` · scene ${session.identity.active_scene} · local ${session.identity.local_tick} · transition ${session.identity.transition_sequence}`
            : '');
      report(result);
      return result;
    } catch (error) {
      // Explicit admission rejections made no durable decision; transport/storage
      // failures remain uncertain and retry the original guarded request.
      if (
        [
          'invalid_request',
          'stale_control',
          'debug_controller',
          'debug_stopped',
          'debug_receipt_limit',
          'debug_build_required',
          'request_id_conflict',
          'debug_limit',
          'invalid_timeout',
          'invalid_projection',
          'invalid_assertion',
          'invalid_checkpoint_name',
          'debug_checkpoint_limit',
          'checkpoint_not_found',
          'debug_faulted',
          'invalid_debug_id',
          'invalid_seed',
          'debug_session_limit',
        ].includes(error.code)
      ) {
        pending = null;
        persist();
      }
      report({
        error: error.message,
        retry: pending ? 'Retry the pending request before another mutation.' : null,
      });
      throw error;
    }
  }
  async function action(operation) {
    if (busy) return;
    busy = true;
    try {
      if (operation === 'retry') {
        if (pending) await send(pending);
        return;
      }
      if (operation === 'resume') {
        const saved = JSON.parse(sessionStorage.getItem(key()) || 'null');
        if (!saved) throw new Error('No debugger session is saved for this project in this tab.');
        ({ session, token, pending } = saved);
        if (session) await send({ operation: 'status', session_id: session.identity.session_id });
        else
          report({
            pending_start: pending,
            retry: 'Retry pending request to recover the start receipt.',
          });
        return;
      }
      if (pending) throw new Error('Retry the pending debugger request first.');
      if (operation === 'start') {
        await send({
          operation: 'start',
          request_id: crypto.randomUUID(),
          path: scenePath(),
          mode: sceneMode(),
          seed: 17,
        });
        return;
      }
      if (!session) throw new Error('Start or resume an experiment first.');
      const session_id = session.identity.session_id;
      if (operation === 'preview') {
        await preview(await api('/api/debug/frame', { session_id }));
        return;
      }
      const paths = $('debug-paths')
        .value.split('\n')
        .map((v) => v.trim())
        .filter(Boolean);
      if (operation === 'step') {
        const actions = JSON.parse($('debug-actions').value || '[]');
        const assertions = JSON.parse($('debug-assertions').value || '[]');
        await send({
          operation,
          control: control(),
          ticks: Number($('debug-ticks').value),
          actions,
          assertions,
          watch: paths,
        });
      } else if (operation === 'query') {
        await send({
          operation,
          session_id,
          generation: session.identity.generation,
          tick: session.identity.tick,
          paths,
          limit: 10,
        });
      } else if (operation === 'trace') {
        await send({ operation, session_id, generation: session.identity.generation, limit: 5 });
      } else if (operation === 'restore' || operation === 'checkpoint') {
        await send({ operation, control: control(), name: $('debug-checkpoint').value });
      } else if (operation === 'stop') await send({ operation, control: control() });
      else await send({ operation, session_id });
    } catch (error) {
      onError(error);
    } finally {
      busy = false;
    }
  }
  for (const button of document.querySelectorAll('[data-debug]'))
    button.addEventListener('click', () => action(button.dataset.debug));
  refreshProfiler();
  return { refreshProfiler };
}
