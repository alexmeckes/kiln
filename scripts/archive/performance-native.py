#!/usr/bin/env python3
"""Measure CLI inspection, bounded debugger queries, scenarios and one build.

Times include process startup, validation and serialization, not just ECS work.
Build cache state is recorded and never assumed cold.
"""
import argparse
import json
import math
import os
from pathlib import Path
import platform
import queue
import statistics
import subprocess
import tempfile
import threading
import time
import uuid

ROOT = Path(__file__).resolve().parent.parent


def distribution(values):
    ordered = sorted(values)
    return {
        'count': len(values),
        'min': ordered[0],
        'median': statistics.median(values),
        'p95': ordered[math.ceil(.95 * len(ordered)) - 1],
        'max': ordered[-1],
        'samples': values,
    }


def measure_mcp(engine, project, query, samples):
    """Measure the agent's persistent transport separately from CLI startup."""
    began = time.perf_counter_ns()
    process = subprocess.Popen(
        [str(engine), 'mcp', '--project', str(project)],
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
        text=True, bufsize=1,
    )
    next_id = 0

    lines = queue.Queue()

    def _reader():
        try:
            for line in process.stdout:
                lines.put(line)
        finally:
            lines.put(None)

    reader = threading.Thread(target=_reader, daemon=True)
    reader.start()

    def rpc(method, params):
        nonlocal next_id
        next_id += 1
        start = time.perf_counter_ns()
        process.stdin.write(json.dumps({
            'jsonrpc': '2.0', 'id': next_id, 'method': method, 'params': params,
        }) + '\n')
        process.stdin.flush()
        try:
            line = lines.get(timeout=60)
        except queue.Empty as error:
            raise AssertionError('MCP performance response timed out') from error
        assert line is not None, 'MCP stdout closed before response'
        elapsed = (time.perf_counter_ns() - start) / 1e6
        response = json.loads(line)
        assert response.get('id') == next_id and 'error' not in response, response
        return elapsed, response['result'], len(line.encode('utf8'))

    try:
        rpc('initialize', {
            'protocolVersion': '2025-11-25', 'capabilities': {},
            'clientInfo': {'name': 'engine-performance', 'version': '1'},
        })
        process.stdin.write('{"jsonrpc":"2.0","method":"notifications/initialized"}\n')
        process.stdin.flush()
        startup_ms = (time.perf_counter_ns() - began) / 1e6
        durations, sizes = [], []
        for _ in range(samples):
            elapsed, result, size = rpc('tools/call', {
                'name': 'engine_debug', 'arguments': {'request': query},
            })
            assert result['structuredContent']['ok'], result
            durations.append(elapsed)
            sizes.append(size)
        return {
            'startup_initialize_ms': startup_ms,
            'query_roundtrip_ms': distribution(durations),
            'query_response_bytes': distribution(sizes),
        }
    finally:
        process.stdin.close()
        try:
            process.wait(timeout=10)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--project', type=Path, required=True)
    parser.add_argument('--scene', required=True)
    parser.add_argument('--name', required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--samples', type=int, default=7)
    parser.add_argument('--ticks', type=int, default=600)
    parser.add_argument('--build', action='store_true')
    args = parser.parse_args()
    assert 3 <= args.samples <= 50 and 0 <= args.ticks <= 100000
    project = args.project.resolve()
    engine = ROOT / ('target/debug/engine.exe' if os.name == 'nt' else 'target/debug/engine')

    def command(*arguments):
        start = time.perf_counter_ns()
        result = subprocess.run(
            [str(engine), *map(str, arguments)], text=True,
            capture_output=True, timeout=1200,
        )
        duration = (time.perf_counter_ns() - start) / 1e6
        envelope = json.loads(result.stdout)
        assert result.returncode == 0 and envelope['ok'], envelope
        return duration, envelope['result'], len(result.stdout.encode('utf8'))

    build = None
    if args.build:
        target_existed = (project / '.engine/target').exists()
        before = command('build-status', '--project', project)[1]
        duration, selected, _ = command('build', '--project', project)
        build = {
            'elapsed_ms': duration, 'status_before': before,
            'status_after': selected, 'private_target_existed_before': target_existed,
            'measurement': 'One build invocation, source scan and reuse if current',
        }
    inspections = []
    for _ in range(args.samples):
        elapsed, inspected, _ = command('inspect', project / args.scene)
        inspections.append(elapsed)
    scenario = {
        'path': args.scene, 'ticks': args.ticks, 'seed': 17,
        'assertions': [{'path': '/tick', 'op': 'eq', 'value': args.ticks}],
    }
    simulations, queries, query_bytes = [], [], []
    with tempfile.TemporaryDirectory(prefix='engine-perf-native-') as temporary:
        request = Path(temporary) / 'request.json'
        request.write_text(json.dumps(scenario))
        for _ in range(args.samples):
            elapsed, report, _ = command('scenario', '--project', project, '--request', request)
            assert report['passed'], report
            simulations.append(elapsed)
        request.write_text(json.dumps({
            'operation': 'start', 'request_id': str(uuid.uuid4()),
            'path': args.scene, 'seed': 17,
        }))
        _, session, _ = command('debug', '--project', project, '--request', request)
        identity = session['identity']
        try:
            request.write_text(json.dumps({
                'operation': 'query', 'session_id': identity['session_id'],
                'generation': identity['generation'], 'tick': identity['tick'],
                'paths': ['/tick'], 'limit': 10,
            }))
            for _ in range(args.samples):
                elapsed, _, response_bytes = command(
                    'debug', '--project', project, '--request', request,
                )
                queries.append(elapsed)
                query_bytes.append(response_bytes)
            persistent_mcp = measure_mcp(
                engine, project, json.loads(request.read_text()), args.samples,
            )
        finally:
            request.write_text(json.dumps({
                'operation': 'stop', 'control': {
                    'session_id': identity['session_id'],
                    'token': session['control_token'],
                    'generation': identity['generation'],
                    'expected_tick': identity['tick'],
                    'request_id': str(uuid.uuid4()),
                },
            }))
            command('debug', '--project', project, '--request', request)
    result = {
        'format': 'engine-native-performance-report', 'version': 1,
        'workload': args.name, 'measured_at_unix': time.time(),
        'machine': {
            'platform': platform.platform(), 'cpu': platform.processor(),
            'logical_cpus': os.cpu_count(),
        },
        'method': {
            'bounded_query': (
                'Complete CLI debugger query process; one /tick path plus up to 10 '
                'entity headers, pinned generation/tick; response bytes include JSON envelope'
            ),
            'inspect': (
                'Complete CLI inspect process including project/build resolution, '
                'file I/O, scene validation, catalog and JSON'
            ),
            'scenario': (
                'Complete CLI scenario process, initial world creation, fixed idle '
                'steps, final snapshot and assertions'
            ),
            'cache': (
                'Same running OS; samples reuse compiled application artifacts; '
                'no forced disk/CPU cache eviction'
            ),
            'timing_unit': 'milliseconds',
            'memory': 'Not measured by this native process harness',
            'mcp': 'Persistent initialized stdio session; same bounded query; full JSON-RPC response bytes',
        },
        'runtime_application_identity': inspected.get('runtime_catalog', {}).get('application_identity'),
        'scene_revision': inspected['scene_revision'],
        'document_revision': inspected['document_revision'],
        'inspect_roundtrip_ms': distribution(inspections),
        'bounded_query_roundtrip_ms': distribution(queries),
        'bounded_query_response_bytes': distribution(query_bytes),
        'scenario_roundtrip_ms': distribution(simulations),
        'persistent_mcp': persistent_mcp,
        'scenario_ticks': args.ticks, 'final_state_hash': report['state_hash'],
        'build': build,
    }
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(result, indent=2) + '\n')
    print(json.dumps({
        'ok': True, 'output': str(args.output),
        'inspect_median_ms': statistics.median(inspections),
        'bounded_query_median_ms': statistics.median(queries),
        'scenario_median_ms': statistics.median(simulations),
    }))


if __name__ == '__main__':
    main()
