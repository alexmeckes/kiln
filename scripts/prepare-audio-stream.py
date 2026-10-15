#!/usr/bin/env python3
"""Split an original PCM WAV into immutable, independently decodable chunks.

Writes a fresh source directory, never project assets or authored scenes. Import
chunk files through engine asset-import, then import stream.json. FLAC encoding
is optional and uses the local ffmpeg executable; runtime decoding is Rust.
"""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess
import wave


def prepare(source: Path, output: Path, seconds: int, flac: bool) -> dict:
    with wave.open(str(source), 'rb') as reader:
        rate, channels, width, frames = (reader.getframerate(), reader.getnchannels(),
                                         reader.getsampwidth(), reader.getnframes())
        if not 8000 <= rate <= 192000 or channels not in (1, 2) or width not in (1, 2, 3, 4):
            raise ValueError('Use 8–192 kHz mono/stereo PCM WAV, 8–32 bit')
        if not 0 < frames <= rate * 3600:
            raise ValueError('Source must have a nonzero duration of at most one hour')
        chunk_frames = rate * seconds
        count = (frames + chunk_frames - 1) // chunk_frames
        if count > 512:
            raise ValueError('At most 512 segments; increase --seconds')
        output.mkdir(parents=True, exist_ok=False)
        segments, files = [], []
        remaining = frames
        for index in range(count):
            amount = min(remaining, chunk_frames)
            pcm = reader.readframes(amount)
            if len(pcm) != amount * channels * width:
                raise ValueError('Source WAV is truncated')
            path = output / f'chunk-{index:03d}.wav'
            with wave.open(str(path), 'wb') as writer:
                writer.setnchannels(channels)
                writer.setsampwidth(width)
                writer.setframerate(rate)
                writer.writeframes(pcm)
            if flac:
                if width > 3:
                    raise ValueError('FLAC contract supports up to 24 bit; choose a 16/24 bit source')
                compressed = path.with_suffix('.flac')
                subprocess.run(['ffmpeg', '-nostdin', '-v', 'error', '-i', str(path),
                                '-c:a', 'flac', str(compressed)], check=True)
                path.unlink()  # Only this helper's just-created intermediate WAV.
                path = compressed
            segments.append({'asset': hashlib.sha256(path.read_bytes()).hexdigest(), 'frames': amount})
            files.append(str(path))
            remaining -= amount
    manifest = {'format': 'engine-audio-stream', 'version': 1, 'sample_rate': rate,
                'channels': channels, 'segments': segments}
    path = output / 'stream.json'
    path.write_text(json.dumps(manifest, indent=2) + '\n')
    return {'manifest': str(path), 'asset_id': hashlib.sha256(path.read_bytes()).hexdigest(),
            'import_order': files + [str(path)], 'duration_ticks': frames * 60 / rate,
            'note': 'Import each path through engine asset-import, in this order. Cue durations use whole fixed ticks.'}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--source', required=True, type=Path)
    parser.add_argument('--output', required=True, type=Path)
    parser.add_argument('--seconds', type=int, choices=range(1, 9), default=4)
    parser.add_argument('--flac', action='store_true')
    args = parser.parse_args()
    print(json.dumps(prepare(args.source, args.output, args.seconds, args.flac), indent=2))


if __name__ == '__main__':
    main()
