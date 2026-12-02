"""Bounded native failure context; never evaluates assertions or grants acceptance."""
import json
from pathlib import Path
import re
import sys

MAX_CAUSES = 8
OPERATORS = ('eq', 'exists', 'lt', 'lte', 'gt', 'gte')
CODES = ('playtest_divergence', 'scenario_assertion_failed', 'scenario_runtime_fault', 'scenario_execution_failed',
         'scenario_continuation_failed', 'scenario_result_failed', 'scenario_ui_assertion_failed',
         'scenario_ui_observation_missing', 'scenario_ui_continuation_mismatch')
MAX_DIFF_NODES = 10000
MAX_DIFF_DEPTH = 64
MAX_DIFF_KEY_CHARS = 1024 * 1024
MISSING = object()


# The native gate's deadline before EN-36, kept as the floor.
MIN_DEADLINE_MS = 120_000
# The feedback worker's ceiling (crates/engine_cli/src/toolchain/feedback.rs MAX_TIMEOUT_MS).
MAX_DEADLINE_MS = 1_800_000
# Deadline budget per tick: 40 ticks/s, under the slowest dev rate measured on a loaded host.
MS_PER_TICK = 25


def deadline_ms(ticks, timeout_s):
    """Native feedback worker deadline for `ticks`: 25 ms per tick, at least 120 s, at most
    the smaller of --timeout and the worker ceiling. A --timeout of 120 s or less gives
    exactly timeout * 1000, and 4,800 ticks or fewer get exactly 120 s."""
    return min(timeout_s * 1000, MAX_DEADLINE_MS, max(MIN_DEADLINE_MS, ticks * MS_PER_TICK))


def scenario_rerun(engine, project, scenario, timeout, ticks=None):
    """Build argv only for an original declared path still present in the project.

    The deadline follows the scenario's own ticks: the pinned value when given,
    otherwise the file's. A file that is not a scenario object with integer ticks
    gets no rerun."""
    relative = Path(scenario)
    if relative.is_absolute() or '..' in relative.parts:
        return None
    path = project / relative
    try:
        if path.resolve(strict=True) != path or not path.is_file():
            return None
        if ticks is None:
            value = json.loads(path.read_bytes())
            ticks = value.get('ticks', 1) if isinstance(value, dict) else None
    except (OSError, RuntimeError, ValueError):
        return None
    if type(ticks) is not int:
        return None
    return {"scenario": scenario, "command": [
        str(engine), "feedback", "--project", str(project), "--request", str(path),
        "--timeout-ms", str(deadline_ms(ticks, timeout))]}


def value_preview(value, exists=True):
    if not exists:
        return {'exists': False}
    kind = ('null' if value is None else 'boolean' if type(value) is bool else
            'number' if type(value) in (int, float) else 'string' if isinstance(value, str) else
            'array' if isinstance(value, list) else 'object')
    preview = {'exists': True, 'type': kind, 'truncated': False}
    if kind in ('array', 'object'):
        preview.update(size=len(value), truncated=True)
    elif kind == 'string':
        preview.update(value=value[:256], truncated=len(value) > 256)
    else:
        preview['value'] = value
    return preview


def checked_preview(value):
    """Copy only the supported preview fields from a child report."""
    if not isinstance(value, dict) or type(value.get('exists')) is not bool:
        return None
    if not value['exists']:
        return {'exists': False}
    kind, scalar = value.get('type'), value.get('value')
    preview = {'exists': True, 'type': kind, 'truncated': value.get('truncated') is True}
    if kind in ('object', 'array'):
        size = value.get('size')
        if type(size) is not int or not 0 <= size <= 2 ** 53 - 1:
            return None
        preview.update(size=size, truncated=True)
    elif kind == 'string' and isinstance(scalar, str):
        preview.update(value=scalar[:256], truncated=preview['truncated'] or len(scalar) > 256)
    elif ((kind == 'null' and 'value' in value and scalar is None)
          or (kind == 'boolean' and type(scalar) is bool)
          or (kind == 'number' and type(scalar) in (int, float)
              and -sys.float_info.max <= scalar <= sys.float_info.max)):
        preview['value'] = scalar
    else:
        return None
    return preview


