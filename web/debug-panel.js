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

// Studio is a client of the same guarded debugger operations used by coding agents.
export function mountDebugger({
  api,
  scenePath,
  sceneMode = () => 'scene',
  projectId,
  preview,
  onError,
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
}
