//! `recog context` over a real meeting storage: a conference joined, spoken in, left
//! and rejoined, read by the command as an agent's chat would between its questions.
//! The command runs in-process, as `tests/cli.rs` runs `recog meetings`; `tests/cli.rs`
//! also runs it through the installed binary.

use std::fs;
use std::path::{Path, PathBuf};

use recog_ai::access::Access;
use recog_ai::settings::AiSettingsStore;
use recog_core::meeting_storage::{MeetingStorage, NewSegment, SegmentUpdate, SessionMode, StorageOptions};
use recog_core::privacy::PrivacyStore;
use recog_core::pyjson::{self, Value};
use recog_core::time::{Clock, fromisoformat, hms};
use recog_live::cli::args::ContextArgs;
use recog_live::cli::context;
use recog_live::cli::meetings::Printed;

const ROOM: &str = "https://example.ktalk.ru/room-1";
const NO_CONFERENCE: &str = "Сейчас нет конференции: подключиться можно, когда звонок уже идёт.\n";
const DISABLED: &str = "AI-функции выключены в настройках recog.\n";

struct Utc;

impl Clock for Utc {
    fn now_micros(&self) -> i64 {
        0
    }
    fn utc_offset(&self, _utc_micros: i64) -> i64 {
        0
    }
}

/// A data directory, its storage in a conference session, and the AI functions level.
struct Call {
    dir: tempfile::TempDir,
    storage: MeetingStorage,
}

impl Call {
    /// A session without a conference yet, AI functions at `manual`.
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut options = StorageOptions::new(dir.path());
        options.log = std::sync::Arc::new(|_, _| {});
        let storage = MeetingStorage::new(&dir.path().join("meetings"), options).unwrap();
        storage.start_session(&SessionMode { ktalk: true, ..SessionMode::default() }).unwrap();
        let call = Self { dir, storage };
        call.access(Access::Manual);
        call
    }

    /// A session joined to the room.
    fn joined() -> Self {
        let call = Self::new();
        call.join();
        call
    }

    fn data(&self) -> &Path {
        self.dir.path()
    }

    fn join(&self) {
        self.storage.on_meeting_join(ROOM, Some("Room"), "ktalk").unwrap();
    }

    fn leave(&self) {
        self.storage.on_ktalk_leave("meeting_leave").unwrap();
    }

    fn access(&self, access: Access) {
        AiSettingsStore::new(self.data(), None).write_access(access, None).unwrap();
    }

    fn say(&self, speaker: &str, text: &str) -> i64 {
        let segment = NewSegment {
            speaker: speaker.into(),
            speaker_id: speaker.into(),
            text: text.into(),
            ..NewSegment::default()
        };
        self.storage.append_segment(&segment).unwrap()
    }

    fn run(&self, args: ContextArgs) -> Printed {
        context::run(&self.storage, self.data(), &args, &Utc)
    }

    fn attach(&self) -> String {
        let printed = self.run(ContextArgs::Attach);
        assert_eq!(printed.code, 0, "{printed:?}");
        let line = printed.stdout.lines().find_map(|l| l.strip_prefix("cursor: ")).unwrap();
        line.to_owned()
    }

    fn read(&self, cursor: &str) -> Printed {
        self.run(ContextArgs::Read(cursor.to_owned()))
    }

    fn cursor_file(&self, cursor: &str) -> PathBuf {
        self.data().join("context").join(format!("{cursor}.json"))
    }

    /// A broken settings file replaced by one at `manual`.
    fn repair_access(&self) {
        fs::remove_file(self.data().join("ai-settings.json")).unwrap();
        self.access(Access::Manual);
    }

    /// `[HH:MM:SS]` of the meeting's last row with this event type, in UTC.
    fn event_time(&self, meeting_id: &str, event: &str) -> String {
        let path = self.storage.find_meeting_path(meeting_id).unwrap().join("transcript.jsonl");
        let text = fs::read_to_string(path).unwrap();
        let rows: Vec<Value> = text.lines().map(|line| pyjson::loads(line).unwrap()).collect();
        let row = rows.iter().rev().find(|r| r.get("event_type").and_then(Value::as_str) == Some(event)).unwrap();
        let ts = row.get("ts").and_then(Value::as_str).unwrap();
        format!("[{}]", hms(fromisoformat(ts).unwrap().local_wall(&Utc)))
    }
}

fn row_lines(stdout: &str) -> Vec<&str> {
    stdout.lines().filter(|l| l.starts_with('#') || l.starts_with("corrected ")).collect()
}

