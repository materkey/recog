# silero-vad

Silero VAD v6.3 for 16 kHz audio in safe Rust (`#![forbid(unsafe_code)]`), without
an ONNX runtime: the forward pass of `silero_vad_16k_op15.onnx` written out (STFT as a
convolution, four convolutions with ReLU, an LSTM cell, the output layer) over the
official weights, which are embedded in the crate.

```rust
let vad = silero_vad::SileroVad::load()?;
let probabilities = vad.frame_probabilities(&samples); // one per 512 samples
```

Each call starts from a fresh state and scores the whole frames of 512 samples
(32 ms); a shorter tail is not scored. Every frame is seen with the 64 samples before
it, as the official model sees it. How Recog turns the probabilities into a decision
is in `crates/recog-live/src/live/speech.rs`.

## Weights

`assets/silero_vad_16k.safetensors` is the file of the same name in the v6.3 release
of [snakers4/silero-vad](https://github.com/snakers4/silero-vad) (sha256
`64cf7fecff23d5f1c4053940a94290b21959efae78b32b6e535f69758591797d`). Its licence,
MIT, is `assets/LICENSE-silero`, and it ships with Recog's releases.

## Tests

```bash
cargo test -p silero-vad
```

`tests/parity.rs` holds the port to onnxruntime within 1e-4 on every frame of a 3 s
clip where speech and pauses alternate: samples 96 000..144 000 of `tests/data/test.wav`
of the same release, kept as `tests/fixtures/clip.i16` (raw little-endian int16).
`tests/fixtures/reference.json` holds onnxruntime's probabilities for it; to write it
again, with an interpreter that has numpy and onnxruntime:

```bash
python -I crates/silero-vad/tests/fixtures/make_reference.py \
    test.wav silero_vad_16k_op15.onnx crates/silero-vad/tests/fixtures
```

## Licence

The code is MIT, as the model.
