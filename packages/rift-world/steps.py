"""Cuts steps.bin, the footsteps of the worlds, out of recordings. It needs Python with NumPy and SciPy, and ffmpeg.

The first argument is a folder with the recordings of SOURCES, each with its number on freesound.org as its name, such as
556042.mp3. The second is the file to write. A third is a folder that gets a WAV file of a walk on each ground:

    python3 packages/rift-world/steps.py recordings packages/rift-world/steps.bin

All recordings are in the public domain (CC0 1.0). README.md names the people who made them.
"""

import subprocess
import sys
import wave
from pathlib import Path

import numpy as np
from scipy import signal

RATE = 32000  # `sound.rate`
EACH = 6  # `sound.each_ground`
LONG = RATE // 2  # the samples of a step, `sound.step_long`
LOUD = 0.035  # the loudness of a step after `heard`, as a mean over its samples

# The grounds in the order of `sound.on_grass` and the ones after it: the recording, the seconds of it with clean steps,
# the pitch below which it has only rumble, and the longest time from the start of a step to its loudest moment.
SOURCES = [
    ("grass", 556042, (1.0, 69.0), 70, 0.05),
    ("stone", 521590, (0.0, 3.5), 80, 0.03),
    ("gravel", 530589, (0.0, 11.4), 70, 0.05),
    ("snow", 613849, (0.0, 11.3), 70, 0.07),
    ("wood", 543685, (0.0, 13.2), 90, 0.05),
    ("water", 265582, (0.0, 9.6), 100, 0.03),
]


def load(path):
    raw = subprocess.run(
        ["ffmpeg", "-v", "error", "-i", str(path), "-f", "f32le", "-ac", "1", "-ar", str(RATE), "-"], check=True, capture_output=True
    ).stdout
    return np.frombuffer(raw, np.float32).astype(float)


def heard(x):
    """What an ear gets of a sound: the A curve of IEC 61672 over its pitches."""
    f = np.fft.rfftfreq(len(x), 1 / RATE) ** 2
    curve = 1.2589 * 12194**2 * f**2 / ((f + 20.6**2) * np.sqrt((f + 107.7**2) * (f + 737.9**2)) * (f + 12194**2))
    return np.fft.irfft(np.fft.rfft(x) * curve, len(x))


def mean(x):
    return np.sqrt(np.mean(x**2))


def steps_of(x, rise):
    """The samples at which steps begin."""
    size = RATE // 200
    loud = 20 * np.log10(np.sqrt(np.convolve(x**2, np.ones(size * 2) / size / 2, "same"))[::size] + 1e-6)
    tops, _ = signal.find_peaks(loud, height=np.percentile(loud, 99) - 14, distance=80)
    out = []
    for top in tops:
        first = top
        while first > 0 and top - first < rise * 200 and loud[first] > loud[top] - 34:
            first -= 1
        out.append(first * size)
    return out


def cut(x, first):
    part = x[first : first + LONG].copy()
    part[:64] *= np.linspace(0, 1, 64)
    end = RATE // 8
    part[-end:] *= 0.5 + 0.5 * np.cos(np.linspace(0, np.pi, end))
    return part


def held(x):
    """A loud moment is made softer, as in `sound.levelled`."""
    over = np.abs(x) - 0.5
    return np.where(over > 0, np.sign(x) * (0.5 + 0.45 * np.tanh(np.maximum(over, 0) / 0.45)), x)


def packed(x):
    """A byte for each sample by the mu law, which has small steps for soft samples. `sound.step_sound` reads it."""
    return np.round(127.5 + 127.5 * np.sign(x) * np.log1p(255 * np.abs(x)) / np.log(256)).astype(np.uint8).tobytes()


def main():
    folder, target = Path(sys.argv[1]), Path(sys.argv[2])
    walks = Path(sys.argv[3]) if len(sys.argv) > 3 else None
    file = bytearray()
    for name, number, (start, end), rumble, rise in SOURCES:
        x = load(folder / f"{number}.mp3")[int(start * RATE) : int(end * RATE)]
        x = signal.sosfilt(signal.butter(4, rumble, "highpass", fs=RATE, output="sos"), x)
        steps = [cut(np.pad(x, (0, LONG)), first) for first in steps_of(x, rise)]
        # A cut that gets loud again at its end has a part of the next step.
        steps = [s for s in steps if mean(heard(s)[LONG * 5 // 8 :]) < 0.4 * mean(heard(s)[: LONG * 5 // 8])]
        # The steps that are most like the others, in the order of the recording.
        level = np.array([20 * np.log10(mean(heard(s))) for s in steps])
        best = np.sort(np.argsort(np.abs(level - np.median(level)), kind="stable")[:EACH])
        if len(best) < EACH:
            sys.exit(f"{name}: only {len(best)} steps")
        # Every ground is as loud as the others. Half of what makes one step louder than the next stays.
        kept = [held(steps[i] * LOUD / mean(heard(steps[i])) * 10 ** ((level[i] - np.mean(level[best])) / 40)) for i in best]
        print(f"{name}: {len(steps)} steps, peaks {min(np.abs(s).max() for s in kept):.2f} to {max(np.abs(s).max() for s in kept):.2f}")
        for s in kept:
            file += packed(s)
        if walks:
            walk = np.zeros(int(RATE * (0.55 * EACH + 0.5)))
            for i, s in enumerate(kept):
                at = int(RATE * 0.55 * i)
                walk[at : at + LONG] += s
            walks.mkdir(parents=True, exist_ok=True)
            with wave.open(str(walks / f"{name}.wav"), "wb") as out:
                out.setparams((1, 2, RATE, 0, "NONE", ""))
                out.writeframes((np.clip(walk, -1, 1) * 32767).astype("<i2").tobytes())
    target.write_bytes(file)
    print(f"{target}: {len(file)} bytes")


main()
