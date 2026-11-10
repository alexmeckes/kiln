#!/usr/bin/env python3
"""Writer and validator of `engine.device-acceptance@1` (device-lab.md v1; SPK-1; standard library only).

A record keeps one run's devices, cases, parity and limitations. The rules that v1 states and this file
enforces, beyond the field bounds and the rejection of unknown fields:

* `passed` is computed, never asserted: true exactly when there is at least one case, every case is
  `passed` (and every device in the record has a case), and `parity.passed` is true. `required_classes`
  additionally demands those device classes (promotion records need iphone, mid_android, low_android).
  A stated value that differs from the computed one is rejected.
* A case that is `passed` must carry every judged metric of its class and case, each inside its
  threshold. Thresholds may only be tighter than the applicable default: `BUDGETS` (v1 "Budgets per
  device class") or, for a `channel: "lab"` record and a case of the spike table, `HOST_VIABILITY`
  (the same with v1's three spike differences: headless tick 4 ms tier A / 8 ms tier B, battery a soft
  flag above 4% per 10 minutes, frame p99, UI, render CPU, host overhead, GPU time and size recorded
  but not judged). For `floor_android` each default is an exclusion trigger.
* Flake rule: a case with attempts takes its status from them. The last attempt decides unless it
  passed; a pass after a `failed` attempt is `flaky` until three consecutive passes close the run;
  `blocked` (infrastructure) never counts as a pass.
* Evidence paths are relative and stay inside the run directory.

Subcommands: new, add-device, add-case, attach-parity, validate, from-check. `from-check` turns a
`check-mobile-player.py` or `check-ios-device.py` output directory into DL-LIFE and DL-TOUCH cases and
refuses emulator and Simulator output when writing (`--dry-run` shows the conversion and writes nothing).
Emulator and Simulator runs are functional evidence only: they never become acceptance records.
A check that stopped because the device or its connection failed (`blocked` in its report.json: a locked
device, a lost adb or devicectl connection) is recorded as `blocked`, never `failed`: it judged nothing, and a
later pass still reads `passed`. DL-TOUCH is `failed` only for a failure at or before the touch step (the
report's `stage`); a blocked run, or a failure after the touch step, adds no DL-TOUCH attempt.
"""
import argparse
import copy
import datetime
import hashlib
import json
import math
import os
from collections import namedtuple
from pathlib import Path
import platform
import re
import subprocess
import sys
import tempfile

FORMAT = 'engine.device-acceptance@1'
CLASSES = ('iphone', 'iphone_floor', 'mid_android', 'low_android', 'adreno_android', 'floor_android')
IOS_CLASSES = ('iphone', 'iphone_floor')
STATUSES = ('passed', 'failed', 'flaky', 'blocked', 'not_run')
AUTOMATION = ('auto', 'assisted', 'manual')
HOSTS = ('native', 'capacitor', 'webview')
PAGE_SIZES = (4096, 16384)
MAX_DEVICES, MAX_CASES, MAX_ATTEMPTS = 16, 512, 16
MAX_EVIDENCE, MAX_METRICS, MAX_LIMITATIONS, MAX_PARITY_REPORTS = 64, 64, 64, 64
MAX_TRACE_FRAMES = 4096
CLEAN_PASSES_TO_PROMOTE = 3
IOS_THERMAL = ('nominal', 'fair', 'serious', 'critical')
ANDROID_THERMAL = ('NONE', 'LIGHT', 'MODERATE', 'SEVERE', 'CRITICAL', 'EMERGENCY', 'SHUTDOWN')
# Cases of the physical-phone spike table (device-lab.md "Physical-phone spike template").
SPIKE_CASES = ('DL-LAUNCH', 'DL-PERF-SOAK-10', 'DL-HEADLESS', 'DL-LIFE', 'DL-TOUCH', 'DL-STORE', 'DL-OVERLAY')

ID = re.compile(r'[a-z0-9][a-z0-9-]{0,63}', re.ASCII)
CASE_ID = re.compile(r'DL-[A-Z0-9-]{1,40}', re.ASCII)
APP_ID = re.compile(r'[a-z][a-z0-9_]*(\.[a-z][a-z0-9_]*)+', re.ASCII)
METRIC = re.compile(r'[a-z0-9_]{1,64}', re.ASCII)
SHA256 = re.compile(r'[0-9a-f]{64}', re.ASCII)
COMMIT = re.compile(r'[0-9a-f]{7,40}', re.ASCII)
CHANNEL = re.compile(r'[a-z][a-z0-9_-]{0,31}', re.ASCII)
DATE = re.compile(r'\d{4}-\d{2}-\d{2}(T\d{2}:\d{2}:\d{2}Z)?', re.ASCII)

# kind: max (metric <= value), soft_max (flagged above value, never failing), eq, within (|metric - metric
# `of`| <= value), true, below (ordered enum, metric < value), recorded (kept, never judged).
Rule = namedtuple('Rule', 'kind value of', defaults=(None,))
JUDGED = ('max', 'eq', 'within', 'true', 'below')

