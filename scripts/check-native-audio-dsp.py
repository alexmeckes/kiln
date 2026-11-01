#!/usr/bin/env python3
"""Verify production native DSP and real CPAL/GPU pause/disk continuation.

Reuses SDK targets and native_fixture; never creates a game or private cache.
CPU measurements are callback work observations, not a hardware latency SLO.
"""
import argparse
import importlib.util
from pathlib import Path
import platform
import sys

_SPEC = importlib.util.spec_from_file_location(
    'native_stream_proof', Path(__file__).with_name('check-native-audio-stream.py'))
stream = importlib.util.module_from_spec(_SPEC)
sys.modules[_SPEC.name] = stream
_SPEC.loader.exec_module(stream)
proof = stream.proof


def source_hashes():
    hashes = stream.source_hashes()
    for path in sorted((proof.ROOT / 'crates/engine_features/src').glob('audio*.rs')):
        hashes[str(path.relative_to(proof.ROOT))] = proof.sha256_file(path)
    for relative in ('scripts/check-native-audio-dsp.py',):
        hashes[relative] = proof.sha256_file(proof.ROOT / relative)
    return hashes


def prepare_dsp(resources):
    # Retain the bounded stream fixture's immutable assets and synchronized layers.
    stream.prepare_stream(resources)
    player = resources / 'player'
    scene = proof.read_json(player / 'scene.json')
    source = scene['entities'][stream.AUDIO]['components']['engine.audio_source@1']
    source['autoplay'] = False
    mixer = scene['entities'][stream.AUDIO]['components']['engine.audio_mixer@1']
    mixer['cues']['bed']['dsp'] = {'high_pass_hz': 80, 'low_pass_hz': 2000,
                                  'compressor': {'threshold_db': -30, 'ratio': 8,
                                                 'attack': 0.003, 'release': 0.05,
                                                 'knee_db': 6}}
    mixer['cues']['layer']['dsp'] = {'high_pass_hz': 100, 'low_pass_hz': 3000}
    proof.write_json(player / 'scene.json', scene)
    desktop = proof.read_json(resources / 'desktop.json')
    for entry in desktop['payloads']:
        path = player / entry['path']
        entry.update(bytes=path.stat().st_size, sha256=proof.sha256_file(path))
    proof.write_json(resources / 'desktop.json', desktop)


def check_device(report):
    audio = report['audio']
    proof.check(audio['callbacks'] > 0 and audio['nonzero_samples'] > 0, audio)
    proof.check(audio['device_errors'] == 0, audio)
    proof.check(audio['stream_underrun_frames'] == 0, audio)
    samples = [entry['audio'] for entry in report['trace']]
    proof.check(any(s['streamed_voices'] == 2 for s in samples),
                'Both filtered music voices must reach real CPAL callbacks')
    proof.check(all(s['buffered_segments'] <= 4 for s in samples), 'Stream window overflow')
    for entry in report['trace']:
        ledger = entry['resources']
        for kind in ('encoded', 'decoded'):
            proof.check(ledger[f'resident_{kind}'] + ledger[f'reserved_{kind}']
                        <= ledger['budget'][kind], f'Resource {kind} budget exceeded')
        proof.check(ledger['in_flight'] <= ledger['budget']['concurrent'],
                    'Resource worker bound exceeded')
    paused = False
    baseline = None
    count = 0
    for entry in report['trace']:
        operation = entry['operation']
        if operation == {'op': 'pause', 'paused': True}:
            paused, baseline, count = True, None, 0
        elif operation == {'op': 'pause', 'paused': False} or operation['op'] == 'load':
            paused = False
        elif paused and operation['op'] == 'step':
            count += 1
            if count <= 2:
                continue
            if baseline is None:
                baseline = entry['audio']['nonzero_samples']
            proof.check(entry['audio']['nonzero_samples'] == baseline,
                        'Paused DSP voices continued nonzero output')
    proof.check(count >= 3 or not any(
        e['operation'] == {'op': 'pause', 'paused': True} for e in report['trace']),
        'Pause proof did not include settled callback samples')
    return audio


