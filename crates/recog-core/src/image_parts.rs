//! Images that cross the bridge in parts (docs/plans/2026-12-04-screen-share-snapshot.md).

/// `base64.b64decode(s, validate=True)` of Python 3.12 (`binascii.a2b_base64` in
/// strict mode), with its error texts.
pub fn b64decode_strict(text: &str) -> Result<Vec<u8>, String> {
    let data = b64_input(text)?;
    let mut decoder = Base64Decoder::with_capacity(data.len() / 4 * 3);
    for (i, &c) in data.iter().enumerate() {
        if c != b'=' {
            decoder.push(c)?;
        } else if decoder.pad()? {
            if i + 1 < data.len() {
                return Err("Excess data after padding".into());
            }
            return Ok(decoder.out);
        }
    }
    decoder.finish()
}

/// The bytes of `text`, refused when it is not ASCII or starts with padding.
fn b64_input(text: &str) -> Result<&[u8], String> {
    if !text.is_ascii() {
        return Err("string argument should contain only ASCII characters".into());
    }
    let data = text.as_bytes();
    if data.first() == Some(&b'=') {
        return Err("Leading padding not allowed".into());
    }
    Ok(data)
}

fn b64_value(c: u8) -> Option<u8> {
    match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// The state of `a2b_base64` between characters: the position in the current quad,
/// the bits left over from its previous character, and the padding seen.
struct Base64Decoder {
    out: Vec<u8>,
    quad_pos: u8,
    left: u8,
    pads: usize,
    padding_started: bool,
}

impl Base64Decoder {
    fn with_capacity(capacity: usize) -> Self {
        Self { out: Vec::with_capacity(capacity), quad_pos: 0, left: 0, pads: 0, padding_started: false }
    }

    /// One `=`; true when it completes the padding of the quad.
    fn pad(&mut self) -> Result<bool, String> {
        self.padding_started = true;
        if self.quad_pos == 0 {
            return Err("Excess padding not allowed".into());
        }
        self.pads += 1;
        Ok(self.quad_pos >= 2 && usize::from(self.quad_pos) + self.pads >= 4)
    }

    /// One data character.
    fn push(&mut self, c: u8) -> Result<(), String> {
        let Some(v) = b64_value(c) else { return Err("Only base64 data is allowed".into()) };
        if self.padding_started {
            return Err("Discontinuous padding not allowed".into());
        }
        self.pads = 0;
        match self.quad_pos {
            0 => {
                self.quad_pos = 1;
                self.left = v;
            }
            1 => {
                self.quad_pos = 2;
                self.out.push((self.left << 2) | (v >> 4));
                self.left = v & 0x0f;
            }
            2 => {
                self.quad_pos = 3;
                self.out.push((self.left << 4) | (v >> 2));
                self.left = v & 0x03;
            }
            _ => {
                self.quad_pos = 0;
                self.out.push((self.left << 6) | v);
                self.left = 0;
            }
        }
        Ok(())
    }

    /// The end of the input without completed padding.
    fn finish(self) -> Result<Vec<u8>, String> {
        match self.quad_pos {
            0 => Ok(self.out),
            1 => Err(format!(
                "Invalid base64-encoded string: number of data characters ({}) cannot be 1 more than a multiple of 4",
                self.out.len() / 3 * 4 + 1
            )),
            _ => Err("Incorrect padding".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_python_cases_when_decoded_then_same_bytes_and_errors() {
        let cases: &[(&str, Result<&[u8], &str>)] = &[
            ("YQ==", Ok(b"a")),
            ("YQ", Err("Incorrect padding")),
            ("YQ=", Err("Incorrect padding")),
            ("YR==", Ok(b"a")),
            ("YQ==YQ==", Err("Excess data after padding")),
            (
                "Y",
                Err(
                    "Invalid base64-encoded string: number of data characters (1) cannot be 1 more than a multiple of 4",
                ),
            ),
            ("YQ== ", Err("Excess data after padding")),
            ("!!!!", Err("Only base64 data is allowed")),
            ("", Ok(b"")),
            ("YWJj", Ok(b"abc")),
            ("YW=j", Err("Discontinuous padding not allowed")),
            ("=YWJ", Err("Leading padding not allowed")),
            ("YWJjZA", Err("Incorrect padding")),
            ("YWJjZA=", Err("Incorrect padding")),
            (
                "Y===",
                Err(
                    "Invalid base64-encoded string: number of data characters (1) cannot be 1 more than a multiple of 4",
                ),
            ),
            ("YQ\n==", Err("Only base64 data is allowed")),
            ("AAA=", Ok(b"\x00\x00")),
            ("+/8=", Ok(b"\xfb\xff")),
            ("YQ===", Err("Excess data after padding")),
            ("YWJj=", Err("Excess padding not allowed")),
            ("ЖЖЖЖ", Err("string argument should contain only ASCII characters")),
        ];
        for (input, expected) in cases {
            let got = b64decode_strict(input);
            match expected {
                Ok(bytes) => assert_eq!(got.as_deref(), Ok(*bytes), "{input:?}"),
                Err(e) => assert_eq!(got.as_ref().map_err(String::as_str), Err(*e), "{input:?}"),
            }
        }
    }
}
