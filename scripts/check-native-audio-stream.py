#!/usr/bin/env python3
"""Prove native AudioStream v1 callbacks, bounded windows and exact Wasm restore.

Reuses the native-player SDK fixture/builds, not a new game or private target.
Requires an unlocked desktop and real GPU/audio devices. Samples prove callback
output, not audible speaker output or sample-for-sample browser audio parity.
"""
import argparse
import hashlib
import importlib.util
import io
import math
from pathlib import Path
import platform
import shutil
import struct
import sys
import wave

_SPEC = importlib.util.spec_from_file_location(
    'native_player_proof', Path(__file__).with_name('check-native-player.py'))
proof = importlib.util.module_from_spec(_SPEC)
sys.modules[_SPEC.name] = proof
_SPEC.loader.exec_module(proof)

# Exceed the four-segment cache window without filling the native trace budget.
# Five distinct chunks still require eviction and a complete logical loop.
SEGMENTS = 5
RATE = 24000
AUDIO = 'cb000000-0000-4000-8000-000000000005'


def source_hashes():
    hashes = proof.source_hashes()
    for relative in ('scripts/check-native-audio-stream.py',
                     'crates/engine_desktop/src/native_audio.rs',
                     'crates/engine_desktop/src/native/resources.rs',
                     'crates/engine_desktop/src/native/admission.rs',
                     'crates/engine_desktop/src/capabilities.rs'):
        hashes[relative] = proof.sha256_file(proof.ROOT / relative)
    for path in sorted((proof.ROOT / 'crates/engine_desktop/src/native_audio').glob('*.rs')):
        hashes[str(path.relative_to(proof.ROOT))] = proof.sha256_file(path)
    return hashes


def prepare_stream(resources):
    """Replace only the disposable package's tone; re-pin all integrity entries."""
    player = resources / 'player'
    index = []
    segments = []
    for number in range(SEGMENTS):
        output = io.BytesIO()
        with wave.open(output, 'wb') as wav:
            wav.setnchannels(1)
            wav.setsampwidth(2)
            wav.setframerate(RATE)
            # Distinct segments make accidentally retaining the first chunk observable.
            wav.writeframes(b''.join(struct.pack('<h', int(math.sin(
                frame * (220 + 55 * number) * math.tau / RATE) * 6000))
                for frame in range(RATE)))
        data = output.getvalue()
        asset = hashlib.sha256(data).hexdigest()
        path = f'assets/{asset}.wav'
        (player / path).write_bytes(data)
        index.append({'asset_id': asset, 'kind': 'audio', 'path': path, 'bytes': len(data)})
        segments.append({'asset': asset, 'frames': RATE})
    manifest = {'format': 'engine-audio-stream', 'version': 1,
                'sample_rate': RATE, 'channels': 1, 'segments': segments}
    # Hash the exact immutable bytes stored in the package.
    import json
    data = json.dumps(manifest, separators=(',', ':')).encode()
    asset = hashlib.sha256(data).hexdigest()
    path = f'assets/{asset}.audio'
    (player / path).write_bytes(data)
    index.append({'asset_id': asset, 'kind': 'audio', 'path': path, 'bytes': len(data)})
    scene = proof.read_json(player / 'scene.json')
    source = scene['entities'][AUDIO]['components']['engine.audio_source@1']
    source.update(asset=asset, duration_ticks=SEGMENTS * 60, gain=0.04)
    # Two synchronized layers share the same immutable chunks with the legacy
    # transport, exercising both adapters without tripling decoded residency.
    scene['entities'][AUDIO]['components']['engine.audio_mixer@1'] = {
        'buses': {'master': {'gain': 0.02}},
        'cues': {name: {'bus': 'master', 'looped': True,
                       'variants': [{'asset': asset, 'duration_ticks': SEGMENTS * 60}]}
                 for name in ('bed', 'layer')},
        'music': {'layers': {name: {'cue': name} for name in ('bed', 'layer')},
                  'states': {'playing': {'bed': 1, 'layer': 0.5}}, 'initial_state': 'playing'},
    }
    proof.write_json(player / 'scene.json', scene)
    proof.write_json(player / 'assets.index.json', index)
    desktop = proof.read_json(resources / 'desktop.json')
    paths = ['scene.json', 'assets.index.json', 'export-manifest.json'] + [v['path'] for v in index]
    desktop['payloads'] = [{'path': name, 'bytes': (player / name).stat().st_size,
                            'sha256': proof.sha256_file(player / name)} for name in paths]
    proof.write_json(resources / 'desktop.json', desktop)
    return manifest