# case, metric, kind, values per class in CLASSES order (None: not judged for that class), [of]
_BUDGET_ROWS = [
    ('DL-LAUNCH', 'cold_start_s', 'max', [3, 3.5, 4, 6, 6, 10]),
    ('DL-LAUNCH', 'first_launch_s', 'max', [5, 6, 6, 10, 10, 15]),
    ('DL-LAUNCH', 'wasm_instantiate_s', 'max', [1.5, 2, 1.5, 3, 3, 5]),
    ('DL-PERF-SOAK-10', 'frame_p95_ms', 'max', [16.7, 16.7, 16.7, 33.3, 33.3, 50]),
    ('DL-PERF-SOAK-10', 'frame_p99_ms', 'max', [25, 25, 25, 50, 50, None]),
    ('DL-PERF-SOAK-10', 'stalls_over_100ms', 'max', [0, 0, 0, 0, 0, None]),
    ('DL-PERF-SOAK-10', 'stalls_over_250ms_per_min', 'max', [None, None, None, None, None, 1]),
    ('DL-PERF-SOAK-10', 'share_over_2x_target', 'max', [0.01, 0.01, 0.01, 0.01, 0.01, None]),
    ('DL-PERF-SOAK-10', 'ticks_completed', 'within', [2, 2, 2, 2, 2, None], 'ticks_expected'),
    ('DL-PERF-SOAK-10', 'overload_discards', 'max', [0, 0, 0, 0, 0, 0]),
    ('DL-PERF-SOAK-10', 'ui_changed_p95_ms', 'max', [2, 2, 2, 4, 4, None]),
    ('DL-PERF-SOAK-10', 'ui_unchanged_p95_ms', 'max', [0.2, 0.2, 0.2, 0.2, 0.2, None]),
    ('DL-PERF-SOAK-10', 'render_cpu_p95_ms', 'max', [3, 3, 3, 6, 6, None]),
    ('DL-PERF-SOAK-10', 'host_overhead_p95_ms', 'max', [1, 1, 1, 2, 2, None]),
    ('DL-PERF-SOAK-10', 'gpu_frame_p95_ms', 'max', [6, 6, 6, 14, 14, None]),
    ('DL-PERF-SOAK-10', 'memory_peak_mb', 'max', [350, 300, 350, 300, 300, 300]),
    ('DL-PERF-SOAK-10', 'thermal_max', 'below', ['serious', 'serious', 'SEVERE', 'SEVERE', 'SEVERE', 'SEVERE']),
    ('DL-PERF-SOAK-10', 'context_losses', 'max', [0, 0, 0, 0, 0, 0]),
    ('DL-PERF-SOAK-10', 'battery_pct_per_10min', 'max', [4, 6, 4, 3, 3, None]),
    ('DL-PERF-SOAK-30', 'thermal_max', 'below', ['serious', 'serious', 'SEVERE', 'SEVERE', 'SEVERE', 'SEVERE']),
    ('DL-PERF-SOAK-30', 'battery_pct_per_10min', 'max', [4, 6, 4, 3, 3, None]),
    ('DL-PERF-IDLE-30', 'idle_battery_ratio', 'max', [1.3, 1.3, 1.3, 1.3, 1.3, None]),
    ('DL-HEADLESS', 'tick_p95_ms', 'max', [3.5, 3.5, 3.5, 7, 7, 10]),
    ('DL-LIFE', 'crashes', 'max', [0, 0, 0, 0, 0, 0]),
    ('DL-LIFE', 'faults', 'max', [0, 0, 0, 0, 0, 0]),
    ('DL-LIFE', 'background_ticks', 'max', [0, 0, 0, 0, 0, 0]),
    ('DL-LIFE', 'restore_exact', 'true', [True] * 6),
    ('DL-LIFE', 'low_memory_kills', 'max', [None, None, None, None, None, 0]),
    ('DL-TOUCH', 'touch_to_tick_p95_ms', 'max', [100, 100, 100, 100, 100, 150]),
    ('DL-STORE', 'reached_gameplay', 'true', [True] * 6),
    ('DL-OVERLAY', 'crashes', 'max', [0] * 6),
    ('DL-OVERLAY', 'renders_after_dismiss', 'true', [True] * 6),
    ('DL-OVERLAY', 'rewards_per_show', 'eq', [1] * 6),
    ('DL-SIZE', 'download_size_mb', 'max', [150, 150, 100, 100, 100, 100]),
    ('DL-SIZE', 'installed_size_mb', 'max', [300, 300, 250, 250, 250, 250]),
]
# Recorded, not judged, in a spike (host-viability) record.
_RECORDED_IN_SPIKE = {'frame_p99_ms', 'ui_changed_p95_ms', 'ui_unchanged_p95_ms', 'render_cpu_p95_ms',
                      'host_overhead_p95_ms', 'gpu_frame_p95_ms', 'download_size_mb', 'installed_size_mb'}


def _build_budgets():
    table = {cls: {} for cls in CLASSES}
    for case, metric, kind, values, *of in _BUDGET_ROWS:
        for cls, value in zip(CLASSES, values):
            if value is not None:
                table[cls].setdefault(case, {})[metric] = Rule(kind, value, of[0] if of else None)
    return table


def _build_host_viability(budgets):
    table = copy.deepcopy(budgets)
    for cls, cases in table.items():
        for case, metrics in cases.items():
            for metric in list(metrics):
                if metric in _RECORDED_IN_SPIKE:
                    metrics[metric] = Rule('recorded', None)
                elif metric == 'battery_pct_per_10min' and case == 'DL-PERF-SOAK-10':
                    metrics[metric] = Rule('soft_max', 4)
        tick = {'iphone': 4, 'iphone_floor': 4, 'mid_android': 4, 'low_android': 8, 'adreno_android': 8}.get(cls)
        if tick:
            cases['DL-HEADLESS']['tick_p95_ms'] = Rule('max', tick)
    table['floor_android']['DL-PERF-SOAK-10']['battery_pct_per_10min'] = Rule('soft_max', 4)
    return table


BUDGETS = _build_budgets()
HOST_VIABILITY = _build_host_viability(BUDGETS)


# Only WebView hosts (Capacitor, the bare WebView shell) have these.
_WEBVIEW_ONLY = ('wasm_instantiate_s', 'context_losses')


def applicable_rules(record, cls, case_id):
    """The default rules a case's thresholds are compared against (see the module docstring)."""
    build = record.get('build') if isinstance(record.get('build'), dict) else {}
    table = HOST_VIABILITY if build.get('channel') == 'lab' and case_id in SPIKE_CASES else BUDGETS
    rules = table.get(cls, {}).get(case_id, {})
    if build.get('host') == 'native':
        rules = {name: rule for name, rule in rules.items() if name not in _WEBVIEW_ONLY}
    return rules


