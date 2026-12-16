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

/**
 * Pure formatter for ECS `StagePlan` schedule telemetry (`profile().schedule_plan` /
 * `inspect().schedule_plan` or `Engine::tick_stage_summary()`). Degrades cleanly to `n/a`.
 */
export function formatSchedulePlan(input) {
  const plan =
    input &&
    typeof input === 'object' &&
    input.schedule_plan &&
    typeof input.schedule_plan === 'object'
      ? input.schedule_plan
      : input;
  if (!plan || typeof plan !== 'object') {
    return {
      available: false,
      totalSystems: 0,
      wavesCount: 0,
      parallelWavesCount: 0,
      maxWaveWidth: 0,
      summaryText: 'n/a',
      executionText: 'n/a',
      waves: [],
      conflicts: [],
    };
  }
  const rawWaves = Array.isArray(plan.waves) ? plan.waves : [];
  const rawConflicts = Array.isArray(plan.conflicts) ? plan.conflicts : [];
  const hasScheduleFields =
    rawWaves.length > 0 ||
    rawConflicts.length > 0 ||
    Number.isFinite(plan.waves_count) ||
    Number.isFinite(plan.total_waves) ||
    Number.isFinite(plan.total_systems);
  if (!hasScheduleFields) {
    return {
      available: false,
      totalSystems: 0,
      wavesCount: 0,
      parallelWavesCount: 0,
      maxWaveWidth: 0,
      summaryText: 'n/a',
      executionText: 'n/a',
      waves: [],
      conflicts: [],
    };
  }

  const waves = rawWaves.map((entry, idx) => {
    const systems = Array.isArray(entry?.systems) ? entry.systems.map((name) => String(name)) : [];
    const index = Number.isInteger(entry?.wave) ? entry.wave : idx;
    const width = Number.isFinite(entry?.width) ? Math.trunc(entry.width) : systems.length;
    const parallel = width > 1;
    const badge = parallel ? `Wave ${index} [parallel ×${width}]` : `Wave ${index} [serial]`;
    return { index, width, parallel, badge, systems };
  });

  const conflicts = rawConflicts.map((entry) => {
    const first = String(entry?.first ?? 'unknown');
    const second = String(entry?.second ?? 'unknown');
    const kind =
      typeof entry?.kind === 'string' && entry.kind.trim()
        ? entry.kind.trim().toUpperCase()
        : 'ACCESS';
    const targets = Array.isArray(entry?.targets) ? entry.targets.map((t) => String(t)) : [];
    const targetText = targets.length ? `: ${targets.join(', ')}` : '';
    return {
      first,
      second,
      kind,
      targets,
      label: `${first} → ${second} [${kind}${targetText}]`,
    };
  });

  const wavesCount = Number.isFinite(plan.waves_count)
    ? Math.trunc(plan.waves_count)
    : Number.isFinite(plan.total_waves)
      ? Math.trunc(plan.total_waves)
      : waves.length;
  const parallelWavesCount = Number.isFinite(plan.parallel_waves_count)
    ? Math.trunc(plan.parallel_waves_count)
    : Number.isFinite(plan.parallel_waves)
      ? Math.trunc(plan.parallel_waves)
      : waves.filter((w) => w.parallel).length;
  const maxWaveWidth = Number.isFinite(plan.max_wave_width)
    ? Math.trunc(plan.max_wave_width)
    : waves.reduce((acc, w) => Math.max(acc, w.width), 0);
  const totalSystems = Number.isFinite(plan.total_systems)
    ? Math.trunc(plan.total_systems)
    : waves.reduce((acc, w) => acc + w.width, 0);

  const summaryText = `${totalSystems} systems · ${wavesCount} waves (${parallelWavesCount} parallel, max ×${maxWaveWidth}) · ${conflicts.length} conflicts`;

  const exec = plan.parallel_execution;
  const executionText =
    exec && typeof exec === 'object' && Number.isFinite(exec.waves_executed)
      ? `${Math.trunc(exec.waves_executed)} waves run · ${Math.trunc(exec.parallel_waves_run || 0)} parallel · ${Math.trunc(exec.systems_run_in_parallel || 0)} par-sys`
      : 'n/a';

  return {
    available: true,
    totalSystems,
    wavesCount,
    parallelWavesCount,
    maxWaveWidth,
    summaryText,
    executionText,
    waves,
    conflicts,
  };
}

/**
 * Pure summary formatter for an `engine image-diff` / `/api/image-diff` JSON report.
 * Degrades cleanly to `n/a` when absent.
 */
