// Pure host verification for Wave 19 Studio StagePlan Wave/Conflict Viewer & Visual-Diff Card.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import {
  formatSchedulePlan,
  formatImageDiffReport,
  computeChangedBoxOverlay,
  mountDebugger,
} from '../../web/debug-panel.js';

// 1. Preserve zero imports in web/debug-panel.js for standalone capture scripts.
const debugPanelSource = readFileSync(new URL('../../web/debug-panel.js', import.meta.url), 'utf8');
assert.equal(
  /^\s*import\s+/m.test(debugPanelSource),
  false,
  'web/debug-panel.js must remain zero-import for standalone capture scripts',
);

// 2. StagePlan Wave & Conflict Viewer formatting (graceful n/a + full runtime/core shapes).
const emptyPlan = formatSchedulePlan(null);
assert.equal(emptyPlan.available, false);
assert.equal(emptyPlan.summaryText, 'n/a');
assert.equal(emptyPlan.executionText, 'n/a');
assert.deepEqual(emptyPlan.waves, []);
assert.deepEqual(emptyPlan.conflicts, []);
assert.equal(formatSchedulePlan({}).available, false);

const runtimePlan = {
  schedule_plan: {
    total_systems: 5,
    waves_count: 2,
    parallel_waves_count: 1,
    max_wave_width: 4,
    waves: [
      { wave: 0, width: 1, systems: ['neon_swarm.simulate'] },
      {
        wave: 1,
        width: 4,
        systems: [
          'neon_swarm.threat_observer',
          'neon_swarm.score_observer',
          'neon_swarm.write_telemetry',
          'neon_swarm.write_pacing',
        ],
      },
    ],
    conflicts: [
      {
        first: 'neon_swarm.simulate',
        second: 'neon_swarm.write_telemetry',
        kind: 'raw',
        targets: ['neon_swarm.state@1'],
      },
      {
        first: 'neon_swarm.simulate',
        second: 'neon_swarm.write_pacing',
        targets: ['neon_swarm.state@1'],
      },
    ],
    parallel_execution: {
      waves_executed: 12,
      parallel_waves_run: 6,
      systems_run_in_parallel: 24,
    },
  },
};

const formattedPlan = formatSchedulePlan(runtimePlan);
assert.equal(formattedPlan.available, true);
assert.equal(formattedPlan.totalSystems, 5);
assert.equal(formattedPlan.wavesCount, 2);
assert.equal(formattedPlan.parallelWavesCount, 1);
assert.equal(formattedPlan.maxWaveWidth, 4);
assert.equal(formattedPlan.summaryText, '5 systems · 2 waves (1 parallel, max ×4) · 2 conflicts');
assert.equal(formattedPlan.executionText, '12 waves run · 6 parallel · 24 par-sys');
assert.equal(formattedPlan.waves[0].badge, 'Wave 0 [serial]');
assert.equal(formattedPlan.waves[0].parallel, false);
assert.equal(formattedPlan.waves[1].badge, 'Wave 1 [parallel ×4]');
assert.equal(formattedPlan.waves[1].parallel, true);
assert.equal(formattedPlan.waves[1].systems.length, 4);
assert.equal(
  formattedPlan.conflicts[0].label,
  'neon_swarm.simulate → neon_swarm.write_telemetry [RAW: neon_swarm.state@1]',
);
assert.equal(
  formattedPlan.conflicts[1].label,
  'neon_swarm.simulate → neon_swarm.write_pacing [ACCESS: neon_swarm.state@1]',
);

// Also accepts engine_core::StagePlanSummary shape (`total_waves`, `parallel_waves`).
const corePlan = formatSchedulePlan({
  total_systems: 3,
  total_waves: 2,
  parallel_waves: 1,
  max_wave_width: 2,
  waves: [{ systems: ['sim'] }, { systems: ['writer_a', 'writer_b'] }],
  conflicts: [],
});
assert.equal(corePlan.available, true);
assert.equal(corePlan.wavesCount, 2);
assert.equal(corePlan.parallelWavesCount, 1);
assert.equal(corePlan.waves[1].badge, 'Wave 1 [parallel ×2]');

// 3. Visual-Diff / Baseline Compare formatting & changed_bounds overlay projection.
const emptyDiff = formatImageDiffReport(null);
assert.equal(emptyDiff.available, false);
assert.equal(emptyDiff.statusText, 'n/a');
assert.equal(emptyDiff.boundsText, 'n/a');

const identicalReport = {
  matched: true,
  dimensions_match: true,
  from_dimensions: [640, 360],
  to_dimensions: [640, 360],
  total_pixels: 230400,
  changed_pixels: 0,
  changed_percent: 0,
  max_channel_delta: 0,
  mean_abs_error: 0,
  psnr_db: null,
  changed_bounds: null,
};
const formattedIdentical = formatImageDiffReport(identicalReport);
assert.equal(formattedIdentical.available, true);
assert.equal(formattedIdentical.matched, true);
assert.equal(formattedIdentical.statusText, 'MATCHED');
assert.equal(formattedIdentical.psnrText, '∞ (identical)');
assert.equal(formattedIdentical.boundsText, 'none');
assert.equal(computeChangedBoxOverlay(identicalReport, 240, 90).visible, false);

