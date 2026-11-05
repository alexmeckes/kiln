#!/usr/bin/env python3
"""Compare a first Workshop feedback request with and without a trusted dependency donor."""
import argparse
import json
import os
from pathlib import Path
import runpy
import subprocess
import time

from build_storage import finish_proof, require_build_space
from evidence_storage import budget

session = runpy.run_path(str(Path(__file__).with_name('check-workshop-feedback-session.py')))
workshop = session['workshop']
ROOT, RULE, require = (workshop[key] for key in ('ROOT', 'RULE', 'require'))


def first_request(engine, project, scenario, env, log):
    target = project / '.engine/target'
    require(not target.exists(), 'First request requires an empty private cache')
    started = time.perf_counter()
    with log.open('wb') as stderr, session['client'](engine, project, env, stderr) as ask:
        reply = ask(scenario)
        elapsed = time.perf_counter() - started
        require(reply['ok'], str(reply.get('error')))
        first = reply['result']
        require(first['passed'] and first['scenario']['continuation']['passed'], 'First scenario failed')
        warm = ask(scenario)['result']
        require(warm['passed'] and warm['build_route'] == 'reused'
                and warm['build_cache_seed']['status'] == 'not_needed'
                and warm['scenario'] == first['scenario'], 'Second request must reuse the verified session')
    require(not (target / 'wasm32-unknown-unknown').exists(), 'Native feedback created a Wasm target')
    return {'seconds': elapsed, 'artifacts': first['cargo_output']['messages'],
            'seed': first['build_cache_seed'], 'scenario': first['scenario'],
            'simulation': first['identities']['simulation']}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', required=True, type=Path)
    parser.add_argument('--engine', type=Path, default=ROOT / 'target/debug/engine')
    parser.add_argument('--sdk', type=Path, default=ROOT, help='Optionally pin a compatible frozen SDK checkout')
    args = parser.parse_args()
    engine, sdk, out = (path.resolve() for path in (args.engine, args.sdk, args.output))
    require_build_space(out.parent)
    out.mkdir()
    donor, destination = out / 'donor', out / 'destination'
    original = (workshop['SOURCE'] / RULE).read_bytes()
    _, edited, scenario = workshop['workload']('rust', 0, {RULE: original})
    env = {**os.environ, 'CARGO_NET_OFFLINE': 'true'}
    env.pop('ENGINE_BUILD_CACHE_SOURCE', None)
    report = {'passed': False}
    try:
        for project in (donor, destination):
            workshop['copy_workshop'](project, sdk)
            (project / RULE).write_bytes(edited)
        cold = first_request(engine, donor, scenario, env, out / 'cold.log')
        report['cold'] = cold
        require(cold['seed']['status'] == 'not_requested', 'Unexpected cold seed receipt')
        # Publish the ORIGINAL game as the donor. Both timed requests run the edited game.
        (donor / RULE).write_bytes(original)
        require_build_space(out)
        with (out / 'donor-build.log').open('wb') as log:
            start = time.perf_counter()
            build = workshop['run_owned']([engine, 'build', '--project', donor, '--profile', 'dev'], 7200,
                                          stdout=subprocess.PIPE, stderr=log, env=env)
            report['donor_publication_seconds'] = time.perf_counter() - start
        require(build.returncode == 0, build.stdout.decode(errors='replace')[-1500:])
        publication = json.loads(build.stdout)['result']
        require(publication['status'] == 'ready' and publication['profile'] == 'dev', 'Expected a ready dev donor')
        require(publication['identities']['simulation'] != cold['simulation'], 'Donor must have different rules')
        require((donor / '.engine/target/wasm32-unknown-unknown').is_dir(), 'Missing Wasm exclusion control')
        require_build_space(out)
        seeded = first_request(engine, destination, scenario,
                               {**env, 'ENGINE_BUILD_CACHE_SOURCE': str(donor)}, out / 'seeded.log')
        report['seeded'] = seeded
        require(seeded['seed']['status'] == 'seeded', str(seeded['seed']))
        require(seeded['simulation'] == cold['simulation'] and seeded['scenario'] == cold['scenario'],
                'Seeded rules, state or save continuation differ from cold execution')
        require(0 < seeded['artifacts']['compiled_artifacts'] < cold['artifacts']['compiled_artifacts']
                and seeded['seconds'] < cold['seconds'], 'Seed did not reduce compilation and first-request time')
        report['passed'] = True
    finally:
        report['cleanup'] = [finish_proof(p) for p in (destination, donor)]
        report['evidence_budget'] = budget()
        report['passed'] &= all(not row.get('cleanup_failed') for row in report['cleanup'])
        report['passed'] &= report['evidence_budget']['within_budget']
        (out / 'report.json').write_text(json.dumps(report, indent=2) + '\n')
    require(report['passed'], 'Inspect the proof report for cleanup failures')


if __name__ == '__main__':
    main()