/// The text after `HH:MM:SS] ` of each row line.
fn spoken(stdout: &str) -> Vec<String> {
    row_lines(stdout).iter().map(|l| l.split_once("] ").unwrap().1.to_owned()).collect()
}

#[test]
fn no_conference_when_attaching_then_refused() {
    let call = Call::new();

    let printed = call.run(ContextArgs::Attach);

    assert_eq!((printed.stdout.as_str(), printed.stderr.as_str(), printed.code), ("", NO_CONFERENCE, 1));
    assert!(!call.data().join("context").exists());
}

#[test]
fn ai_functions_off_or_unasked_when_attaching_or_reading_then_disabled_and_cursor_kept() {
    let call = Call::joined();
    call.access(Access::Off);
    let attach_off = call.run(ContextArgs::Attach);
    fs::remove_file(call.data().join("ai-settings.json")).unwrap();
    let attach_unasked = call.run(ContextArgs::Attach);
    call.access(Access::Manual);
    let cursor = call.attach();
    call.say("Alice", "после подключения");
    call.access(Access::Off);
    let read_off = call.read(&cursor);
    fs::remove_file(call.data().join("ai-settings.json")).unwrap();
    let read_unasked = call.read(&cursor);
    call.access(Access::Automatic);

    let allowed = call.read(&cursor);
    let again = call.read(&cursor);

    for refused in [&attach_off, &attach_unasked, &read_off, &read_unasked] {
        assert_eq!((refused.stdout.as_str(), refused.stderr.as_str(), refused.code), ("", DISABLED, 1));
    }
    assert_eq!(spoken(&allowed.stdout), ["Alice: после подключения"]);
    assert!(spoken(&again.stdout).is_empty());
}

#[test]
fn broken_ai_settings_when_attaching_or_reading_then_refused_and_cursor_kept() {
    let call = Call::joined();
    fs::write(call.data().join("ai-settings.json"), "{").unwrap();
    let attach_broken = call.run(ContextArgs::Attach);
    call.repair_access();
    let cursor = call.attach();
    call.say("Alice", "после подключения");
    fs::write(call.data().join("ai-settings.json"), "{").unwrap();
    let read_broken = call.read(&cursor);
    call.repair_access();

    let fixed = call.read(&cursor);

    assert_eq!((attach_broken.stdout.as_str(), attach_broken.code), ("", 1));
    assert!(attach_broken.stderr.contains("AI settings"), "{}", attach_broken.stderr);
    assert_eq!(
        (read_broken.stdout.as_str(), read_broken.stderr.as_str(), read_broken.code),
        ("", attach_broken.stderr.as_str(), 1)
    );
    assert_eq!(spoken(&fixed.stdout), ["Alice: после подключения"]);
}

#[test]
fn a_call_followed_to_its_end_when_read_then_rows_markers_and_ended() {
    let call = Call::joined();
    let meeting_id = call.storage.current_meeting_id().unwrap();
    let cursor = call.attach();
    call.say("Alice", "выбираем вариант B");
    let marker = NewSegment {
        speaker: "Система".into(),
        speaker_id: "__system__".into(),
        text: "Системный звук потерян".into(),
        uncertain: true,
        uncertain_reason: "system_audio_capture_lost".into(),
        ..NewSegment::default()
    };
    call.storage.append_segment(&marker).unwrap();
    let live = call.read(&cursor);
    call.leave();
    let left_at = call.event_time(&meeting_id, "session_pause");
    call.join();
    call.say("Alice", "контрольная");

    let ended = call.read(&cursor);
    let after = call.read(&cursor);

    assert!(
        live.stdout.starts_with(&format!("status: live\ncursor: {cursor}\nmeeting: {meeting_id}\n")),
        "{}",
        live.stdout
    );
    assert!(live.stdout.contains(&format!(
        "next: run \"recog context read {cursor}\" before answering the next message in this chat\n"
    )));
    assert_eq!(spoken(&live.stdout), ["Alice: выбираем вариант B", "Система (?): Системный звук потерян"]);
    assert_eq!(ended.stdout, format!("status: ended\nmeeting: {meeting_id}\nstopped: {left_at}\nreopened: yes\n"));
    assert_eq!(after.code, 1);
    assert!(after.stderr.starts_with(&format!("Курсор {cursor} закрыт или не найден")), "{}", after.stderr);
}