def _order(cls):
    return IOS_THERMAL if cls in IOS_CLASSES else ANDROID_THERMAL


# ---------------------------------------------------------------- field checks

def _is_num(value):
    return isinstance(value, (int, float)) and not isinstance(value, bool) and math.isfinite(value)


def _check_fields(errors, path, value, required, optional=()):
    if not isinstance(value, dict):
        errors.append(f'{path}: expected an object')
        return False
    for key in required:
        if key not in value:
            errors.append(f'{path}.{key}: missing')
    for key in value:
        if key not in required and key not in optional:
            errors.append(f'{path}.{key}: unknown field')
    return True


def _check_text(errors, path, value, pattern=None, low=1, high=128):
    """`high=None` sets no upper bound (v1 bounds only the fields it names)."""
    if not isinstance(value, str) or len(value) < low or (high is not None and len(value) > high):
        span = f'at least {low}' if high is None else f'{low}..{high}'
        errors.append(f'{path}: expected text of {span} characters')
    elif pattern is not None and not pattern.fullmatch(value):
        errors.append(f'{path}: {value!r} does not match {pattern.pattern}')


def _check_enum(errors, path, value, choices):
    if value not in choices or isinstance(value, bool):
        errors.append(f'{path}: {value!r} is not one of {list(choices)}')


def _check_evidence(errors, path, paths, run_dir):
    if not isinstance(paths, list) or len(paths) > MAX_EVIDENCE:
        errors.append(f'{path}: expected at most {MAX_EVIDENCE} relative paths')
        return
    for i, item in enumerate(paths):
        where = f'{path}[{i}]'
        if not isinstance(item, str) or not 1 <= len(item) <= 256 or '\\' in item or '\0' in item:
            errors.append(f'{where}: expected a relative path of 1..256 characters')
            continue
        parts = item.split('/')
        if item.startswith('/') or re.match(r'[A-Za-z]:', item) or '..' in parts or '' in parts or '.' in parts:
            errors.append(f'{where}: {item!r} must be relative and stay inside the run directory')
        elif run_dir is not None:
            root = Path(run_dir).resolve()
            target = (root / item).resolve()
            if root != target and root not in target.parents:
                errors.append(f'{where}: {item!r} leaves the run directory')
            elif not target.is_file():
                errors.append(f'{where}: {item!r} is not a file in the run directory')


def _check_values(errors, path, values):
    if not isinstance(values, dict) or len(values) > MAX_METRICS:
        errors.append(f'{path}: expected an object of at most {MAX_METRICS} entries')
        return False
    for name, value in values.items():
        if not METRIC.fullmatch(name):
            errors.append(f'{path}.{name}: invalid name')
        if not (_is_num(value) or isinstance(value, bool) or (isinstance(value, str) and 1 <= len(value) <= 128)):
            errors.append(f'{path}.{name}: expected a finite number, boolean or short text')
    return True


def derived_status(attempts):
    """The status the flake rule gives a case with attempts (None without attempts)."""
    states = [a.get('status') for a in attempts]
    if not states:
        return None
    if states[-1] != 'passed':
        return states[-1]
    trailing = 0
    for state in reversed(states):
        if state != 'passed':
            break
        trailing += 1
    if 'failed' in states[:len(states) - trailing] and trailing < CLEAN_PASSES_TO_PROMOTE:
        return 'flaky'
    return 'passed'


def _threshold_problem(rule, threshold, cls):
    """Why a threshold is looser than, or incomparable with, the default rule; None when acceptable."""
    if rule.kind in ('max', 'soft_max', 'within'):
        if not _is_num(threshold):
            return 'expected a number'
        return None if threshold <= rule.value else f'{threshold} is looser than the default {rule.value}'
    if rule.kind == 'eq':
        return None if _is_num(threshold) and threshold == rule.value else f'must equal {rule.value}'
    if rule.kind == 'true':
        return None if threshold is True else 'must be true'
    if rule.kind == 'below':
        order = _order(cls)
        if threshold not in order:
            return f'expected one of {list(order)}'
        return None if order.index(threshold) <= order.index(rule.value) else f'{threshold} is looser than the default {rule.value}'
    return 'recorded metrics have no threshold'


def _metric_problem(rule, threshold, value, metrics, cls):
    """Why `value` violates `threshold` under `rule`; None when it holds."""
    if rule.kind in ('max', 'soft_max'):
        return None if _is_num(value) and value <= threshold else f'{value!r} exceeds {threshold}'
    if rule.kind == 'eq':
        return None if _is_num(value) and value == threshold else f'{value!r} is not {threshold}'
    if rule.kind == 'true':
        return None if value is True else f'{value!r} is not true'
    if rule.kind == 'within':
        other = metrics.get(rule.of)
        if not (_is_num(value) and _is_num(other)):
            return f'needs numeric {rule.of} beside it'
        return None if abs(value - other) <= threshold else f'{value} differs from {rule.of} {other} by more than {threshold}'
    if rule.kind == 'below':
        order = _order(cls)
        return None if value in order and order.index(value) < order.index(threshold) else f'{value!r} is not below {threshold!r}'
    return None


