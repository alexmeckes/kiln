#!/usr/bin/env python3
"""Deterministic procedural SFX generator for Kiln games (stdlib only).

Synthesizes crisp 44.1 kHz 16-bit mono PCM WAV effects with zero external
dependencies and byte-for-byte deterministic output:

  - dash.wav         Snappy pitch-swept whoosh + low punch
  - relic.wav        Crystalline bell chime with harmonic shimmer
  - combo.wav        Bright rising 4-note major-9th arpeggio
  - hit.wav          Punchy sub thud + filtered impact crunch
  - gate_unlock.wav  Resonant stone lock release + open-fifth chord
  - victory.wav      Heroic rising fanfare with shimmering sustain
  - loss.wav         Descending minor defeat sting

Usage:
  python3 scripts/dev/make_sfx.py --out-dir examples/ember-vault/assets/sfx
  python3 scripts/dev/make_sfx.py --out examples/ember-vault/assets/sfx --check
  python3 scripts/dev/make_sfx.py --list
  python3 scripts/dev/make_sfx.py --self-test
"""

from __future__ import annotations

import argparse
import hashlib
import io
import json
import math
import struct
import sys
import tempfile
import wave
from pathlib import Path
from typing import Callable

SAMPLE_RATE = 44_100
TWO_PI = 2.0 * math.pi


class DetRng:
    """Minimal deterministic 32-bit LCG for repeatable noise bursts."""

    def __init__(self, seed: int) -> None:
        self._state = seed & 0xFFFFFFFF

    def next_signed(self) -> float:
        self._state = (1664525 * self._state + 1013904223) & 0xFFFFFFFF
        return (self._state / 0x7FFFFFFF) - 1.0


def _midi_hz(note: float) -> float:
    return 440.0 * (2.0 ** ((note - 69.0) / 12.0))


def _env_ad(t: float, attack: float, duration: float, curve: float = 2.0) -> float:
    if t < 0.0 or t >= duration:
        return 0.0
    if attack > 0.0 and t < attack:
        return t / attack
    decay_t = (t - attack) / max(duration - attack, 1e-6)
    return max(0.0, 1.0 - decay_t) ** curve


def _env_asr(t: float, attack: float, sustain: float, release: float) -> float:
    if t < 0.0 or t >= attack + sustain + release:
        return 0.0
    if attack > 0.0 and t < attack:
        return t / attack
    if t < attack + sustain:
        return 1.0
    rel_t = (t - attack - sustain) / max(release, 1e-6)
    return max(0.0, 1.0 - rel_t)


def _triangle(phase: float) -> float:
    frac = (phase / TWO_PI) % 1.0
    return 4.0 * abs(frac - 0.5) - 1.0


def _soft_saw(phase: float, harmonics: int = 5) -> float:
    acc = 0.0
    for k in range(1, harmonics + 1):
        acc += math.sin(k * phase) / k
    return acc * 0.62


def _normalize(samples: list[float], target_peak: float = 0.88) -> list[float]:
    peak = max((abs(s) for s in samples), default=0.0)
    if peak < 1e-9:
        return samples
    gain = target_peak / peak
    # Gentle cubic soft-knee limiting after scaling keeps peaks strictly <= 0.96
    out = []
    for s in samples:
        x = s * gain
        out.append(math.tanh(x * 1.15) / math.tanh(1.15))
    return out