export function formatImageDiffReport(report) {
  if (!report || typeof report !== 'object' || typeof report.matched !== 'boolean') {
    return {
      available: false,
      matched: null,
      dimensionsMatch: null,
      statusText: 'n/a',
      metricsText: 'n/a',
      boundsText: 'n/a',
      changedPercent: null,
      maxChannelDelta: null,
      psnrText: 'n/a',
    };
  }
  const matched = Boolean(report.matched);
  const dimensionsMatch = report.dimensions_match !== false;
  const changedPixels = Number.isFinite(report.changed_pixels)
    ? Math.trunc(report.changed_pixels)
    : 0;
  const totalPixels = Number.isFinite(report.total_pixels) ? Math.trunc(report.total_pixels) : 0;
  const changedPercent = Number.isFinite(report.changed_percent)
    ? Number(report.changed_percent)
    : 0;
  const maxChannelDelta = Number.isFinite(report.max_channel_delta)
    ? Math.trunc(report.max_channel_delta)
    : 0;
  const mae = Number.isFinite(report.mean_abs_error) ? Number(report.mean_abs_error) : 0;
  const psnrText =
    typeof report.psnr_db === 'number' && Number.isFinite(report.psnr_db)
      ? `${report.psnr_db.toFixed(2)} dB`
      : matched && dimensionsMatch && changedPixels === 0
        ? '∞ (identical)'
        : 'n/a';
  const statusText = !dimensionsMatch
    ? `DIMENSIONS MISMATCH (${report.from_dimensions?.join('×') || '?'} vs ${report.to_dimensions?.join('×') || '?'})`
    : matched
      ? 'MATCHED'
      : 'DIFF DETECTED';
  const metricsText = `${changedPercent.toFixed(2)}% changed (${changedPixels}/${totalPixels} px) · max Δ ${maxChannelDelta} · MAE ${mae.toFixed(2)} · PSNR ${psnrText}`;
  const b = report.changed_bounds;
  const boundsText =
    b &&
    typeof b === 'object' &&
    Number.isFinite(b.x) &&
    Number.isFinite(b.y) &&
    Number.isFinite(b.width) &&
    Number.isFinite(b.height)
      ? `x=${Math.trunc(b.x)}, y=${Math.trunc(b.y)}, ${Math.trunc(b.width)}×${Math.trunc(b.height)}`
      : 'none';
  return {
    available: true,
    matched,
    dimensionsMatch,
    statusText,
    metricsText,
    boundsText,
    changedPercent,
    maxChannelDelta,
    psnrText,
  };
}

/**
 * Project an `ImageDiffReport.changed_bounds` pixel rectangle into viewport `[viewW, viewH]`
 * display coordinates for crisp Studio overlay highlighting.
 */
export function computeChangedBoxOverlay(report, viewW, viewH) {
  const safeW = Math.max(1, Number(viewW) || 1);
  const safeH = Math.max(1, Number(viewH) || 1);
  const empty = {
    visible: false,
    x: 0,
    y: 0,
    width: 0,
    height: 0,
    normalized: [0, 0, 0, 0],
    sourceDimensions: [0, 0],
    label: '',
  };
  if (!report || typeof report !== 'object' || report.dimensions_match === false) return empty;
  const bounds = report.changed_bounds;
  const dims =
    Array.isArray(report.to_dimensions) && report.to_dimensions.length === 2
      ? report.to_dimensions
      : Array.isArray(report.from_dimensions) && report.from_dimensions.length === 2
        ? report.from_dimensions
        : null;
  if (!bounds || !dims) return empty;
  const srcW = Number(dims[0]);
  const srcH = Number(dims[1]);
  const bx = Number(bounds.x);
  const by = Number(bounds.y);
  const bw = Number(bounds.width);
  const bh = Number(bounds.height);
  if (
    !Number.isFinite(srcW) ||
    !Number.isFinite(srcH) ||
    srcW <= 0 ||
    srcH <= 0 ||
    !Number.isFinite(bx) ||
    !Number.isFinite(by) ||
    !Number.isFinite(bw) ||
    !Number.isFinite(bh) ||
    bw <= 0 ||
    bh <= 0
  ) {
    return empty;
  }
  const nx = Math.max(0, Math.min(1, bx / srcW));
  const ny = Math.max(0, Math.min(1, by / srcH));
  const nw = Math.max(0, Math.min(1 - nx, bw / srcW));
  const nh = Math.max(0, Math.min(1 - ny, bh / srcH));
  const x = nx * safeW;
  const y = ny * safeH;
  const width = Math.max(2, Math.min(safeW - x, nw * safeW));
  const height = Math.max(2, Math.min(safeH - y, nh * safeH));
  return {
    visible: true,
    x,
    y,
    width,
    height,
    normalized: [nx, ny, nw, nh],
    sourceDimensions: [srcW, srcH],
    label: `Δ ${Math.trunc(bx)},${Math.trunc(by)} (${Math.trunc(bw)}×${Math.trunc(bh)})`,
  };
}

