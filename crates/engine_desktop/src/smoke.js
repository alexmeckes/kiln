// Injected only when the native executable receives --smoke-report.
// It uses the existing measured player observations and actual player buttons.
(() => {
  const phase = __SMOKE_PHASE__;
  const errors = [];
  const recordError = (error) => {
    if (errors.length < 16) errors.push(String(error).slice(0, 4096));
  };
  window.addEventListener('error', (event) => recordError(event.message));
  window.addEventListener('unhandledrejection', (event) => recordError(event.reason));
  const delay = () => new Promise((resolve) => setTimeout(resolve, 25));
  const until = async (test, description) => {
    const deadline = performance.now() + 60000;
    while (!test()) {
      if (performance.now() > deadline) throw new Error(`Timed out waiting for ${description}`);
      const fault = document.getElementById('error');
      if (fault && !fault.hidden) throw new Error(fault.textContent);
      await delay();
    }
  };
  const send = (report) => window.ipc.postMessage(JSON.stringify(report));
  const reportProgress = (stage) => {
    const progress = window.enginePlayer?.progress();
    // Six fixed stages at most. These observations explain a timeout; none
    // satisfies the native process's final success contract.
    send({
      kind: 'smoke_progress',
      phase,
      app_id: window.engineDesktop?.app_id,
      stage,
      elapsed_ms: performance.now(),
      visibility: document.visibilityState,
      focused: document.hasFocus(),
      frames: progress?.frames ?? null,
      tick: progress?.tick ?? null,
    });
  };
  const run = async () => {
    reportProgress('waiting_for_player');
    await until(() => window.enginePlayer && window.engineDesktop, 'player module');
    reportProgress('player_module');
    await window.enginePlayer.ready;
    reportProgress('player_ready');
    await until(() => {
      const progress = window.enginePlayer.progress();
      return progress.frames >= 2 && progress.tick >= 2;
    }, 'rendered frames and simulation ticks');
    reportProgress('frames_and_ticks');
    const canvas = document.getElementById('canvas');
    if (!isSecureContext || !crypto.subtle || !canvas.width || !canvas.height)
      throw new Error('Desktop player lacks secure hashing or canvas dimensions');
    const profile = window.enginePlayer.profile();
    if (!profile.renderer) throw new Error('Desktop renderer did not report capabilities');
    const pause = document.getElementById('pause');
    if (pause.textContent === 'Pause') pause.click();
    await until(() => pause.textContent === 'Resume', 'paused player');
    reportProgress('paused');
    let saveJson = null;
    if (phase !== 'ready') {
      document.getElementById('save-slot').value = 'desktop-smoke';
      const button = document.getElementById(phase === 'save' ? 'save' : 'load');
      await until(() => !button.disabled, 'save controls');
      button.click();
      const prefix = phase === 'save' ? 'Saved ' : 'Loaded ';
      await until(() => {
        const status = document.getElementById('save-status');
        if (status.textContent.includes('failed:')) throw new Error(status.textContent);
        return status.textContent.startsWith(prefix);
      }, 'save operation');
      reportProgress(phase === 'save' ? 'saved' : 'loaded');
      const listResponse = await fetch(window.engineDesktop.storage_url, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ action: 'get_all' }),
      });
      const list = await listResponse.json();
      if (!list.ok) throw new Error(JSON.stringify(list.error));
      const slot = list.result.find((item) => item.slot === 'desktop-smoke');
      if (!slot) throw new Error('Native save slot is missing');
      const response = await fetch(window.engineDesktop.storage_url, {
        method: 'POST',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify({ action: 'get', id: slot.id }),
      });
      const record = await response.json();
      if (!record.ok) throw new Error(JSON.stringify(record.error));
      saveJson = record.result.json;
    }
    send({
      passed: errors.length === 0,
      phase,
      app_id: window.engineDesktop.app_id,
      origin: location.origin,
      backend: profile.renderer,
      progress: window.enginePlayer.progress(),
      canvas: { width: canvas.width, height: canvas.height },
      secure_context: isSecureContext,
      snapshot: window.enginePlayer.snapshot(),
      save_json: saveJson,
      errors,
    });
  };
  run().catch((error) =>
    send({
      passed: false,
      phase,
      app_id: window.engineDesktop?.app_id,
      errors: [...errors, String(error), ...(error?.stack ? [error.stack] : [])],
    }),
  );
})();