def _encode_wav_bytes(samples: list[float]) -> bytes:
    buf = io.BytesIO()
    with wave.open(buf, "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(SAMPLE_RATE)
        pcm = bytearray(len(samples) * 2)
        for i, s in enumerate(samples):
            clamped = max(-0.98, min(0.98, s))
            struct.pack_into("<h", pcm, i * 2, int(round(clamped * 32767.0)))
        wf.writeframes(pcm)
    return buf.getvalue()


def synth_dash() -> list[float]:
    """Snappy pitch-swept whoosh + compact low-end propulsion punch."""
    dur = 0.19
    n = int(dur * SAMPLE_RATE)
    rng = DetRng(0xD4540001)
    samples = [0.0] * n
    lp = 0.0
    hp = 0.0
    prev_in = 0.0
    phase = 0.0
    for i in range(n):
        t = i / SAMPLE_RATE
        # Filtered noise whoosh sweeping downward in brightness
        white = rng.next_signed()
        cutoff = 0.32 * (1.0 - 0.72 * (t / dur)) + 0.05
        lp += cutoff * (white - lp)
        hp = 0.92 * (hp + lp - prev_in)
        prev_in = lp
        whoosh = hp * _env_ad(t, 0.012, dur, curve=1.7) * 0.9

        # Tight sub punch sweeping 260 Hz -> 90 Hz
        freq = 90.0 + 170.0 * math.exp(-t * 28.0)
        phase += TWO_PI * freq / SAMPLE_RATE
        punch = math.sin(phase) * _env_ad(t, 0.004, 0.095, curve=2.2) * 0.65

        samples[i] = whoosh + punch
    return _normalize(samples, 0.86)


def synth_relic() -> list[float]:
    """Crystalline pickup chime with fifth + octave harmonic shimmer."""
    dur = 0.36
    n = int(dur * SAMPLE_RATE)
    samples = [0.0] * n
    base = _midi_hz(76)  # E5
    partials = [
        (1.0, 1.00, 1.8),
        (1.5, 0.42, 2.1),
        (2.0, 0.55, 2.5),
        (3.01, 0.22, 3.2),
    ]
    for i in range(n):
        t = i / SAMPLE_RATE
        # Brief upward sparkle grace note at t=0.045s
        sig = 0.0
        for mult, amp, curve in partials:
            sig += math.sin(TWO_PI * base * mult * t) * amp * _env_ad(t, 0.003, dur, curve)
        t2 = t - 0.045
        if t2 >= 0.0:
            f2 = _midi_hz(83)  # B5
            sig += (
                math.sin(TWO_PI * f2 * t2) * 0.65
                + math.sin(TWO_PI * f2 * 2.0 * t2) * 0.28
            ) * _env_ad(t2, 0.003, dur - 0.045, 2.0)
        samples[i] = sig
    return _normalize(samples, 0.86)


def synth_combo() -> list[float]:
    """Rising 4-note major-9th arpeggio for streak / combo rewards."""
    dur = 0.46
    n = int(dur * SAMPLE_RATE)
    samples = [0.0] * n
    notes = [
        (0.00, 72, 0.16),  # C5
        (0.065, 76, 0.17),  # E5
        (0.130, 79, 0.18),  # G5
        (0.195, 86, 0.26),  # D6
    ]
    for start, midi, note_dur in notes:
        freq = _midi_hz(midi)
        i0 = int(start * SAMPLE_RATE)
        i1 = min(n, int((start + note_dur) * SAMPLE_RATE))
        for i in range(i0, i1):
            t = (i - i0) / SAMPLE_RATE
            env = _env_ad(t, 0.004, note_dur, curve=1.9)
            tone = (
                0.70 * math.sin(TWO_PI * freq * t)
                + 0.22 * _triangle(TWO_PI * freq * 2.0 * t)
                + 0.12 * math.sin(TWO_PI * freq * 3.0 * t)
            )
            samples[i] += tone * env
    return _normalize(samples, 0.88)


def synth_hit() -> list[float]:
    """Punchy sub-bass impact thud + gritty crunch burst."""
    dur = 0.25
    n = int(dur * SAMPLE_RATE)
    rng = DetRng(0x41700004)
    samples = [0.0] * n
    lp = 0.0
    phase = 0.0
    for i in range(n):
        t = i / SAMPLE_RATE
        # Heavy pitch-dropping body thud: 185 Hz -> 42 Hz
        freq = 42.0 + 143.0 * math.exp(-t * 24.0)
        phase += TWO_PI * freq / SAMPLE_RATE
        thud = math.tanh(math.sin(phase) * 2.1) * _env_ad(t, 0.002, 0.20, curve=2.0)

        # Midrange gritty crunch
        white = rng.next_signed()
        lp += 0.26 * (white - lp)
        crunch = lp * _env_ad(t, 0.001, 0.11, curve=2.4) * 0.85

        # Metallic transient click
        clang = math.sin(TWO_PI * 520.0 * t) * _env_ad(t, 0.001, 0.035, curve=2.6) * 0.30

        samples[i] = thud * 0.9 + crunch + clang
    return _normalize(samples, 0.90)


def synth_gate_unlock() -> list[float]:
    """Deep stone latch release blooming into a warm open-fifth chord."""
    dur = 0.72
    n = int(dur * SAMPLE_RATE)
    rng = DetRng(0x6A7E0005)
    samples = [0.0] * n
    lp = 0.0
    # 1. Low stone mechanism rumble (0.00s..0.30s)
    for i in range(min(n, int(0.32 * SAMPLE_RATE))):
        t = i / SAMPLE_RATE
        lp += 0.045 * (rng.next_signed() - lp)
        rumble = lp * 1.4 + math.sin(TWO_PI * 64.0 * t) * 0.45
        samples[i] += rumble * _env_asr(t, 0.015, 0.14, 0.15) * 0.55

    # 2. Rising resonant open-fifth unlock chord (D4 -> A4 -> D5 -> F#5)
    chord = [
        (0.06, 62, 0.62, 0.55),  # D4
        (0.12, 69, 0.58, 0.50),  # A4
        (0.18, 74, 0.52, 0.55),  # D5
        (0.24, 78, 0.48, 0.48),  # F#5
    ]
    for start, midi, note_dur, gain in chord:
        freq = _midi_hz(midi)
        i0 = int(start * SAMPLE_RATE)
        i1 = min(n, int((start + note_dur) * SAMPLE_RATE))
        for i in range(i0, i1):
            t = (i - i0) / SAMPLE_RATE
            env = _env_ad(t, 0.012, note_dur, curve=1.6)
            voice = (
                0.62 * math.sin(TWO_PI * freq * t)
                + 0.25 * _triangle(TWO_PI * freq * 1.002 * t)
                + 0.18 * math.sin(TWO_PI * freq * 2.0 * t)
            )
            samples[i] += voice * env * gain
    return _normalize(samples, 0.88)


def synth_victory() -> list[float]:
    """Heroic rising major fanfare with shimmering sustain."""
    dur = 0.96
    n = int(dur * SAMPLE_RATE)
    samples = [0.0] * n
    # Fanfare notes: C5, E5, G5, C6 + warm G4/E5/C6 final chord
    events = [
        (0.00, 72, 0.14, 0.55),  # C5
        (0.11, 76, 0.14, 0.58),  # E5
        (0.22, 79, 0.15, 0.62),  # G5
        (0.34, 84, 0.60, 0.72),  # C6 (lead)
        (0.34, 76, 0.58, 0.42),  # E5 (harmony)
        (0.34, 67, 0.58, 0.40),  # G4 (harmony)
        (0.34, 60, 0.60, 0.45),  # C4 (bass anchor)
    ]
    for start, midi, note_dur, gain in events:
        freq = _midi_hz(midi)
        i0 = int(start * SAMPLE_RATE)
        i1 = min(n, int((start + note_dur) * SAMPLE_RATE))
        for i in range(i0, i1):
            t = (i - i0) / SAMPLE_RATE
            env = _env_asr(t, 0.008, note_dur * 0.28, note_dur * 0.70)
            vib = 1.0 + 0.0025 * math.sin(TWO_PI * 5.5 * t) if note_dur > 0.4 else 1.0
            ph = TWO_PI * freq * vib * t
            voice = 0.58 * math.sin(ph) + 0.30 * _soft_saw(ph, 4) + 0.14 * math.sin(2.0 * ph)
            samples[i] += voice * env * gain
    return _normalize(samples, 0.88)


def synth_loss() -> list[float]:
    """Dramatic descending minor sting."""
    dur = 0.78
    n = int(dur * SAMPLE_RATE)
    samples = [0.0] * n
    events = [
        (0.00, 69, 0.19, 0.58),  # A4
        (0.15, 68, 0.19, 0.55),  # G#4
        (0.30, 65, 0.22, 0.58),  # F4
        (0.45, 62, 0.33, 0.68),  # D4
        (0.45, 50, 0.33, 0.52),  # D3 bass
    ]
    for start, midi, note_dur, gain in events:
        freq = _midi_hz(midi)
        i0 = int(start * SAMPLE_RATE)
        i1 = min(n, int((start + note_dur) * SAMPLE_RATE))
        for i in range(i0, i1):
            t = (i - i0) / SAMPLE_RATE
            env = _env_ad(t, 0.010, note_dur, curve=1.5)
            # Subtle downward pitch sag on the final note
            sag = 1.0 - 0.018 * (t / note_dur) if start >= 0.45 else 1.0
            ph = TWO_PI * freq * sag * t
            voice = 0.52 * _triangle(ph) + 0.35 * _soft_saw(ph * 0.997, 4) + 0.18 * math.sin(ph)
            samples[i] += voice * env * gain
    return _normalize(samples, 0.86)


GENERATORS: dict[str, Callable[[], list[float]]] = {
    "dash": synth_dash,
    "relic": synth_relic,
    "combo": synth_combo,
    "hit": synth_hit,
    "gate_unlock": synth_gate_unlock,
    "victory": synth_victory,
    "loss": synth_loss,
}


def generate_sfx_pack(out_dir: Path, names: list[str] | None = None) -> list[dict[str, object]]:
    """Write deterministic WAV files into `out_dir` and return a metadata receipt."""
    selected = names if names else list(GENERATORS.keys())
    unknown = [name for name in selected if name not in GENERATORS]
    if unknown:
        raise ValueError(f"Unknown SFX name(s): {', '.join(unknown)}")
    out_dir.mkdir(parents=True, exist_ok=True)
    receipt = []
    for name in selected:
        samples = GENERATORS[name]()
        wav_bytes = _encode_wav_bytes(samples)
        target = out_dir / f"{name}.wav"
        target.write_bytes(wav_bytes)
        rms = math.sqrt(sum(s * s for s in samples) / max(len(samples), 1))
        receipt.append(
            {
                "name": name,
                "file": str(target),
                "bytes": len(wav_bytes),
                "duration_s": round(len(samples) / SAMPLE_RATE, 3),
                "rms": round(rms, 4),
                "sha256": hashlib.sha256(wav_bytes).hexdigest(),
            }
        )
    return receipt


def verify_sfx_pack(out_dir: Path, names: list[str] | None = None) -> tuple[bool, list[dict[str, object]]]:
    """Verify existing WAV files in `out_dir` match deterministic synthesis byte-for-byte."""
    selected = names if names else list(GENERATORS.keys())
    unknown = [name for name in selected if name not in GENERATORS]
    if unknown:
        raise ValueError(f"Unknown SFX name(s): {', '.join(unknown)}")
    results: list[dict[str, object]] = []
    all_ok = True
    for name in selected:
        expected = _encode_wav_bytes(GENERATORS[name]())
        expected_sha = hashlib.sha256(expected).hexdigest()
        target = out_dir / f"{name}.wav"
        if not target.is_file():
            all_ok = False
            results.append(
                {
                    "name": name,
                    "file": str(target),
                    "ok": False,
                    "reason": "missing",
                    "expected_sha256": expected_sha,
                }
            )
            continue
        actual = target.read_bytes()
        actual_sha = hashlib.sha256(actual).hexdigest()
        matched = actual == expected
        if not matched:
            all_ok = False
        results.append(
            {
                "name": name,
                "file": str(target),
                "ok": matched,
                "bytes": len(actual),
                "sha256": actual_sha,
                "expected_sha256": expected_sha,
            }
        )
    return all_ok, results


def run_self_test() -> int:
    with tempfile.TemporaryDirectory(prefix="kiln-sfx-test-") as td:
        dir_a = Path(td) / "a"
        dir_b = Path(td) / "b"
        rec_a = generate_sfx_pack(dir_a)
        rec_b = generate_sfx_pack(dir_b)
        assert len(rec_a) == len(GENERATORS), "Expected all SFX generated"
        for a, b in zip(rec_a, rec_b):
            assert a["sha256"] == b["sha256"], f"Non-deterministic output for {a['name']}"
            path = Path(str(a["file"]))
            raw = path.read_bytes()
            assert raw[:4] == b"RIFF" and raw[8:12] == b"WAVE", f"Invalid WAV header: {a['name']}"
            with wave.open(str(path), "rb") as wf:
                assert wf.getnchannels() == 1
                assert wf.getsampwidth() == 2
                assert wf.getframerate() == SAMPLE_RATE
                frames = wf.readframes(wf.getnframes())
                ints = struct.unpack(f"<{len(frames) // 2}h", frames)
                peak = max(abs(v) for v in ints)
                assert 5000 <= peak <= 32700, f"Unexpected peak {peak} for {a['name']}"
        print(json.dumps({"ok": True, "count": len(rec_a), "sfx": rec_a}, indent=2))
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Deterministic procedural SFX WAV generator for Kiln.")
    parser.add_argument(
        "--out-dir",
        "--out",
        dest="out_dir",
        type=Path,
        help="Output directory for generated .wav files.",
    )
    parser.add_argument("--only", nargs="+", help="Optional subset of SFX names to generate.")
    parser.add_argument("--list", action="store_true", help="List available SFX names and exit.")
    parser.add_argument("--self-test", action="store_true", help="Verify determinism and WAV validity.")
    parser.add_argument(
        "--check",
        action="store_true",
        help="Verify existing WAVs in --out-dir match synthesis byte-for-byte (or run self-test if no --out-dir).",
    )
    args = parser.parse_args(argv)

    if args.list:
        for name, fn in GENERATORS.items():
            doc = (fn.__doc__ or "").strip()
            print(f"{name:14s} {doc}")
        return 0
    if args.self_test:
        return run_self_test()
    if args.check:
        if not args.out_dir:
            return run_self_test()
        ok, results = verify_sfx_pack(args.out_dir, args.only)
        print(json.dumps({"ok": ok, "count": len(results), "sfx": results}, indent=2))
        return 0 if ok else 1
    if not args.out_dir:
        parser.error("Provide --out-dir/--out, --list, --check, or --self-test")
    receipt = generate_sfx_pack(args.out_dir, args.only)
    print(json.dumps({"ok": True, "count": len(receipt), "sfx": receipt}, indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
