//! Silero VAD v6.3 for 16 kHz audio: its forward pass in safe Rust.
//!
//! The model scores audio in frames of 512 samples (32 ms), each seen with the 64
//! samples before it, and carries an LSTM state from frame to frame. Its weights are
//! the official `silero_vad_16k.safetensors` of the v6.3 release, embedded in the
//! crate (`assets/LICENSE-silero` is their license). The layers follow Silero's
//! `silero_vad_16k_op15.onnx`; `tests/parity.rs` holds the port to onnxruntime's
//! probabilities on that model.
#![forbid(unsafe_code)]

use serde_json::{Map, Value};

/// Samples in one scored frame (32 ms at 16 kHz).
pub const FRAME_SAMPLES: usize = 512;
/// Samples of the previous frame the model sees before each frame.
const CONTEXT: usize = 64;
/// One model input: the context and the frame.
const INPUT: usize = CONTEXT + FRAME_SAMPLES;
/// The STFT: 129 real and 129 imaginary rows over windows of 256 samples, 128 apart.
const WINDOW: usize = 256;
const HOP: usize = 128;
const BINS: usize = 129;
const HIDDEN: usize = 128;
/// The kernel of every encoder convolution (padding 1 on both sides).
const KERNEL: usize = 3;

static WEIGHTS: &[u8] = include_bytes!("../assets/silero_vad_16k.safetensors");

/// The model with its weights.
pub struct SileroVad {
    stft: Vec<f32>,
    encoder: [Conv; 4],
    lstm: Lstm,
    out_weight: Vec<f32>,
    out_bias: f32,
}

impl SileroVad {
    /// The model with the embedded weights.
    ///
    /// # Errors
    /// The embedded file is not the expected safetensors (a broken build).
    pub fn load() -> Result<Self, String> {
        Self::from_safetensors(WEIGHTS)
    }

    fn from_safetensors(bytes: &[u8]) -> Result<Self, String> {
        let file = Safetensors::parse(bytes)?;
        Ok(Self {
            stft: file.tensor("stft_conv.weight", &[2 * BINS, 1, WINDOW])?,
            encoder: Conv::encoder(&file)?,
            lstm: Lstm::load(&file)?,
            out_weight: file.tensor("final_conv.weight", &[1, HIDDEN, 1])?,
            out_bias: file.tensor("final_conv.bias", &[1])?[0],
        })
    }

    /// The speech probability of every whole frame of `samples` (16 kHz mono), scored
    /// from a fresh state; a tail shorter than a frame is not scored.
    #[must_use]
    pub fn frame_probabilities(&self, samples: &[f32]) -> Vec<f32> {
        let mut state = State::new();
        let (frames, _tail) = samples.as_chunks::<FRAME_SAMPLES>();
        frames.iter().map(|frame| self.step(&mut state, frame)).collect()
    }

    fn step(&self, state: &mut State, frame: &[f32; FRAME_SAMPLES]) -> f32 {
        let mut input = [0.0f32; INPUT];
        input[..CONTEXT].copy_from_slice(&state.context);
        input[CONTEXT..].copy_from_slice(frame);
        state.context.copy_from_slice(&input[FRAME_SAMPLES..]);
        let features = self.encode(&input);
        self.lstm.step(&features, &mut state.h, &mut state.c);
        let hidden = state.h.map(|v| v.max(0.0));
        sigmoid(dot(&self.out_weight, &hidden) + self.out_bias)
    }

    /// The encoder's 128 features of one input: the last convolution's first position.
    fn encode(&self, input: &[f32; INPUT]) -> Vec<f32> {
        let (x, len) = self.encoder.iter().fold(self.magnitudes(input), |(x, len), conv| conv.forward(&x, len));
        (0..HIDDEN).map(|o| x[o * len]).collect()
    }

    /// The STFT magnitudes of the input padded by reflection, `BINS × positions`.
    fn magnitudes(&self, input: &[f32; INPUT]) -> (Vec<f32>, usize) {
        let padded = reflect_pad(input);
        let positions = (padded.len() - WINDOW) / HOP + 1;
        let mut out = vec![0.0f32; BINS * positions];
        for t in 0..positions {
            let window = &padded[t * HOP..t * HOP + WINDOW];
            for bin in 0..BINS {
                out[bin * positions + t] = self.magnitude(bin, window);
            }
        }
        (out, positions)
    }

    fn magnitude(&self, bin: usize, window: &[f32]) -> f32 {
        let re = dot(row(&self.stft, bin, WINDOW), window);
        let im = dot(row(&self.stft, bin + BINS, WINDOW), window);
        (re * re + im * im).sqrt()
    }
}

/// The input and, on its right, 64 samples mirrored without the edge one: input[574],
/// input[573], …, input[511].
fn reflect_pad(input: &[f32; INPUT]) -> Vec<f32> {
    input.iter().chain(input[INPUT - 1 - CONTEXT..INPUT - 1].iter().rev()).copied().collect()
}