def steps(count):
    # Explicit lifecycle observations keep this device proof independent of the
    # terminal/editor taking OS focus during a long scripted run. This exercises
    # the shipped focus adapter; it does not claim physical focus-event coverage.
    return [operation for tick in range(count)
            for operation in ([{'op': 'focus', 'focused': True}] if tick % 30 == 0 else [])
            + [{'op': 'step'}]]


def initial_script():
    # More than a complete logical track, then save a nonzero phase while paused.
    # Native scripts sample at 20ms; this also permits real callback window changes.
    return (steps(SEGMENTS * 60 + 5)
            + [{'op': 'pause', 'paused': True}]
            + [{'op': 'step'} for _ in range(15)]
            + [{'op': 'save'}, {'op': 'pause', 'paused': False}]
            + steps(30)
            + [{'op': 'load'}, {'op': 'step'}, {'op': 'pause', 'paused': False}]
            + steps(90))


def relaunch_script():
    return ([{'op': 'load'}, {'op': 'step'}, {'op': 'pause', 'paused': False}]
            + steps(120))


def check_stream(report, require_loop):
    audio = report['audio']
    proof.check(audio['callbacks'] > 0 and audio['nonzero_samples'] > 0, audio)
    proof.check(audio['device_errors'] == 0, audio)
    proof.check(audio['stream_underrun_frames'] == 0, audio)
    for entry in report['trace']:
        ledger = entry['resources']
        proof.check(ledger['resident_decoded'] + ledger['reserved_decoded'] <= ledger['budget']['decoded'],
                    'Resource decoded/reserved budget exceeded')
        proof.check(ledger['resident_encoded'] + ledger['reserved_encoded'] <= ledger['budget']['encoded'],
                    'Resource encoded/reserved budget exceeded')
        proof.check(ledger['in_flight'] <= ledger['budget']['concurrent'], 'Worker bound exceeded')
    samples = [entry['audio'] for entry in report['trace']]
    proof.check(any(s['streamed_voices'] == 3 for s in samples),
                'Legacy transport and both music layers must reach the device together')
    proof.check(all(s['buffered_segments'] <= 4 for s in samples), 'Stream window exceeded four segments')
    proof.check(all(s['buffered_segment_bytes'] <= 4 * RATE * 4 for s in samples),
                'Decoded stream window exceeded four mono float chunks')
    proof.check(all(s['reserved_bytes'] <= 128 * 1024 * 1024 for s in samples),
                'Shared native audio byte admission exceeded its budget')
    # Actual callback crossings distinguish device playback from simulation stepping.
    proof.check(audio['stream_segment_crossings'] >= (8 if require_loop else 1), audio)
    if require_loop:
        proof.check(any(event['kind'] == 'audio.looped' and event['entity_id'] == AUDIO
                        for entry in report['trace']
                        for event in entry['state']['snapshot']['events']),
                    'The complete logical source loop must be observed')
    paused = False
    first = None
    paused_samples = 0
    for entry in report['trace']:
        operation = entry['operation']
        if operation == {'op': 'pause', 'paused': True}:
            paused, first, paused_samples = True, None, 0
        elif operation == {'op': 'pause', 'paused': False} or operation['op'] == 'load':
            paused = False
        elif paused and operation['op'] == 'step':
            # Two cadence samples permit an in-flight CPAL buffer to finish.
            paused_samples += 1
            if paused_samples <= 2:
                continue
            if first is None:
                first = entry['audio']['nonzero_samples']
            else:
                proof.check(entry['audio']['nonzero_samples'] == first,
                            'Paused stream continued producing nonzero callback samples')
    return {'audio': audio, 'peak_buffered_segments': max(s['buffered_segments'] for s in samples),
            'peak_buffered_segment_bytes': max(s['buffered_segment_bytes'] for s in samples)}


