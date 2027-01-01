// Format Rust like `cargo fmt --all`. Windows cannot start that command here: it
// passes every target to one rustfmt process and exceeds the 32,767-character
// command line limit. There, pass the same targets to rustfmt in batches.
import { spawn, spawnSync } from 'node:child_process';
import { join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('../', import.meta.url));
const MAX_CHARACTERS = 24_000;
const PROCESSES = 4;

/** Group target files by edition, keeping each group's arguments under `limit`. */
export function batchTargets(targets, limit = MAX_CHARACTERS) {
  const batches = [];
  const open = new Map();
  for (const { edition, path } of targets) {
    // Allow for quotes and the separating space.
    const size = path.length + 3;
    let batch = open.get(edition);
    if (!batch || batch.size + size > limit) {
      batch = { edition, files: [], size: 0 };
      open.set(edition, batch);
      batches.push(batch);
    }
    batch.files.push(path);
    batch.size += size;
  }
  return batches.map(({ edition, files }) => ({ edition, files }));
}

function metadata(manifest) {
  const result = spawnSync(
    'cargo',
    ['metadata', '--no-deps', '--format-version', '1', '--manifest-path', manifest],
    { cwd: root, encoding: 'utf8', maxBuffer: 256 * 1024 * 1024 },
  );
  if (result.error) throw result.error;
  if (result.status !== 0) throw new Error(result.stderr);
  return JSON.parse(result.stdout).packages;
}

/** Every target of the workspace and, as `--all` does, its local path dependencies. */
export function rustTargets() {
  const targets = new Map();
  const seen = new Set();
  const pending = [join(root, 'Cargo.toml')];
  while (pending.length) {
    const manifest = pending.pop();
    if (seen.has(resolve(manifest))) continue;
    const packages = metadata(manifest);
    seen.add(resolve(manifest));
    for (const item of packages) seen.add(resolve(item.manifest_path));
    for (const item of packages) {
      for (const target of item.targets) {
        targets.set(resolve(target.src_path), target.edition);
      }
      for (const dependency of item.dependencies) {
        if (dependency.path) pending.push(join(dependency.path, 'Cargo.toml'));
      }
    }
  }
  return [...targets]
    .map(([path, edition]) => ({ edition, path: relative(root, path) }))
    .sort((a, b) => (a.path < b.path ? -1 : 1));
}

function run(command, args) {
  return new Promise((done, fail) => {
    const child = spawn(command, args, { cwd: root, stdio: 'inherit' });
    child.on('error', fail);
    child.on('exit', (code) => done(code ?? 1));
  });
}

async function main(args) {
  const unknown = args.filter((argument) => argument !== '--check');
  if (unknown.length) throw new Error(`Unknown option: ${unknown.join(' ')}`);
  const check = args.includes('--check') ? ['--check'] : [];
  if (process.platform !== 'win32') {
    return run('cargo', ['fmt', '--all', ...(check.length ? ['--', ...check] : [])]);
  }
  const batches = batchTargets(rustTargets());
  let status = 0;
  await Promise.all(
    Array.from({ length: PROCESSES }, async () => {
      for (let batch = batches.shift(); batch; batch = batches.shift()) {
        const code = await run('rustfmt', ['--edition', batch.edition, ...check, ...batch.files]);
        status ||= code;
      }
    }),
  );
  return status;
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  process.exitCode = await main(process.argv.slice(2));
}
