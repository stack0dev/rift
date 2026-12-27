"""Reads the lines of a film, and finds when each word is said.

use: qwen.py REQUEST.json FOLDER

The request has `style`, `take`, `takes`, and `lines`, or a `recording` to listen to. The folder gets
0.wav and 0.json, 1.wav and 1.json, and so on: a reading, and its words as [word, from, to] in seconds.

It needs a Mac with an Apple chip and, in one Python: pip install mlx-audio mlx-whisper soundfile scipy
The models are on Hugging Face, 5 GB in all. RIFT_SPEAKER_VOICE and RIFT_SPEAKER_EARS name others, or
their folders.
"""
import json, os, sys

import numpy as np
import soundfile as sf
from scipy.signal import resample_poly

VOICE = os.environ.get("RIFT_SPEAKER_VOICE", "mlx-community/Qwen3-TTS-12Hz-1.7B-VoiceDesign-8bit")
EARS = os.environ.get("RIFT_SPEAKER_EARS", "mlx-community/whisper-large-v3-turbo")


def words(sound, rate):
    import mlx_whisper

    heard = mlx_whisper.transcribe(resample_poly(sound, 16000, rate).astype(np.float32), path_or_hf_repo=EARS, word_timestamps=True, language="en", condition_on_previous_text=False)
    return [[w["word"].strip(), round(float(w["start"]), 3), round(float(w["end"]), 3)] for part in heard["segments"] for w in part["words"]]


def main():
    request = json.load(open(sys.argv[1]))
    folder = sys.argv[2]
    if "recording" in request:
        sound, rate = sf.read(request["recording"])
        takes = [sound if sound.ndim == 1 else sound.mean(1)]
    else:
        import mlx.core as mx
        from mlx_audio.tts.utils import load_model

        model = load_model(VOICE)
        rate = model.sample_rate
        # All the lines in one go, so that the voice stays the same.
        text = "\n\n".join(request["lines"])
        takes = []
        for take in range(request["take"], request["take"] + request["takes"]):
            mx.random.seed(take + 1)
            takes.append(np.concatenate([np.array(part.audio) for part in model.generate(text=text, instruct=request["style"])]))
    for i, sound in enumerate(takes):
        sf.write(f"{folder}/{i}.wav", sound, rate)
        json.dump(words(sound, rate), open(f"{folder}/{i}.json", "w"))


main()
