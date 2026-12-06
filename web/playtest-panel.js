import {
  PlaytestRecorder,
  playtestScenario,
  validateRecording,
  playtestFailureScenario,
} from './playtest-recorder.js';

// New keys carry their creation time so expiry and capacity checks do not
// deserialize three large tapes. Keep the v1 store and row shape: older
// releases can still use it, and their UUID keys take the original read path.
const timestampKey = /^capture:(\d{1,16}):[0-9a-f-]{36}$/;
// Selection applies to previously retained rows. A store or cleanup can request
// 'none'; downloading uses 'latest'. The default preserves the all-row API.
export async function retainPlaytest(bundle = null, selection = 'all') {
  if (bundle) validateRecording(bundle);
  const db = await new Promise((resolve, reject) => {
    const request = indexedDB.open('engine-playtests', 1);
    request.onupgradeneeded = () => request.result.createObjectStore('captures', { keyPath: 'id' });
    request.onsuccess = () => resolve(request.result);
    request.onerror = () => reject(request.error);
  });
  try {
    return await new Promise((resolve, reject) => {
      const tx = db.transaction('captures', 'readwrite');
      const store = tx.objectStore('captures');
      const recent = [];
      function prune(rows, haveBundles) {
        const now = Date.now();
        const limit = bundle ? 2 : 3;
        rows.sort((a, b) => b.time - a.time);
        for (const [i, row] of rows.entries()) {
          if (i >= limit || row.time < now - 7 * 86400000) {
            store.delete(row.id);
          } else if (selection === 'all' || (selection === 'latest' && i === 0)) {
            if (haveBundles) recent.push(row);
            else {
              // Only the latest row takes this path; all-row calls already have the bundles.
              const read = store.get(row.id);
              read.onsuccess = () => recent.push(read.result);
            }
          }
        }
        if (bundle) store.put({ id: `capture:${now}:${crypto.randomUUID()}`, time: now, bundle });
      }
      function readAll() {
        const request = store.getAll();
        request.onsuccess = () => prune(request.result, true);
      }
      if (selection === 'all') readAll();
      else {
        const request = store.getAllKeys();
        request.onsuccess = () => {
          const rows = [];
          for (const id of request.result) {
            const match = typeof id === 'string' && timestampKey.exec(id);
            if (!match) return readAll();
            rows.push({ id, time: Number(match[1]) });
          }
          prune(rows, false);
        };
      }
      tx.oncomplete = () => resolve(recent);
      tx.onerror = () => reject(tx.error);
      tx.onabort = () => reject(tx.error || new Error('Capture storage aborted'));
    });
  } finally {
    db.close();
  }
}
function download(value, name) {
  const url = URL.createObjectURL(new Blob([JSON.stringify(value)], { type: 'application/json' }));
  const a = document.createElement('a');
  a.href = url;
  a.download = name;
  a.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}
export function mountPlaytest({ container, simulation, canvas, metadata, camera, restart }) {
  const root = document.createElement('details');
  root.className = 'playtest-panel';
  const summary = document.createElement('summary');
  summary.textContent = 'Playtest recording';
  const start = document.createElement('button');
  start.textContent = 'Start recording';
  const note = document.createElement('input');
  note.placeholder = 'What went wrong?';
  note.maxLength = 2000;
  note.setAttribute('aria-label', 'Playtest note');
  const report = document.createElement('button');
  report.textContent = 'Report this moment';
  const status = document.createElement('span');
  status.setAttribute('role', 'status');
  const fresh = document.createElement('button');
  fresh.textContent = 'Restart & record';
  const recent = document.createElement('button');
  recent.textContent = 'Download latest report';
  const controls = document.createElement('div');
  controls.className = 'playtest-controls';
  controls.append(start, fresh, note, report, recent, status);
  root.append(summary, controls);
  container.append(root);
  const recorder = new PlaytestRecorder({
    onStatus: (text) => {
      status.textContent = text;
    },
  });
  let pending = false;
  retainPlaytest(null, 'none').catch(() => {}); // Expire old unpinned captures when opened.
  fresh.addEventListener('click', async () => {
    fresh.disabled = true;
    try {
      await restart();
      recorder.start(simulation(), metadata());
    } catch (error) {
      status.textContent = error.message;
    } finally {
      fresh.disabled = false;
    }
  });
  recent.addEventListener('click', async () => {
    try {
      const rows = await retainPlaytest(null, 'latest');
      if (!rows.length) throw new Error('No recent report is retained.');
      download(rows[0].bundle, 'playtest.json');
    } catch (error) {
      status.textContent = error.message;
    }
  });
  const attempt = (fn) => {
    try {
      fn();
    } catch (error) {
      status.textContent = error.message;
    }
  };
  function exportCapture(bundle) {
    bundle.stop_reason ??= 'reported moment';
    recorder.stop('reported moment');
    download(bundle, 'playtest.json');
    download(
      playtestScenario(bundle, {
        path: bundle.metadata.path || 'scenes/main.scene.json',
        exact: true,
      }),
      'playtest-exact.scenario.json',
    );
    if (bundle.failure)
      download(
        playtestFailureScenario(bundle, bundle.metadata.path || 'scene.json'),
        'playtest-failure.scenario.json',
      );
    retainPlaytest(bundle, 'none').then(
      () => {
        status.textContent =
          'Downloaded recording and exact replay. Recent copy retained for seven days.';
      },
      (error) => {
        status.textContent = `Downloaded; local retention failed: ${error.message}`;
      },
    );
  }
  start.addEventListener('click', () => attempt(() => recorder.start(simulation(), metadata())));
  report.addEventListener('click', () =>
    attempt(() => {
      if (!recorder.tape) throw new Error('Start a recording first.');
      if (!recorder.active) {
        exportCapture(
          recorder.capture(note.value, {
            screenshot: null,
            screenshot_scope: 'Unavailable: recording stopped; last valid state retained',
          }),
        );
        return;
      }
      // Capture after the next submitted frame, not a stale/cleared canvas buffer.
      pending = true;
    }),
  );
  return {
    recorder,
    presented() {
      if (!pending) return;
      pending = false;
      attempt(() => {
        const matches = recorder.guard(() => recorder.observe(simulation()));
        const preview = document.createElement('canvas');
        const scale = Math.min(1, 960 / Math.max(canvas.width, canvas.height));
        preview.width = Math.max(1, Math.round(canvas.width * scale));
        preview.height = Math.max(1, Math.round(canvas.height * scale));
        preview.getContext('2d').drawImage(canvas, 0, 0, preview.width, preview.height);
        const bundle = recorder.capture(note.value, {
          camera: camera(),
          viewport: { width: canvas.width, height: canvas.height, dpr: devicePixelRatio },
          screenshot: preview.toDataURL('image/jpeg', 0.7),
          screenshot_scope: 'Canvas only; DOM UI is not included',
          screenshot_matches_recorded_state: matches,
        });
        exportCapture(bundle);
      });
    },
  };
}
