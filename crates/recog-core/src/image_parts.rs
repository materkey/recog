//! Images that cross the bridge in parts (docs/plans/2026-12-04-screen-share-snapshot.md).
//!
//! A bridge frame is at most [`MAX_FRAME_BYTES`]; a larger one closes the sender's
//! socket, and for the call's owner that ends the meeting. A frame of a screen share or
//! a pasted image therefore travels as parts `{index, seq, last, data}`: `data` is up to
//! [`PART_BYTES`] bytes in base64. [`ImageAssembler`] puts the parts of one request back
//! together and treats them as untrusted: the bytes come from code running in a
//! conference page's world.
//!
//! The limits are mirrored by `crates/recog-web/static/image-parts.js`, which the
//! extension and the web UI share; `tests/protocol_js.rs` holds the two equal.

use std::collections::BTreeMap;

/// Bytes of one part, before base64 (about 260 KB of text in a frame).
pub const PART_BYTES: usize = 192 * 1024;
/// Images in one request.
pub const MAX_IMAGES: usize = 4;
/// Bytes of one image.
pub const MAX_IMAGE_BYTES: usize = 4 * 1024 * 1024;
/// Bytes of all images of one request.
pub const MAX_REQUEST_BYTES: usize = 12 * 1024 * 1024;
/// The bridge's message limit.
pub const MAX_FRAME_BYTES: usize = 1 << 20;
/// The longest side of an image, in pixels.
pub const MAX_SIDE: u32 = 8192;

/// The formats an image may come in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Png,
    Jpeg,
}

impl Format {
    #[must_use]
    pub fn mime_type(self) -> &'static str {
        match self {
            Format::Png => "image/png",
            Format::Jpeg => "image/jpeg",
        }
    }

    #[must_use]
    pub fn extension(self) -> &'static str {
        match self {
            Format::Png => "png",
            Format::Jpeg => "jpg",
        }
    }
}

const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";

/// The bytes a whole image ends with: PNG's IEND chunk, JPEG's EOI marker. A header
/// alone reads as a size, so without this a cut file would pass as a picture.
fn end_marker(format: Format) -> &'static [u8] {
    match format {
        Format::Png => b"\0\0\0\0IEND\xaeB`\x82",
        Format::Jpeg => &[0xff, 0xd9],
    }
}

/// The format and the size of an image, read from its header.
///
/// Reads only through checked accessors: the bytes are untrusted, and the Copilot
/// channel runs this in a task nothing restarts, where a panic would stop its events.
pub fn dimensions(bytes: &[u8]) -> Result<(Format, u32, u32), String> {
    if bytes.starts_with(PNG_SIGNATURE) {
        if bytes.get(12..16) != Some(b"IHDR".as_slice()) {
            return Err("PNG without IHDR".into());
        }
        let width = be_u32(bytes, 16).ok_or("PNG header cut short")?;
        let height = be_u32(bytes, 20).ok_or("PNG header cut short")?;
        return nonzero(Format::Png, width, height);
    }
    if bytes.starts_with(&[0xff, 0xd8]) {
        let (width, height) = jpeg_size(bytes)?;
        return nonzero(Format::Jpeg, u32::from(width), u32::from(height));
    }
    Err("not a PNG or JPEG image".into())
}

fn nonzero(format: Format, width: u32, height: u32) -> Result<(Format, u32, u32), String> {
    if width == 0 || height == 0 {
        return Err("image with a zero side".into());
    }
    Ok((format, width, height))
}

