#!/usr/bin/env python3
"""Original procedural PCM soundtrack and effects for the engine example games.

All stems share an eight-second, four-bar clock at 120 BPM. Their layers remain
phase aligned when the Rust mixer fades them in and out. No external recordings,
generators, or copyrighted melodies are used. Re-running this script is stable
on the same Python platform; checked-in WAV bytes are the published identity.
"""
import io
import math
import random
import struct
import wave

RATE = 22050
STEM_TICKS = 480
EFFECT_TICKS = {"step_a": 8, "step_b": 8, "jump": 18, "impact": 24,
                "pickup": 30, "ui": 6, "victory": 90, "hurt": 24}


def pcm(samples):
    output = io.BytesIO()
    with wave.open(output, "wb") as wav:
        wav.setnchannels(1)
        wav.setsampwidth(2)
        wav.setframerate(RATE)
        wav.writeframes(b"".join(struct.pack("<h", round(max(-1., min(1., value)) * 32767))
                                 for value in samples))
    return output.getvalue()


def note(key):
    return 440 * 2 ** ((key - 69) / 12)


def tone(freq, time):
    return math.sin(math.tau * freq * time)


def stem(name):
    # D minor, B-flat, F, C. Every phrase contains a short release before its
    # boundary, preventing clicks without relying on device-side timing policy.
    chords = [(50, 53, 57), (46, 50, 53), (48, 53, 57), (48, 52, 55)]
    samples = []
    rng = random.Random(1307)
    for index in range(RATE * 8):
        time = index / RATE
        bar = int(time / 2)
        beat_time = time % .5
        chord = chords[bar]
        local = time % 2
        if name == "bed":
            envelope = min(1, local / .08, (2 - local) / .14)
            sample = sum(tone(note(key + 12), time) for key in chord) * .075 * envelope
        elif name == "bass":
            envelope = min(1, beat_time / .008) * math.exp(-beat_time * 7)
            sample = tone(note(chord[0] - 12), time) * .28 * envelope
        else:
            eighth = time % .25
            hat = (rng.random() * 2 - 1) * math.exp(-eighth * 100) * .08
            kick = tone(52, beat_time) * math.exp(-beat_time * 18) * .24
            melody_key = chord[int(time * 4) % 3] + 24
            melody = tone(note(melody_key), time) * math.exp(-eighth * 12) * .075
            sample = hat + kick + melody
        samples.append(sample)
    return pcm(samples)


def effect(name):
    duration = EFFECT_TICKS[name] / 60
    rng = random.Random(1729 + sum(name.encode()))
    samples = []
    for index in range(round(RATE * duration)):
        time = index / RATE
        progress = time / duration
        envelope = min(1., time / .003) * (1 - progress) ** 2
        noise = rng.random() * 2 - 1
        if name.startswith("step"):
            freq = 170 if name == "step_a" else 205
            sound = .55 * noise + .45 * tone(freq, time)
        elif name == "impact":
            sound = .55 * noise + .45 * tone(90, time)
        elif name == "hurt":
            sound = tone(150, time) * .8 + tone(157, time) * .2
        elif name == "jump":
            sound = math.sin(math.tau * (260 * time + 900 * time * time))
        elif name == "pickup":
            sound = tone(660 if progress < .35 else 990, time)
        elif name == "victory":
            keys = [62, 65, 69, 74, 77, 81]
            sound = tone(note(keys[min(5, int(progress * 6))]), time)
        else:
            sound = tone(880, time)
        samples.append(sound * envelope * .28)
    return pcm(samples)


def assets():
    return {**{name: (stem(name), STEM_TICKS) for name in ["bed", "bass", "rhythm"]},
            **{name: (effect(name), ticks) for name, ticks in EFFECT_TICKS.items()}}