def execute(output, skip_build, report):
    proof.require_unlocked_desktop()
    proof.require_build_space(proof.ROOT)
    hashes = source_hashes()
    report['source_sha256'] = hashes
    if not skip_build:
        proof.build_fixture(output)
    proof.run_command(output, ['rustc', '-vV'], 'probe-toolchain')
    host = next(line.removeprefix('host: ') for line in
                (output / 'probe-toolchain.log').read_text().splitlines()
                if line.startswith('host: '))
    probe_path = output / 'pcm-probe.json'
    proof.run_command(output, [
        '/usr/bin/env', f'ENGINE_NATIVE_AUDIO_DSP_PROBE={probe_path}',
        'cargo', 'test', '-p', 'engine_desktop', '--features', 'native', '--locked', '--lib',
        '--release', '--target', host,
        'native_audio::dsp::tests::output_probe', '--', '--exact',
    ], 'pcm-probe')
    proof.check(probe_path.is_file(), 'Production DSP probe did not emit measurements')
    report['pcm_probe'] = proof.read_json(probe_path)
    report['pcm_probe']['build_profile'] = 'Cargo release; explicit host target shared with native exports'
    probe = report['pcm_probe']
    proof.check(probe['voices'] == 64 and probe['frames'] >= 48000,
                'CPU callback probe must exercise 64 real Mixer voices for a full second')
    proof.check(probe['low_pass_100hz_rms'] > 10 * probe['low_pass_3000hz_rms'],
                'Production low-pass attenuation below required 20dB ratio')
    proof.check(probe['high_pass_3000hz_rms'] > 10 * probe['high_pass_100hz_rms'],
                'Production high-pass attenuation below required 20dB ratio')
    proof.check(0 < probe['compressor_output_peak'] < probe['compressor_input_peak'] * 0.3,
                'Production compressor failed to attenuate loud input')
    proof.check(0 < probe['compressor_output_dynamic_ratio']
                < probe['compressor_input_dynamic_ratio'] / 4,
                'Production compressor failed to reduce soft/loud dynamic range')
    artifacts = proof.Artifacts.sdk()
    resources = proof.prepare_fixture(output, artifacts)
    prepare_dsp(resources)
    report['build_ran'] = not skip_build
    report['build_freshness'] = ('SDK native/replay/Wasm builds ran' if not skip_build
                                 else 'Not established: existing SDK artifacts')
    report['artifacts'] = {name: proof.artifact_identity(path) for name, path in
                           [('native', artifacts.native), ('replay', artifacts.replay),
                            ('wasm', artifacts.wasm)]}
    common = [artifacts.native, '--resources', resources, '--data-dir', output / 'saves']
    proof.run_command(output, [*common, '--verify'], 'verify')
    script = (stream.steps(120) + [{'op': 'pause', 'paused': True}]
              + [{'op': 'step'} for _ in range(15)]
              + [{'op': 'save'}, {'op': 'pause', 'paused': False}]
              + stream.steps(30) + [{'op': 'load'}, {'op': 'step'},
                                      {'op': 'pause', 'paused': False}]
              + stream.steps(60))
    native = proof.run_player(output, common, script, 'native', 'script.json')
    report['native'] = check_device(native)
    proof.retain_saved_envelope(output)
    relaunch = proof.run_player(output, common, stream.relaunch_script(),
                                'relaunch', 'relaunch-script.json')
    report['relaunch'] = check_device(relaunch)
    report['parity'] = proof.compare_wasm(output, ('native.json', 'relaunch.json'))
    proof.check(source_hashes() == hashes, 'Sources changed during DSP proof')
    report.update(passed=True, storage_relaunch=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', required=True, type=Path)
    parser.add_argument('--skip-build', action='store_true')
    args = parser.parse_args()
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    report = {'passed': False, 'host': platform.platform(),
              'scope': 'Real CPAL filtered/compressed streams, GPU, pause, disk restore and exact Wasm state',
              'limitations': ['Callback output does not establish audible speaker output',
                              'State parity does not establish sample-identical DSP transients',
                              'Moving occlusion parity is covered by check-audio-expansion.mjs']}
    failed = False
    try:
        execute(output, args.skip_build, report)
    except BaseException as error:
        failed = True
        report['error'] = str(error)
        raise
    finally:
        report['storage'] = proof.finish_proof(output / 'resources')
        cleanup_failed = 'cleanup_failed' in report['storage']
        if cleanup_failed:
            report['passed'] = False
        proof.write_json(output / 'report.json', report)
        if cleanup_failed and not failed:
            raise RuntimeError(report['storage']['cleanup_failed'])
    print(f'Native DSP proof passed: {output / "report.json"}')


if __name__ == '__main__':
    main()
