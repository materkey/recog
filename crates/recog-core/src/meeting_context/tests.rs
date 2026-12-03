//! Cursors over a real meeting storage: a call joined, spoken in, left and rejoined.

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::time::{Duration, SystemTime};

use super::*;
use crate::meeting_storage::{MeetingStorage, NewSegment, SessionMode, StorageOptions};

const ROOM: &str = "https://example.ktalk.ru/room-1";

fn storage(data: &Path) -> MeetingStorage {
    let mut options = StorageOptions::new(data);
    options.log = std::sync::Arc::new(|_, _| {});
    MeetingStorage::new(&data.join("meetings"), options).unwrap()
}

/// A storage with a conference session joined to the room.
fn in_call(data: &Path) -> MeetingStorage {
    let storage = storage(data);
    storage.start_session(&SessionMode { ktalk: true, ..SessionMode::default() }).unwrap();
    storage.on_meeting_join(ROOM, Some("Room"), "ktalk").unwrap();
    storage
}

fn say(storage: &MeetingStorage, text: &str) {
    let segment =
        NewSegment { speaker: "Alice".into(), speaker_id: "Alice".into(), text: text.into(), ..NewSegment::default() };
    storage.append_segment(&segment).unwrap();
}

fn attach(data: &Path, storage: &MeetingStorage) -> String {
    ContextStore::new(data).attach(&storage.current_meeting_id().unwrap()).unwrap()
}

fn read(data: &Path, cursor: &str) -> Result<Batch, ContextError> {
    ContextStore::new(data).read(cursor, usize::MAX)
}

fn texts(batch: &Batch) -> Vec<String> {
    batch.rows.iter().map(|r| r.get("text").and_then(Value::as_str).unwrap().to_owned()).collect()
}

fn cursor_file(data: &Path, cursor: &str) -> std::path::PathBuf {
    data.join("context").join(format!("{cursor}.json"))
}

/// The `ts` of the last row of the meeting with this event type.
fn event_ts(storage: &MeetingStorage, meeting_id: &str, event: &str) -> String {
    let path = storage.find_meeting_path(meeting_id).unwrap().join("transcript.jsonl");
    let rows = complete_rows(&fs::read_to_string(path).unwrap());
    let row = rows.iter().flatten().rev().find(|r| r.get("event_type").and_then(Value::as_str) == Some(event)).unwrap();
    row.get("ts").and_then(Value::as_str).unwrap().to_owned()
}

#[test]
fn a_cursor_attached_mid_call_when_read_then_only_rows_after_attach() {
    let dir = tempfile::tempdir().unwrap();
    let storage = in_call(dir.path());
    say(&storage, "до подключения");
    let cursor = attach(dir.path(), &storage);
    say(&storage, "после подключения");

    let batch = read(dir.path(), &cursor).unwrap();

    assert_eq!(texts(&batch), ["после подключения"]);
    assert_eq!(batch.cursor.as_deref(), Some(cursor.as_str()));
    assert!(cursor_file(dir.path(), &cursor).exists());
}

#[test]
fn a_call_left_and_rejoined_when_old_cursor_read_then_rest_of_first_call_and_ended() {
    let dir = tempfile::tempdir().unwrap();
    let storage = in_call(dir.path());
    let meeting_id = storage.current_meeting_id().unwrap();
    let cursor = attach(dir.path(), &storage);
    say(&storage, "до выхода");
    storage.on_ktalk_leave("meeting_leave").unwrap();
    storage.on_meeting_join(ROOM, Some("Room"), "ktalk").unwrap();
    assert_eq!(storage.current_meeting_id().as_deref(), Some(meeting_id.as_str()));
    say(&storage, "контрольная");

    let batch = read(dir.path(), &cursor).unwrap();
    let again = read(dir.path(), &cursor);

    assert_eq!(texts(&batch), ["до выхода"]);
    assert_eq!(batch.cursor, None);
    assert_eq!(batch.stopped, Some(event_ts(&storage, &meeting_id, "session_pause")));
    assert!(batch.reopened);
    assert!(!cursor_file(dir.path(), &cursor).exists());
    assert!(matches!(again, Err(ContextError::UnknownCursor(_))));
}

#[test]
fn a_new_cursor_after_rejoin_when_read_then_the_control_phrase() {
    let dir = tempfile::tempdir().unwrap();
    let storage = in_call(dir.path());
    say(&storage, "до выхода");
    storage.on_ktalk_leave("meeting_leave").unwrap();
    storage.on_meeting_join(ROOM, Some("Room"), "ktalk").unwrap();
    let cursor = attach(dir.path(), &storage);
    say(&storage, "контрольная");

    let batch = read(dir.path(), &cursor).unwrap();

    assert_eq!(texts(&batch), ["контрольная"]);
    assert!(batch.cursor.is_some());
}