/// What the model carries from frame to frame.
struct State {
    h: [f32; HIDDEN],
    c: [f32; HIDDEN],
    context: [f32; CONTEXT],
}

impl State {
    fn new() -> Self {
        Self { h: [0.0; HIDDEN], c: [0.0; HIDDEN], context: [0.0; CONTEXT] }
    }
}

/// A 1-D convolution of the encoder with its ReLU.
struct Conv {
    weight: Vec<f32>,
    bias: Vec<f32>,
    inputs: usize,
    stride: usize,
}

impl Conv {
    /// The four convolutions of the encoder, 129 STFT bins in, 128 features out.
    fn encoder(file: &Safetensors) -> Result<[Self; 4], String> {
        Ok([
            Self::load(file, "conv1", [HIDDEN, BINS], 1)?,
            Self::load(file, "conv2", [64, HIDDEN], 2)?,
            Self::load(file, "conv3", [64, 64], 2)?,
            Self::load(file, "conv4", [HIDDEN, 64], 1)?,
        ])
    }

    fn load(file: &Safetensors, name: &str, [outputs, inputs]: [usize; 2], stride: usize) -> Result<Self, String> {
        Ok(Self {
            weight: file.tensor(&format!("{name}.weight"), &[outputs, inputs, KERNEL])?,
            bias: file.tensor(&format!("{name}.bias"), &[outputs])?,
            inputs,
            stride,
        })
    }

    /// `relu(conv1d(x))` of `x` laid out as `inputs × len`, and the output's length.
    fn forward(&self, x: &[f32], len: usize) -> (Vec<f32>, usize) {
        let out_len = (len + 2 - KERNEL) / self.stride + 1;
        let out = (0..self.bias.len())
            .flat_map(|o| (0..out_len).map(move |t| (o, t)))
            .map(|(o, t)| self.output(x, len, o, t).max(0.0))
            .collect();
        (out, out_len)
    }

    /// Output channel `o` at position `t` before the ReLU; the taps that fall on the
    /// padding add nothing.
    fn output(&self, x: &[f32], len: usize, o: usize, t: usize) -> f32 {
        let taps = (0..KERNEL).filter_map(|j| {
            let position = (t * self.stride + j).checked_sub(1).filter(|p| *p < len)?;
            Some(self.tap(x, len, o, j, position))
        });
        self.bias[o] + taps.sum::<f32>()
    }

    /// Tap `j` of output channel `o` over every input channel at `position`.
    fn tap(&self, x: &[f32], len: usize, o: usize, j: usize, position: usize) -> f32 {
        (0..self.inputs).map(|i| self.weight[(o * self.inputs + i) * KERNEL + j] * x[i * len + position]).sum()
    }
}

/// The LSTM cell, gates i, f, g, o in PyTorch's order.
struct Lstm {
    weight_ih: Vec<f32>,
    weight_hh: Vec<f32>,
    bias_ih: Vec<f32>,
    bias_hh: Vec<f32>,
}

impl Lstm {
    fn load(file: &Safetensors) -> Result<Self, String> {
        Ok(Self {
            weight_ih: file.tensor("lstm_cell.weight_ih", &[4 * HIDDEN, HIDDEN])?,
            weight_hh: file.tensor("lstm_cell.weight_hh", &[4 * HIDDEN, HIDDEN])?,
            bias_ih: file.tensor("lstm_cell.bias_ih", &[4 * HIDDEN])?,
            bias_hh: file.tensor("lstm_cell.bias_hh", &[4 * HIDDEN])?,
        })
    }

    fn step(&self, x: &[f32], h: &mut [f32; HIDDEN], c: &mut [f32; HIDDEN]) {
        let gates: Vec<f32> = (0..4 * HIDDEN).map(|r| self.gate(r, x, h)).collect();
        for k in 0..HIDDEN {
            let [i, f, g, o] = [0, 1, 2, 3].map(|n| gates[n * HIDDEN + k]);
            c[k] = sigmoid(f) * c[k] + sigmoid(i) * g.tanh();
            h[k] = sigmoid(o) * c[k].tanh();
        }
    }

    fn gate(&self, r: usize, x: &[f32], h: &[f32]) -> f32 {
        self.bias_ih[r]
            + dot(row(&self.weight_ih, r, HIDDEN), x)
            + self.bias_hh[r]
            + dot(row(&self.weight_hh, r, HIDDEN), h)
    }
}

/// Row `r` of a row-major matrix with rows of `width`.
fn row(matrix: &[f32], r: usize, width: usize) -> &[f32] {
    &matrix[r * width..(r + 1) * width]
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

fn sigmoid(x: f32) -> f32 {
    1.0 / (1.0 + (-x).exp())
}

/// A safetensors file: its JSON header and the bytes after it.
struct Safetensors<'a> {
    header: Map<String, Value>,
    data: &'a [u8],
}

