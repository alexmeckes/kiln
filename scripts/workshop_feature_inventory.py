"""Compare Workshop's authored components, registered vocabulary and emitted Rust functions."""
from collections import Counter
import hashlib
import json
import re
import shutil
import subprocess
import sys
import tempfile


def find_llvm_nm():
    nm = shutil.which('llvm-nm')
    if not nm and sys.platform == 'darwin':
        probe = subprocess.run(['xcrun', '--find', 'llvm-nm'], capture_output=True, text=True)
        if probe.returncode == 0:
            nm = probe.stdout.strip()
    if not nm:
        raise ValueError('Feature-boundary comparisons require llvm-nm with Rust symbol demangling')
    return nm


def count_text_symbols(lines):
    text_symbol = re.compile(r'^[0-9a-fA-F]+ [tT] (.+)')
    domain_name = re.compile(r'\bengine_features::([a-z][a-z0-9_]*)::')
    counts = Counter()
    for line in lines:
        match = text_symbol.match(line)
        if match:
            domains = set(domain_name.findall(match[1]))
            if len(domains) == 1:
                counts[domains.pop()] += 1
            elif domains:
                counts['<multiple>'] += 1
            else:
                counts['<unattributed>'] += 1
    if not counts.keys() - {'<multiple>', '<unattributed>'}:
        raise ValueError('No demangled engine_features text symbols found in the compiled archive')
    return dict(counts.most_common())


def inventory(project, scene, nm, run):
    target = project / '.engine/target/debug'
    archive, = (target / 'deps').glob('libengine_features-*.rlib')
    # Stream demangled generic names through a temporary file; retain only counts.
    with tempfile.TemporaryFile(dir=project.parent, mode='w+') as symbols:
        result = run([nm, '--demangle', '--defined-only', archive], 120,
                     stdout=symbols, stderr=subprocess.PIPE)
        result.check_returncode()
        symbols.seek(0)
        counts = count_text_symbols(symbols)
    return {**catalog_inventory(project, scene, run), 'emitted_text_symbols': counts}


def catalog_inventory(project, scene, run):
    target = project / '.engine/target/debug'
    result = run([target / 'engine_project', 'schema'], 120, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    result.check_returncode()
    schema = json.loads(result.stdout)['result']
    components = sorted(schema['schema']['components'])
    if 'workshop.marble@1' not in components:
        raise ValueError('Expected the compiled Workshop application catalog')
    authored = Counter(name for entity in json.loads(scene.read_bytes())['entities'].values()
                       for name in entity['components'])
    if authored.keys() - set(components):
        raise ValueError('Authored components missing from the application catalog')
    # A different SDK source intentionally changes build/save identity. Compare
    # every runtime declaration, including system order, independently of that ID.
    declarations = dict(schema['runtime_catalog'])
    del declarations['application_identity']
    encoded = json.dumps(declarations, sort_keys=True, separators=(',', ':')).encode()
    return {'runtime_declarations_sha256': hashlib.sha256(encoded).hexdigest(),
            'authored_component_counts': dict(sorted(authored.items())), 'components': components,
            'systems': sorted(row['name'] for row in schema['runtime_catalog']['systems'])}


def check_declared_cases(engine, project, run, ask):
    discovery = run([engine, 'test-suite', '--project', project], 60, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    discovery.check_returncode()
    cases = json.loads(discovery.stdout)['result']['cases']
    if not cases:
        raise ValueError('Expected declared Workshop scenarios')
    evidence = {}
    for case in cases:
        path = case['path']
        source = (project / path).read_bytes()
        if hashlib.sha256(source).hexdigest() != case['revision']:
            raise ValueError(f'Scenario changed after discovery: {path}')
        scenario = json.loads(source)
        scenario['response'] = {'mode': 'compact'}
        reply = ask(scenario)
        if not reply['ok'] or not reply['result']['passed']:
            raise ValueError(f'{path} failed: {reply.get("error") or reply["result"]["scenario"]}')
        state = reply['result']['scenario']
        if state['response']['truncated'] or state['assertion_summary']['passed'] != case['assertion_count']:
            raise ValueError(f'Missing complete assertion evidence for {path}')
        if 'checkpoint_at' in scenario and not state['continuation']['passed']:
            raise ValueError(f'Failed save continuation for {path}')
        evidence[path] = {key: state[key] for key in ('tick', 'assertions', 'continuation', 'ui_observations')
                          if key in state}
    return evidence


def compare_inventories(before, after, expected_removed):
    if before['authored_component_counts'] != after['authored_component_counts']:
        raise ValueError('Comparison used different authored components')
    changes = {}
    for key in ('components', 'systems'):
        original, candidate = set(before[key]), set(after[key])
        changes[key] = {'removed': sorted(original - candidate), 'added': sorted(candidate - original)}
    if expected_removed and set(changes['components']['removed']) != set(expected_removed):
        raise ValueError(f"Unexpected removed components: {changes['components']['removed']}")
    return changes
