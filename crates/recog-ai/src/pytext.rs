//! Python's text semantics where the ported code depends on them: universal newlines
//! of `Path.read_text`, the `\w` class of a Unicode `re` pattern and `str.isalnum`
//! (the general category in Unicode 15.0, Python 3.12's `unicodedata` version), and
//! lengths in code points. `str.isspace`, `strip` and `splitlines` are `recog_core::py`'s.

use std::io;
use std::path::Path;

pub use recog_core::py::{is_other, is_space, lstrip, rstrip, splitlines, strip};
use unicode_general_category::{GeneralCategory, get_general_category};

/// The newline translation of text mode reading: `\r\n` and a lone `\r` become `\n`.
pub fn universal_newlines(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// `Path.read_text(encoding="utf-8")`: strict UTF-8, universal newlines.
pub fn read_text(path: &Path) -> io::Result<String> {
    let bytes = std::fs::read(path)?;
    let text = String::from_utf8(bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    Ok(universal_newlines(&text))
}

/// `Path.read_text(encoding="utf-8", errors="replace")`.
pub fn read_text_lossy(path: &Path) -> io::Result<String> {
    let bytes = std::fs::read(path)?;
    Ok(universal_newlines(&String::from_utf8_lossy(&bytes)))
}

fn is_letter(category: GeneralCategory) -> bool {
    use GeneralCategory::*;
    matches!(category, UppercaseLetter | LowercaseLetter | TitlecaseLetter | ModifierLetter | OtherLetter)
}

fn is_number(category: GeneralCategory) -> bool {
    use GeneralCategory::*;
    matches!(category, DecimalNumber | LetterNumber | OtherNumber)
}

/// `str.isalnum()` of one character.
pub fn is_alnum(ch: char) -> bool {
    let category = get_general_category(ch);
    is_letter(category) || is_number(category)
}

/// `\w` of a Unicode `re` pattern.
pub fn is_word(ch: char) -> bool {
    ch == '_' || is_alnum(ch)
}

/// Code point count, Python's `len(str)`.
pub fn char_len(text: &str) -> usize {
    text.chars().count()
}

/// `text[:count]` in code points.
pub fn prefix_chars(text: &str, count: usize) -> &str {
    match text.char_indices().nth(count) {
        Some((index, _)) => &text[..index],
        None => text,
    }
}
