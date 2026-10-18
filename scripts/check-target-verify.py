#!/usr/bin/env python3
"""Exercise both verify targets using the existing one-counter starter fixture.

Requires macOS, an unlocked GPU/audio desktop, Rust/Wasm and Chromium. No game
rules are added. Keep sources, logs, packages and saves; clean owned build caches.
"""
import argparse
import importlib.util
import json
from pathlib import Path
import platform
import signal
import sys
from build_storage import finish_proof, require_build_space

ROOT = Path(__file__).resolve().parent.parent
spec = importlib.util.spec_from_file_location("desktop", ROOT / "scripts/check-desktop-export.py")
desktop = importlib.util.module_from_spec(spec)
spec.loader.exec_module(desktop)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', required=True, type=Path)
    parser.add_argument('--engine', type=Path, default=ROOT / 'target/debug/engine')
    parser.add_argument('--keep-build-cache', action='store_true')
    args = parser.parse_args()
    if platform.system() != 'Darwin':
        parser.error('Both-target fixture requires macOS')
    output, engine = args.output.resolve(), args.engine.resolve()
    output.mkdir(parents=True, exist_ok=False)
    project = output / 'project'
    report = {'passed': False, 'scope': 'existing counter scaffold; no physical input or audible-output claim', 'runs': []}

    def interrupted(_signum, _frame):
        raise KeyboardInterrupt('Fixture cancelled')
    signal.signal(signal.SIGTERM, interrupted)

    def call(name, command, passed=True):
        with (output / f'{name}.stdout.json').open('w') as stdout, (output / f'{name}.stderr.log').open('w') as stderr:
            result = desktop.run_owned([engine, *command], 3600, stdout=stdout, stderr=stderr)
        envelope = json.loads((output / f'{name}.stdout.json').read_text())
        if (result.returncode == 0) != passed or envelope.get('ok') is not passed:
            raise RuntimeError(f'{name}: unexpected result; inspect retained logs')
        return envelope

    try:
        require_build_space(output)
        call('fixture', ['new', project, '--template', 'game'])
        for name, target, mode in [('iteration', 'web', 'iteration'), ('web', 'web', 'full'), ('macos', 'macos', 'full')]:
            print(f'Running {name}; logs: {output / (name + ".stderr.log")}', file=sys.stderr, flush=True)
            result = call(name, ['verify', '--project', project, '--target', target, '--mode', mode,
                                 '--output', output / name])['result']
            desktop.require(result['passed'] is True and result['target'] == target
                            and result['full_acceptance'] is (mode == 'full'), f'Invalid {name} coverage')
            report['runs'].append(result)
        scenario = project / 'tests/advance.scenario.json'
        original = scenario.read_bytes()
        try:
            invalid = json.loads(original)
            invalid['assertions'].append({'path': '/tick', 'op': 'eq', 'value': -1})
            scenario.write_text(json.dumps(invalid) + '\n')
            negative = call('negative', ['verify', '--project', project, '--target', 'macos', '--mode', 'iteration',
                                         '--output', output / 'negative'], passed=False)
            details = negative['error']['details']
            desktop.require(details['passed'] is False and details['full_acceptance'] is False
                            and bool(details['findings']) and details['coverage']['release_export'] == 'skipped',
                            'Failed scenario was accepted or omitted diagnostics')
            report['negative'] = details
        finally:
            scenario.write_bytes(original)
        report['passed'] = True
    except (Exception, KeyboardInterrupt) as error:
        report['error'] = str(error)
    finally:
        if (project / 'engine.toml').is_file():
            report['storage'] = finish_proof(project, keep_cache=args.keep_build_cache)
            if 'cleanup_failed' in report['storage']:
                report['passed'] = False
        (output / 'report.json').write_text(json.dumps(report, indent=2) + '\n')
    print(json.dumps({'passed': report['passed'], 'report': str(output / 'report.json')}))
    return 0 if report['passed'] else 1


if __name__ == '__main__':
    sys.exit(main())
