//! The few Python semantics the supervisor's inputs and outputs depend on.
//!
//! The Python supervisor reads frames with truthiness and `str()` (`if meeting_id:`
//! then `str(meeting_id)`), splits the tmux pane with `str.splitlines()`, quotes the
//! Claude command with `shlex.join` and writes frames with `json.dumps`. A port that
//! used Rust's own notions would spawn under another meeting id, classify another set
//! of lines or send other bytes; the differential test compares these against Python.

use recog_core::py::{float_repr, repr as str_repr};
pub use recog_core::py::{rstrip, splitlines, strip};
use recog_core::pyjson;
use serde_json::Value;

/// `bool(value)` of a JSON value as Python's `json.loads` would build it.
pub fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

/// `str(value)`.
pub fn str_of(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        other => repr(other),
    }
}

/// `repr(value)`.
pub fn repr(value: &Value) -> String {
    match value {
        Value::Null => "None".to_owned(),
        Value::Bool(true) => "True".to_owned(),
        Value::Bool(false) => "False".to_owned(),
        Value::Number(n) => number_text(n),
        Value::String(s) => str_repr(s),
        Value::Array(items) => {
            let inner: Vec<String> = items.iter().map(repr).collect();
            format!("[{}]", inner.join(", "))
        }
        Value::Object(map) => {
            let inner: Vec<String> = map.iter().map(|(k, v)| format!("{}: {}", str_repr(k), repr(v))).collect();
            format!("{{{}}}", inner.join(", "))
        }
    }
}

/// A JSON number as Python's `repr` and `json.dumps` both write it.
fn number_text(n: &serde_json::Number) -> String {
    match (n.as_i64(), n.as_u64(), n.as_f64()) {
        (Some(i), _, _) => i.to_string(),
        (None, Some(u), _) => u.to_string(),
        (None, None, Some(f)) => float_repr(f),
        (None, None, None) => n.to_string(),
    }
}

/// `repr(None)` or `repr(text)`: how the Python log lines name an optional id.
pub fn repr_opt(text: Option<&str>) -> String {
    text.map_or_else(|| "None".to_owned(), str_repr)
}

/// `shlex.quote(arg)`.
pub fn shlex_quote(arg: &str) -> String {
    if arg.is_empty() {
        return "''".to_owned();
    }
    let safe = arg.chars().all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c));
    if safe { arg.to_owned() } else { format!("'{}'", arg.replace('\'', "'\"'\"'")) }
}

/// `shlex.join(args)`.
pub fn shlex_join<S: AsRef<str>>(args: &[S]) -> String {
    args.iter().map(|a| shlex_quote(a.as_ref())).collect::<Vec<_>>().join(" ")
}

/// `json.dumps(value)` with its defaults: `", "` and `": "` separators, every
/// character outside printable ASCII escaped, keys in insertion order.
pub fn json_dumps(value: &Value) -> String {
    let mut out = String::new();
    write_json(value, &mut out);
    out
}

fn write_json(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&number_text(n)),
        Value::String(s) => pyjson::write_string(out, s, true),
        Value::Array(items) => write_json_array(items, out),
        Value::Object(map) => write_json_object(map, out),
    }
}

fn write_json_array(items: &[Value], out: &mut String) {
    out.push('[');
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        write_json(item, out);
    }
    out.push(']');
}

