//! One call of a meeting's transcript as a chat reads it: which rows are complete,
//! where the call ends, and what a cursor has not yet delivered.

use md5::{Digest as _, Md5};

use recog_core::pyjson::{self, Value};

/// What a printed line adds to a row's speaker and text: `corrected #id [HH:MM:SS] (?): `.
const FRAME_COST: usize = 64;

/// The event types that close one call of a meeting: a pause when the conference
/// ended, a resume when the record was opened again after it ended without one.
const BOUNDARY_EVENTS: [&str; 2] = ["session_pause", "session_resume"];

/// The transcript's complete rows: one entry per non-empty line ended by `\n`, `None`
/// for a line that does not parse (kept, so positions follow the file). A last line
/// without its `\n` is still being written and is left for the next read. Empty lines
/// are not counted, because a rewrite of the transcript drops them.
#[must_use]
pub fn complete_rows(text: &str) -> Vec<Option<Value>> {
    let Some(end) = text.rfind('\n') else {
        return Vec::new();
    };
    text[..end].split('\n').filter(|line| !line.is_empty()).map(|line| pyjson::loads(line).ok()).collect()
}

fn text_field<'a>(row: &'a Value, key: &str) -> &'a str {
    row.get(key).and_then(Value::as_str).unwrap_or("")
}

