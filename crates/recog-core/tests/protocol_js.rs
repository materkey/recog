//! The JavaScript of the extension and of the web UI spells the bridge protocol's
//! words by hand. This keeps both sides in step: renaming a word in
//! `recog_core::protocol` or in the JavaScript alone fails here. The limits of
//! images sent in parts are held equal to `crates/recog-web/static/image-parts.js`
//! the same way.

use std::fs;
use std::path::{Path, PathBuf};

use recog_core::protocol as p;

/// The extension's sources (`browser-extension/src`) or the web UI's scripts
/// (`crates/recog-web/static`).
#[derive(Clone, Copy, Debug)]
enum Side {
    Extension,
    WebUi,
}

/// Every word the JavaScript shares with Rust, and the sides that write it down.
const SHARED_WITH_JS: &[(&str, &[Side])] = &[
    (p::MEETING_JOIN, &[Side::Extension]),
    (p::MEETING_JOIN_REJECTED, &[Side::Extension]),
    (p::MEETING_LEAVE, &[Side::Extension]),
    (p::PARTICIPANTS_UPDATE, &[Side::Extension]),
    (p::SPEAKER_UPDATE, &[Side::Extension]),
    (p::MEETING_STARTED, &[Side::Extension]),
    (p::MEETING_ENDED, &[Side::Extension]),
    (p::TRANSCRIPT_REFINE, &[Side::Extension, Side::WebUi]),
    (p::COPILOT_CHAT_MESSAGE, &[Side::Extension, Side::WebUi]),
    (p::COPILOT_REPLY, &[Side::Extension, Side::WebUi]),
    (p::COPILOT_STATUS, &[Side::Extension, Side::WebUi]),
    (p::COPILOT_CHAT_ECHO, &[Side::WebUi]),
    (p::COPILOT_SPAWN_REQUEST, &[Side::WebUi]),
    (p::COPILOT_STOP_REQUEST, &[Side::WebUi]),
    (p::STATUS_AGENT_STATE, &[Side::Extension, Side::WebUi]),
    (p::STATUS_MANUAL_PREEMPTED, &[Side::WebUi]),
    (p::STATUS_CONFERENCE_ACTIVE, &[Side::WebUi]),
    (p::STATUS_SUPERVISOR_DISCONNECTED, &[Side::WebUi]),
    (p::STATUS_BRIDGE_DISCONNECTED, &[Side::WebUi]),
    (p::AGENT_SPAWNING, &[Side::Extension, Side::WebUi]),
    (p::AGENT_ONLINE, &[Side::Extension, Side::WebUi]),
    (p::AGENT_WORKING, &[Side::Extension, Side::WebUi]),
    (p::AGENT_BLOCKED, &[Side::Extension, Side::WebUi]),
    (p::AGENT_OFFLINE, &[Side::Extension, Side::WebUi]),
    (p::SCREEN_SHARE_SNAPSHOT_REQUEST, &[Side::Extension]),
    (p::SCREEN_SHARE_SNAPSHOT_PART, &[Side::Extension]),
    (p::SCREEN_SHARE_SNAPSHOT, &[Side::Extension]),
    (p::CAPABILITY_SCREEN_SNAPSHOT, &[Side::Extension]),
    (p::COPILOT_CHAT_IMAGE_PART, &[Side::Extension, Side::WebUi]),
];

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The `.js` files under `dir`, tests left out: they quote the words too.
fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|x| x == "js") && !path.to_string_lossy().ends_with(".test.js") {
            out.push(path);
        }
    }
}

fn side_text(side: Side) -> String {
    let root = repo_root();
    let files = match side {
        Side::Extension => {
            let mut files = Vec::new();
            sources(&root.join("browser-extension/src"), &mut files);
            files
        }
        Side::WebUi => {
            let mut files = Vec::new();
            sources(&root.join("crates/recog-web/static"), &mut files);
            files
        }
    };
    assert!(!files.is_empty(), "no JavaScript for {side:?}");
    files.iter().map(|f| fs::read_to_string(f).unwrap_or_else(|e| panic!("{}: {e}", f.display()))).collect()
}

/// A JavaScript string literal of `word`, in any of the three quotes.
fn has_literal(text: &str, word: &str) -> bool {
    ['\'', '"', '`'].iter().any(|q| text.contains(&format!("{q}{word}{q}")))
}

#[test]
fn shared_protocol_words_when_javascript_is_read_then_each_side_spells_them_as_rust_does() {
    let extension = side_text(Side::Extension);
    let web_ui = side_text(Side::WebUi);
    let missing: Vec<String> = SHARED_WITH_JS
        .iter()
        .flat_map(|(word, sides)| sides.iter().map(move |side| (*word, *side)))
        .filter(|(word, side)| {
            let text = match side {
                Side::Extension => &extension,
                Side::WebUi => &web_ui,
            };
            !has_literal(text, word)
        })
        .map(|(word, side)| format!("{word:?} in {side:?}"))
        .collect();
    assert!(missing.is_empty(), "protocol words the JavaScript no longer spells: {missing:?}");
}

/// The value of `NAME: <factor> * <factor>,` among the limits of `image-parts.js`.
fn js_limit(text: &str, name: &str) -> Option<u64> {
    let line = text.lines().map(str::trim).find(|line| line.starts_with(&format!("{name}:")))?;
    let expression = line[name.len() + 1..].trim().trim_end_matches(',');
    expression.split('*').map(|factor| factor.trim().parse::<u64>().ok()).product()
}

#[test]
fn image_part_limits_when_the_shared_javascript_is_read_then_each_equals_its_rust_constant() {
    use recog_core::image_parts as ip;
    let path = repo_root().join("crates/recog-web/static/image-parts.js");
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let limits = [
        ("PART_BYTES", ip::PART_BYTES as u64),
        ("MAX_IMAGES", ip::MAX_IMAGES as u64),
        ("MAX_IMAGE_BYTES", ip::MAX_IMAGE_BYTES as u64),
        ("MAX_REQUEST_BYTES", ip::MAX_REQUEST_BYTES as u64),
        ("MAX_FRAME_BYTES", ip::MAX_FRAME_BYTES as u64),
        ("MAX_SIDE", u64::from(ip::MAX_SIDE)),
    ];
    let differing: Vec<String> = limits
        .iter()
        .filter(|(name, value)| js_limit(&text, name) != Some(*value))
        .map(|(name, value)| format!("{name}: Rust {value}, JavaScript {:?}", js_limit(&text, name)))
        .collect();
    assert!(differing.is_empty(), "image limits that differ: {differing:?}");
}
