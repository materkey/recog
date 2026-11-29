//! What pydantic 2's lax mode makes of a value `json.loads` produced, for a field
//! declared `int` or `bool`: the coerced value, or pydantic's error type and message.
//!
//! The web server's request models and the Copilot channel's tool arguments were both
//! validated by pydantic; both go through these two functions, so a value is coerced
//! alike wherever it arrives. pydantic-core is written in Rust and strips surrounding
//! whitespace with `str::trim`, not with Python's `str.strip`: U+001C to U+001F stay.

use crate::pyjson::Value;

/// Why an input fails a type: pydantic's error type and message.
pub type Rejection = (&'static str, &'static str);

const INT_TYPE: Rejection = ("int_type", "Input should be a valid integer");
const INT_PARSING: Rejection = ("int_parsing", "Input should be a valid integer, unable to parse string as an integer");
const INT_FROM_FLOAT: Rejection =
    ("int_from_float", "Input should be a valid integer, got a number with a fractional part");
const INT_SIZE: Rejection = ("int_parsing_size", "Unable to parse input string as an integer, exceeded maximum size");
const FINITE: Rejection = ("finite_number", "Input should be a finite number");
const BOOL_PARSING: Rejection = ("bool_parsing", "Input should be a valid boolean, unable to interpret input");
const BOOL_TYPE: Rejection = ("bool_type", "Input should be a valid boolean");

/// The floats an `int` accepts as whole numbers: below 2^63 in magnitude.
const INT_FLOAT_LIMIT: f64 = 9_223_372_036_854_775_808.0;

/// A field declared `int`: integers, booleans, whole finite floats below 2^63 and
/// integer text.
///
/// # Errors
/// pydantic's rejection of the value.
pub fn lax_int(value: &Value) -> Result<i128, Rejection> {
    match value {
        Value::Int(n) => Ok(*n),
        Value::Bool(b) => Ok(i128::from(*b)),
        Value::Float(x) => int_from_float(*x),
        Value::Str(s) => parse_int(s).ok_or(INT_PARSING),
        _ => Err(INT_TYPE),
    }
}

/// A field declared `bool`: booleans, 0 and 1 as numbers, and pydantic's truth words
/// in any case.
///
/// # Errors
/// pydantic's rejection of the value.
pub fn lax_bool(value: &Value) -> Result<bool, Rejection> {
    match value {
        Value::Bool(b) => Ok(*b),
        Value::Int(n) => bool_from_int(*n),
        Value::Float(x) => bool_from_float(*x),
        Value::Str(s) => bool_from_str(s),
        _ => Err(BOOL_TYPE),
    }
}

/// Integer text: surrounding whitespace, a sign, digits with single underscores between
/// them, and an all-zero fraction.
fn parse_int(text: &str) -> Option<i128> {
    let (sign, rest) = split_sign(text.trim());
    let whole = strip_zero_fraction(rest)?;
    let digits = integer_digits(whole)?;
    digits.parse::<i128>().ok().map(|n| sign * n)
}

/// The sign of a number's text and the rest of it.
fn split_sign(text: &str) -> (i128, &str) {
    match text.as_bytes().first() {
        Some(b'-') => (-1, &text[1..]),
        Some(b'+') => (1, &text[1..]),
        _ => (1, text),
    }
}

/// The text before the decimal point, when whatever follows it is a non-empty run of
/// zeros.
fn strip_zero_fraction(text: &str) -> Option<&str> {
    match text.split_once('.') {
        None => Some(text),
        Some((whole, fraction)) if !fraction.is_empty() && fraction.bytes().all(|b| b == b'0') => Some(whole),
        Some(_) => None,
    }
}

/// The digits of `whole`, which must start and end with a digit and may have single
/// underscores between digits.
fn integer_digits(whole: &str) -> Option<String> {
    let bytes = whole.as_bytes();
    if !digit_at_both_ends(bytes) {
        return None;
    }
    let mut digits = String::with_capacity(bytes.len());
    for (i, &b) in bytes.iter().enumerate() {
        match b {
            b'0'..=b'9' => digits.push(char::from(b)),
            b'_' if bytes[i - 1].is_ascii_digit() && bytes[i + 1].is_ascii_digit() => {}
            _ => return None,
        }
    }
    Some(digits)
}

fn digit_at_both_ends(bytes: &[u8]) -> bool {
    bytes.first().is_some_and(u8::is_ascii_digit) && bytes.last().is_some_and(u8::is_ascii_digit)
}

fn int_from_float(x: f64) -> Result<i128, Rejection> {
    if !x.is_finite() {
        return Err(FINITE);
    }
    if x.fract() != 0.0 {
        return Err(INT_FROM_FLOAT);
    }
    if x.abs() < INT_FLOAT_LIMIT {
        #[allow(clippy::cast_possible_truncation)]
        return Ok(x as i128);
    }
    Err(INT_SIZE)
}

