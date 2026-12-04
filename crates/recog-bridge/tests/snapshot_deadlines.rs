//! The extension's wait for a frame of a share that KTalk does not show on the page
//! (`FRAME_WAIT_MS` in `browser-extension/src/screen_snapshot.js`) ends well before
//! the bridge gives up on a request whose owner sent nothing.

use std::fs;
use std::path::Path;
use std::time::Duration;

use recog_bridge::snapshot::SNAPSHOT_IDLE;

fn frame_wait() -> Duration {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../browser-extension/src/screen_snapshot.js");
    let text = fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let value = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("export const FRAME_WAIT_MS = "))
        .unwrap_or_else(|| panic!("no FRAME_WAIT_MS in {}", path.display()));
    Duration::from_millis(value.trim_end_matches(';').parse().unwrap())
}

#[test]
fn given_the_extension_frame_wait_when_set_against_the_idle_deadline_then_two_seconds_are_left_to_encode() {
    let wait = frame_wait();
    assert!(wait + Duration::from_secs(2) < SNAPSHOT_IDLE, "frame wait {wait:?}, idle deadline {SNAPSHOT_IDLE:?}");
}