fn be_u32(bytes: &[u8], at: usize) -> Option<u32> {
    let b = bytes.get(at..at.checked_add(4)?)?;
    Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn be_u16(bytes: &[u8], at: usize) -> Option<u16> {
    let b = bytes.get(at..at.checked_add(2)?)?;
    Some(u16::from_be_bytes([b[0], b[1]]))
}

/// Width and height from the first SOF segment, walking the markers after SOI.
fn jpeg_size(bytes: &[u8]) -> Result<(u16, u16), String> {
    let mut pos = 2;
    loop {
        let marker;
        (marker, pos) = jpeg_marker(bytes, pos)?;
        match marker {
            0xd0..=0xd8 | 0x01 => continue,
            0xd9 | 0xda => return Err("JPEG without SOF".into()),
            _ => {}
        }
        let (length, end) = jpeg_segment(bytes, pos)?;
        if is_sof(marker) {
            return sof_size(bytes, pos, length);
        }
        pos = end;
    }
}

/// The marker at `pos` (after its fill bytes) and where its segment starts.
fn jpeg_marker(bytes: &[u8], mut pos: usize) -> Result<(u8, usize), String> {
    if bytes.get(pos) != Some(&0xff) {
        return Err("JPEG marker expected".into());
    }
    while bytes.get(pos) == Some(&0xff) {
        pos += 1;
    }
    let marker = *bytes.get(pos).ok_or("JPEG cut short")?;
    Ok((marker, pos + 1))
}

/// The length of the segment at `pos`, and where the next marker starts.
fn jpeg_segment(bytes: &[u8], pos: usize) -> Result<(usize, usize), String> {
    let length = usize::from(be_u16(bytes, pos).ok_or("JPEG cut short")?);
    let end = pos.checked_add(length).ok_or("JPEG segment too long")?;
    if length < 2 || end > bytes.len() {
        return Err("JPEG segment of a wrong length".into());
    }
    Ok((length, end))
}

/// A start of frame: C0–CF but DHT (C4), JPG (C8) and DAC (CC).
fn is_sof(marker: u8) -> bool {
    matches!(marker, 0xc0..=0xcf) && !matches!(marker, 0xc4 | 0xc8 | 0xcc)
}

/// Width and height from the SOF segment at `pos` of `length` bytes.
fn sof_size(bytes: &[u8], pos: usize, length: usize) -> Result<(u16, u16), String> {
    if length < 7 {
        return Err("JPEG SOF cut short".into());
    }
    let height = be_u16(bytes, pos + 3).ok_or("JPEG SOF cut short")?;
    let width = be_u16(bytes, pos + 5).ok_or("JPEG SOF cut short")?;
    Ok((width, height))
}

/// One image of a request, put together and checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub index: usize,
    pub format: Format,
    pub width: u32,
    pub height: u32,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Default)]
struct Pending {
    bytes: Vec<u8>,
    next_seq: usize,
    complete: bool,
}

/// The parts of one request's images, checked as they come.
#[derive(Debug, Default)]
pub struct ImageAssembler {
    images: BTreeMap<usize, Pending>,
    total: usize,
}

impl ImageAssembler {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Bytes received so far.
    #[must_use]
    pub fn total_bytes(&self) -> usize {
        self.total
    }

    /// One part: image `index`, part `seq` (counted from 0), `last` on its final part.
    pub fn push(&mut self, index: usize, seq: usize, last: bool, data: &str) -> Result<(), String> {
        if index >= MAX_IMAGES {
            return Err(format!("image index {index} past the limit of {MAX_IMAGES}"));
        }
        if data.len() > PART_BYTES.div_ceil(3) * 4 {
            return Err("part longer than a part".into());
        }
        let bytes = b64decode_strict(data)?;
        let pending = self.images.entry(index).or_default();
        if pending.complete {
            return Err(format!("part after the last one of image {index}"));
        }
        if seq != pending.next_seq {
            return Err(format!("part {seq} of image {index} where {} was due", pending.next_seq));
        }
        if pending.bytes.len() + bytes.len() > MAX_IMAGE_BYTES {
            return Err(format!("image {index} over {MAX_IMAGE_BYTES} bytes"));
        }
        if self.total + bytes.len() > MAX_REQUEST_BYTES {
            return Err(format!("images over {MAX_REQUEST_BYTES} bytes"));
        }
        self.total += bytes.len();
        pending.bytes.extend_from_slice(&bytes);
        pending.next_seq += 1;
        pending.complete = last;
        Ok(())
    }

    /// The images, each complete and a PNG or JPEG of a permitted size.
    pub fn finish(self) -> Result<Vec<Image>, String> {
        let mut out = Vec::with_capacity(self.images.len());
        for (index, pending) in self.images {
            if !pending.complete {
                return Err(format!("image {index} without its last part"));
            }
            let (format, width, height) = dimensions(&pending.bytes)?;
            if !pending.bytes.ends_with(end_marker(format)) {
                return Err(format!("image {index} cut short: no {} end", format.extension()));
            }
            if width > MAX_SIDE || height > MAX_SIDE {
                return Err(format!("image {index} of {width}x{height} over {MAX_SIDE} pixels"));
            }
            out.push(Image { index, format, width, height, bytes: pending.bytes });
        }
        Ok(out)
    }
}