impl<'a> Safetensors<'a> {
    fn parse(bytes: &'a [u8]) -> Result<Self, String> {
        let (size, rest) = bytes.split_first_chunk::<8>().ok_or("safetensors: no header length")?;
        let header = usize::try_from(u64::from_le_bytes(*size))
            .ok()
            .and_then(|n| rest.get(..n))
            .ok_or("safetensors: the header runs past the end of the file")?;
        let data = &rest[header.len()..];
        let header = serde_json::from_slice(header).map_err(|e| format!("safetensors header: {e}"))?;
        Ok(Self { header, data })
    }

    /// The `F32` tensor `name` of exactly `shape`, as numbers.
    fn tensor(&self, name: &str, shape: &[usize]) -> Result<Vec<f32>, String> {
        let entry = self.header.get(name).ok_or_else(|| format!("tensor {name} missing"))?;
        if entry.get("dtype").and_then(Value::as_str) != Some("F32") {
            return Err(format!("tensor {name} is not F32"));
        }
        let found = numbers(entry, "shape");
        if found.as_deref() != Some(shape) {
            return Err(format!("tensor {name} has shape {found:?}, expected {shape:?}"));
        }
        let bytes = self.bytes(name, entry, shape.iter().product::<usize>() * 4)?;
        Ok(bytes.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect())
    }

    /// The `len` bytes of tensor `name`.
    fn bytes(&self, name: &str, entry: &Value, len: usize) -> Result<&'a [u8], String> {
        match numbers(entry, "data_offsets").as_deref() {
            Some(&[begin, end]) if end.checked_sub(begin) == Some(len) => {
                self.data.get(begin..end).ok_or_else(|| format!("tensor {name} lies past the end of the file"))
            }
            other => Err(format!("tensor {name} has data offsets {other:?} for {len} bytes")),
        }
    }
}

/// The array of whole numbers under `key`, None for anything else.
fn numbers(entry: &Value, key: &str) -> Option<Vec<usize>> {
    entry.get(key)?.as_array()?.iter().map(|v| v.as_u64().and_then(|v| usize::try_from(v).ok())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A safetensors file of `header` and `data`.
    fn file(header: &str, data: &[u8]) -> Vec<u8> {
        let mut bytes = (header.len() as u64).to_le_bytes().to_vec();
        bytes.extend_from_slice(header.as_bytes());
        bytes.extend_from_slice(data);
        bytes
    }

    fn one(dtype: &str, shape: &str, offsets: &str) -> String {
        format!(r#"{{"b":{{"dtype":"{dtype}","shape":{shape},"data_offsets":{offsets}}}}}"#)
    }

    #[test]
    fn a_header_length_past_the_end_when_parsed_then_an_error() {
        let mut bytes = file("{}", &[]);
        bytes[0] = 200;
        let err = Safetensors::parse(&bytes).err().unwrap();
        assert!(err.contains("header"), "{err}");
    }

    #[test]
    fn fewer_bytes_than_the_header_length_when_parsed_then_an_error() {
        assert!(Safetensors::parse(&[1, 0, 0]).is_err());
    }

    #[test]
    fn a_header_that_is_not_json_when_parsed_then_an_error() {
        assert!(Safetensors::parse(&file("{", &[])).is_err());
    }

    #[test]
    fn a_missing_tensor_when_read_then_an_error_naming_it() {
        let bytes = file("{}", &[]);
        let err = Safetensors::parse(&bytes).unwrap().tensor("conv1.bias", &[1]).unwrap_err();
        assert!(err.contains("conv1.bias"), "{err}");
    }

    #[test]
    fn a_tensor_of_another_shape_when_read_then_an_error_naming_both_shapes() {
        let bytes = file(&one("F32", "[2]", "[0,8]"), &[0; 8]);
        let err = Safetensors::parse(&bytes).unwrap().tensor("b", &[3]).unwrap_err();
        assert!(err.contains('b') && err.contains("[2]") && err.contains("[3]"), "{err}");
    }

    #[test]
    fn a_tensor_of_another_dtype_when_read_then_an_error_naming_it() {
        let bytes = file(&one("F16", "[2]", "[0,4]"), &[0; 4]);
        let err = Safetensors::parse(&bytes).unwrap().tensor("b", &[2]).unwrap_err();
        assert!(err.contains("F32"), "{err}");
    }

    #[test]
    fn data_offsets_past_the_end_or_of_the_wrong_size_when_read_then_an_error() {
        for offsets in ["[0,8]", "[0,4]", "[4]", "\"x\""] {
            let bytes = file(&one("F32", "[2]", offsets), &[0; 4]);
            let err = Safetensors::parse(&bytes).unwrap().tensor("b", &[2]).unwrap_err();
            assert!(err.contains('b'), "{offsets}: {err}");
        }
    }

    #[test]
    fn a_well_formed_tensor_when_read_then_its_numbers() {
        let data: Vec<u8> = [1.5f32, -2.0].iter().flat_map(|v| v.to_le_bytes()).collect();
        let bytes = file(&one("F32", "[2]", "[0,8]"), &data);
        assert_eq!(Safetensors::parse(&bytes).unwrap().tensor("b", &[2]).unwrap(), vec![1.5, -2.0]);
    }
}
