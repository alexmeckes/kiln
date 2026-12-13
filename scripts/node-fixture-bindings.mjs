// Keep generated Node adapters out of acceptance evidence. A caller supplies
// its synchronous runner so its process timeouts and diagnostics still apply.
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import { basename, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const require = createRequire(import.meta.url);
const executable = process.platform === 'win32' ? 'wasm-bindgen.exe' : 'wasm-bindgen';
const pinned = fileURLToPath(new URL(`../.tools/bin/${executable}`, import.meta.url));

// Run the consumer before cleanup. In particular, a bounded child process
// needs the JS and Wasm files until it exits, including on timeout.
export function withNodeBindingsSync(
  run,
  wasm,
  consume,
  bindgen = process.env.WASM_BINDGEN || pinned,
) {
  const directory = mkdtempSync(join(tmpdir(), 'engine-node-bindings-'));
  let failure;
  try {
    run(bindgen, [wasm, '--target', 'nodejs', '--out-dir', directory]);
    writeFileSync(join(directory, 'package.json'), '{"type":"commonjs"}\n');
    return consume(join(directory, `${basename(wasm, '.wasm')}.js`));
  } catch (error) {
    failure = error;
    throw error;
  } finally {
    try {
      rmSync(directory, { recursive: true, force: true });
    } catch (error) {
      if (!failure) throw error;
      throw new AggregateError(
        [failure, error],
        `${failure.message}. Cleanup failed: ${error.message}`,
      );
    }
  }
}

// wasm-bindgen's Node target loads its Wasm bytes eagerly on require().
export function loadNodeBindings(run, wasm, bindgen) {
  return withNodeBindingsSync(run, wasm, require, bindgen);
}
