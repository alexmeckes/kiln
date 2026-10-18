#!/usr/bin/env python3
"""Actual verified TLS -> authenticated loopback engine fixture; no deployment.
Uses SDK binaries/caches. The tiny Python proxy is acceptance infrastructure,
not a production ingress. Production operators supply a hardened HTTPS proxy.
"""
import argparse
import http.client
import http.server
import json
import secrets
import shutil
import socket
import ssl
import subprocess
import tempfile
import threading
import time
from pathlib import Path
from build_storage import finish_proof

parser = argparse.ArgumentParser()
parser.add_argument('--output', required=True, type=Path)
args = parser.parse_args()
args.output.mkdir(parents=True, exist_ok=False)
if shutil.disk_usage('.').free < 12 * 1024**3:
    raise RuntimeError('At least12GiB free required')
report = {'passed': False}
child = None
proxy = None
thread = None
try:
    subprocess.run(['cargo', 'build', '-p', 'engine_cli', '--example', 'multiplayer_server', '--locked'], check=True)
    with tempfile.TemporaryDirectory(prefix='engine-https-proof-') as tmp:
        tmp = Path(tmp)
        web = tmp / 'public'
        web.mkdir()
        (web / 'index.html').write_text('<h1>Public engine fixture</h1>')
        config = tmp / 'cert.conf'
        config.write_text('[req]\ndistinguished_name=dn\nx509_extensions=ext\nprompt=no\n[dn]\nCN=localhost\n[ext]\nsubjectAltName=DNS:localhost\nbasicConstraints=critical,CA:TRUE\nkeyUsage=critical,digitalSignature,keyEncipherment,keyCertSign\n')
        subprocess.run(['openssl', 'req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-keyout', str(tmp/'key.pem'), '-out', str(tmp/'cert.pem'), '-days', '1', '-config', str(config)], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        bridge = secrets.token_hex(32)
        with socket.socket() as candidate:
            candidate.bind(('127.0.0.1', 0))
            upstream = candidate.getsockname()[1]
        class Proxy(http.server.BaseHTTPRequestHandler):
            def log_message(self, *unused):
                pass
            def do_GET(self):
                self.forward()
            def do_POST(self):
                self.forward()
            def forward(self):
                self.connection.settimeout(2)
                length = int(self.headers.get('Content-Length', '0'))
                if length < 0 or length > 16384:
                    self.send_error(413)
                    return
                body = self.rfile.read(length)
                # Only a complete bounded body crosses the trusted local bridge.
                headers = {'Host': authority, 'X-Forwarded-Proto': 'https', 'X-Engine-Proxy-Token': bridge}
                if self.headers.get('Origin'):
                    headers['Origin'] = self.headers['Origin']
                headers['Content-Type'] = 'application/json'
                connection = http.client.HTTPConnection('127.0.0.1', upstream, timeout=3)
                try:
                    connection.request(self.command, self.path, body=body, headers=headers)
                    response = connection.getresponse()
                    data = response.read(9 * 1024**2)
                    self.send_response(response.status)
                    self.send_header('Content-Type', response.getheader('Content-Type'))
                    self.send_header('Content-Length', str(len(data)))
                    self.end_headers()
                    self.wfile.write(data)
                finally:
                    connection.close()
        proxy = http.server.ThreadingHTTPServer(('127.0.0.1', 0), Proxy)
        authority = f'localhost:{proxy.server_port}'
        origin = f'https://{authority}'
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.minimum_version = ssl.TLSVersion.TLSv1_2
        tls.load_cert_chain(tmp/'cert.pem', tmp/'key.pem')
        proxy.socket = tls.wrap_socket(proxy.socket, server_side=True)
        proxy_config = tmp / 'proxy.json'
        proxy_config.write_text(json.dumps({'origin': origin, 'bridge_token': bridge}))
        with (args.output/'server.log').open('w') as log:
            child = subprocess.Popen(['target/debug/examples/multiplayer_server', str(upstream), str(web), 'view', str(proxy_config)], stdout=log, stderr=log)
            deadline = time.monotonic()+10
            while True:
                if child.poll() is not None:
                    raise RuntimeError('Fixture server exited before readiness')
                try:
                    with socket.create_connection(('127.0.0.1', upstream), timeout=0.1):
                        break
                except OSError:
                    if time.monotonic() > deadline:
                        raise
                    time.sleep(0.03)
            thread = threading.Thread(target=proxy.serve_forever, daemon=True)
            thread.start()
            trusted = ssl.create_default_context(cafile=str(tmp/'cert.pem'))
            def request(method, path, payload=None, request_origin=origin, context=trusted):
                connection = http.client.HTTPSConnection('localhost', proxy.server_port, context=context, timeout=3)
                try:
                    headers = {'Content-Type': 'application/json'}
                    if request_origin is not None:
                        headers['Origin'] = request_origin
                    connection.request(method, path, json.dumps(payload) if payload is not None else None, headers)
                    response = connection.getresponse()
                    return response.status, response.read(9*1024**2)
                finally:
                    connection.close()
            # The test trusts its generated certificate explicitly; no TLS bypass.
            try:
                request('GET', '/net/bootstrap', context=ssl.create_default_context())
                raise AssertionError('Untrusted certificate accepted')
            except ssl.SSLCertVerificationError:
                pass
            status, data = request('GET', '/net/bootstrap')
            assert status == 200
            boot = json.loads(data)['result']
            assert boot['mode'] == 'view' and 'source' not in boot
            ticket = 'fixture-only-alice-invitation-0000000000000000'
            join = {'action': 'join_view', 'peer': 'alice', 'ticket': ticket, 'identity': boot['identity']}
            assert request('POST', '/net', join, request_origin=None)[0] == 400
            assert request('POST', '/net', join, request_origin='https://foreign.example')[0] == 400
            status, data = request('POST', '/net', join)
            assert status == 200, data
            frame = json.loads(data)['result']
            assert b'DO_NOT_SHIP' not in data and b'BOB_INVENTORY' not in data
            packet = {'session':boot['session'], 'peer':'alice', 'generation':frame['generation'], 'ownership_epoch':frame['ownership_epoch'], 'sequence':1, 'tick':frame['tick']+5, 'actions':{'move_x':1}}
            status, data = request('POST','/net',{'action':'input','ticket':ticket,'packet':packet})
            assert status == 200, data
            time.sleep(0.15)
            poll = {'action':'poll_view','peer':'alice','ticket':ticket,'generation':frame['generation']}
            status, data = request('POST','/net',poll)
            assert status == 200
            moved = json.loads(data)['result']
            entity = 'e7800000-0000-4000-8000-000000000001'
            assert moved['entities'][entity]['presentation']['translation'][0] > frame['entities'][entity]['presentation']['translation'][0]
            assert request('POST','/net',{**poll,'ticket':'x'*32})[0] == 400
            assert request('POST','/net',{**poll,'action':'poll'})[0] == 400
            assert request('POST','/net',{'padding':'x'*17000})[0] == 413
            # Direct requests cannot forge the HTTPS boundary, even on localhost.
            for headers in [
                {'Host':authority,'Origin':origin,'X-Forwarded-Proto':'https'},
                {'Host':authority,'Origin':origin,'X-Forwarded-Proto':'http','X-Engine-Proxy-Token':bridge},
                {'Host':'foreign.example','Origin':origin,'X-Forwarded-Proto':'https','X-Engine-Proxy-Token':bridge},
            ]:
                direct = http.client.HTTPConnection('127.0.0.1',upstream,timeout=3)
                try:
                    direct.request('GET','/net/bootstrap',headers=headers)
                    response=direct.getresponse()
                    assert response.status==400
                    response.read()
                finally:
                    direct.close()
            request('POST','/net',{**poll,'action':'disconnect'})
            report.update(passed=True, tls_certificate_verified=True, private_bootstrap=True, owned_input_applied=True, rejected=['untrusted certificate','missing Origin','foreign Origin','bad invitation','checkpoint route','oversized body','missing bridge','plaintext forwarded protocol','foreign Host'], scope='Actual verified HTTPS and authenticated same-host loopback ingress. Test proxy only; no public deployment, certificate issuance, load or Caddy execution claim.')
except BaseException as error:
    report['error'] = str(error)
    raise
finally:
    if proxy:
        if thread:
            proxy.shutdown()
            thread.join(timeout=5)
        proxy.server_close()
    if child:
        child.terminate()
        try:
            child.wait(timeout=5)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait(timeout=5)
    # No disposable engine project was created; never clean the active SDK cache.
    report['cleanup'] = finish_proof(args.output/'unused-project')
    (args.output/'report.json').write_text(json.dumps(report, indent=2)+'\n')
print(json.dumps({'passed':True,'report':str(args.output/'report.json')}))