def _check_case(errors, path, case, record, devices, run_dir):
    start = len(errors)
    if not _check_fields(errors, path, case, ('id', 'device', 'status', 'automation', 'metrics', 'thresholds', 'evidence', 'attempts')):
        return
    _check_text(errors, path + '.id', case.get('id'), CASE_ID, high=45)
    _check_text(errors, path + '.device', case.get('device'), ID, high=64)
    _check_enum(errors, path + '.status', case.get('status'), STATUSES)
    _check_enum(errors, path + '.automation', case.get('automation'), AUTOMATION)
    _check_values(errors, path + '.metrics', case.get('metrics'))
    _check_values(errors, path + '.thresholds', case.get('thresholds'))
    _check_evidence(errors, path + '.evidence', case.get('evidence'), run_dir)
    attempts = case.get('attempts')
    if not isinstance(attempts, list) or len(attempts) > MAX_ATTEMPTS:
        errors.append(f'{path}.attempts: expected at most {MAX_ATTEMPTS} attempts')
        attempts = []
    for i, attempt in enumerate(attempts):
        if _check_fields(errors, f'{path}.attempts[{i}]', attempt, ('status',), ('reason',)):
            _check_enum(errors, f'{path}.attempts[{i}].status', attempt.get('status'), STATUSES)
            if 'reason' in attempt:
                _check_text(errors, f'{path}.attempts[{i}].reason', attempt['reason'], high=512)
    if len(errors) > start:
        return  # the semantic checks below need a well-formed case
    expected = derived_status(attempts)
    if expected and case.get('status') != expected:
        errors.append(f"{path}.status: attempts give {expected!r}, not {case.get('status')!r}")
    device = devices.get(case.get('device'))
    if device is None:
        errors.append(f"{path}.device: {case.get('device')!r} is not a device of the record")
        return
    cls, metrics, thresholds = device['class'], case['metrics'], case['thresholds']
    rules = applicable_rules(record, cls, case['id'])
    for name, threshold in thresholds.items():
        rule = rules.get(name)
        if rule is None:
            errors.append(f'{path}.thresholds.{name}: no default for {cls} {case["id"]} to compare with')
            continue
        problem = _threshold_problem(rule, threshold, cls)
        if problem:
            errors.append(f'{path}.thresholds.{name}: {problem}')
    for name, rule in rules.items():
        if name in metrics and rule.kind != 'recorded' and name not in thresholds:
            errors.append(f'{path}.thresholds.{name}: missing (the default is {rule.value})')
    if case.get('status') == 'passed':
        parity = record.get('parity')
        if case['id'] == 'DL-TOUCH' and not (isinstance(parity, dict) and parity.get('reports')):
            errors.append(f'{path}.status: a passed DL-TOUCH needs parity.reports (the native/Wasm replay of a device segment)')
        for name, rule in rules.items():
            if rule.kind not in JUDGED:
                continue
            if name not in metrics:
                errors.append(f'{path}.metrics.{name}: a passed {case["id"]} on {cls} needs it')
            elif name in thresholds:
                problem = _metric_problem(rule, thresholds[name], metrics[name], metrics, cls)
                if problem:
                    errors.append(f'{path}.metrics.{name}: {problem}')