def check_dormant_corruption(output, resources, binary, manifest):
    damaged = output / 'corrupt-dormant'
    shutil.copytree(resources, damaged)
    player = damaged / 'player'
    scene = proof.read_json(player / 'scene.json')
    scene['entities'][AUDIO]['components']['engine.audio_source@1']['autoplay'] = False
    scene['entities'][AUDIO]['components']['engine.audio_mixer@1']['music'] = None
    proof.write_json(player / 'scene.json', scene)
    segment = next(v for v in proof.read_json(player / 'assets.index.json')
                   if v['asset_id'] == manifest['segments'][-1]['asset'])
    (player / segment['path']).write_bytes(b'corrupt unplayed stream segment')
    # Keep the outer integrity manifest valid so rejection proves asset validation.
    desktop = proof.read_json(damaged / 'desktop.json')
    for entry in desktop['payloads']:
        path = player / entry['path']
        entry.update(bytes=path.stat().st_size, sha256=proof.sha256_file(path))
    proof.write_json(damaged / 'desktop.json', desktop)
    status = proof.run_command(output, [binary, '--resources', damaged, '--verify'],
                               'corrupt-dormant', timeout=20, require_success=False)
    proof.check(status != 0, 'Unplayed corrupt stream dependency passed CPU package verification')


def execute(output, skip_build, report):
    proof.require_unlocked_desktop()
    proof.require_build_space(proof.ROOT)
    artifacts = proof.Artifacts.sdk()
    hashes = source_hashes()
    report['source_sha256'] = hashes
    if not skip_build:
        proof.build_fixture(output)
    report['build_ran'] = not skip_build
    report['build_freshness'] = ('SDK native/replay/Wasm builds ran' if not skip_build
                                 else 'Not established: existing SDK artifacts')
    resources = proof.prepare_fixture(output, artifacts)
    report['artifacts'] = {
        'native_player': proof.artifact_identity(artifacts.native),
        'native_replay': proof.artifact_identity(artifacts.replay),
        'wasm_source': proof.artifact_identity(artifacts.wasm),
        'wasm_bound': proof.artifact_identity(output / 'pkg/native_player_bg.wasm'),
    }
    manifest = prepare_stream(resources)
    common = [artifacts.native, '--resources', resources, '--data-dir', output / 'saves']
    proof.run_command(output, [*common, '--verify'], 'verify')
    native = proof.run_player(output, common, initial_script(), 'native', 'script.json')
    report['native'] = check_stream(native, True)
    proof.retain_saved_envelope(output)
    relaunch = proof.run_player(output, common, relaunch_script(), 'relaunch', 'relaunch-script.json')
    report['relaunch'] = check_stream(relaunch, False)
    report['parity'] = proof.compare_wasm(output, ('native.json', 'relaunch.json'))
    check_dormant_corruption(output, resources, artifacts.native, manifest)
    current = source_hashes()
    proof.check(current == hashes, 'Fixture sources changed during proof')
    report.update(passed=True, storage_relaunch=True, corrupt_dormant_segment_rejected=True,
                  segments=SEGMENTS, duration_ticks=SEGMENTS * 60)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--output', required=True, type=Path)
    parser.add_argument('--skip-build', action='store_true', help='Reuse SDK artifacts without claiming freshness')
    args = parser.parse_args()
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    report = {'passed': False, 'host': platform.platform(),
              'scope': 'Real CPAL segmented stream, bounded windows, loop/pause/disk restore, exact Wasm state',
              'limitations': ['Callback samples do not prove audible speaker output',
                              'State parity does not establish device sample identity']}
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
    print(f'Native stream proof passed: {output / "report.json"}')


if __name__ == '__main__':
    main()