/// `base64.b64decode(s, validate=True)` of Python 3.12 (`binascii.a2b_base64` in
/// strict mode), with its error texts.
pub fn b64decode_strict(text: &str) -> Result<Vec<u8>, String> {
    let data = b64_input(text)?;
    let mut decoder = Base64Decoder::with_capacity(data.len() / 4 * 3);
    for (i, &c) in data.iter().enumerate() {
        if c != b'=' {
            decoder.push(c)?;
        } else if decoder.pad()? {
            return decoder.padded(i + 1 < data.len());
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
    /// The bytes once the padding completed a quad, unless more data follows it.
    fn padded(self, excess: bool) -> Result<Vec<u8>, String> {
        if excess { Err("Excess data after padding".into()) } else { Ok(self.out) }
    }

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

    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;

    fn png(width: u32, height: u32) -> Vec<u8> {
        png_of(width, height, 0)
    }

    /// A PNG of `width`×`height` with an ancillary chunk of `filler` bytes before IEND.
    fn png_of(width: u32, height: u32, filler: usize) -> Vec<u8> {
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        out.extend_from_slice(&13u32.to_be_bytes());
        out.extend_from_slice(b"IHDR");
        out.extend_from_slice(&width.to_be_bytes());
        out.extend_from_slice(&height.to_be_bytes());
        out.extend_from_slice(&[8, 2, 0, 0, 0]);
        out.extend_from_slice(&[0, 0, 0, 0]);
        if filler > 0 {
            out.extend_from_slice(&u32::try_from(filler).unwrap().to_be_bytes());
            out.extend_from_slice(b"tEXt");
            out.resize(out.len() + filler + 4, 0);
        }
        out.extend_from_slice(b"\0\0\0\0IEND\xaeB`\x82");
        out
    }

    fn segment(marker: u8, body: &[u8]) -> Vec<u8> {
        let mut out = vec![0xff, marker];
        out.extend_from_slice(&u16::try_from(body.len() + 2).unwrap().to_be_bytes());
        out.extend_from_slice(body);
        out
    }

    fn sof(width: u16, height: u16) -> Vec<u8> {
        let mut body = vec![8];
        body.extend_from_slice(&height.to_be_bytes());
        body.extend_from_slice(&width.to_be_bytes());
        body.extend_from_slice(&[3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1]);
        body
    }

    /// SOI, APP0, a fill byte, DHT, the SOF given, SOS and EOI.
    fn jpeg(sof_marker: u8, width: u16, height: u16) -> Vec<u8> {
        let mut out = vec![0xff, 0xd8];
        out.extend(segment(0xe0, b"JFIF\0\x01\x01\0\0\x01\0\x01\0\0"));
        out.push(0xff);
        out.extend(segment(0xc4, &[0; 20]));
        out.extend(segment(sof_marker, &sof(width, height)));
        out.extend(segment(0xda, &[3, 1, 0, 2, 0x11, 3, 0x11, 0, 0x3f, 0]));
        out.extend_from_slice(&[0x12, 0x34, 0xff, 0xd9]);
        out
    }

    #[test]
    fn given_a_png_when_read_then_its_format_and_size() {
        assert_eq!(dimensions(&png(1920, 1080)), Ok((Format::Png, 1920, 1080)));
    }

    #[test]
    fn given_a_jpeg_with_a_fill_byte_and_dht_before_sof0_when_read_then_its_size() {
        assert_eq!(dimensions(&jpeg(0xc0, 1280, 720)), Ok((Format::Jpeg, 1280, 720)));
    }

    #[test]
    fn given_a_progressive_jpeg_when_read_then_its_size() {
        assert_eq!(dimensions(&jpeg(0xc2, 640, 480)), Ok((Format::Jpeg, 640, 480)));
    }

    #[test]
    fn given_a_jpeg_with_a_zero_length_segment_when_read_then_an_error() {
        let mut bytes = vec![0xff, 0xd8, 0xff, 0xe1, 0, 0];
        bytes.extend(segment(0xc0, &sof(10, 10)));
        assert!(dimensions(&bytes).is_err());
    }

    #[test]
    fn given_a_jpeg_whose_scan_comes_before_any_sof_when_read_then_an_error() {
        let mut bytes = vec![0xff, 0xd8];
        bytes.extend(segment(0xda, &[1, 1, 0, 0, 0x3f, 0]));
        bytes.extend(segment(0xc0, &sof(10, 10)));
        assert!(dimensions(&bytes).is_err());
    }

    #[test]
    fn given_restart_markers_before_the_sof_when_read_then_they_are_skipped() {
        let mut bytes = vec![0xff, 0xd8, 0xff, 0xd0, 0xff, 0x01];
        bytes.extend(segment(0xc1, &sof(33, 44)));
        assert_eq!(dimensions(&bytes), Ok((Format::Jpeg, 33, 44)));
    }

    #[test]
    fn given_bytes_of_another_format_when_read_then_an_error() {
        assert!(dimensions(b"GIF89a\x01\0\x01\0").is_err());
        assert!(dimensions(b"").is_err());
    }

    #[test]
    fn given_any_prefix_of_a_png_or_jpeg_when_read_then_an_error_or_the_same_size() {
        for (bytes, size) in [(png(300, 200), (300, 200)), (jpeg(0xc0, 300, 200), (300, 200))] {
            for end in 0..bytes.len() {
                if let Ok((_, w, h)) = dimensions(&bytes[..end]) {
                    assert_eq!((w, h), size, "prefix of {end} bytes");
                }
            }
        }
        assert!(dimensions(&png(300, 200)[..20]).is_err());
    }

    fn push_image(assembler: &mut ImageAssembler, index: usize, bytes: &[u8]) -> Result<(), String> {
        let chunks: Vec<&[u8]> = bytes.chunks(PART_BYTES).collect();
        for (seq, chunk) in chunks.iter().enumerate() {
            assembler.push(index, seq, seq + 1 == chunks.len(), &STANDARD.encode(chunk))?;
        }
        Ok(())
    }

    #[test]
    fn given_two_images_in_parts_when_finished_then_both_with_their_format_and_size() {
        let mut assembler = ImageAssembler::new();
        let big = png_of(1920, 1080, PART_BYTES * 2);
        push_image(&mut assembler, 0, &big).unwrap();
        push_image(&mut assembler, 1, &jpeg(0xc0, 800, 600)).unwrap();
        let images = assembler.finish().unwrap();
        assert_eq!(images.len(), 2);
        assert_eq!(
            (images[0].index, images[0].format, images[0].width, images[0].height),
            (0, Format::Png, 1920, 1080)
        );
        assert_eq!(images[0].bytes, big);
        assert_eq!((images[1].index, images[1].format, images[1].width), (1, Format::Jpeg, 800));
    }

    #[test]
    fn given_a_part_out_of_order_when_pushed_then_refused() {
        let mut assembler = ImageAssembler::new();
        assert!(assembler.push(0, 1, true, "AAAA").is_err());
    }

    #[test]
    fn given_a_part_after_the_last_one_when_pushed_then_refused() {
        let mut assembler = ImageAssembler::new();
        assembler.push(0, 0, true, &STANDARD.encode(png(1, 1))).unwrap();
        assert!(assembler.push(0, 1, true, "AAAA").is_err());
    }

    #[test]
    fn given_an_index_past_the_image_limit_when_pushed_then_refused() {
        let mut assembler = ImageAssembler::new();
        assert!(assembler.push(MAX_IMAGES, 0, true, "AAAA").is_err());
    }

    #[test]
    fn given_a_part_longer_than_a_part_when_pushed_then_refused() {
        let mut assembler = ImageAssembler::new();
        assert!(assembler.push(0, 0, true, &STANDARD.encode(vec![0; PART_BYTES + 1])).is_err());
    }

    #[test]
    fn given_parts_that_are_not_base64_when_pushed_then_refused() {
        let mut assembler = ImageAssembler::new();
        assert!(assembler.push(0, 0, true, "not base64!").is_err());
    }

    #[test]
    fn given_an_image_over_its_limit_when_pushed_then_refused() {
        let mut assembler = ImageAssembler::new();
        let mut bytes = png(10, 10);
        bytes.resize(MAX_IMAGE_BYTES + 1, 0);
        assert!(push_image(&mut assembler, 0, &bytes).is_err());
    }

    #[test]
    fn given_images_over_the_request_limit_when_pushed_then_refused() {
        let mut assembler = ImageAssembler::new();
        let mut full = png(10, 10);
        full.resize(MAX_IMAGE_BYTES, 0);
        for index in 0..MAX_REQUEST_BYTES / MAX_IMAGE_BYTES {
            push_image(&mut assembler, index, &full).unwrap();
        }
        assert!(push_image(&mut assembler, MAX_REQUEST_BYTES / MAX_IMAGE_BYTES, &png(1, 1)).is_err());
    }

    #[test]
    fn given_an_image_without_its_last_part_when_finished_then_refused() {
        let mut assembler = ImageAssembler::new();
        assembler.push(0, 0, false, &STANDARD.encode(png(1, 1))).unwrap();
        assert!(assembler.finish().is_err());
    }

    #[test]
    fn given_bytes_that_are_no_image_when_finished_then_refused() {
        let mut assembler = ImageAssembler::new();
        assembler.push(0, 0, true, &STANDARD.encode(b"hello world")).unwrap();
        assert!(assembler.finish().is_err());
    }

    #[test]
    fn given_a_png_cut_after_its_header_when_finished_then_refused() {
        let mut assembler = ImageAssembler::new();
        assembler.push(0, 0, true, &STANDARD.encode(&png(300, 200)[..33])).unwrap();
        assert!(assembler.finish().is_err());
    }

    #[test]
    fn given_a_jpeg_without_its_end_marker_when_finished_then_refused() {
        let mut bytes = jpeg(0xc0, 300, 200);
        bytes.truncate(bytes.len() - 2);
        let mut assembler = ImageAssembler::new();
        assembler.push(0, 0, true, &STANDARD.encode(&bytes)).unwrap();
        assert!(assembler.finish().is_err());
    }

    #[test]
    fn given_an_image_wider_than_the_side_limit_when_finished_then_refused() {
        let mut assembler = ImageAssembler::new();
        assembler.push(0, 0, true, &STANDARD.encode(png(MAX_SIDE + 1, 10))).unwrap();
        assert!(assembler.finish().is_err());
    }
}