/// 0 and 1; any other integer of i64 does not read as a boolean, a larger one is not
/// a boolean at all.
fn bool_from_int(n: i128) -> Result<bool, Rejection> {
    match n {
        0 => Ok(false),
        1 => Ok(true),
        n if i64::try_from(n).is_ok() => Err(BOOL_PARSING),
        _ => Err(BOOL_TYPE),
    }
}

/// A whole float reads as an integer other than 0 and 1; a fraction is not a boolean
/// at all, nor is a float beyond i64.
fn bool_from_float(x: f64) -> Result<bool, Rejection> {
    if x == 0.0 {
        return Ok(false);
    }
    if x == 1.0 {
        return Ok(true);
    }
    if x.fract() == 0.0 && x.abs() < INT_FLOAT_LIMIT { Err(BOOL_PARSING) } else { Err(BOOL_TYPE) }
}

fn bool_from_str(s: &str) -> Result<bool, Rejection> {
    match s.to_lowercase().as_str() {
        "0" | "off" | "f" | "false" | "n" | "no" => Ok(false),
        "1" | "on" | "t" | "true" | "y" | "yes" => Ok(true),
        _ => Err(BOOL_PARSING),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_strings_when_parsed_then_only_pydantic_integer_syntax_accepted() {
        // given
        let accepted = [
            ("0", 0),
            ("-5", -5),
            ("+4", 4),
            (" 7 ", 7),
            ("\u{a0}12", 12),
            ("1_0", 10),
            ("1_000.00", 1000),
            ("12.0", 12),
            ("99999999999999999999", 99_999_999_999_999_999_999),
        ];
        let refused =
            ["", "-", "1.5", "1.", ".0", "1e3", "abc", "_1", "1_", "1__0", "1_.0", "٣", "1 0", "--1", "\u{1c}12\u{1c}"];
        // when / then
        for (input, expected) in accepted {
            assert_eq!(parse_int(input), Some(expected), "{input:?}");
        }
        for input in refused {
            assert_eq!(parse_int(input), None, "{input:?}");
        }
    }

    #[test]
    fn numbers_and_text_when_read_as_int_then_coerced_or_refused_as_pydantic_does() {
        // given / when / then
        assert_eq!(lax_int(&Value::Bool(true)), Ok(1));
        assert_eq!(lax_int(&Value::Float(-0.0)), Ok(0));
        assert_eq!(lax_int(&Value::Float(-9.0e18)), Ok(-9_000_000_000_000_000_000));
        assert_eq!(lax_int(&Value::Float(1.5)), Err(INT_FROM_FLOAT));
        assert_eq!(lax_int(&Value::Float(f64::NAN)), Err(FINITE));
        assert_eq!(lax_int(&Value::Float(-9_223_372_036_854_775_808.0)), Err(INT_SIZE));
        assert_eq!(lax_int(&Value::from("12.000")), Ok(12));
        assert_eq!(lax_int(&Value::from("abc")), Err(INT_PARSING));
        assert_eq!(lax_int(&Value::Null), Err(INT_TYPE));
    }

    #[test]
    fn numbers_and_words_when_read_as_bool_then_coerced_or_refused_as_pydantic_does() {
        // given / when / then: each answer is pydantic 2.13.3's TypeAdapter(bool)
        assert_eq!(lax_bool(&Value::Int(0)), Ok(false));
        assert_eq!(lax_bool(&Value::Int(1)), Ok(true));
        assert_eq!(lax_bool(&Value::Int(-1)), Err(BOOL_PARSING));
        assert_eq!(lax_bool(&Value::Int(1 << 70)), Err(BOOL_TYPE));
        assert_eq!(lax_bool(&Value::Float(0.0)), Ok(false));
        assert_eq!(lax_bool(&Value::Float(1.0)), Ok(true));
        assert_eq!(lax_bool(&Value::Float(9_223_372_036_854_774_784.0)), Err(BOOL_PARSING));
        assert_eq!(lax_bool(&Value::Float(-9_223_372_036_854_775_808.0)), Err(BOOL_TYPE));
        assert_eq!(lax_bool(&Value::Float(2.0)), Err(BOOL_PARSING));
        assert_eq!(lax_bool(&Value::Float(0.5)), Err(BOOL_TYPE));
        assert_eq!(lax_bool(&Value::Float(1e300)), Err(BOOL_TYPE));
        assert_eq!(lax_bool(&Value::from("Yes")), Ok(true));
        assert_eq!(lax_bool(&Value::from("OFF")), Ok(false));
        assert_eq!(lax_bool(&Value::from(" yes")), Err(BOOL_PARSING));
        assert_eq!(lax_bool(&Value::Array(Vec::new())), Err(BOOL_TYPE));
    }
}
