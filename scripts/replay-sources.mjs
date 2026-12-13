// A manifest lets both "scenario" and "world" redirect to a newly selected worker.
// Run them in a private copy of the authored inputs with no project to dispatch to.
import assert from 'node:assert/strict';
import {
  closeSync,
  constants,
  fstatSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  openSync,
  readFileSync,
  realpathSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, relative, resolve, sep } from 'node:path';
import { setImmediate } from 'node:timers/promises';
import { evidenceHash, sourceInventory } from './native-verification-evidence.mjs';

const MAX_BYTES = 512 * 1024 * 1024;

// Node's default signal action bypasses finally. Deliver cancellation between
// synchronous worker calls and replay cases so the owner can clean up, retain
// its failure report and leave the development verifier's signal policy alone.
export function watchReplayInterrupts() {
  let signal, exitCode;
  const handlers = new Map();
  for (const [name, code] of [
    ['SIGINT', 130],
    ['SIGTERM', 143],
    ['SIGHUP', 129],
  ]) {
    const request = () => {
      signal ??= name;
      exitCode ??= code;
    };
    handlers.set(name, request);
    process.on(name, request);
  }
  return {
    get signal() {
      return signal;
    },
    get exitCode() {
      return exitCode;
    },
    async check() {
      await setImmediate();
      if (signal) throw new Error('Release replay interrupted by ' + signal);
    },
    dispose() {
      for (const [name, request] of handlers) process.off(name, request);
    },
  };
}

function requireManifestFree(root) {
  for (let folder = root; ; folder = dirname(folder)) {
    const manifest = join(folder, 'engine.toml');
    assert(!lstatSync(manifest, { throwIfNoEntry: false }), 'Replay would discover ' + manifest);
    if (folder === dirname(folder)) return;
  }
}

function checkDirectory(path) {
  assert(
    lstatSync(path).isDirectory() && realpathSync(path) === path,
    'Expected an ordinary replay directory: ' + path,
  );
}

function writeCopy(root, name, bytes) {
  // Check each parent before making the next directory. Recursive mkdir alone
  // would create directories beyond a parent that was exchanged for a link.
  let parent = root;
  checkDirectory(root);
  for (const part of name.split(sep).slice(0, -1)) {
    parent = join(parent, part);
    if (!lstatSync(parent, { throwIfNoEntry: false })) mkdirSync(parent);
    checkDirectory(parent);
  }
  writeFileSync(join(root, name), bytes, { flag: 'wx' });
}

function captureFile(project, name, digest, remaining) {
  const path = resolve(project, name);
  assert(
    path.startsWith(project + sep) &&
      relative(project, path) === name &&
      !name.split(/[\\/]/).includes('..'),
    'Unsafe replay path: ' + name,
  );
  // Recheck the parent chain and open the final component without following
  // links. A path may have been exchanged since sourceInventory read it.
  const before = lstatSync(path);
  assert(before.isFile() && realpathSync(path) === path, 'Unsafe replay source: ' + name);
  const fd = openSync(path, constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK);
  try {
    const file = fstatSync(fd);
    assert(
      file.isFile() && file.dev === before.dev && file.ino === before.ino,
      'Replay source replaced: ' + name,
    );
    assert(file.size <= remaining, 'Replay source byte limit exceeded at ' + name);
    const bytes = readFileSync(fd);
    assert(
      bytes.length === file.size && evidenceHash(bytes) === digest && realpathSync(path) === path,
      'Replay source changed while copying: ' + name,
    );
    return bytes;
  } finally {
    closeSync(fd);
  }
}

function verifyInventory(root, expected, label) {
  checkDirectory(root);
  const current = sourceInventory(root);
  for (const name of Object.keys(expected)) {
    if (expected[name] !== current[name]) throw new Error(label + ' changed or removed: ' + name);
  }
  for (const name of Object.keys(current)) {
    if (!Object.hasOwn(expected, name)) throw new Error(label + ' added: ' + name);
  }
}

export function stageReplaySources(project, { maxBytes = MAX_BYTES } = {}) {
  assert(
    Number.isSafeInteger(maxBytes) && maxBytes >= 0 && maxBytes <= MAX_BYTES,
    'Replay source byte limit must be between zero and 512 MiB',
  );
  project = resolve(project);
  assert(lstatSync(project).isDirectory(), 'Expected an ordinary replay project');
  project = realpathSync(project);
  const temporary = realpathSync(tmpdir());
  // Check before creating anything, including when TMPDIR is inside the project.
  requireManifestFree(temporary);
  assert(
    lstatSync(join(project, 'engine.toml'), { throwIfNoEntry: false })?.isFile(),
    'Expected a project with an ordinary engine.toml',
  );
  const sources = sourceInventory(project);
  assert(Object.hasOwn(sources, 'engine.toml'), 'Expected a project with engine.toml');
  const mirrored = { ...sources };
  delete mirrored['engine.toml'];
  const root = mkdtempSync(join(temporary, 'engine-replay-'));
  const stats = { files: 0, bytes: 0 };
  let disposed = false;
  function dispose() {
    if (disposed) return;
    rmSync(root, { recursive: true, force: true });
    disposed = true;
  }
  function verify() {
    assert(!disposed, 'Replay sources already disposed');
    requireManifestFree(root);
    verifyInventory(project, sources, 'Project source');
    verifyInventory(root, mirrored, 'Replay copy');
  }
  try {
    checkDirectory(root);
    for (const [name, digest] of Object.entries(mirrored)) {
      const bytes = captureFile(project, name, digest, maxBytes - stats.bytes);
      writeCopy(root, name, bytes);
      stats.files++;
      stats.bytes += bytes.length;
    }
    requireManifestFree(root);
    return { root, verify, dispose, stats };
  } catch (error) {
    dispose();
    throw error;
  }
}