def first_difference(expected, actual):
    """Find one recorded JSON difference, with bounded traversal and previews.

    This is diagnostic work after a failed engine verdict, never an acceptance
    check. Do not use Python container equality: it recurses without our limits
    and considers booleans equal to numbers.
    """
    visited, key_chars = 0, 0

    def visit(left, right, path='', clipped=False, depth=0):
        nonlocal visited, key_chars
        if visited == MAX_DIFF_NODES or depth > MAX_DIFF_DEPTH:
            return {'status': 'limit_reached', 'reason': 'nodes' if visited == MAX_DIFF_NODES else 'depth'}
        visited += 1
        if left is MISSING or right is MISSING:
            different = True
        elif type(left) in (int, float) and type(right) in (int, float):
            different = left != right
        elif type(left) is not type(right):
            different = True
        elif isinstance(left, (dict, list)):
            different = False
        else:
            different = left != right
        if different:
            return {'status': 'different', 'path': path, 'path_truncated': clipped,
                    'expected': value_preview(left, left is not MISSING),
                    'actual': value_preview(right, right is not MISSING)}

        def child(key, a, b):
            # Carry the values directly so clipping never changes which value is
            # reported. Never construct an unbounded escaped pointer or subtree.
            segment = key[:1025].replace('~', '~0').replace('/', '~1')
            next_path = path + '/' + segment
            return visit(a, b, next_path[:1024], clipped or len(key) > 1025 or len(next_path) > 1024, depth + 1)

        if isinstance(left, dict):
            # Bound key sorting/allocation as well as visited values.
            if len(left) + len(right) > MAX_DIFF_NODES - visited:
                return {'status': 'limit_reached', 'reason': 'keys'}
            key_chars += sum(map(len, left)) + sum(map(len, right))
            if key_chars > MAX_DIFF_KEY_CHARS:
                return {'status': 'limit_reached', 'reason': 'keys'}
            for key in sorted(left.keys() | right.keys()):
                found = child(key, left.get(key, MISSING), right.get(key, MISSING))
                if found:
                    return found
        elif isinstance(left, list):
            for index in range(max(len(left), len(right))):
                found = child(str(index), left[index] if index < len(left) else MISSING,
                              right[index] if index < len(right) else MISSING)
                if found:
                    return found
        return None

    difference = visit(expected, actual) or {'status': 'no_difference'}
    return {**difference, 'visited_nodes': visited}


def continuation_difference(result, continuation, comparison):
    unavailable = {'comparison': comparison, 'status': 'unavailable', 'reason': 'missing_evidence'}
    if not isinstance(continuation, dict):
        return unavailable
    if result.get('fault') is not None or continuation.get('fault') is not None:
        return {**unavailable, 'reason': 'faulted_run'}
    if comparison == 'snapshot':
        expected, actual = result.get('snapshot'), continuation.get('restored_snapshot')
        if not isinstance(expected, dict) or not isinstance(actual, dict):
            return unavailable
    else:
        expected, actual = result.get('ui_observations'), continuation.get('restored_ui_observations')
        checkpoint = continuation.get('checkpoint_at')
        if (type(checkpoint) is not int or not 0 <= checkpoint <= 100000
                or not isinstance(expected, list) or not isinstance(actual, list)
                or len(expected) > 16 or len(actual) > 16
                or not all(isinstance(row, dict) and type(row.get('at')) is int
                           and 0 <= row['at'] <= 100000 for row in expected)):
            return unavailable
        # Match the engine's exact subset and authored order. Earlier UI samples
        # are not replayed after a save; simulation ticks cannot select this set.
        expected = [row for row in expected if row['at'] >= checkpoint]
    return {'comparison': comparison, **first_difference(expected, actual)}


def checked_difference(value):
    if not isinstance(value, dict) or value.get('comparison') not in ('snapshot', 'ui_observations'):
        return None
    status = value.get('status')
    difference = {'comparison': value['comparison'], 'status': status}
    if status == 'unavailable':
        if value.get('reason') not in ('missing_evidence', 'faulted_run'):
            return None
        return {**difference, 'reason': value['reason']}
    visited = value.get('visited_nodes')
    if type(visited) is not int or not 0 <= visited <= MAX_DIFF_NODES:
        return None
    difference['visited_nodes'] = visited
    if status == 'limit_reached':
        if value.get('reason') not in ('nodes', 'depth', 'keys'):
            return None
        difference['reason'] = value['reason']
    elif status == 'different':
        path = value.get('path')
        if not isinstance(path, str):
            return None
        difference.update(path=path[:1024], path_truncated=len(path) > 1024 or value.get('path_truncated') is True)
        for field in ('expected', 'actual'):
            preview = checked_preview(value.get(field))
            if preview is None:
                return None
            difference[field] = preview
    elif status != 'no_difference':
        return None
    return difference