#[test]
fn a_service_stop_mid_call_when_read_then_ended_at_the_close() {
    let dir = tempfile::tempdir().unwrap();
    let first = in_call(dir.path());
    let meeting_id = first.current_meeting_id().unwrap();
    let read_at_stop = attach(dir.path(), &first);
    let read_later = attach(dir.path(), &first);
    say(&first, "до остановки");
    first.end_session().unwrap();

    let at_stop = read(dir.path(), &read_at_stop).unwrap();
    let second = in_call(dir.path());
    assert_eq!(second.current_meeting_id().as_deref(), Some(meeting_id.as_str()));
    say(&second, "после перезапуска");
    second.on_ktalk_leave("meeting_leave").unwrap();
    let later = read(dir.path(), &read_later).unwrap();

    assert_eq!(texts(&at_stop), ["до остановки"]);
    assert_eq!(at_stop.cursor, None);
    assert!(!at_stop.reopened);
    assert!(at_stop.stopped.is_some());
    assert_eq!(texts(&later), ["до остановки"]);
    assert_eq!(later.cursor, None);
    assert!(later.reopened);
    assert_eq!(later.stopped.as_deref(), later.rows[0].get("ts").and_then(Value::as_str));
}

#[test]
fn two_cursors_when_read_then_independent_positions() {
    let dir = tempfile::tempdir().unwrap();
    let storage = in_call(dir.path());
    let first = attach(dir.path(), &storage);
    say(&storage, "один");
    let first_read = read(dir.path(), &first).unwrap();
    let second = attach(dir.path(), &storage);
    say(&storage, "два");

    let first_again = read(dir.path(), &first).unwrap();
    let second_read = read(dir.path(), &second).unwrap();
    let second_again = read(dir.path(), &second).unwrap();

    assert_eq!(texts(&first_read), ["один"]);
    assert_eq!(texts(&first_again), ["два"]);
    assert_eq!(texts(&second_read), ["два"]);
    assert!(second_again.rows.is_empty());
}

#[test]
fn a_detached_cursor_when_read_then_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let storage = in_call(dir.path());
    let cursor = attach(dir.path(), &storage);

    ContextStore::new(dir.path()).detach(&cursor).unwrap();

    assert!(matches!(read(dir.path(), &cursor), Err(ContextError::UnknownCursor(_))));
    assert!(matches!(ContextStore::new(dir.path()).detach(&cursor), Err(ContextError::UnknownCursor(_))));
}

#[test]
fn a_path_as_cursor_when_read_or_detached_then_unknown_and_nothing_touched() {
    let dir = tempfile::tempdir().unwrap();
    let storage = in_call(dir.path());
    let meeting = storage.current_meeting_path().unwrap();
    fs::write(dir.path().join("meetings.json"), "{}").unwrap();

    for cursor in ["../meetings", "", "ABCDEF0123456789", "0123456789abcdef0"] {
        let read = read(dir.path(), cursor);
        let detached = ContextStore::new(dir.path()).detach(cursor);

        assert!(matches!(read, Err(ContextError::UnknownCursor(_))), "{cursor}");
        assert!(matches!(detached, Err(ContextError::UnknownCursor(_))), "{cursor}");
    }
    assert!(meeting.join("meta.json").exists());
    assert!(dir.path().join("meetings.json").exists());
    assert!(!dir.path().join("context").exists());
}

#[test]
fn a_deleted_meeting_when_read_then_gone_and_cursor_removed() {
    let dir = tempfile::tempdir().unwrap();
    let storage = in_call(dir.path());
    let cursor = attach(dir.path(), &storage);
    storage.on_ktalk_leave("meeting_leave").unwrap();
    fs::remove_dir_all(storage.current_meeting_path().unwrap()).unwrap();

    let read = read(dir.path(), &cursor);

    assert!(matches!(read, Err(ContextError::MeetingGone(_))));
    assert!(!cursor_file(dir.path(), &cursor).exists());
}

#[test]
fn a_cursor_older_than_a_week_when_attaching_then_removed() {
    let dir = tempfile::tempdir().unwrap();
    let storage = in_call(dir.path());
    let old = attach(dir.path(), &storage);
    let notes = dir.path().join("context").join("notes.json");
    fs::write(&notes, "{}").unwrap();
    let week_ago = SystemTime::now() - Duration::from_secs((STALE_CURSOR_DAYS + 1) * 86_400);
    for path in [cursor_file(dir.path(), &old), notes.clone()] {
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(week_ago))
            .unwrap();
    }

    let new = attach(dir.path(), &storage);

    assert!(!cursor_file(dir.path(), &old).exists());
    assert!(cursor_file(dir.path(), &new).exists());
    assert!(notes.exists());
}

#[test]
fn a_cursor_file_when_written_then_private() {
    let dir = tempfile::tempdir().unwrap();
    let storage = in_call(dir.path());

    let cursor = attach(dir.path(), &storage);

    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&cursor_file(dir.path(), &cursor)), 0o600);
    assert_eq!(mode(&dir.path().join("context")), 0o700);
    assert_eq!(cursor.len(), 16);
    assert!(cursor.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
}

#[test]
fn a_context_path_that_is_a_file_when_attaching_then_io_error_names_it() {
    let dir = tempfile::tempdir().unwrap();
    let storage = in_call(dir.path());
    let context = dir.path().join("context");
    fs::write(&context, "").unwrap();

    let attached = ContextStore::new(dir.path()).attach(&storage.current_meeting_id().unwrap());

    let Err(error @ ContextError::Io(_)) = attached else { panic!("{attached:?}") };
    assert!(error.to_string().starts_with(&context.display().to_string()), "{error}");
}
