// Native smoke orchestration only; real device timing comes from the macOS check.
import assert from 'node:assert/strict';
import fs from 'node:fs/promises';
import vm from 'node:vm';

const source = (await fs.readFile('crates/engine_desktop/src/smoke.js', 'utf8')).replace(
  '__SMOKE_PHASE__',
  JSON.stringify('performance'),
);

async function run({ hiddenAt = Infinity, submissionsMissing = false, runtimeError = false } = {}) {
  let frames = 2;
  let enabled = false;
  let resetAt = null;
  let snapshotAt = null;
  const listeners = new Map();
  const messages = [];
  const document = {
    hidden: false,
    visibilityState: 'visible',
    hasFocus: () => true,
    getElementById: (id) => (id === 'error' ? { hidden: true } : { width: 960, height: 640 }),
    addEventListener: (name, listener) => listeners.set(name, listener),
    removeEventListener: (name) => listeners.delete(name),
  };
  const player = {
    ready: Promise.resolve(),
    progress: () => ({ frames, tick: frames }),
    report: () => ({ marks: { first_frame_submitted: 100 }, wasm_linear_memory_bytes: 1024 }),
    resetProfile: () => {
      resetAt = frames;
    },
    setProfiling: (value) => {
      enabled = value;
    },
    profile: () => ({
      renderer: { backend: 'Gl' },
      observed_frames: frames - resetAt,
      submissions: frames - resetAt - Number(submissionsMissing),
      steps: frames - resetAt,
      invalid_samples: 0,
    }),
    snapshot: () => {
      assert.equal(enabled, false, 'Snapshot serialization must be outside measured work');
      snapshotAt = frames;
      return { tick: frames };
    },
  };
  let completed;
  const done = new Promise((resolve) => {
    completed = resolve;
  });
  const window = {
    enginePlayer: player,
    engineDesktop: { app_id: 'test.fixture' },
    addEventListener: (name, listener) => listeners.set(name, listener),
    ipc: {
      postMessage: (json) => {
        const message = JSON.parse(json);
        messages.push(message);
        if ('passed' in message) completed(message);
      },
    },
  };
  vm.runInNewContext(source, {
    window,
    document,
    navigator: { userAgent: 'test' },
    isSecureContext: true,
    crypto: { subtle: {} },
    performance: { now: () => frames * 17 },
    setTimeout: (callback) => {
      frames++;
      assert.ok(frames < 300, 'Bounded frame wait');
      if (frames === hiddenAt) {
        document.hidden = true;
        listeners.get('visibilitychange')?.();
      }
      if (runtimeError && frames === 100) listeners.get('error')?.({ message: 'device failed' });
      queueMicrotask(callback);
    },
  });
  const result = await done;
  return { result, resetAt, snapshotAt, messages };
}

const good = await run();
assert.equal(good.result.passed, true);
assert.equal(good.resetAt, 62, 'Sixty warmup frames precede reset');
assert.equal(good.snapshotAt, 242, 'Exactly 180 measured frames in this scheduler');
assert.equal(good.result.profile.observed_frames, 180);
assert.equal((await run({ hiddenAt: 100 })).result.passed, false);
assert.equal((await run({ submissionsMissing: true })).result.passed, false);
assert.equal((await run({ runtimeError: true })).result.passed, false);
console.log('Desktop performance measurement boundaries and failure controls passed');