def replay_location(value):
    boundary, tick = value.get('input_boundary'), value.get('tick')
    expected, actual = value.get('expected'), value.get('actual')
    if (type(boundary) is not int or not 0 <= boundary <= 3600
            or type(tick) is not int or not 0 <= tick <= 2 ** 53 - 1
            or not all(isinstance(h, str) and re.fullmatch(r'[0-9a-fA-F]{64}', h) for h in (expected, actual))
            or expected == actual):
        return None
    return {'input_boundary': boundary, 'tick': tick, 'expected': expected, 'actual': actual}


def checked_scenario_cause(value):
    if not isinstance(value, dict) or value.get('code') not in CODES:
        return None
    cause = {'code': value['code']}
    for field, limit in (('scenario', 1024), ('stage', 128), ('message', 2000)):
        text = value.get(field)
        if not isinstance(text, str):
            return None
        cause[field] = text[:limit]
        cause[field + '_truncated'] = len(text) > limit or value.get(field + '_truncated') is True
    if value['code'] == 'playtest_divergence':
        location = replay_location(value)
        if location is None or value.get('runtime') not in ('native', 'wasm'):
            return None
        cause.update(location, runtime=value['runtime'])
    if value['code'] in ('scenario_assertion_failed', 'scenario_ui_assertion_failed'):
        path, op, index = value.get('path'), value.get('op'), value.get('assertion_index')
        if not isinstance(path, str) or op not in OPERATORS or type(index) is not int or not 0 <= index < 128:
            return None
        cause.update(path=path[:1024], path_truncated=len(path) > 1024 or value.get('path_truncated') is True,
                     op=op, assertion_index=index)
        for field in ('expected', 'actual'):
            preview = checked_preview(value.get(field))
            if preview is None:
                return None
            cause[field] = preview
        if value.get('numeric') == 'big':
            cause['numeric'] = 'big'
    if value['code'].startswith('scenario_ui_'):
        if value.get('run') not in ('original', 'restored'):
            return None
        cause['run'] = value['run']
    if value['code'] == 'scenario_ui_continuation_mismatch' and cause['run'] != 'restored':
        return None
    if value['code'] == 'scenario_ui_assertion_failed':
        for field, maximum in (('observation_index', 15), ('input_boundary', 100000), ('tick', 2 ** 53 - 1)):
            number = value.get(field)
            if type(number) is not int or not 0 <= number <= maximum:
                return None
            cause[field] = number
        viewport = value.get('viewport')
        if not isinstance(viewport, list) or len(viewport) != 2 or not all(
                type(size) in (int, float) and 1 <= size <= 32768 for size in viewport):
            return None
        cause['viewport'] = viewport[:]
    if value['code'] == 'scenario_ui_observation_missing':
        missing = value.get('missing_count')
        if type(missing) is not int or not 1 <= missing <= 16:
            return None
        cause['missing_count'] = missing
    if value['code'] in ('scenario_continuation_failed', 'scenario_ui_continuation_mismatch') and 'difference' in value:
        difference = checked_difference(value['difference'])
        expected_comparison = 'snapshot' if value['code'] == 'scenario_continuation_failed' else 'ui_observations'
        if difference is None or difference['comparison'] != expected_comparison:
            return None
        cause['difference'] = difference
    return cause


def failed_assertions(assertions):
    """Project evaluated rows without interpreting operators or layout paths."""
    if not isinstance(assertions, list):
        return
    for index, assertion in enumerate(assertions):
        if not isinstance(assertion, dict) or assertion.get('passed') is not False:
            continue
        if type(assertion.get('actual_exists')) is not bool or 'expected' not in assertion or 'actual' not in assertion:
            continue
        pointer, op = assertion.get('path'), assertion.get('op')
        if not isinstance(pointer, str) or op not in OPERATORS:
            continue
        yield {'path': pointer, 'op': op, 'assertion_index': assertion.get('index', index), 'numeric': assertion.get('numeric'),
               'expected': value_preview(assertion['expected']),
               'actual': value_preview(assertion['actual'], assertion['actual_exists'])}