def validate(record, run_dir=None):
    """All problems with `record` (an empty list means valid). `run_dir` also checks evidence files exist."""
    errors = []
    top = ('format', 'date', 'passed', 'scope', 'build', 'lab_host', 'devices', 'cases', 'parity', 'limitations')
    if not _check_fields(errors, 'record', record, top, ('gate_review',)):
        return errors
    if record.get('format') != FORMAT:
        errors.append(f'record.format: expected {FORMAT}')
    _check_text(errors, 'record.date', record.get('date'), DATE, high=20)
    if not isinstance(record.get('passed'), bool):
        errors.append('record.passed: expected a boolean')
    _check_text(errors, 'record.scope', record.get('scope'), high=1024)
    build = record.get('build')
    if _check_fields(errors, 'record.build', build, ('app_id', 'version', 'build', 'host', 'channel', 'simulation_identity',
                                                     'binary_sha256', 'export_manifest_sha256', 'engine_commit', 'game_commit')):
        _check_text(errors, 'record.build.app_id', build.get('app_id'), APP_ID, high=155)
        _check_text(errors, 'record.build.version', build.get('version'), high=64)
        if not isinstance(build.get('build'), int) or isinstance(build.get('build'), bool) or build['build'] < 0:
            errors.append('record.build.build: expected a non-negative integer')
        _check_enum(errors, 'record.build.host', build.get('host'), HOSTS)
        _check_text(errors, 'record.build.channel', build.get('channel'), CHANNEL, high=32)
        _check_text(errors, 'record.build.simulation_identity', build.get('simulation_identity'))
        for key, pattern in (('binary_sha256', SHA256), ('export_manifest_sha256', SHA256), ('engine_commit', COMMIT), ('game_commit', COMMIT)):
            _check_text(errors, 'record.build.' + key, build.get(key), pattern, high=64)
    host = record.get('lab_host')
    if _check_fields(errors, 'record.lab_host', host, ('os', 'xcode', 'adb', 'runner')):
        for key in ('os', 'xcode', 'adb', 'runner'):
            _check_text(errors, 'record.lab_host.' + key, host.get(key))
    devices = {}
    listed = record.get('devices')
    if not isinstance(listed, list) or len(listed) > MAX_DEVICES:
        errors.append(f'record.devices: expected at most {MAX_DEVICES} devices')
        listed = []
    for i, device in enumerate(listed):
        path = f'record.devices[{i}]'
        if not _check_fields(errors, path, device, ('id', 'class', 'model', 'os', 'gpu', 'ram_gb', 'page_size')):
            continue
        _check_text(errors, path + '.id', device.get('id'), ID, high=64)
        _check_enum(errors, path + '.class', device.get('class'), CLASSES)
        for key in ('model', 'os', 'gpu'):  # unbounded in v1: an emulator's GLES line alone is 243 characters
            _check_text(errors, f'{path}.{key}', device.get(key), high=None)
        if not _is_num(device.get('ram_gb')) or not 0 < device['ram_gb'] <= 64:
            errors.append(f'{path}.ram_gb: expected a number above 0 and at most 64')
        _check_enum(errors, path + '.page_size', device.get('page_size'), PAGE_SIZES)
        if isinstance(device.get('id'), str) and device.get('class') in CLASSES:
            if device['id'] in devices:
                errors.append(f"{path}.id: duplicate device {device['id']!r}")
            devices[device['id']] = device
    cases = record.get('cases')
    if not isinstance(cases, list) or len(cases) > MAX_CASES:
        errors.append(f'record.cases: expected at most {MAX_CASES} cases')
        cases = []
    seen = set()
    for i, case in enumerate(cases):
        _check_case(errors, f'record.cases[{i}]', case, record, devices, run_dir)
        key = (case.get('id'), case.get('device')) if isinstance(case, dict) else None
        if key in seen:
            errors.append(f'record.cases[{i}]: duplicate case {key[0]} on {key[1]}')
        seen.add(key)
    parity = record.get('parity')
    if _check_fields(errors, 'record.parity', parity, ('passed', 'reports')):
        if not isinstance(parity.get('passed'), bool):
            errors.append('record.parity.passed: expected a boolean')
        reports = parity.get('reports')
        if not isinstance(reports, list) or len(reports) > MAX_PARITY_REPORTS:
            errors.append(f'record.parity.reports: expected at most {MAX_PARITY_REPORTS} reports')
        else:
            for i, item in enumerate(reports):
                path = f'record.parity.reports[{i}]'
                if _check_fields(errors, path, item, ('name', 'input_frames', 'exact_checkpoint', 'exact_snapshot'), ('evidence',)):
                    _check_text(errors, path + '.name', item.get('name'), high=64)
                    frames = item.get('input_frames')
                    if not isinstance(frames, int) or isinstance(frames, bool) or not 0 <= frames <= MAX_TRACE_FRAMES:
                        errors.append(f'{path}.input_frames: expected an integer in 0..{MAX_TRACE_FRAMES}')
                    for key in ('exact_checkpoint', 'exact_snapshot'):
                        if not isinstance(item.get(key), bool):
                            errors.append(f'{path}.{key}: expected a boolean')
                    if 'evidence' in item:
                        _check_evidence(errors, path + '.evidence', [item['evidence']], run_dir)
            if reports and all(isinstance(r, dict) for r in reports) and parity.get('passed') != parity_passed(reports):
                errors.append('record.parity.passed: differs from the reports (true needs every report exact)')
    limits = record.get('limitations')
    if not isinstance(limits, list) or len(limits) > MAX_LIMITATIONS:
        errors.append(f'record.limitations: expected at most {MAX_LIMITATIONS} entries')
        limits = []
    for i, text in enumerate(limits):
        _check_text(errors, f'record.limitations[{i}]', text, high=512)
    if 'gate_review' in record and _check_fields(errors, 'record.gate_review', record['gate_review'], ('reviewer', 'verdict', 'date')):
        for key in ('reviewer', 'verdict'):
            _check_text(errors, 'record.gate_review.' + key, record['gate_review'].get(key), high=512)
        _check_text(errors, 'record.gate_review.date', record['gate_review'].get('date'), DATE, high=20)
    if not errors:
        if record['passed'] != compute_passed(record):
            errors.append(f"record.passed: stated {record['passed']}, computed {compute_passed(record)}")
        for case_id, metric in soft_flags(record):
            if not any(metric in text for text in limits):
                errors.append(f'record.limitations: soft flag {case_id} {metric} above its limit must be named')
    return errors


def parity_passed(reports):
    """True when there are reports and all are exact. An empty list (no replay in this run) is stated by hand."""
    return bool(reports) and all(r.get('exact_checkpoint') is True and r.get('exact_snapshot') is True for r in reports)


def compute_passed(record, required_classes=None):
    """True exactly when every case passed on every device, parity passed, and any required class is present."""
    cases, devices = record['cases'], record['devices']
    if not cases or not record['parity']['passed']:
        return False
    if any(case['status'] != 'passed' for case in cases):
        return False
    if {case['device'] for case in cases} != {device['id'] for device in devices}:
        return False
    return set(required_classes or ()) <= {device['class'] for device in devices}


def soft_flags(record):
    """(case, metric) pairs whose soft limit is exceeded; each must be named in `limitations`."""
    flagged = []
    classes = {d['id']: d['class'] for d in record['devices']}
    for case in record['cases']:
        for name, rule in applicable_rules(record, classes.get(case['device']), case['id']).items():
            value = case['metrics'].get(name)
            if rule.kind == 'soft_max' and _is_num(value) and value > rule.value:
                flagged.append((case['id'], name))
    return flagged


# ---------------------------------------------------------------- building records

def new_record(scope, build, lab_host, date=None, limitations=None):
    return {
        'format': FORMAT, 'date': date or datetime.date.today().isoformat(), 'passed': False, 'scope': scope,
        'build': dict(build), 'lab_host': dict(lab_host), 'devices': [], 'cases': [],
        'parity': {'passed': False, 'reports': []}, 'limitations': list(limitations or []),
    }


def add_device(record, id, class_, model, os, gpu, ram_gb, page_size):
    record['devices'].append({'id': id, 'class': class_, 'model': model, 'os': os, 'gpu': gpu, 'ram_gb': ram_gb, 'page_size': page_size})
    return record['devices'][-1]


