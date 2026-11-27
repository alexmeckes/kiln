"""Bounded native failure context; never evaluates assertions or grants acceptance."""
import sys

MAX_CAUSES = 8
OPERATORS = ('eq', 'exists', 'lt', 'lte', 'gt', 'gte')
CODES = ('scenario_assertion_failed', 'scenario_runtime_fault', 'scenario_execution_failed',
         'scenario_continuation_failed', 'scenario_result_failed', 'scenario_ui_assertion_failed',
         'scenario_ui_observation_missing', 'scenario_ui_continuation_mismatch')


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
        yield {'path': pointer, 'op': op, 'assertion_index': index, 'numeric': assertion.get('numeric'),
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
            'Complete UI observations differ after save restoration; inspect batch evidence', run='restored')


def scenario_failure_causes(rows, paths, checkpoints):
    """Read already-evaluated failures. Faulted assertions are not independent bugs."""
    causes = []
    truncated = False

    def add(code, scenario, message, **context):
        nonlocal truncated
        if len(causes) == MAX_CAUSES:
            truncated = True
            return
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
            message = fault.get('message') if isinstance(fault, dict) else fault
            add('scenario_runtime_fault', path, message if isinstance(message, str) else 'Scenario runtime fault; inspect batch evidence')
        else:
            for assertion in failed_assertions(result.get('assertions')):
                add('scenario_assertion_failed', path,
                    f'Assertion {assertion["op"]} failed at {assertion["path"][:1024] or "<root>"}', **assertion)
        ui_failure_causes(result, continuation, path, add)
        if (isinstance(continuation, dict) and continuation.get('passed') is not True
                or row['id'] in checkpoints and not isinstance(continuation, dict)):
            add('scenario_continuation_failed', path, 'Save continuation failed or its evidence is missing; inspect batch evidence')
        if len(causes) == before and not truncated:
            add('scenario_result_failed', path, 'Scenario failed without a supported assertion diagnostic; inspect batch evidence')
    return causes, truncated
