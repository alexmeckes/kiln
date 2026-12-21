#!/usr/bin/env python3
"""Public font preparation/publish/retry/conflict and source-only transport proof.
Uses the current SDK CLI, creates no game build cache, retains requests/evidence.
"""
import importlib.util
import json
from pathlib import Path
import socket
import subprocess
import sys
import time
import urllib.request
from build_storage import finish_proof

ROOT = Path(__file__).resolve().parents[1]
OUTPUT = Path(sys.argv[1]).resolve()
OUTPUT.mkdir()
BINARY = ROOT / 'target/debug/engine'
FONT = 'e6000000-0000-4000-8000-000000000001'
LABEL = 'e6000000-0000-4000-8000-000000000002'
source = {'schema_version': 1, 'id': 'e6000000-0000-4000-8000-000000000000',
          'label': 'Font authoring fixture', 'entities': {LABEL: {'label': 'Label', 'parent': None,
          'components': {'engine.ui@1': {'text': 'مرحبا 123', 'rect': [0, 0, 300, 60]}}}}}
(OUTPUT / 'main.scene.json').write_text(json.dumps(source))
report = {'passed': False}
service = client = None
spec = importlib.util.spec_from_file_location('workflow_client', ROOT / 'scripts/check-agent-workflow.py')
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)

def command(*args, success=True):
    result = subprocess.run([str(BINARY), *map(str, args)], capture_output=True, text=True, timeout=60)
    envelope = json.loads(result.stdout)
    assert envelope['ok'] == success, envelope
    return envelope['result'] if success else envelope['error']

try:
    request = OUTPUT / '.engine/scratch/font.request.json'
    subprocess.run([sys.executable, str(ROOT / 'scripts/prepare-ui-font.py'), '--project', str(OUTPUT),
                    '--scene', 'main.scene.json', '--font', str(ROOT / 'crates/engine_features/assets/fonts/noto-arabic/NotoSansArabic.ttf'),
                    '--license', str(ROOT / 'crates/engine_features/assets/fonts/noto-arabic/OFL.txt'),
                    '--font-entity', FONT, '--text-entity', LABEL, '--output', str(request)], check=True)
    receipt = command('transact', '--project', OUTPUT, '--request', request)
    assert command('transact', '--project', OUTPUT, '--request', request) == receipt
    stale = json.loads(request.read_text()); stale['request_id'] += '-stale'
    (OUTPUT / 'stale.json').write_text(json.dumps(stale))
    error = command('transact', '--project', OUTPUT, '--request', OUTPUT / 'stale.json', success=False)
    assert 'conflict' in error['code'], error
    observed = command('inspect', 'main.scene.json', '--project', OUTPUT, '--source-only')
    assert observed['scope'] == 'authored_source_without_startup'
    assert 'runtime_catalog' not in observed
    with (OUTPUT / 'mcp.log').open('w') as log:
        client = module.Client(BINARY, OUTPUT, ROOT / 'web', log)
        client.rpc('initialize', {'protocolVersion': '2025-11-25', 'capabilities': {}, 'clientInfo': {'name': 'font-proof', 'version': '1'}})
        client.send({'jsonrpc':'2.0','method':'notifications/initialized'})
        mcp = client.tool('engine_inspect', {'path': 'main.scene.json', 'source_only': True})
        assert mcp == observed
        client.close(); client = None
    with socket.socket() as sock:
        sock.bind(('127.0.0.1', 0)); port = sock.getsockname()[1]
    with (OUTPUT / 'service.log').open('w') as log:
        service = subprocess.Popen([str(BINARY), 'serve', '--project', str(OUTPUT), '--web', str(ROOT / 'web'), '--port', str(port)], stdout=log, stderr=log)
        url = f'http://127.0.0.1:{port}/api/scene?path=main.scene.json&source_only=true'
        for attempt in range(100):
            try:
                with urllib.request.urlopen(url, timeout=2) as response: http = json.load(response)
                break
            except OSError:
                if service.poll() is not None: raise RuntimeError('Service exited')
                time.sleep(0.05)
        else: raise RuntimeError('Service readiness timeout')
        assert http['ok'] and http['result'] == observed
    query = OUTPUT / 'layout.json'; query.write_text(json.dumps({'scene': 'main.scene.json', 'viewport': [320, 240]}))
    layout = command('ui-layout', '--project', OUTPUT, '--request', query)
    assert layout['layout']['elements'][LABEL]['text']['missing_glyphs'] == 0
    report.update(passed=True, checks=['guarded font publication', 'exact retry receipt', 'stale source rejection', 'CLI/HTTP/MCP source-only equality', 'native authored shaping'])
finally:
    if client: client.close()
    if service:
        service.terminate()
        try: service.wait(timeout=10)
        except subprocess.TimeoutExpired: service.kill(); service.wait()
    report['storage'] = finish_proof(OUTPUT)
    (OUTPUT / 'report.json').write_text(json.dumps(report, indent=2))
print(json.dumps(report))