def add_case(record, id, device, status, automation, metrics=None, thresholds=None, evidence=(), attempts=None, replace=False):
    """Append a case, or with `replace` take the place of this device's existing `id` case.

    Missing thresholds default to the applicable rule of every judged metric given. Without explicit `attempts`, `status`
    is one new attempt; a replacement appends it to the replaced case's attempts (v1: every attempt is kept) and the
    status is re-derived by the flake rule, so a failure followed by a pass reads `flaky`, never `passed`.
    """
    metrics = dict(metrics or {})
    cls = next((d['class'] for d in record['devices'] if d['id'] == device), None)
    if cls is None:
        raise ValueError(f'{device!r} is not a device of the record')
    if thresholds is None:
        rules = applicable_rules(record, cls, id)
        thresholds = {name: rules[name].value for name in metrics if name in rules and rules[name].kind != 'recorded'}
    at = next((i for i, c in enumerate(record['cases']) if (c['id'], c['device']) == (id, device)), None) if replace else None
    if attempts is None:
        attempts = (list(record['cases'][at]['attempts']) if at is not None else []) + [{'status': status}]
        status = derived_status(attempts)
    case = {'id': id, 'device': device, 'status': status, 'automation': automation, 'metrics': metrics,
            'thresholds': dict(thresholds), 'evidence': list(evidence), 'attempts': list(attempts)}
    if at is None:
        record['cases'].append(case)
    else:
        record['cases'][at] = case  # a replacement keeps its place in the list
    return case


def attach_parity(record, reports):
    """Set `parity` from reports shaped like check-mobile-replay.mjs's parity.json entries."""
    record['parity'] = {'passed': parity_passed(reports), 'reports': list(reports)}
    return record['parity']


def finish(record, run_dir=None):
    """Recompute `passed`, validate, and return the record; raises ValueError listing every problem."""
    if all(isinstance(record.get(k), (list, dict)) for k in ('cases', 'devices', 'parity')):
        try:
            record['passed'] = compute_passed(record)
        except (KeyError, TypeError):
            pass
    errors = validate(record, run_dir)
    if errors:
        raise ValueError('\n'.join(errors))
    return record


# ---------------------------------------------------------------- check directories

REPORT_NAMES = ('report.json', 'mobile-report.json', 'ios-report.json')
# `stage` (the last step a check started) of a failure that came at or before the touch step.
TOUCH_STAGES = ('preflight', 'install', 'initial', 'touched')
EVIDENCE_NAMES = ('initial.json', 'touched.json', 'background.json', 'resumed.json', 'saved.json', 'relaunched.json',
                  'parity.json', 'android.png', 'ios.png', 'logcat.txt', 'report.json')


def read_check(check_dir):
    """(report, export manifest, kind) of a check-mobile-player.py / check-ios-device.py output."""
    root = Path(check_dir)
    name = next((n for n in REPORT_NAMES if (root / n).is_file()), None)
    if name is None:
        raise ValueError(f'{root}: no report.json')
    report = json.loads((root / name).read_text())
    manifest = json.loads((root / 'export/export-manifest.json').read_text())
    kind = {'android_player': 'android', 'android_apk': 'android', 'ios_player': 'ios'}.get(manifest.get('package_kind'))
    if kind is None:
        raise ValueError(f"{root}: export package_kind {manifest.get('package_kind')!r} is not a mobile player")
    return report, manifest, kind


def simulated_reason(report, manifest, kind):
    """Why this output is functional evidence only (None for a physical device)."""
    if kind == 'android':
        if report.get('emulator') is None:
            return 'report.json does not say whether the device is an emulator'
        return 'emulator: true' if report['emulator'] else None
    return 'iOS Simulator export' if manifest.get('platform') != 'device' else None


def cases_from_check(check_dir, run_dir=None):
    """(device facts, cases, parity reports) for a check output; the caller decides whether it may be recorded."""
    root = Path(check_dir).resolve()
    run = Path(run_dir).resolve() if run_dir else root
    report, manifest, kind = read_check(root)
    if run != root and run not in root.parents:
        raise ValueError(f'{root} is not inside the run directory {run}')
    prefix = '' if run == root else str(root.relative_to(run)) + '/'
    evidence = [prefix + name for name in EVIDENCE_NAMES if (root / name).is_file()]
    steps = report.get('steps') or {}

    def automation(*names):
        return 'assisted' if any(steps.get(n, {}).get('automation') == 'assisted' for n in names) else 'auto'

    passed = report.get('passed') is True
    reason = None if passed else str(report.get('error') or 'check did not pass')
    life = {k: v for k, v in (('crashes', report.get('crashes')), ('faults', report.get('faults')),
                              ('background_ticks', report.get('background_advance_ticks')),
                              ('restore_exact', report.get('restore_exact'))) if v is not None}
    touch = {k: report[k] for k in ('touch_events', 'action_samples', 'trace_frames') if isinstance(report.get(k), int)}
    # The check could not judge the app because the device or its connection failed: blocked, never failed.
    blocked = not passed and bool(report.get('blocked'))
    cases = [{'id': 'DL-LIFE', 'status': 'passed' if passed else 'blocked' if blocked else 'failed',
              'automation': automation('background', 'resumed', 'relaunched'), 'metrics': life, 'evidence': evidence, 'reason': reason}]
    if passed:
        cases.append({'id': 'DL-TOUCH', 'status': 'not_run', 'automation': automation('touched'), 'metrics': touch, 'evidence': evidence,
                      'reason': 'input reached the simulation and its trace was recorded; touch_to_tick_p95_ms comes from lab reports (SPK-2/3)'})
    elif not blocked and report.get('stage') in TOUCH_STAGES:
        cases.append({'id': 'DL-TOUCH', 'status': 'failed', 'automation': automation('touched'), 'metrics': touch, 'evidence': evidence,
                      'reason': reason})
    parity = []
    parity_file = root / 'parity.json'
    if parity_file.is_file():
        for item in json.loads(parity_file.read_text()).get('reports', []):
            parity.append(dict(item, evidence=prefix + 'parity.json'))
    facts = {'model': report.get('device_model'), 'os': report.get('android_release') or report.get('os'),
             'gpu': report.get('gpu'), 'page_size': report.get('page_size'), 'kind': kind,
             'simulated': simulated_reason(report, manifest, kind), 'app_id': manifest.get('app_id')}
    return facts, cases, parity