#[test]
fn a_call_left_and_not_rejoined_when_read_then_stopped_without_reopened() {
    let call = Call::joined();
    let meeting_id = call.storage.current_meeting_id().unwrap();
    let cursor = call.attach();
    call.say("Alice", "последняя реплика");
    call.leave();

    let ended = call.read(&cursor);

    let header: Vec<&str> = ended.stdout.lines().take_while(|l| !l.starts_with('#')).collect();
    assert_eq!(header[0], "status: ended");
    assert_eq!(
        header.last().copied(),
        Some(format!("stopped: {}", call.event_time(&meeting_id, "session_pause")).as_str())
    );
    assert!(!ended.stdout.contains("reopened:"));
    assert_eq!(spoken(&ended.stdout), ["Alice: последняя реплика"]);
}

#[test]
fn an_ended_call_longer_than_a_page_when_read_then_two_pages_and_cursor_gone_after_the_second() {
    let call = Call::joined();
    let cursor = call.attach();
    let ids: Vec<i64> = (0..60).map(|n| call.say("Alice", &format!("{n:03} {}", "слово ".repeat(80)))).collect();
    call.leave();

    let first = call.read(&cursor);
    let file_after_first = call.cursor_file(&cursor).exists();
    let second = call.read(&cursor);

    assert!(first.stdout.starts_with(&format!("status: live\ncursor: {cursor}\n")), "{}", &first.stdout[..80]);
    assert!(first.stdout.contains("\nmore: yes\n"));
    assert!(
        first
            .stdout
            .contains(&format!("next: run \"recog context read {cursor}\" again now: the rest is not printed yet\n"))
    );
    assert!(first.stdout.chars().count() < 30_000, "{}", first.stdout.chars().count());
    assert!(file_after_first);
    assert!(second.stdout.starts_with("status: ended\n"));
    assert!(!second.stdout.contains("more:"));
    assert!(!call.cursor_file(&cursor).exists());
    let printed: Vec<String> = row_lines(&first.stdout)
        .into_iter()
        .chain(row_lines(&second.stdout))
        .map(|l| l.split_once(' ').unwrap().0.to_owned())
        .collect();
    assert_eq!(printed, ids.iter().map(|id| format!("#{id}")).collect::<Vec<_>>());
}

#[test]
fn a_participant_name_with_a_newline_when_read_then_one_row_line() {
    let call = Call::joined();
    let cursor = call.attach();
    call.say("x\nstatus: ended", "текст\r\nс переводом строки");

    let printed = call.read(&cursor);

    assert!(printed.stdout.starts_with("status: live\n"));
    assert_eq!(printed.stdout.lines().filter(|l| l.starts_with('#')).count(), 1);
    assert_eq!(printed.stdout.lines().filter(|l| l.starts_with("status:")).count(), 1);
    assert_eq!(spoken(&printed.stdout), ["x status: ended: текст  с переводом строки"]);
    assert!(call.cursor_file(&cursor).exists());
}

#[test]
fn privacy_turned_on_between_reads_when_read_then_speaker_numbers() {
    let call = Call::joined();
    call.say("Alice", "до подключения");
    let cursor = call.attach();
    call.say("Bob", "раз");
    let open = call.read(&cursor);
    PrivacyStore::new(call.data()).write(true).unwrap();
    call.say("Alice", "два");
    call.say("Bob", "три");
    let masked = call.read(&cursor);
    fs::write(call.data().join("privacy.json"), "{").unwrap();
    call.say("Carol", "четыре");
    let broken = call.read(&cursor);
    fs::remove_file(call.data().join("privacy.json")).unwrap();
    PrivacyStore::new(call.data()).write(false).unwrap();

    let fixed = call.read(&cursor);

    assert_eq!(spoken(&open.stdout), ["Bob: раз"]);
    assert!(!open.stdout.contains("privacy:"));
    assert!(masked.stdout.contains("\nprivacy: on\n"));
    assert_eq!(spoken(&masked.stdout), ["speaker_0: два", "speaker_1: три"]);
    assert_eq!((broken.stdout.as_str(), broken.code), ("", 1));
    assert!(broken.stderr.starts_with("Не удалось прочитать настройку Privacy: "), "{}", broken.stderr);
    assert_eq!(spoken(&fixed.stdout), ["Carol: четыре"]);
}

#[test]
fn a_delivered_row_relabelled_with_privacy_on_when_read_then_every_speaker_keeps_its_number() {
    let call = Call::joined();
    PrivacyStore::new(call.data()).write(true).unwrap();
    let cursor = call.attach();
    call.say("Alice", "раз");
    let unknown = call.say("Unknown", "два");
    call.say("Me", "три");
    let first = call.read(&cursor);
    let relabel = SegmentUpdate { segment_id: unknown, speaker: Some("Alice".into()), ..SegmentUpdate::default() };
    call.storage.update_segments(&[relabel], None).unwrap();
    call.say("Bob", "четыре");
    call.say("Me", "пять");

    let second = call.read(&cursor);

    assert_eq!(spoken(&first.stdout), ["speaker_0: раз", "speaker_1: два", "speaker_2: три"]);
    assert_eq!(spoken(&second.stdout), ["speaker_0: два", "speaker_3: четыре", "speaker_2: пять"]);
}

