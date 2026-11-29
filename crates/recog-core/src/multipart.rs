//! The `multipart/form-data` body httpx sends for `data=` then `files=`: the live
//! process's remote ASR client and the ASR gateway both post audio that way, as their
//! Python versions did through httpx.

/// A boundary: 32 random hex digits, as httpx's `os.urandom(16).hex()`.
#[must_use]
pub fn boundary() -> String {
    use std::hash::{BuildHasher as _, Hasher as _};
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let state = std::collections::hash_map::RandomState::new();
    let mut text = String::with_capacity(32);
    for _ in 0..2 {
        let mut hasher = state.build_hasher();
        hasher.write_u64(COUNTER.fetch_add(1, Ordering::Relaxed));
        text.push_str(&format!("{:016x}", hasher.finish()));
    }
    text
}

/// httpx's `_format_form_param`: `"` and `\` escaped, control characters but ESC
/// percent-encoded.
#[must_use]
pub fn form_param(name: &str, value: &str) -> String {
    let mut out = format!("{name}=\"");
    for c in value.chars() {
        match c {
            '"' => out.push_str("%22"),
            '\\' => out.push_str("\\\\"),
            c if u32::from(c) <= 0x1f && c != '\u{1b}' => out.push_str(&format!("%{:02X}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The body httpx's `MultipartStream` writes for the text `fields`, then one file
/// under the field name `file`.
#[must_use]
pub fn body<V: AsRef<str>>(
    boundary: &str,
    fields: &[(&str, V)],
    filename: &str,
    content_type: &str,
    file: &[u8],
) -> Vec<u8> {
    let mut body = Vec::with_capacity(file.len() + 1024);
    for (name, value) in fields {
        let value = value.as_ref();
        body.extend_from_slice(
            format!("--{boundary}\r\nContent-Disposition: form-data; {}\r\n\r\n{value}\r\n", form_param("name", name))
                .as_bytes(),
        );
    }
    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(
        format!(
            "Content-Disposition: form-data; {}; {}\r\nContent-Type: {content_type}\r\n\r\n",
            form_param("name", "file"),
            form_param("filename", filename)
        )
        .as_bytes(),
    );
    body.extend_from_slice(file);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_name_with_quotes_and_controls_when_formatted_then_httpx_escaping() {
        // given / when / then
        assert_eq!(form_param("filename", "a\"b\\c\nd\u{1b}.wav"), "filename=\"a%22b\\\\c%0Ad\u{1b}.wav\"");
        assert_eq!(form_param("name", "\u{0}\u{1f} \u{7f}"), "name=\"%00%1F \u{7f}\"");
    }

    #[test]
    fn fields_and_a_file_when_written_then_httpxs_multipart_body() {
        // given / when
        let body = body("B", &[("model", "gigaam"), ("lang\"", "ru")], "a.wav", "audio/wav", b"RIFF");
        // then
        assert_eq!(
            String::from_utf8(body).unwrap(),
            "--B\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\ngigaam\r\n\
             --B\r\nContent-Disposition: form-data; name=\"lang%22\"\r\n\r\nru\r\n\
             --B\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.wav\"\r\n\
             Content-Type: audio/wav\r\n\r\nRIFF\r\n--B--\r\n"
        );
    }

    #[test]
    fn two_boundaries_when_made_then_32_hex_digits_each_and_different() {
        // given / when
        let (first, second) = (boundary(), boundary());
        // then: 16 random bytes, so no two halves of 8 alike either
        assert!(first.len() == 32 && first.bytes().all(|b| b.is_ascii_hexdigit()), "{first}");
        assert_ne!(first, second);
        assert_ne!(first[..16], first[16..]);
    }
}