def merge_check(record, check_dir, device, run_dir=None):
    """Add the DL-LIFE/DL-TOUCH cases of a physical-device check to `record`; refuses emulator/Simulator output.

    A case the record already holds for this device keeps its attempts: the new result is appended and the status is
    re-derived by the flake rule, so a failure followed by a pass reads `flaky`, never `passed`. A `not_run` result says
    nothing, so it neither adds an attempt nor changes an existing case. See `cases_from_check` for `blocked` runs.
    """
    facts, cases, parity = cases_from_check(check_dir, run_dir)
    if facts['simulated']:
        raise ValueError(f"refusing {check_dir}: {facts['simulated']}; emulator and Simulator runs never become acceptance records")
    if facts['app_id'] != record['build']['app_id']:
        raise ValueError(f"check app {facts['app_id']} differs from the record's {record['build']['app_id']}")
    for case in cases:
        existing = next((c for c in record['cases'] if (c['id'], c['device']) == (case['id'], device)), None)
        if existing is not None and case['status'] == 'not_run':
            continue
        attempts = list(existing['attempts']) if existing else []
        if len(attempts) >= MAX_ATTEMPTS:
            raise ValueError(f"{case['id']} on {device} already has {MAX_ATTEMPTS} attempts; a case keeps every attempt and holds at most that many")
        attempts.append({'status': case['status'], **({'reason': case['reason'][:512]} if case['reason'] else {})})
        add_case(record, case['id'], device, derived_status(attempts), case['automation'], case['metrics'], evidence=case['evidence'],
                 attempts=attempts, replace=True)
    if parity:
        attach_parity(record, parity)
    return record


# ---------------------------------------------------------------- command line

def _load(path):
    return json.loads(Path(path).read_text())


def _save(path, record, run_dir=None):
    finish(record, run_dir)
    path = Path(path)
    handle, temp = tempfile.mkstemp(dir=path.parent, prefix='.acceptance-', suffix='.json')
    with os.fdopen(handle, 'w') as out:
        out.write(json.dumps(record, indent=2) + '\n')
    os.replace(temp, path)


def _literal(text):
    try:
        return json.loads(text)
    except ValueError:
        return text


def _pairs(items):
    out = {}
    for item in items or []:
        name, _, value = item.partition('=')
        out[name] = _literal(value)
    return out


def _detect_lab_host(args):
    def run(*cmd):
        try:
            return subprocess.check_output(cmd, text=True, timeout=20, stderr=subprocess.DEVNULL).strip().splitlines()[0]
        except (OSError, subprocess.SubprocessError, IndexError):
            return 'n/a'
    return {'os': args.lab_os or f'macOS {platform.mac_ver()[0]} ({platform.machine()})',
            'xcode': args.lab_xcode or run('xcodebuild', '-version'),
            'adb': args.lab_adb or run(os.environ.get('ADB', 'adb'), 'version'),
            'runner': args.runner}


def _git_head():
    return subprocess.check_output(['git', '-C', str(Path(__file__).resolve().parent), 'rev-parse', 'HEAD'], text=True).strip()


def command_new(args):
    build = {'host': args.host, 'channel': args.channel, 'build': args.build}
    if args.export:
        manifest_path = Path(args.export) / 'export-manifest.json'
        manifest = _load(manifest_path)
        desktop = Path(args.export) / 'resources/desktop.json'
        build.update(app_id=manifest['app_id'], version=args.version or (_load(desktop)['app_version'] if desktop.is_file() else None),
                     simulation_identity=manifest['build']['simulation_identity'], binary_sha256=manifest['build']['sha256'],
                     export_manifest_sha256=hashlib.sha256(manifest_path.read_bytes()).hexdigest())
    else:
        build.update(app_id=args.app_id, version=args.version, simulation_identity=args.simulation_identity,
                     binary_sha256=args.binary_sha256, export_manifest_sha256=args.export_manifest_sha256)
    engine = args.engine_commit or _git_head()
    build.update(engine_commit=engine, game_commit=args.game_commit or engine)
    record = new_record(args.scope, build, _detect_lab_host(args), args.date, args.limitation)
    record['passed'] = False
    errors = validate(record)
    if errors:
        raise ValueError('\n'.join(errors))
    if Path(args.out).exists():
        raise ValueError(f'{args.out} exists; records are never overwritten')
    _save(args.out, record)
    print(f'wrote {args.out}')


def command_add_device(args):
    record = _load(args.record)
    facts = {}
    if args.from_check:
        facts = cases_from_check(args.from_check)[0]
    add_device(record, args.id, args.device_class, args.model or facts.get('model'), args.os or facts.get('os'),
               args.gpu or facts.get('gpu'), args.ram_gb, args.page_size or facts.get('page_size'))
    _save(args.record, record)
    print(f'added device {args.id}')


def command_add_case(args):
    record = _load(args.record)
    attempts = [dict(zip(('status', 'reason'), a.split(':', 1))) for a in args.attempt] or None
    case = add_case(record, args.id, args.device, args.status, args.automation, _pairs(args.metric),
                    _pairs(args.threshold) if args.threshold else None, args.evidence, attempts, args.replace)
    _save(args.record, record, args.run_dir)
    print(f"added case {args.id} on {args.device}: {case['status']} after {len(case['attempts'])} attempt(s)")


def command_attach_parity(args):
    record = _load(args.record)
    parity = _load(args.parity_json)
    reports = [dict(item, evidence=args.evidence) if args.evidence else item for item in parity.get('reports', [])]
    attach_parity(record, reports)
    _save(args.record, record, args.run_dir)
    print(f"parity.passed = {record['parity']['passed']}")


def command_validate(args):
    errors = validate(_load(args.file), args.run_dir)
    for error in errors:
        print(error)
    print('valid' if not errors else f'{len(errors)} problem(s)')
    return 1 if errors else 0


