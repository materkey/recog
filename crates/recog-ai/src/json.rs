//! JSON values are `recog_core::pyjson`'s: Python's `json.loads` and `json.dumps` with
//! a dict's key order, `repr`, truthiness and `==` (`Value::py_eq`). The files this
//! crate shares with Python (`ai-settings.json`, increment metadata, `chat.jsonl`) are
//! read and written through it; what is left here builds values from this crate's
//! typed maps.

use indexmap::IndexMap;
pub use recog_core::pyjson::{Map, Value, object};

/// An object of strings, in order.
pub fn string_map(entries: &IndexMap<String, String>) -> Value {
    Value::Object(entries.iter().map(|(key, value)| (key.clone(), Value::Str(value.clone()))).collect())
}
