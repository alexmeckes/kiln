#!/usr/bin/env python3
"""Run a pinned declared suite through existing CPU-only native feedback batches.

This is an early gameplay gate, not paired-build or device acceptance. Requests
retain assertions and save boundaries; full results can serve later exact checks.
Each batch's worker deadline is sized from its ticks, within --timeout and the
worker ceiling. A batch the worker's output bound rejects is retried as two halves,
and each batch summary names the planned batch it came from.
"""
import argparse
import hashlib
import importlib.util
import json
from pathlib import Path
import signal
import subprocess
import sys
import time

import pathlib as _kiln_pathlib, sys as _kiln_sys
if str((_kiln_pathlib.Path(__file__).resolve().parents[1] / 'dev')) not in _kiln_sys.path: _kiln_sys.path.insert(0, str(_kiln_pathlib.Path(__file__).resolve().parents[1] / 'dev'))
from verify_resume import atomic_json, digest
from verification_sources import Failure, inventory, require_same
from verification_case_progress import watch_cases
from verification_diagnostics import (MAX_CAUSES, MAX_DEADLINE_MS, MS_PER_TICK, deadline_ms,
                                     scenario_failure_causes)

ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location('desktop_proof', ROOT / 'scripts/verify/check-desktop-export.py')
desktop = importlib.util.module_from_spec(spec)
spec.loader.exec_module(desktop)


class InvalidFeedback(ValueError):
    def __init__(self, message, diagnostics=None, truncated=False):
        super().__init__(message)
        self.diagnostics = diagnostics or []
        self.diagnostics_truncated = truncated


def require(condition, message):
    if not condition:
        raise InvalidFeedback(message)


def prepare(project, suite):
    rows = suite.get('cases', [])
    require(isinstance(rows, list) and 0 < len(rows) <= 128 and len(rows) == suite.get('case_count'),
            'Expected the complete declared suite (1–128 cases)')
    cases, pins, total = [], {}, 0
    for index, row in enumerate(rows):
        relative = row['path']
        path = project / relative
        require(not Path(relative).is_absolute() and '..' not in Path(relative).parts
                and path.resolve().is_relative_to(project) and not path.is_symlink(), 'Unsafe scenario path')
        require(path.is_file() and path.stat().st_size <= 8 * 1024 * 1024, 'Missing or oversized scenario')
        raw = path.read_bytes()
        total += len(raw)
        require(total <= 8 * 1024 * 1024, 'Suite source exceeds 8 MiB')
        require(hashlib.sha256(raw).hexdigest() == row['revision'], 'Scenario changed since suite discovery')
        require(relative not in pins, 'Duplicate declared scenario')
        scenario = json.loads(raw)
        require(isinstance(scenario, dict), 'Expected a scenario object')
        ticks = scenario.get('ticks', 1)
        require(type(ticks) is int and 0 <= ticks <= 100000, 'Scenario exceeds native feedback tick bounds')
        # Keep gameplay, assertions, live UI observations and saves unchanged.
        scenario['response'] = {'mode': 'full'}
        cases.append({'id': str(index), 'scenario': scenario})
        pins[relative] = row['revision']
    return cases, pins


# Most ticks one batch can hold and still be budgeted under the worker ceiling.
BATCH_TICKS = MAX_DEADLINE_MS // MS_PER_TICK


def batches(cases):
    group, ticks = [], 0
    for case in cases:
        count = case['scenario'].get('ticks', 1)
        if group and (len(group) == 50 or ticks + count > BATCH_TICKS):
            yield group
            group, ticks = [], 0
        group.append(case)
        ticks += count
    if group:
        yield group


def split_on_output_limit(envelope, group):
    """True when the worker's output bound rejected a batch that can still be halved."""
    error = envelope.get('error')
    return (envelope.get('ok') is not True and len(group) > 1 and isinstance(error, dict)
            and error.get('code') == 'debug_worker_output_limit')