def command_from_check(args):
    if args.dry_run:
        facts, cases, parity = cases_from_check(args.check_dir, args.run_dir)
        default = 'iphone' if facts['kind'] == 'ios' else 'mid_android'
        record = new_record('dry run', {
            'app_id': facts['app_id'], 'version': '0', 'build': 0, 'host': 'native', 'channel': 'lab', 'simulation_identity': 'dry-run',
            'binary_sha256': '0' * 64, 'export_manifest_sha256': '0' * 64, 'engine_commit': '0' * 7, 'game_commit': '0' * 7},
            {'os': 'dry run', 'xcode': 'n/a', 'adb': 'n/a', 'runner': 'dry-run'})
        add_device(record, 'dry-run-device', args.device_class or default, facts['model'] or 'unknown', facts['os'] or 'unknown',
                   facts['gpu'] or 'unknown', 1, facts['page_size'] or 4096)
        for case in cases:
            add_case(record, case['id'], 'dry-run-device', case['status'], case['automation'], case['metrics'], evidence=case['evidence'],
                     attempts=[{'status': case['status'], **({'reason': case['reason'][:512]} if case['reason'] else {})}])
        if parity:
            attach_parity(record, parity)
        try:
            finish(record)
            errors = []
        except ValueError as error:
            errors = str(error).splitlines()
        print(json.dumps({'dry_run': True, 'would_write': {'cases': record['cases'], 'parity': record['parity']},
                          'simulated': facts['simulated']}, indent=2))
        if facts['simulated']:
            print(f"NOTE: {facts['simulated']}; --record would refuse this output", file=sys.stderr)
        for error in errors:
            print(error, file=sys.stderr)
        return 1 if errors else 0
    if not (args.record and args.device):
        raise ValueError('from-check needs --record FILE --device ID, or --dry-run')
    record = _load(args.record)
    merge_check(record, args.check_dir, args.device, args.run_dir)
    _save(args.record, record, args.run_dir)
    print(f"merged the check into {args.record} for {args.device}: " + ', '.join(f"{c['id']} {c['status']}" for c in record['cases'] if c['device'] == args.device))
    return 0


def build_parser():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest='command', required=True)
    p = sub.add_parser('new', help='create a record file (never overwrites)')
    p.add_argument('--out', required=True)
    p.add_argument('--scope', required=True)
    p.add_argument('--host', choices=HOSTS, default='native')
    p.add_argument('--channel', default='lab')
    p.add_argument('--build', type=int, default=1)
    p.add_argument('--version')
    p.add_argument('--export', help='an export directory: fills app id, version, identities and hashes from it')
    p.add_argument('--app-id')
    p.add_argument('--simulation-identity')
    p.add_argument('--binary-sha256')
    p.add_argument('--export-manifest-sha256')
    p.add_argument('--engine-commit', help='default: HEAD of the repository holding this script')
    p.add_argument('--game-commit', help='default: the engine commit (Arena fixture)')
    p.add_argument('--date')
    p.add_argument('--lab-os')
    p.add_argument('--lab-xcode')
    p.add_argument('--lab-adb')
    p.add_argument('--runner', default='macos-device-lab')
    p.add_argument('--limitation', action='append')
    p.set_defaults(run=command_new)
    p = sub.add_parser('add-device')
    p.add_argument('record')
    p.add_argument('--id', required=True)
    p.add_argument('--class', dest='device_class', required=True, choices=CLASSES)
    p.add_argument('--ram-gb', type=float, required=True)
    p.add_argument('--model')
    p.add_argument('--os')
    p.add_argument('--gpu')
    p.add_argument('--page-size', type=int)
    p.add_argument('--from-check', help='fill model, os, gpu and page size from a check output directory')
    p.set_defaults(run=command_add_device)
    p = sub.add_parser('add-case')
    p.add_argument('record')
    p.add_argument('--id', required=True)
    p.add_argument('--device', required=True)
    p.add_argument('--status', choices=STATUSES, required=True)
    p.add_argument('--automation', choices=AUTOMATION, default='auto')
    p.add_argument('--metric', action='append', help='NAME=VALUE (JSON literal or text)')
    p.add_argument('--threshold', action='append', help='NAME=VALUE; default: the applicable budget of each judged metric')
    p.add_argument('--evidence', action='append', default=[])
    p.add_argument('--attempt', action='append', default=[], help='STATUS[:reason], in order; default: one attempt with the case status')
    p.add_argument('--replace', action='store_true',
                   help="replace this device's case; without --attempt the new status is appended to its attempts and the status re-derived (fail then pass: flaky)")
    p.add_argument('--run-dir')
    p.set_defaults(run=command_add_case)
    p = sub.add_parser('attach-parity')
    p.add_argument('record')
    p.add_argument('--parity-json', required=True, help="parity.json written by check-mobile-replay.mjs")
    p.add_argument('--evidence', help='relative path of that parity.json inside the run directory')
    p.add_argument('--run-dir')
    p.set_defaults(run=command_attach_parity)
    p = sub.add_parser('validate')
    p.add_argument('file')
    p.add_argument('--run-dir', help='also require every evidence file to exist inside this directory')
    p.set_defaults(run=command_validate)
    p = sub.add_parser('from-check')
    p.add_argument('check_dir')
    p.add_argument('--record')
    p.add_argument('--device')
    p.add_argument('--dry-run', action='store_true')
    p.add_argument('--run-dir', help='directory evidence paths are relative to (default: the check directory)')
    p.add_argument('--device-class', choices=CLASSES, help='dry run only: class used to validate the cases')
    p.set_defaults(run=command_from_check)
    return parser


def main(argv=None):
    args = build_parser().parse_args(argv)
    try:
        return args.run(args) or 0
    except (ValueError, OSError, KeyError) as error:
        print(f'error: {error}', file=sys.stderr)
        return 1


if __name__ == '__main__':
    sys.exit(main())