fn write_json_object(map: &serde_json::Map<String, Value>, out: &mut String) {
    out.push('{');
    for (i, (key, item)) in map.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        pyjson::write_string(out, key, true);
        out.push_str(": ");
        write_json(item, out);
    }
    out.push('}');
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn json_dumps_uses_python_separators_and_ascii_escapes() {
        // given
        let value = json!({"type": "x", "id": "é😀", "n": null, "l": [1, true]});
        // when / then
        let expected = "{\"type\": \"x\", \"id\": \"\\u00e9\\ud83d\\ude00\", \"n\": null, \"l\": [1, true]}";
        assert_eq!(json_dumps(&value), expected);
    }

    /// The values the deleted differential test sent through Python, with what Python's
    /// `bool`, `str`, `repr` and `json.dumps` answered.
    fn builtin_cases() -> Vec<(Value, bool, &'static str, &'static str, &'static str)> {
        vec![
            (Value::Null, false, "None", "None", "null"),
            (json!(true), true, "True", "True", "true"),
            (json!(false), false, "False", "False", "false"),
            (json!(0), false, "0", "0", "0"),
            (json!(-7), true, "-7", "-7", "-7"),
            (json!(9_007_199_254_740_993_i64), true, "9007199254740993", "9007199254740993", "9007199254740993"),
            (json!(u64::MAX), true, "18446744073709551615", "18446744073709551615", "18446744073709551615"),
            (json!(0.0), false, "0.0", "0.0", "0.0"),
            (json!(-0.0), false, "-0.0", "-0.0", "-0.0"),
            (json!(1.0), true, "1.0", "1.0", "1.0"),
            (json!(1.5), true, "1.5", "1.5", "1.5"),
            (json!(0.1), true, "0.1", "0.1", "0.1"),
            (json!(1e16), true, "1e+16", "1e+16", "1e+16"),
            (json!(1.5e16), true, "1.5e+16", "1.5e+16", "1.5e+16"),
            (json!(1e15), true, "1000000000000000.0", "1000000000000000.0", "1000000000000000.0"),
            (json!(123_456_789.125), true, "123456789.125", "123456789.125", "123456789.125"),
            (json!(1e-4), true, "0.0001", "0.0001", "0.0001"),
            (json!(1e-5), true, "1e-05", "1e-05", "1e-05"),
            (json!(2.5e-7), true, "2.5e-07", "2.5e-07", "2.5e-07"),
            (json!(1e300), true, "1e+300", "1e+300", "1e+300"),
            (json!(""), false, "", "''", "\"\""),
            (json!("A"), true, "A", "'A'", "\"A\""),
            (json!("it's"), true, "it's", "\"it's\"", "\"it's\""),
            (json!("say \"hi\""), true, "say \"hi\"", "'say \"hi\"'", "\"say \\\"hi\\\"\""),
            (json!("both ' and \""), true, "both ' and \"", "'both \\' and \"'", "\"both ' and \\\"\""),
            (
                json!("tab\tnew\nline\rcr\\back"),
                true,
                "tab\tnew\nline\rcr\\back",
                "'tab\\tnew\\nline\\rcr\\\\back'",
                "\"tab\\tnew\\nline\\rcr\\\\back\"",
            ),
            (
                json!("\u{0}\u{7}\u{8}\u{c}\u{1b}\u{7f}\u{85}\u{a0}\u{ad}"),
                true,
                "\u{0}\u{7}\u{8}\u{c}\u{1b}\u{7f}\u{85}\u{a0}\u{ad}",
                "'\\x00\\x07\\x08\\x0c\\x1b\\x7f\\x85\\xa0\\xad'",
                "\"\\u0000\\u0007\\b\\f\\u001b\\u007f\\u0085\\u00a0\\u00ad\"",
            ),
            (
                json!("ünïcödé ❯ 😀 \u{2028} \u{e000} \u{fffe} \u{e0001}"),
                true,
                "ünïcödé ❯ 😀 \u{2028} \u{e000} \u{fffe} \u{e0001}",
                "'ünïcödé ❯ 😀 \\u2028 \\ue000 \\ufffe \\U000e0001'",
                "\"\\u00fcn\\u00efc\\u00f6d\\u00e9 \\u276f \\ud83d\\ude00 \\u2028 \\ue000 \\ufffe \\udb40\\udc01\"",
            ),
            (json!([]), false, "[]", "[]", "[]"),
            (
                json!([1, "a", null, [true]]),
                true,
                "[1, 'a', None, [True]]",
                "[1, 'a', None, [True]]",
                "[1, \"a\", null, [true]]",
            ),
            (json!({}), false, "{}", "{}", "{}"),
            (
                json!({"k": "v", "n": [1.5, {"x": null}]}),
                true,
                "{'k': 'v', 'n': [1.5, {'x': None}]}",
                "{'k': 'v', 'n': [1.5, {'x': None}]}",
                "{\"k\": \"v\", \"n\": [1.5, {\"x\": null}]}",
            ),
        ]
    }

    #[test]
    fn json_values_when_shown_then_bool_str_repr_and_dumps_answer_as_python() {
        for (value, truth, text, shown, dumped) in builtin_cases() {
            // given / when / then
            assert_eq!(truthy(&value), truth, "bool({value})");
            assert_eq!(str_of(&value), text, "str({value})");
            assert_eq!(repr(&value), shown, "repr({value})");
            assert_eq!(json_dumps(&value), dumped, "json.dumps({value})");
        }
    }

    #[test]
    fn optional_id_when_shown_then_none_or_quoted() {
        // given / when / then
        assert_eq!(repr_opt(None), "None");
        assert_eq!(repr_opt(Some("A")), "'A'");
    }

    #[test]
    fn shlex_quotes_only_unsafe_arguments() {
        // given / when / then
        assert_eq!(shlex_join(&["claude", "", "a b", "it's", "x=1,2"]), "claude '' 'a b' 'it'\"'\"'s' x=1,2");
    }
}