def recheck(project, pins):
    for path, expected in pins.items():
        require(hashlib.sha256((project / path).read_bytes()).hexdigest() == expected,
                'Declared scenario changed during native feedback')


def check_result(value, group, paths=None):
    require(value.get('scope') == 'native_feedback_batch' and value.get('acceptance') is False,
            'Expected native feedback evidence, not acceptance')
    rows = value.get('cases', [])
    require(isinstance(rows, list) and all(isinstance(row, dict) for row in rows)
            and value.get('case_count') == len(group)
            and [r.get('id') for r in rows] == [c['id'] for c in group],
            'Native feedback omitted or reordered cases')
    require(all(row.get('result') is None or isinstance(row['result'], dict) for row in rows),
            'Native feedback returned a malformed result')
    checkpoints = {case['id'] for case in group if case['scenario'].get('checkpoint_at') is not None}
    diagnostics, truncated = scenario_failure_causes(rows, paths or {}, checkpoints)
    for row, case in zip(rows, group):
        result = row.get('result') or {}
        label = (paths or {}).get(case['id'], case['id'])
        if row.get('outcome') != 'passed' or result.get('passed') is not True:
            raise InvalidFeedback(f"Native scenario {label[:1024]} failed; inspect retained batch evidence",
                                  diagnostics, truncated)
        if case['scenario'].get('checkpoint_at') is not None:
            continuation = result.get('continuation')
            if not isinstance(continuation, dict) or continuation.get('passed') is not True:
                raise InvalidFeedback(f"Native scenario {label[:1024]} did not pass save continuation",
                                      diagnostics, truncated)
    require(value.get('passed') is True, 'Native feedback did not pass')