def ui_failure_causes(result, continuation, scenario, add):
    # UI rows are evaluated at observation time, before a later fault could mark
    # endpoint assertions failed. Preserve those actual UI failures even on faults.
    streams = [('original', result.get('ui_observations'), result.get('ui_observation_summary'))]
    if isinstance(continuation, dict):
        streams.append(('restored', continuation.get('restored_ui_observations'),
                        continuation.get('restored_ui_observation_summary')))
    for run, observations, summary in streams:
        for observation in observations if isinstance(observations, list) else []:
            if not isinstance(observation, dict) or observation.get('passed') is not False:
                continue
            layout = observation.get('layout')
            viewport = layout.get('viewport') if isinstance(layout, dict) else None
            for assertion in failed_assertions(observation.get('assertions')):
                add('scenario_ui_assertion_failed', scenario,
                    f'{run.capitalize()} UI assertion {assertion["op"]} failed at {assertion["path"][:1024] or "<root>"}',
                    run=run, observation_index=observation.get('index'),
                    input_boundary=observation.get('at'), tick=observation.get('tick'),
                    viewport=viewport, **assertion)
        if isinstance(summary, dict) and type(summary.get('missing')) is int and summary['missing'] > 0:
            add('scenario_ui_observation_missing', scenario,
                f'{run.capitalize()} UI observations are missing; inspect batch evidence',
                run=run, missing_count=summary['missing'])
    if isinstance(continuation, dict) and continuation.get('ui_observations_match') is False:
        add('scenario_ui_continuation_mismatch', scenario,
            'Complete UI observations differ after save restoration; inspect batch evidence',
            run='restored', compare=(result, continuation, 'ui_observations'))


def scenario_failure_causes(rows, paths, checkpoints, *, compare_states=True):
    """Read already-evaluated failures. Faulted assertions are not independent bugs."""
    causes = []
    truncated = False

    def add(code, scenario, message, *, compare=None, **context):
        nonlocal truncated
        if len(causes) == MAX_CAUSES:
            truncated = True
            return
        if compare_states and compare is not None:
            context['difference'] = continuation_difference(*compare)
            if code == 'scenario_continuation_failed' and context['difference']['status'] == 'no_difference':
                message = ('Original and restored final snapshots match. Check gameplay assertions '
                           'and UI observations for the failed continuation.')
        cause = checked_scenario_cause({'code': code, 'scenario': scenario, 'stage': 'native-feedback',
                                        'message': f'Native scenario {scenario[:1024]}: {message}', **context})
        if cause:
            causes.append(cause)

    for row in rows:
        path = paths.get(row['id'], row['id'])
        result = row.get('result') or {}
        continuation = result.get('continuation')
        if row.get('outcome') == 'passed' and result.get('passed') is True and (
                row['id'] not in checkpoints
                or isinstance(continuation, dict) and continuation.get('passed') is True):
            continue
        before = len(causes)
        if row.get('error') is not None:
            error = row['error']
            message = error.get('message') if isinstance(error, dict) else error
            add('scenario_execution_failed', path, message if isinstance(message, str) else 'Native worker failed')
            continue
        fault = result.get('fault')
        if fault is not None:
            location = replay_location(fault) if isinstance(fault, dict) and fault.get('code') == 'playtest_divergence' else None
            if location is not None:
                add('playtest_divergence', path, f"Replay diverged at input boundary {location['input_boundary']}",
                    runtime='native', **location)
            else:
                message = fault.get('message') if isinstance(fault, dict) else fault
                add('scenario_runtime_fault', path, message if isinstance(message, str) else 'Scenario runtime fault; inspect batch evidence')
        else:
            for assertion in failed_assertions(result.get('assertions')):
                add('scenario_assertion_failed', path,
                    f'Assertion {assertion["op"]} failed at {assertion["path"][:1024] or "<root>"}', **assertion)
        ui_failure_causes(result, continuation, path, add)
        if (isinstance(continuation, dict) and continuation.get('passed') is not True
                or row['id'] in checkpoints and not isinstance(continuation, dict)):
            add('scenario_continuation_failed', path, 'Save continuation failed or its evidence is missing; inspect batch evidence',
                compare=(result, continuation, 'snapshot'))
        if len(causes) == before and not truncated:
            add('scenario_result_failed', path, 'Scenario failed without a supported assertion diagnostic; inspect batch evidence')
    return causes, truncated
