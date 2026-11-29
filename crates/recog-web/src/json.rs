//! The three ways the Python server writes JSON, and the bridge between the two JSON
//! types of the crates below.
//!
//! - HTTP bodies are Starlette's `JSONResponse.render`: `ensure_ascii=False`,
//!   `separators=(",", ":")`, `allow_nan=False` ([`response`]).
//! - Live-stream and bridge frames built with a bare `json.dumps(...)` escape every
//!   non-ASCII character (`ensure_ascii=True`) and keep the default separators
//!   ([`ascii`]).
//! - Frames built with `json.dumps(..., ensure_ascii=False)` ([`unicode`]).
//!
//! `recog-core` and `recog-ai` each keep their own ordered JSON value; values cross
//! between them through their Python-compatible text form ([`to_core`], [`to_ai`]).

use recog_ai::json::Json;
use recog_core::pyjson::{self, Map, Style, Value};

/// `json.dumps(value, ensure_ascii=False)`.
#[must_use]
pub fn unicode(value: &Value) -> String {
    pyjson::dumps(value, None)
}

/// `json.dumps(value)`: non-ASCII as `\uXXXX`, default separators.
#[must_use]
pub fn ascii(value: &Value) -> String {
    pyjson::dumps_with(value, &Style::ASCII)
}

/// The body Starlette's `JSONResponse` sends, or `None` when Python's `json.dumps`
/// would refuse it (`allow_nan=False` and a NaN or infinite float).
#[must_use]
pub fn response(value: &Value) -> Option<String> {
    pyjson::response(value)
}

/// A `recog-ai` value as a `recog-core` one.
#[must_use]
pub fn to_core(value: &Json) -> Value {
    pyjson::loads(&value.dumps(None)).unwrap_or(Value::Null)
}

/// A `recog-core` value as a `recog-ai` one.
#[must_use]
pub fn to_ai(value: &Value) -> Json {
    Json::parse(&pyjson::dumps(value, None)).unwrap_or(Json::Null)
}

/// An object from key/value pairs, in their order.
pub fn object<K: Into<String>>(entries: impl IntoIterator<Item = (K, Value)>) -> Value {
    let mut map = Map::new();
    for (k, v) in entries {
        map.insert(k, v);
    }
    Value::Object(map)
}

/// `Optional[str]` as JSON.
#[must_use]
pub fn opt_str(value: Option<&str>) -> Value {
    value.map_or(Value::Null, Value::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn non_ascii_text_given_each_writer_when_dumped_then_python_escaping_and_separators() {
        // given
        let value = pyjson::loads(r#"{"a": "Привет 😀\u007f", "b": [1, 2.5, null]}"#).unwrap();
        // when / then
        assert_eq!(
            ascii(&value),
            r#"{"a": "\u041f\u0440\u0438\u0432\u0435\u0442 \ud83d\ude00\u007f", "b": [1, 2.5, null]}"#
        );
        assert_eq!(unicode(&value), "{\"a\": \"Привет 😀\u{7f}\", \"b\": [1, 2.5, null]}");
        assert_eq!(response(&value).unwrap(), "{\"a\":\"Привет 😀\u{7f}\",\"b\":[1,2.5,null]}");
    }

    #[test]
    fn control_characters_and_quotes_given_each_writer_when_dumped_then_python_escapes() {
        let value = Value::from("q\"b\\n\nr\rt\tb\u{8}f\u{c}x\u{1}\u{1f} ~");
        let escaped = r#""q\"b\\n\nr\rt\tb\bf\fx\u0001\u001f ~""#;

        assert_eq!(ascii(&value), escaped);
        assert_eq!(response(&value).unwrap(), escaped);
        let keyed = object([("k\n", Value::from("é"))]);
        // The escape is spelled in two pieces so that no editor turns it into the letter.
        assert_eq!(ascii(&keyed), ["{\"k\\n\": \"", "\\", "u00e9\"}"].concat());
        assert_eq!(response(&keyed).unwrap(), "{\"k\\n\":\"é\"}");
    }

    #[test]
    fn nan_given_response_writer_when_dumped_then_refused_like_allow_nan_false() {
        // given
        let value = pyjson::loads(r#"{"a": [NaN]}"#).unwrap();
        // when / then
        assert_eq!(response(&value), None);
        assert_eq!(ascii(&value), r#"{"a": [NaN]}"#);
    }
}
