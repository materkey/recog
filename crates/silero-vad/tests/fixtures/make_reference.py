"""Write the parity fixture of tests/parity.rs: a 3 s clip and onnxruntime's
probabilities for it.

The clip is samples 96 000..144 000 (6.0 s to 9.0 s) of tests/data/test.wav in
snakers4/silero-vad at tag v6.3 (MIT), where speech and pauses alternate, so the
probabilities cross 0.5 both ways. The model is silero_vad_16k_op15.onnx of the same
tag. Framing is the crate's: fresh state, 64 zero samples of context, whole frames
of 512 samples only, each input = context + frame, the next context = the input's
last 64 samples.

    python -I make_reference.py <test.wav> <silero_vad_16k_op15.onnx> <out_dir>

Needs numpy and onnxruntime.
"""

import json
import sys
import wave
from pathlib import Path

import numpy as np
import onnxruntime as ort

START, LENGTH, FRAME, CONTEXT = 96_000, 48_000, 512, 64


def main(wav_path: str, onnx_path: str, out_dir: str) -> None:
    with wave.open(wav_path) as wav:
        assert (wav.getnchannels(), wav.getsampwidth(), wav.getframerate()) == (1, 2, 16_000)
        pcm = np.frombuffer(wav.readframes(wav.getnframes()), dtype="<i2")[START : START + LENGTH]
    samples = pcm.astype(np.float32) / 32768.0
    options = ort.SessionOptions()
    options.intra_op_num_threads = 1
    session = ort.InferenceSession(onnx_path, options, providers=["CPUExecutionProvider"])
    state = np.zeros((2, 1, 128), np.float32)
    context = np.zeros(CONTEXT, np.float32)
    probabilities = []
    for start in range(0, len(samples) - FRAME + 1, FRAME):
        frame = np.concatenate([context, samples[start : start + FRAME]])
        out, state = session.run(
            None, {"input": frame[None, :], "state": state, "sr": np.array(16_000, dtype=np.int64)}
        )
        probabilities.append(round(float(out[0, 0]), 6))
        context = frame[-CONTEXT:]
    out = Path(out_dir)
    pcm.astype("<i2").tofile(out / "clip.i16")
    source = "snakers4/silero-vad v6.3 tests/data/test.wav samples 96000..144000; silero_vad_16k_op15.onnx"
    (out / "reference.json").write_text(
        json.dumps({"source": source, "probabilities": probabilities}, indent=1) + "\n"
    )


if __name__ == "__main__":
    main(*sys.argv[1:4])
