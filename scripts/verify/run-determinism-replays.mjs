// Keep the original JSON text intact so Python can reject duplicate keys.
import { execFileSync } from 'node:child_process';
import { loadNodeBindings } from '../node-fixture-bindings.mjs';

function generate(bindgen, args) {
  const version = execFileSync(bindgen, ['--version'], { encoding: 'utf8' }).trim();
  if (version !== 'wasm-bindgen 0.2.129') {
    throw new Error(`Expected wasm-bindgen 0.2.129, found ${version}`);
  }
  execFileSync(bindgen, args, { stdio: ['ignore', 'ignore', 'inherit'] });
}

const bindings = loadNodeBindings(generate, process.argv[2]);
process.stdout.write(bindings.run_determinism_replays());
