// Keep exact JSON equality without asking Node's AssertionError to render a
// potentially quadratic diff of large physics/checkpoint arrays.
import { isDeepStrictEqual } from 'node:util';
import { createHash } from 'node:crypto';
import { writeFile } from 'node:fs/promises';
import { join } from 'node:path';

const hash = (bytes) => createHash('sha256').update(bytes).digest('hex');
const ABSENT = Symbol('absent');

function describe(value) {
  if (value === ABSENT) return { present: false };
  const text = JSON.stringify(value);
  const bytes = Buffer.byteLength(text);
  const summary =
    bytes <= 256
      ? { present: true, value }
      : { present: true, bytes, sha256: hash(text), omitted: true };
  if (typeof value === 'number') {
    // JSON.stringify normalizes signed zero. Preserve exact numeric evidence
    // separately so the locator cannot hide the reason strict equality failed.
    const bits = Buffer.alloc(8);
    bits.writeDoubleBE(value);
    summary.binary64 = bits.toString('hex');
  }
  return summary;
}

export function firstDifference(actual, expected, maximumNodes = 100_000) {
  let visited = 0;
  function visit(left, right, path) {
    if (++visited > maximumNodes)
      return { complete: false, visited_nodes: visited, reason: 'locator_node_limit' };
    if (Object.is(left, right)) return null;
    const leftObject = left !== null && typeof left === 'object';
    const rightObject = right !== null && typeof right === 'object';
    if (leftObject && rightObject && Array.isArray(left) === Array.isArray(right)) {
      if (Array.isArray(left)) {
        if (left.length !== right.length) return difference(path, left, right, 'array_length');
        for (let index = 0; index < left.length; index++) {
          const found = visit(left[index], right[index], `${path}/${index}`);
          if (found) return found;
        }
      } else {
        const keys = new Set([...Object.keys(left), ...Object.keys(right)]);
        for (const key of keys) {
          const found = visit(
            Object.hasOwn(left, key) ? left[key] : ABSENT,
            Object.hasOwn(right, key) ? right[key] : ABSENT,
            `${path}/${key.replaceAll('~', '~0').replaceAll('/', '~1')}`,
          );
          if (found) return found;
        }
      }
      return null;
    }
    return difference(path, left, right, 'value');
  }
  function difference(path, left, right, reason) {
    return {
      complete: true,
      visited_nodes: visited,
      path: path.slice(0, 1024),
      path_truncated: path.length > 1024,
      ...(path.length > 1024 ? { path_sha256: hash(path) } : {}),
      reason,
      actual: describe(left),
      expected: describe(right),
    };
  }
  return (
    visit(actual, expected, '') || { complete: true, visited_nodes: visited, difference: null }
  );
}

export async function requireExactCaptureState(actualText, expected, { output, name }) {
  const actual = JSON.parse(actualText);
  return requireExactCaptureValue(actual, expected, { output, name, actualText });
}

export async function requireExactCaptureValue(actual, expected, { output, name, actualText }) {
  if (isDeepStrictEqual(actual, expected)) return;
  actualText ??= JSON.stringify(actual);
  const actualPath = join(output, `${name}.actual.json`);
  const expectedPath = join(output, `${name}.expected.json`);
  const reportPath = join(output, `${name}.difference.json`);
  const expectedText = JSON.stringify(expected);
  const difference = firstDifference(actual, expected);
  await writeFile(actualPath, actualText, { flag: 'wx' });
  await writeFile(expectedPath, expectedText, { flag: 'wx' });
  await writeFile(
    reportPath,
    JSON.stringify(
      {
        passed: false,
        comparison: name,
        actual: {
          path: actualPath,
          bytes: Buffer.byteLength(actualText),
          sha256: hash(actualText),
        },
        expected: {
          path: expectedPath,
          bytes: Buffer.byteLength(expectedText),
          sha256: hash(expectedText),
        },
        first_difference: difference,
        scope:
          'Complete JSON values compared with isDeepStrictEqual, including exact numbers and signed zero. Only the diagnostic locator is bounded; no comparison fields were omitted.',
      },
      null,
      2,
    ) + '\n',
    { flag: 'wx' },
  );
  throw new Error(
    `${name}: complete native/Wasm values differ; first path ${difference.path || '(root or locator limit)'}. Evidence: ${reportPath}`,
  );
}

// checkpoint_json intentionally returns different envelopes for scene and world
// owners. Compare a world's complete SessionSave under the recorded label, then
// its active checkpoint; never compare the session envelope with a Checkpoint.
export async function verifyCaptureCheckpoint(simulation, native, { output, onPhase = () => {} }) {
  if (native.mode === 'session') {
    if (typeof native.session_save?.label !== 'string') {
      throw new Error('Session capture requires its complete native SessionSave and label');
    }
    onPhase('final_session_save_export');
    const text = simulation.save_game(native.session_save.label);
    const saved = JSON.parse(text);
    onPhase('final_session_save_comparison', { json_bytes: Buffer.byteLength(text) });
    await requireExactCaptureValue(saved, native.session_save, {
      output,
      name: 'final-session-save',
      actualText: text,
    });
    onPhase('final_session_save_matched');
    onPhase('final_checkpoint_comparison');
    await requireExactCaptureValue(saved.checkpoint, native.checkpoint, {
      output,
      name: 'final-checkpoint',
    });
  } else if (native.mode === 'scene') {
    onPhase('final_checkpoint_export');
    const text = simulation.checkpoint_json();
    onPhase('final_checkpoint_comparison', { json_bytes: Buffer.byteLength(text) });
    await requireExactCaptureState(text, native.checkpoint, { output, name: 'final-checkpoint' });
  } else {
    throw new Error(`Unknown checkpoint capture mode: ${native.mode}`);
  }
  onPhase('final_checkpoint_matched');
  return { exact_active_checkpoint: true, exact_session_save: native.mode === 'session' };
}
