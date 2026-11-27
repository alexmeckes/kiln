"""Bounded native failure context; never evaluates assertions or grants acceptance."""
import sys

MAX_CAUSES = 8
OPERATORS = ('eq', 'exists', 'lt', 'lte', 'gt', 'gte')
CODES = ('scenario_assertion_failed', 'scenario_runtime_fault', 'scenario_execution_failed',
         'scenario_continuation_failed', 'scenario_result_failed')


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
    if value['code'] == 'scenario_assertion_failed':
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
    return cause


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
            for index, assertion in enumerate(result.get('assertions', [])):
                if not isinstance(assertion, dict) or assertion.get('passed') is not False:
                    continue
                if type(assertion.get('actual_exists')) is not bool or 'expected' not in assertion or 'actual' not in assertion:
                    continue
                pointer, op = assertion.get('path'), assertion.get('op')
                if not isinstance(pointer, str) or op not in OPERATORS:
                    continue
                add('scenario_assertion_failed', path, f'Assertion {op} failed at {pointer[:1024] or "<root>"}',
                    path=pointer, op=op, assertion_index=index, numeric=assertion.get('numeric'),
                    expected=value_preview(assertion['expected']),
                    actual=value_preview(assertion['actual'], assertion['actual_exists']))
        if (isinstance(continuation, dict) and continuation.get('passed') is not True
                or row['id'] in checkpoints and not isinstance(continuation, dict)):
            add('scenario_continuation_failed', path, 'Save continuation failed or its evidence is missing; inspect batch evidence')
        if len(causes) == before and not truncated:
            add('scenario_result_failed', path, 'Scenario failed without a supported assertion diagnostic; inspect batch evidence')
    return causes, truncated
