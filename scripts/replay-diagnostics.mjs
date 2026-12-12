// Keep replay failures small enough to return inline. Raw evidence belongs in
// the run directory, including native stdout when the application returns 1.
import { isDeepStrictEqual } from 'node:util';

const CRASH_SIGNALS = new Set([
  'SIGSEGV',
  'SIGBUS',
  'SIGABRT',
  'SIGILL',
  'SIGFPE',
  'SIGTRAP',
  'SIGSYS',
]);

// Node sets `error` only for failures it caused or observed, so a signal with no `error` was not
// sent by the verifier. A crash signal is the child's own; any other signal came from outside.
export function commandFailure(result, { label, name, timeout, maxBuffer }) {
  if (!result.error && result.status === 0) return null;
  const status = result.status ?? null;
  const signal = result.signal ?? null;
  const error = result.error?.code ?? null;
  const head = `${label} command failed; inspect ${name}.json`;
  let cause;
  let detail;
  if (error === 'ETIMEDOUT') {
    cause = 'verifier_timeout';
    detail = `: exceeded the verifier's ${timeout} ms timeout (wall clock, host sleep included); killed with ${signal}`;
  } else if (error === 'ENOBUFS') {
    cause = 'verifier_output_limit';
    detail = `: wrote more than ${maxBuffer} bytes to stdout; killed with ${signal}`;
  } else if (result.error) {
    cause = 'spawn_error';
    detail = `: could not run: ${String(result.error)}`;
  } else if (signal && CRASH_SIGNALS.has(signal)) {
    cause = 'crash_signal';
    detail = `: crashed with ${signal} (the verifier did not send it; check ${name}.stderr.log and DiagnosticReports)`;
  } else if (signal) {
    cause = 'external_signal';
    detail = `: terminated by ${signal} from outside the verifier (no verifier timeout or output limit was reached)`;
  } else {
    cause = 'exit_status';
    detail = `: exited with status ${status}`;
  }
  return { cause, status, signal, error, message: head + detail };
}

export function mismatch(a, b, path = '') {
  if (a === b) return null; // Includes JSON's equivalent numeric spellings and signed zero.
  if (
    a === null ||
    b === null ||
    typeof a !== 'object' ||
    typeof b !== 'object' ||
    Array.isArray(a) !== Array.isArray(b)
  )
    return path;
  const keys = [...new Set([...Object.keys(a), ...Object.keys(b)])].sort();
  for (const key of keys) {
    const next = path + '/' + key.replaceAll('~', '~0').replaceAll('/', '~1');
    if (!Object.hasOwn(a, key) || !Object.hasOwn(b, key)) return next;
    const found = mismatch(a[key], b[key], next);
    if (found !== null) return found;
  }
  return null;
}
export function same(expected, actual, label, retain = () => {}) {
  // On matching JSON there is no diagnostic pointer to construct. Keep the
  // ordered diff for failures and for JSON-equivalent values such as -0 and 0.
  if (isDeepStrictEqual(expected, actual)) return;
  const path = mismatch(expected, actual);
  if (path !== null) {
    retain(label + '-expected', expected);
    retain(label + '-actual', actual);
    const diagnostic = {
      code: 'exact_snapshot_mismatch',
      comparison: label.slice(0, 128),
      comparison_truncated: label.length > 128,
      path: path.slice(0, 1024),
      path_truncated: path.length > 1024,
      expected: mismatchValue(expected, path),
      actual: mismatchValue(actual, path),
    };
    const error = new Error(
      `${diagnostic.comparison}: exact snapshot mismatch at ${diagnostic.path || '<root>'}`,
    );
    error.diagnostic = diagnostic;
    throw error;
  }
}
// Keep full values in the retained snapshots. Compact diagnostics expose scalars
// and container sizes without serializing a potentially huge mismatching subtree.
export function mismatchValue(root, path) {
  const { exists, value } = jsonPointer(root, path);
  if (!exists) return { exists: false };
  const type = value === null ? 'null' : Array.isArray(value) ? 'array' : typeof value;
  if (type === 'array' || type === 'object')
    return {
      exists: true,
      type,
      size: type === 'array' ? value.length : Object.keys(value).length,
      truncated: true,
    };
  return {
    exists: true,
    type,
    value: type === 'string' ? value.slice(0, 256) : value,
    truncated: type === 'string' && value.length > 256,
  };
}

export function jsonPointer(value, path) {
  if (path === '') return { exists: true, value };
  for (const part of path.slice(1).split('/')) {
    const key = part.replaceAll('~1', '/').replaceAll('~0', '~');
    if (
      value === null ||
      typeof value !== 'object' ||
      (Array.isArray(value) && !/^(0|[1-9][0-9]*)$/.test(key)) ||
      !Object.hasOwn(value, key)
    )
      return { exists: false, value: null };
    value = value[key];
  }
  return { exists: true, value };
}

export function replayDivergence(runtime, fault) {
  const message = `Playtest divergence at input boundary ${fault.input_boundary}`;
  const error = new Error(message);
  error.diagnostic = {
    code: 'playtest_divergence',
    message,
    runtime,
    input_boundary: fault.input_boundary,
    tick: fault.tick,
    expected: fault.expected,
    actual: fault.actual,
  };
  return error;
}

export function nativeProofFailure(reply, label, status, evidence) {
  const result = reply?.result;
  if (result?.fault?.code === 'playtest_divergence') {
    const error = replayDivergence('native', result.fault);
    error.diagnostic.evidence = evidence;
    return error;
  }
  // A runtime fault marks every assertion failed, including goals whose
  // values still match. Show the cause before looking for a failed goal.
  const cause = reply?.error ?? result?.fault;
  const failed =
    !cause && Array.isArray(result?.assertions)
      ? result.assertions.find((item) => item?.passed === false)
      : undefined;
  // Put the pointer and operator ahead of possibly large expected/actual
  // JSON values so the bounded diagnostic still identifies the failed goal.
  const detail = failed
    ? { path: failed.path, op: failed.op, expected: failed.expected, ...failed }
    : (cause ?? result?.failure ?? 'Missing passing result');
  const summary = JSON.stringify(detail).slice(0, 1024);
  const error = new Error(
    `${label} failed (exit ${status}). ${summary}${evidence ? ' See ' + evidence : ''}`,
  );
  error.diagnostic = failed
    ? {
        code: 'scenario_assertion_failed',
        path: failed.path?.slice(0, 1024),
        path_truncated: failed.path?.length > 1024,
        op: failed.op,
        expected: mismatchValue(failed, '/expected'),
        actual:
          failed.actual_exists === false ? { exists: false } : mismatchValue(failed, '/actual'),
        evidence,
      }
    : { code: cause?.code ?? 'native_command_failed', summary, evidence };
  return error;
}