function drawImageDiffOverlay(canvas, report) {
  if (!canvas || typeof canvas.getContext !== 'function') return;
  const ctx = canvas.getContext('2d');
  if (!ctx) return;
  const width = canvas.width || 240;
  const height = canvas.height || 90;
  ctx.clearRect(0, 0, width, height);
  ctx.fillStyle = '#0f141c';
  ctx.fillRect(0, 0, width, height);
  ctx.strokeStyle = '#2a3442';
  ctx.lineWidth = 1;
  ctx.strokeRect?.(0.5, 0.5, width - 1, height - 1);
  const overlay = computeChangedBoxOverlay(report, width, height);
  if (!overlay.visible) {
    ctx.fillStyle = report?.matched ? '#4ade80' : '#94a3b8';
    ctx.font = '10px ui-monospace, SFMono-Regular, Menlo, monospace';
    ctx.fillText?.(
      report?.matched ? 'IDENTICAL (0 changed px)' : 'No changed bounds',
      8,
      Math.round(height / 2) + 3,
    );
    return;
  }
  ctx.fillStyle = 'rgba(244, 63, 94, 0.24)';
  ctx.fillRect(overlay.x, overlay.y, overlay.width, overlay.height);
  ctx.strokeStyle = '#f43f5e';
  ctx.lineWidth = 2;
  ctx.strokeRect?.(
    overlay.x + 0.5,
    overlay.y + 0.5,
    Math.max(1, overlay.width - 1),
    Math.max(1, overlay.height - 1),
  );
  ctx.fillStyle = '#fda4af';
  ctx.font = '10px ui-monospace, SFMono-Regular, Menlo, monospace';
  ctx.fillText?.(overlay.label, 6, Math.max(12, height - 6));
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
  readSchedulePlan = null,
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
  let lastSchedulePlan = null;
  let lastImageDiff = null;
  const refreshSchedulePlan = (overridePlan = undefined) => {
    if (overridePlan !== undefined) lastSchedulePlan = overridePlan;
    const rawPlan =
      lastSchedulePlan ??
      (typeof readSchedulePlan === 'function' ? readSchedulePlan() : null) ??
      (typeof readProfile === 'function' ? readProfile()?.schedule_plan : null);
    const formatted = formatSchedulePlan(rawPlan);
    const summaryEl = $('debug-schedule-summary');
    if (summaryEl) {
      summaryEl.textContent = formatted.available
        ? formatted.executionText !== 'n/a'
          ? `${formatted.summaryText} · ${formatted.executionText}`
          : formatted.summaryText
        : 'n/a';
    }
    const wavesEl = $('debug-schedule-waves');
    if (wavesEl) {
      if (!formatted.available || !formatted.waves.length) {
        wavesEl.textContent = 'n/a';
      } else {
        wavesEl.textContent = formatted.waves
          .map((w) => `${w.badge}: ${w.systems.join(', ')}`)
          .join('\n');
      }
    }
    const conflictsEl = $('debug-schedule-conflicts');
    if (conflictsEl) {
      if (!formatted.available) {
        conflictsEl.textContent = 'n/a';
      } else if (!formatted.conflicts.length) {
        conflictsEl.textContent = '0 conflicts (all waves conflict-free)';
      } else {
        conflictsEl.textContent = formatted.conflicts.map((c) => c.label).join('\n');
      }
    }
    return formatted;
  };
  const renderImageDiff = (diffReport) => {
    lastImageDiff = diffReport || null;
    const formatted = formatImageDiffReport(lastImageDiff);
    const statusEl = $('debug-imagediff-status');
    if (statusEl) statusEl.textContent = formatted.statusText;
    const metricsEl = $('debug-imagediff-metrics');
    if (metricsEl) metricsEl.textContent = formatted.metricsText;
    const boundsEl = $('debug-imagediff-bounds');
    if (boundsEl) boundsEl.textContent = formatted.boundsText;
    drawImageDiffOverlay($('debug-imagediff-canvas'), lastImageDiff);
    return formatted;
  };
  const runImageDiffBtn = $('debug-imagediff-run');
  if (typeof runImageDiffBtn?.addEventListener === 'function') {
    runImageDiffBtn.addEventListener('click', async () => {
      try {
        const from = $('debug-imagediff-from')?.value?.trim() || '';
        const to = $('debug-imagediff-to')?.value?.trim() || '';
        const tolerance = Math.max(
          0,
          Math.min(255, Math.floor(Number($('debug-imagediff-tolerance')?.value) || 0)),
        );
        if (!from || !to) {
          throw new Error('Provide both baseline (--from) and candidate (--to) PNG paths.');
        }
        const result = await api('/api/image-diff', {
          from,
          to,
          channel_tolerance: tolerance,
        });
        renderImageDiff(result);
        report(result);
      } catch (error) {
        onError(error);
      }
    });
  }
  const pasteImageDiffBtn = $('debug-imagediff-paste');
  if (typeof pasteImageDiffBtn?.addEventListener === 'function') {
    pasteImageDiffBtn.addEventListener('click', () => {
      try {
        const raw = $('debug-imagediff-json')?.value?.trim() || '';
        if (!raw) throw new Error('Paste an engine image-diff JSON report first.');
        const parsed = JSON.parse(raw);
        renderImageDiff(parsed);
      } catch (error) {
        onError(error);
      }
    });
  }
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
    refreshSchedulePlan();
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
      if (result.schedule_plan) refreshSchedulePlan(result.schedule_plan);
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
  renderImageDiff(null);
  return { refreshProfiler, refreshSchedulePlan, renderImageDiff };
}