/// The first 16 hex digits of md5 over the row's speaker, `\0` and text: what a chat
/// has seen of a row, so a later change of either shows as a correction; `-` for a
/// line that does not parse.
#[must_use]
pub fn fingerprint(row: Option<&Value>) -> String {
    let Some(row) = row else {
        return "-".to_owned();
    };
    let digest = Md5::new()
        .chain_update(text_field(row, "speaker"))
        .chain_update("\0")
        .chain_update(text_field(row, "text"))
        .finalize();
    digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// About how many characters the row takes when printed: its speaker and text plus
/// the line's frame.
#[must_use]
pub fn row_cost(row: &Value) -> usize {
    text_field(row, "speaker").chars().count() + text_field(row, "text").chars().count() + FRAME_COST
}

/// How far a chat has read: it attached before row `start`, has been given every row
/// before `next`, and `seen[i]` is what it was given of row `start + i`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Position {
    pub start: usize,
    pub next: usize,
    pub seen: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallState {
    Live,
    Ended,
}

/// One read: the delivered rows that changed (as they are now), the new rows, whether
/// the call is over, whether a further page waits, once it is over when the call
/// stopped (see [`scan`]) and whether the meeting has been opened again since, and the
/// position after this read.
#[derive(Debug, Clone, PartialEq)]
pub struct Scan {
    pub corrections: Vec<Value>,
    pub rows: Vec<Value>,
    pub state: CallState,
    pub more: bool,
    pub stopped: Option<String>,
    pub reopened: bool,
    pub position: Position,
}

/// What one page may still take: items are taken while their summed cost stays within
/// the budget, the first always; once one does not fit, nothing more is.
struct Page {
    budget: usize,
    used: usize,
    taken: usize,
    full: bool,
}

impl Page {
    fn take(&mut self, row: &Value) -> bool {
        let cost = row_cost(row);
        self.full = self.full || (self.taken > 0 && self.used + cost > self.budget);
        if self.full {
            return false;
        }
        self.used += cost;
        self.taken += 1;
        true
    }
}

fn event_of(row: &Option<Value>) -> Option<&str> {
    row.as_ref()?.get("event_type")?.as_str()
}

fn is_boundary(row: &Option<Value>) -> bool {
    event_of(row).is_some_and(|event| BOUNDARY_EVENTS.contains(&event))
}

/// The index of the row that closes the call, if one is written at or after `start`.
fn boundary_of(rows: &[Option<Value>], start: usize) -> Option<usize> {
    let tail = rows.get(start..).unwrap_or(&[]);
    tail.iter().position(is_boundary).map(|i| start + i)
}

/// The delivered rows `start..next` whose fingerprint changed, as many as the page
/// takes; a taken correction updates `seen`, an untaken one keeps its old entry.
fn corrections(
    rows: &[Option<Value>],
    start: usize,
    next: usize,
    seen: &mut Vec<String>,
    page: &mut Page,
) -> Vec<Value> {
    seen.resize(next - start, String::new());
    let mut out = Vec::new();
    for index in start..next {
        let now = fingerprint(rows[index].as_ref());
        if seen[index - start] == now {
            continue;
        }
        if let Some(row) = &rows[index] {
            if !page.take(row) {
                break;
            }
            out.push(row.clone());
        }
        seen[index - start] = now;
    }
    out
}

/// The rows `next..end` the page takes, the parsed ones delivered; returns them and the
/// position after the last row taken.
fn new_rows(
    rows: &[Option<Value>],
    next: usize,
    end: usize,
    seen: &mut Vec<String>,
    page: &mut Page,
) -> (Vec<Value>, usize) {
    let mut out = Vec::new();
    let mut after = next;
    for (index, line) in rows.iter().enumerate().take(end).skip(next) {
        if let Some(row) = line {
            if !page.take(row) {
                break;
            }
            out.push(row.clone());
        }
        seen.push(fingerprint(line.as_ref()));
        after = index + 1;
    }
    (out, after)
}

fn ts_of(rows: &[Option<Value>], index: usize) -> Option<String> {
    rows[index].as_ref()?.get("ts")?.as_str().map(str::to_owned)
}

/// How the boundary row at `index` closes the call.
struct Close {
    over: bool,
    reopened: bool,
    stopped: Option<String>,
}

/// A resume closes the call at once: the meeting ended without a pause and was opened
/// again, and its end went with the cleared `ended_at`, so the call stopped at its last
/// row. A pause closes it once the meeting is ended or a resume follows: a pause alone
/// in an open meeting is a leave whose `ended_at` is still being written, or a reopen
/// whose resume is, and the next read tells which.
fn close_at(rows: &[Option<Value>], index: usize, ended: bool) -> Close {
    if event_of(&rows[index]) == Some("session_resume") {
        let stopped = index.checked_sub(1).and_then(|last| ts_of(rows, last));
        return Close { over: true, reopened: true, stopped };
    }
    let reopened = rows[index + 1..].iter().any(|row| event_of(row) == Some("session_resume"));
    Close { over: ended || reopened, reopened, stopped: ts_of(rows, index) }
}

/// Whether the call a cursor attached to at `start` still goes on: no `session_pause`
/// or `session_resume` written since and the meeting not `ended`. Stricter than
/// [`scan`], which still delivers what was said before such a row: a screenshot needs
/// the call itself, not its unread tail.
#[must_use]
pub fn call_going_on(rows: &[Option<Value>], ended: bool, start: usize) -> bool {
    !ended && boundary_of(rows, start).is_none()
}

/// Reads one page of the call a cursor follows. `ended` is whether the meeting's meta,
/// read before the transcript, has `ended_at`. The call's rows end at the first
/// `session_pause` or `session_resume` at or after `start` (that row excluded) or, with
/// neither, at the end of the rows; the call is over as [`close_at`] says, or with no
/// such row once the meeting is ended. Corrections come first, then new rows, within
/// `budget` by [`row_cost`]; `state` is `Ended` only when the call is over and nothing
/// is left for a further page. `next` never passes the end of the call's rows, so a
/// transcript shorter than the position delivers nothing new.
#[must_use]
pub fn scan(rows: &[Option<Value>], ended: bool, position: &Position, budget: usize) -> Scan {
    let start = position.start;
    let boundary = boundary_of(rows, start);
    let close = boundary.map_or(Close { over: ended, reopened: false, stopped: None }, |b| close_at(rows, b, ended));
    let end = boundary.unwrap_or(rows.len()).max(start);
    let next = position.next.clamp(start, end);
    let mut seen = position.seen.clone();
    let mut page = Page { budget, used: 0, taken: 0, full: false };
    let corrections = corrections(rows, start, next, &mut seen, &mut page);
    let (rows_out, next) = new_rows(rows, next, end, &mut seen, &mut page);
    let more = page.full;
    let over = close.over && !more;
    Scan {
        corrections,
        rows: rows_out,
        state: if over { CallState::Ended } else { CallState::Live },
        more,
        stopped: close.stopped.filter(|_| over),
        reopened: close.reopened && over,
        position: Position { start, next, seen },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use recog_core::pyjson::{Value, object};

    fn row(id: i64, speaker: &str, text: &str) -> Option<Value> {
        Some(object([
            ("id", Value::from(id)),
            ("ts", Value::from(format!("2026-12-03T10:00:{id:02}"))),
            ("speaker", Value::from(speaker)),
            ("text", Value::from(text)),
        ]))
    }

    fn marker(id: i64, event_type: &str) -> Option<Value> {
        Some(object([
            ("id", Value::from(id)),
            ("ts", Value::from(format!("2026-12-03T10:00:{id:02}"))),
            ("speaker", Value::from("Система")),
            ("speaker_id", Value::from("__system__")),
            ("text", Value::from("Сессия")),
            ("event_type", Value::from(event_type)),
        ]))
    }

    fn at(start: usize, next: usize) -> Position {
        Position { start, next, seen: Vec::new() }
    }

    fn ids(rows: &[Value]) -> Vec<i128> {
        rows.iter().map(|r| r.get("id").and_then(Value::as_int).unwrap()).collect()
    }

    fn ts(rows: &[Option<Value>], index: usize) -> Option<String> {
        rows[index].as_ref().and_then(|r| r.get("ts")).and_then(Value::as_str).map(str::to_owned)
    }

    #[test]
    fn rows_after_attach_without_markers_in_an_open_meeting_when_checked_then_the_call_goes_on() {
        let rows = [marker(1, "session_pause"), marker(2, "session_resume"), row(3, "A", "a"), row(4, "B", "b")];

        assert!(call_going_on(&rows, false, 2));
    }

    #[test]
    fn a_pause_or_a_resume_after_attach_or_an_ended_meeting_when_checked_then_the_call_is_over() {
        let paused = [row(1, "A", "a"), marker(2, "session_pause")];
        let resumed = [row(1, "A", "a"), marker(2, "session_pause"), marker(3, "session_resume"), row(4, "B", "b")];
        let rows = [row(1, "A", "a")];

        assert!(!call_going_on(&paused, false, 1));
        assert!(!call_going_on(&resumed, false, 1));
        assert!(!call_going_on(&rows, true, 1));
    }

    #[test]
    fn a_last_line_without_newline_when_split_then_left_for_the_next_read() {
        let rows = complete_rows("{\"id\":1}\n\n{\"id\":2}\n{\"id\":3");

        assert_eq!(rows.len(), 2);
    }

    #[test]
    fn rows_after_attach_when_scanned_live_then_only_new_rows_and_next_moves() {
        let rows = [row(1, "A", "a"), row(2, "B", "b"), row(3, "C", "c")];

        let scan = scan(&rows, false, &at(1, 1), usize::MAX);

        assert_eq!(ids(&scan.rows), [2, 3]);
        assert_eq!(scan.state, CallState::Live);
        assert_eq!(scan.position.next, 3);
        assert_eq!(scan.position.seen.len(), 2);
    }

    #[test]
    fn the_same_position_when_scanned_again_then_nothing_new() {
        let rows = [row(1, "A", "a"), row(2, "B", "b"), row(3, "C", "c")];
        let first = scan(&rows, false, &at(1, 1), usize::MAX);

        let again = scan(&rows, false, &first.position, usize::MAX);

        assert!(again.rows.is_empty());
        assert!(again.corrections.is_empty());
        assert_eq!(again.position, first.position);
    }

    #[test]
    fn a_pause_after_attach_in_an_ended_meeting_when_scanned_then_rows_up_to_it_and_ended() {
        let rows = [row(1, "A", "a"), row(2, "B", "b"), marker(3, "session_pause"), row(4, "C", "c")];

        let scan = scan(&rows, true, &at(1, 1), usize::MAX);

        assert_eq!(ids(&scan.rows), [2]);
        assert_eq!(scan.state, CallState::Ended);
        assert_eq!(scan.stopped, ts(&rows, 2));
        assert!(!scan.reopened);
    }

    #[test]
    fn a_pause_while_the_meeting_is_open_when_scanned_then_live_until_its_end_is_written() {
        let rows = [row(1, "A", "a"), row(2, "B", "b"), marker(3, "session_pause")];

        let scan = scan(&rows, false, &at(1, 1), usize::MAX);

        assert_eq!(ids(&scan.rows), [2]);
        assert_eq!(scan.state, CallState::Live);
        assert_eq!(scan.stopped, None);
        assert!(!scan.reopened);
    }

    #[test]
    fn a_pause_then_a_resume_when_scanned_then_ended_at_the_pause_and_reopened() {
        let rows = [row(1, "A", "a"), row(2, "B", "b"), marker(3, "session_pause"), marker(4, "session_resume")];

        let scan = scan(&rows, false, &at(1, 1), usize::MAX);

        assert_eq!(ids(&scan.rows), [2]);
        assert_eq!(scan.state, CallState::Ended);
        assert_eq!(scan.stopped, ts(&rows, 2));
        assert!(scan.reopened);
    }

    #[test]
    fn a_resume_without_pause_when_scanned_then_it_is_the_end_stopped_at_the_last_row_before_it() {
        let rows = [row(1, "A", "a"), row(2, "B", "b"), marker(3, "session_resume"), row(4, "C", "c")];

        let scan = scan(&rows, false, &at(1, 1), usize::MAX);

        assert_eq!(ids(&scan.rows), [2]);
        assert_eq!(scan.state, CallState::Ended);
        assert_eq!(scan.stopped, ts(&rows, 1));
        assert!(scan.reopened);
    }

    #[test]
    fn a_resume_then_a_later_pause_when_scanned_then_the_resume_is_the_end() {
        let rows = [
            row(1, "A", "a"),
            row(2, "B", "b"),
            marker(3, "session_resume"),
            row(4, "C", "c"),
            marker(5, "session_pause"),
            row(6, "D", "d"),
        ];

        let scan = scan(&rows, false, &at(1, 1), usize::MAX);

        assert_eq!(ids(&scan.rows), [2]);
        assert_eq!(scan.state, CallState::Ended);
        assert_eq!(scan.stopped, ts(&rows, 1));
    }

    #[test]
    fn a_pause_before_attach_when_scanned_then_ignored() {
        let rows = [marker(1, "session_pause"), marker(2, "session_resume"), row(3, "A", "a")];

        let scan = scan(&rows, false, &at(2, 2), usize::MAX);

        assert_eq!(ids(&scan.rows), [3]);
        assert_eq!(scan.state, CallState::Live);
        assert_eq!(scan.stopped, None);
    }

    #[test]
    fn a_closed_meeting_without_markers_when_scanned_then_rest_and_ended() {
        let rows = [row(1, "A", "a"), row(2, "B", "b"), row(3, "C", "c")];

        let scan = scan(&rows, true, &at(1, 1), usize::MAX);

        assert_eq!(ids(&scan.rows), [2, 3]);
        assert_eq!(scan.state, CallState::Ended);
    }

    #[test]
    fn a_delivered_row_rewritten_when_scanned_then_one_correction() {
        let mut rows = vec![row(1, "A", "a"), row(2, "B", "b")];
        let first = scan(&rows, false, &at(1, 1), usize::MAX);
        rows[1] = row(2, "B", "b, уточнено");

        let second = scan(&rows, false, &first.position, usize::MAX);
        let third = scan(&rows, false, &second.position, usize::MAX);

        assert_eq!(second.corrections, [rows[1].clone().unwrap()]);
        assert!(second.rows.is_empty());
        assert!(third.corrections.is_empty());
    }

    #[test]
    fn a_malformed_line_when_scanned_then_counted_not_delivered() {
        let rows = [row(1, "A", "a"), None, row(3, "B", "b")];

        let scan = scan(&rows, false, &at(0, 0), usize::MAX);

        assert_eq!(ids(&scan.rows), [1, 3]);
        assert_eq!(scan.position.next, 3);
    }

    #[test]
    fn fewer_rows_than_read_when_scanned_then_nothing_new_and_no_panic() {
        let rows = [row(1, "A", "a"), row(2, "B", "b"), row(3, "C", "c"), row(4, "D", "d")];
        let read = scan(&rows, false, &at(1, 1), usize::MAX);

        let restored = scan(&rows[..2], false, &read.position, usize::MAX);

        assert!(restored.rows.is_empty());
        assert!(restored.corrections.is_empty());
        assert_eq!(restored.position.next, 2);
    }

    #[test]
    fn rows_beyond_the_budget_of_an_ended_call_when_scanned_then_a_page_more_and_live() {
        let text = "x".repeat(100 - 64 - 1);
        let rows = [row(1, "A", &text), row(2, "B", &text), row(3, "C", &text)];
        assert_eq!(row_cost(rows[0].as_ref().unwrap()), 100);

        let first = scan(&rows, true, &at(0, 0), 250);
        let second = scan(&rows, true, &first.position, 250);

        assert_eq!(ids(&first.rows), [1, 2]);
        assert!(first.more);
        assert_eq!(first.state, CallState::Live);
        assert_eq!(first.position.next, 2);
        assert_eq!(ids(&second.rows), [3]);
        assert!(!second.more);
        assert_eq!(second.state, CallState::Ended);
    }

    #[test]
    fn a_row_larger_than_the_budget_when_scanned_then_delivered_alone() {
        let rows = [row(1, "A", "a"), row(2, "B", "b")];

        let scan = scan(&rows, false, &at(0, 0), 10);

        assert_eq!(ids(&scan.rows), [1]);
        assert!(scan.more);
    }

    #[test]
    fn a_correction_and_new_rows_beyond_the_budget_when_scanned_then_correction_first() {
        let mut rows = vec![row(1, "A", "a")];
        let first = scan(&rows, false, &at(0, 0), usize::MAX);
        rows[0] = row(1, "A", "a, уточнено");
        rows.push(row(2, "B", "b"));
        let budget = row_cost(rows[0].as_ref().unwrap());

        let second = scan(&rows, false, &first.position, budget);
        let third = scan(&rows, false, &second.position, budget);

        assert_eq!(second.corrections, [rows[0].clone().unwrap()]);
        assert!(second.rows.is_empty());
        assert!(second.more);
        assert_eq!(ids(&third.rows), [2]);
        assert!(third.corrections.is_empty());
    }
}