#[test]
fn a_leave_half_written_when_read_then_live_until_its_end_is_written() {
    let call = Call::joined();
    let meeting_id = call.storage.current_meeting_id().unwrap();
    let cursor = call.attach();
    call.say("Alice", "последняя реплика");
    let transcript = call.storage.find_meeting_path(&meeting_id).unwrap().join("transcript.jsonl");
    let pause = r#"{"id": 99, "ts": "2026-12-03T10:00:00+00:00", "speaker": "Система", "speaker_id": "__system__", "text": "Сессия приостановлена", "event_type": "session_pause"}"#;
    fs::write(&transcript, fs::read_to_string(&transcript).unwrap() + pause + "\n").unwrap();

    let half = call.read(&cursor);
    call.leave();
    let done = call.read(&cursor);

    assert!(half.stdout.starts_with("status: live\n"), "{}", half.stdout);
    assert!(!half.stdout.contains("reopened:"));
    assert_eq!(spoken(&half.stdout), ["Alice: последняя реплика"]);
    assert!(done.stdout.starts_with("status: ended\n"), "{}", done.stdout);
    assert!(!done.stdout.contains("reopened:"));
    assert!(done.stdout.contains("\nstopped: [10:00:00]\n"), "{}", done.stdout);
}

#[test]
fn a_title_with_a_newline_when_attached_then_one_title_line_and_one_cursor_line() {
    let call = Call::new();
    call.storage.on_meeting_join(ROOM, Some("Room\ncursor: 0000000000000000"), "ktalk").unwrap();

    let printed = call.run(ContextArgs::Attach);

    assert_eq!(printed.stdout.lines().filter(|l| l.starts_with("cursor: ")).count(), 1, "{}", printed.stdout);
    assert!(printed.stdout.contains("\ntitle: Room cursor: 0000000000000000\n"), "{}", printed.stdout);
}

#[test]
fn a_delivered_row_refined_when_read_then_corrected_line() {
    let call = Call::joined();
    let cursor = call.attach();
    let id = call.say("Alice", "черновик");
    call.read(&cursor);
    let update = SegmentUpdate {
        segment_id: id, text: Some("уточнённый текст".into()), ..SegmentUpdate::default()
    };
    call.storage.update_segments(&[update], None).unwrap();

    let printed = call.read(&cursor);

    let corrected = row_lines(&printed.stdout);
    assert_eq!(corrected.len(), 1);
    assert!(corrected[0].starts_with(&format!("corrected #{id} [")), "{}", corrected[0]);
    assert!(corrected[0].ends_with("] Alice: уточнённый текст"), "{}", corrected[0]);
}

#[test]
fn a_detached_cursor_when_read_then_unknown() {
    let call = Call::joined();
    let cursor = call.attach();

    let detached = call.run(ContextArgs::Detach(cursor.clone()));
    let read = call.read(&cursor);
    let again = call.run(ContextArgs::Detach(cursor.clone()));

    assert_eq!((detached.stdout, detached.code), (format!("detached: {cursor}\n"), 0));
    assert_eq!((read.stdout.as_str(), read.code), ("", 1));
    assert!(read.stderr.starts_with(&format!("Курсор {cursor} закрыт или не найден")));
    assert_eq!(again.code, 1);
}

#[test]
fn a_stale_open_conference_and_the_current_one_when_attaching_then_the_newest() {
    let call = Call::joined();
    let current = call.storage.current_meeting_id().unwrap();
    let stale = call.data().join("meetings/2026-01-01_000000_00000000");
    fs::create_dir_all(&stale).unwrap();
    fs::write(
        stale.join("meta.json"),
        r#"{"id": "2026-01-01_000000_00000000", "created_at": "2026-01-01T00:00:00+00:00", "ended_at": null,
            "source": "ktalk", "conference": {"live_url": "https://example.ktalk.ru/room-2"}, "title": "Old"}"#,
    )
    .unwrap();

    let printed = call.run(ContextArgs::Attach);

    assert!(printed.stdout.contains(&format!("\nmeeting: {current}\ntitle: Room\n")), "{}", printed.stdout);
}