const changedReport = {
  matched: false,
  dimensions_match: true,
  from_dimensions: [320, 180],
  to_dimensions: [320, 180],
  total_pixels: 57600,
  changed_pixels: 720,
  changed_percent: 1.25,
  max_channel_delta: 48,
  mean_abs_error: 0.85,
  psnr_db: 38.4,
  changed_bounds: { x: 80, y: 45, width: 160, height: 90 },
};
const formattedChanged = formatImageDiffReport(changedReport);
assert.equal(formattedChanged.available, true);
assert.equal(formattedChanged.matched, false);
assert.equal(formattedChanged.statusText, 'DIFF DETECTED');
assert.equal(formattedChanged.psnrText, '38.40 dB');
assert.equal(formattedChanged.boundsText, 'x=80, y=45, 160×90');
assert(formattedChanged.metricsText.includes('1.25% changed (720/57600 px)'));
assert(formattedChanged.metricsText.includes('max Δ 48'));

const overlay = computeChangedBoxOverlay(changedReport, 240, 90);
assert.equal(overlay.visible, true);
assert.equal(overlay.x, 60);
assert.equal(overlay.y, 22.5);
assert.equal(overlay.width, 120);
assert.equal(overlay.height, 45);
assert.deepEqual(overlay.normalized, [0.25, 0.25, 0.5, 0.5]);
assert.equal(overlay.label, 'Δ 80,45 (160×90)');

const mismatchReport = {
  matched: false,
  dimensions_match: false,
  from_dimensions: [320, 180],
  to_dimensions: [640, 360],
  total_pixels: 230400,
  changed_pixels: 230400,
  changed_percent: 100,
  max_channel_delta: 255,
  mean_abs_error: 255,
  psnr_db: null,
  changed_bounds: null,
};
assert.equal(
  formatImageDiffReport(mismatchReport).statusText,
  'DIMENSIONS MISMATCH (320×180 vs 640×360)',
);
assert.equal(computeChangedBoxOverlay(mismatchReport, 240, 90).visible, false);

// 4. Live mountDebugger integration for Schedule Viewer & Visual-Diff Card.
const mockEls = new Map();
const canvasDraws = [];
function getMockEl(id) {
  if (!mockEls.has(id)) {
    const handlers = new Map();
    mockEls.set(id, {
      id,
      value: '',
      textContent: '',
      width: 240,
      height: 90,
      addEventListener(type, fn) {
        handlers.set(type, fn);
      },
      click() {
        return handlers.get('click')?.();
      },
      setAttribute() {},
      getContext: () => ({
        clearRect() {},
        fillRect(...args) {
          canvasDraws.push(['fillRect', ...args]);
        },
        strokeRect(...args) {
          canvasDraws.push(['strokeRect', ...args]);
        },
        beginPath() {},
        moveTo() {},
        lineTo() {},
        stroke() {},
        fillText() {},
      }),
    });
  }
  return mockEls.get(id);
}
globalThis.document = {
  getElementById: getMockEl,
  querySelectorAll: () => [],
};
globalThis.sessionStorage = {
  getItem: () => null,
  setItem() {},
};

const apiCalls = [];
const controller = mountDebugger({
  api: async (path, body) => {
    apiCalls.push({ path, body });
    if (path === '/api/image-diff') return changedReport;
    return {};
  },
  scenePath: () => 'scenes/arena.scene.json',
  projectId: () => 'neon-swarm',
  preview: () => {},
  onError: (err) => {
    throw err;
  },
  readProfile: () => ({ enabled: false, observed_frames: 0 }),
  readSchedulePlan: () => runtimePlan.schedule_plan,
});

assert(getMockEl('debug-schedule-summary').textContent.includes('5 systems · 2 waves'));
assert(getMockEl('debug-schedule-waves').textContent.includes('Wave 1 [parallel ×4]'));
assert(getMockEl('debug-schedule-conflicts').textContent.includes('[RAW: neon_swarm.state@1]'));

// Trigger live /api/image-diff button.
getMockEl('debug-imagediff-from').value = 'a.png';
getMockEl('debug-imagediff-to').value = 'b.png';
getMockEl('debug-imagediff-tolerance').value = '2';
await getMockEl('debug-imagediff-run').click();
assert.equal(apiCalls.length, 1);
assert.equal(apiCalls[0].path, '/api/image-diff');
assert.deepEqual(apiCalls[0].body, { from: 'a.png', to: 'b.png', channel_tolerance: 2 });
assert.equal(getMockEl('debug-imagediff-status').textContent, 'DIFF DETECTED');
assert.equal(getMockEl('debug-imagediff-bounds').textContent, 'x=80, y=45, 160×90');
assert(canvasDraws.length >= 2, 'Changed bounds rectangle drawn on visual diff preview canvas');

// Trigger Paste JSON fallback.
getMockEl('debug-imagediff-json').value = JSON.stringify(identicalReport);
getMockEl('debug-imagediff-paste').click();
assert.equal(getMockEl('debug-imagediff-status').textContent, 'MATCHED');
controller.refreshSchedulePlan(corePlan);

// 5. HTML & CSS wiring markers.
const indexHtml = readFileSync(new URL('../../web/index.html', import.meta.url), 'utf8');
for (const marker of [
  'id="debug-schedule-card"',
  'id="debug-schedule-summary"',
  'id="debug-schedule-waves"',
  'id="debug-schedule-conflicts"',
  'id="debug-imagediff-card"',
  'id="debug-imagediff-run"',
  'id="debug-imagediff-canvas"',
  'id="debug-imagediff-bounds"',
]) {
  assert(indexHtml.includes(marker), `web/index.html missing marker: ${marker}`);
}

console.log(
  'Studio StagePlan Wave/Conflict Viewer and Visual-Diff / Baseline Compare Card passed.',
);