def summarize_case(row, path, evidence):
    # Compact scenario output can still contain a large continuation witness.
    # Keep the coordinator report readable within its diagnostic byte bound;
    # batch evidence retains the original result, assertions and saved state.
    result = row.get('result') or {}
    summary = {'passed': result.get('passed')}
    if 'continuation' in result:
        summary['continuation'] = {'passed': result['continuation'].get('passed')}
    return {'path': path, 'id': row['id'], 'outcome': row.get('outcome'),
            'elapsed_ms': row.get('elapsed_ms'), 'result': summary, 'evidence': evidence}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--project', type=Path, required=True)
    parser.add_argument('--engine', type=Path, required=True)
    parser.add_argument('--suite', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--timeout', type=int, default=1800)
    args = parser.parse_args()
    args.project = args.project.resolve()
    args.output.mkdir(parents=True, exist_ok=False)
    report = {'passed': False, 'acceptance': False, 'batches': [], 'cases': []}
    started = time.monotonic()
    def interrupted(_signum, _frame):
        raise KeyboardInterrupt('Native feedback cancelled')
    signal.signal(signal.SIGTERM, interrupted)
    try:
        sources = inventory(args.project)
        suite = json.loads(args.suite.read_text(encoding='utf-8'))['result']
        cases, pins = prepare(args.project, suite)
        paths = {str(index): row['path'] for index, row in enumerate(suite['cases'])}
        report.update(suite_id=suite['suite_id'], case_count=len(cases))
        evidence = {'version': 1, 'suite_id': suite['suite_id'],
                    'manifest_revision': suite['manifest_revision'],
                    'cases': [{'id': str(i), 'path': row['path'], 'revision': row['revision']}
                              for i, row in enumerate(suite['cases'])], 'batches': []}
        identity = None
        failed_cases = None
        announced = set()
        # (planned batch index, cases): halves of a rejected batch keep its planned index.
        pending = list(enumerate(batches(cases)))
        index = 0
        while pending:
            planned, group = pending.pop(0)
            recheck(args.project, pins)
            request = args.output / f'batch-{index}.request.json'
            result_path = args.output / f'batch-{index}.json'
            # Pretty printing large input tapes can exceed the CLI's 16 MiB
            # document bound despite a small authored suite. This owned request
            # is closed before the child starts, so it needs no publication step.
            timeout_ms = deadline_ms(sum(c['scenario'].get('ticks', 1) for c in group), args.timeout)
            payload = json.dumps({'cases': group, 'timeout_ms': timeout_ms},
                                 ensure_ascii=False, separators=(',', ':')).encode('utf-8')
            require(len(payload) <= 16 * 1024 * 1024, 'Native feedback request exceeds the CLI 16 MiB bound')
            request.write_bytes(payload)
            with result_path.open('wb') as output, watch_cases(
                    group, paths, args.engine, args.project, args.timeout, announced) as env:
                completed = desktop.run_owned([args.engine, '--compact-json', 'feedback', '--project', args.project,
                                               '--batch', '--request', request], args.timeout, stdout=output, env=env)
            envelope = json.loads(result_path.read_text(encoding='utf-8'))
            if split_on_output_limit(envelope, group):
                # The worker's stdout is bounded (128 MiB) and its size depends on the
                # cases' evidence, not on ticks (EI-904). Retry the batch as two halves;
                # the failed attempt's files are overwritten by the first half, and cases it
                # already announced are not announced again.
                half = len(group) // 2
                pending[:0] = [(planned, group[:half]), (planned, group[half:])]
                continue
            require(envelope.get('ok') is True, f"Native feedback rejected: {envelope.get('error')}")
            value = envelope['result']
            report['batches'].append({k: value.get(k) for k in (
                'source_hash', 'identities', 'native_sha256', 'build_route', 'cargo_output', 'timings_ms')}
                                    | {'timeout_ms': timeout_ms, 'planned_batch': planned})
            for row in value.get('cases', []):
                report['cases'].append(summarize_case(row, paths[row['id']], result_path.name))
            current = (value.get('source_hash'), value.get('native_sha256'))
            require(all(current) and (identity is None or current == identity), 'Native build changed between batches')
            identity = current
            try:
                check_result(value, group, paths)
                require(completed.returncode == 0, 'Native feedback process failed')
            except InvalidFeedback as error:
                if not error.diagnostics:
                    raise
                # Finish the remaining declared native batches. Failed suites
                # never publish the reusable evidence index.
                if failed_cases is None:
                    failed_cases = error
                else:
                    combined = failed_cases.diagnostics + error.diagnostics
                    failed_cases.diagnostics = combined[:MAX_CAUSES]
                    failed_cases.diagnostics_truncated |= error.diagnostics_truncated or len(combined) > MAX_CAUSES
            recheck(args.project, pins)
            index += 1
            evidence['batches'].append({'request': request.name, 'request_sha256': digest(request),
                                        'result': result_path.name, 'result_sha256': digest(result_path)})
            print(json.dumps({'engine_progress': True, 'phase': 'native_feedback',
                              'status': 'passed' if failed_cases is None else 'failed',
                              'completed': len(report['cases']), 'total': len(cases)}), file=sys.stderr, flush=True)
        require_same(sources, inventory(args.project))
        if failed_cases is not None:
            raise failed_cases
        report.update(passed=True, source_hash=identity[0])
        evidence.update(source_hash=identity[0], native_sha256=identity[1], sources=sources)
        atomic_json(args.output / 'evidence.json', evidence)
        report['evidence_sha256'] = digest(args.output / 'evidence.json')
    except (Failure, OSError, ValueError, KeyError, TypeError, IndexError, KeyboardInterrupt, subprocess.SubprocessError) as error:
        report['error'] = {'code': 'native_feedback_failed', 'message': str(error)[:2000]}
        if isinstance(error, InvalidFeedback) and error.diagnostics:
            report['diagnostics'] = error.diagnostics
            report['diagnostics_truncated'] = error.diagnostics_truncated
    finally:
        report['seconds'] = time.monotonic() - started
        atomic_json(args.output / 'report.json', report)
    return 0 if report['passed'] else 1


if __name__ == '__main__':
    sys.exit(main())
