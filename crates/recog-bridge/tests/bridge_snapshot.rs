//! A screen share snapshot through the bridge (docs/plans/2026-12-04-screen-share-snapshot.md,
//! A1): the requester's own `/snapshot` path, the request going to the call's owner
//! only, the owner's parts and answer going to the requester only and in order, each
//! refusal, the deadlines on the managed clock, the meeting ending under a request and
//! either side leaving.

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{Harness, field, settle, wait_for};
use recog_bridge::hooks::BoxFuture;
use recog_bridge::snapshot::{SNAPSHOT_IDLE, SNAPSHOT_PATH, SNAPSHOT_TOTAL};
use recog_bridge::testing::{FakeConnection, FakeStore, RecordingGolden, RecordingSink};
use recog_bridge::{Client, ClientSink, Role, SendError};
use recog_core::pyjson::Value;
use tokio::task::JoinHandle;

const ADDRESS: &str = "('127.0.0.1', 40000)";
const JOIN: &str = r#"{"type": "meeting_join", "url": "https://test.ktalk.ru/room-1", "title": "Weekly", "platform": "ktalk", "capabilities": ["screen_snapshot"]}"#;
const JOIN_OLD: &str =
    r#"{"type": "meeting_join", "url": "https://test.ktalk.ru/room-1", "title": "Weekly", "platform": "ktalk"}"#;

struct Rig {
    h: Harness,
    store: Arc<FakeStore>,
    owner: Arc<Client>,
    owner_sink: Arc<RecordingSink>,
}

/// A conference meeting `m1` whose owner joined with (or without) the capability.
async fn rig(join: &str) -> Rig {
    let h = Harness::new();
    let store = FakeStore::with_source("orphan");
    h.bridge.set_meeting_storage(store.clone());
    let (owner_sink, owner) = h.add(Role::Extension);
    h.process(join, Some(&owner)).await.unwrap();
    owner_sink.clear();
    Rig { h, store, owner, owner_sink }
}

struct Requester {
    fake: FakeConnection,
    task: JoinHandle<()>,
}

async fn connect_requester(h: &Harness) -> Requester {
    connect_requester_with(h, RecordingSink::new()).await
}

async fn connect_requester_with(h: &Harness, sink: Arc<RecordingSink>) -> Requester {
    let (fake, connection) = FakeConnection::with_path(sink, SNAPSHOT_PATH, ADDRESS, None);
    let bridge = h.bridge.clone();
    let task = tokio::spawn(async move { bridge.handle_client(connection).await });
    fake.idle().await;
    Requester { fake, task }
}

impl Requester {
    async fn ask(&self, request_id: &str, meeting_id: &str) {
        self.fake.send_text(&format!(
            r#"{{"type": "screen_share_snapshot_request", "request_id": "{request_id}", "meeting_id": "{meeting_id}"}}"#
        ));
        self.fake.idle().await;
    }

    fn frames(&self) -> Vec<Value> {
        self.fake.sink.frames()
    }
}

fn part(request_id: &str, index: usize, seq: usize, last: bool, data: &str) -> String {
    format!(
        r#"{{"type": "screen_share_snapshot_part", "request_id": "{request_id}", "index": {index}, "seq": {seq}, "last": {last}, "data": "{data}"}}"#
    )
}

fn answer(request_id: &str) -> String {
    format!(
        r#"{{"type": "screen_share_snapshot", "request_id": "{request_id}", "status": "ok", "own_sharing": false, "shares": [{{"index": 0, "name": "Alice", "status": "ok", "mime_type": "image/png", "width": 1920, "height": 1080, "bytes": 3, "parts": 1, "extra": "dropped"}}, {{"index": 1, "name": "Bob", "status": "no_frame"}}], "extra": 1}}"#
    )
}

fn error_of(frame: &Value) -> (&str, &str) {
    (field(frame, "status").as_str().unwrap(), field(frame, "reason").as_str().unwrap())
}

async fn last_frame_is(requester: &Requester, request_id: &str, reason: &str) {
    assert!(
        wait_for(|| requester.frames().last().is_some_and(|f| field(f, "request_id").as_str() == Some(request_id)))
            .await,
        "{:?}",
        requester.frames()
    );
    let frames = requester.frames();
    let last = frames.last().unwrap();
    assert_eq!(field(last, "type").as_str(), Some("screen_share_snapshot"));
    assert_eq!(error_of(last), ("error", reason), "{frames:?}");
}

#[tokio::test]
async fn given_a_requester_when_connected_then_no_primer_and_not_an_extension() {
    // given
    let r = rig(JOIN).await;
    // when
    let requester = connect_requester(&r.h).await;
    // then
    assert!(requester.frames().is_empty());
    assert_eq!(r.h.bridge.clients_in(Role::Requester).len(), 1);
    assert_eq!(r.h.bridge.clients_in(Role::Extension), [r.owner.id]);
    assert!(r.h.logged(&format!("[KTalk Bridge] Snapshot requester connected from {ADDRESS}")));
}

#[tokio::test]
async fn given_a_snapshot_path_with_an_origin_when_connecting_then_refused_before_registration() {
    // given
    let h = Harness::new();
    let sink = RecordingSink::new();
    let (_fake, connection) =
        FakeConnection::with_path(sink.clone(), SNAPSHOT_PATH, ADDRESS, Some(vec!["https://test.ktalk.ru".into()]));
    // when
    h.bridge.handle_client(connection).await;
    // then
    assert_eq!(*sink.closes.lock().unwrap(), [(1008, "origin not allowed".to_owned())]);
    assert!(h.bridge.clients_in(Role::Requester).is_empty());
    assert!(h.logged("[KTalk Bridge] Rejected snapshot connection: Origin 'https://test.ktalk.ru'"), "{:?}", h.logs());
}

#[tokio::test]
async fn given_a_request_when_asked_then_only_the_owner_gets_it() {
    // given
    let r = rig(JOIN).await;
    let (other_sink, _other) = r.h.add(Role::Extension);
    let (subscriber_sink, _s) = r.h.add(Role::Subscriber);
    let requester = connect_requester(&r.h).await;
    // when
    requester.ask("r1", "m1").await;
    // then
    assert_eq!(
        *r.owner_sink.sent.lock().unwrap(),
        [r#"{"type": "screen_share_snapshot_request", "request_id": "r1"}"#]
    );
    assert!(other_sink.frames().is_empty());
    assert!(subscriber_sink.frames().is_empty());
    assert!(requester.frames().is_empty());
    assert_eq!(r.h.bridge.pending_snapshots(), ["r1"]);
}

#[tokio::test]
async fn given_a_request_from_an_extension_when_processed_then_ignored() {
    // given
    let r = rig(JOIN).await;
    let (_sink, other) = r.h.add(Role::Extension);
    // when
    r.h.process(r#"{"type": "screen_share_snapshot_request", "request_id": "r1", "meeting_id": "m1"}"#, Some(&other))
        .await
        .unwrap();
    // then
    assert!(r.owner_sink.frames().is_empty());
    assert!(r.h.bridge.pending_snapshots().is_empty());
}

#[tokio::test]
async fn given_each_refusal_when_asked_then_only_the_requester_hears_its_reason() {
    // no conference
    let h = Harness::new();
    h.bridge.set_meeting_storage(FakeStore::with_source("orphan"));
    let requester = connect_requester(&h).await;
    requester.ask("r1", "m1").await;
    last_frame_is(&requester, "r1", "no_meeting").await;

    // another meeting
    let r = rig(JOIN).await;
    let requester = connect_requester(&r.h).await;
    requester.ask("r2", "m0").await;
    last_frame_is(&requester, "r2", "meeting_changed").await;

    // an owner without the capability
    let r = rig(JOIN_OLD).await;
    let requester = connect_requester(&r.h).await;
    requester.ask("r3", "m1").await;
    last_frame_is(&requester, "r3", "unsupported").await;
    assert!(r.owner_sink.frames().is_empty());

    // no meeting id
    let r = rig(JOIN).await;
    let requester = connect_requester(&r.h).await;
    requester.fake.send_text(r#"{"type": "screen_share_snapshot_request", "request_id": "r4"}"#);
    requester.fake.idle().await;
    last_frame_is(&requester, "r4", "bad_request").await;

    // a fifth pending request
    let r = rig(JOIN).await;
    let requester = connect_requester(&r.h).await;
    for n in 0..4 {
        requester.ask(&format!("p{n}"), "m1").await;
    }
    requester.ask("r5", "m1").await;
    last_frame_is(&requester, "r5", "busy").await;
    assert_eq!(r.h.bridge.pending_snapshots().len(), 4);
    assert_eq!(r.owner_sink.frames().len(), 4);
}

#[tokio::test]
async fn given_parts_and_the_answer_from_the_owner_when_relayed_then_the_requester_gets_them_rebuilt_in_order() {
    // given
    let r = rig(JOIN).await;
    let (other_sink, other) = r.h.add(Role::Extension);
    let requester = connect_requester(&r.h).await;
    requester.ask("r1", "m1").await;
    // when
    r.h.process(&part("r1", 0, 0, false, "AAAA"), Some(&r.owner)).await.unwrap();
    r.h.process(&part("r1", 0, 1, true, "BBBB"), Some(&other)).await.unwrap();
    r.h.process(&part("r1", 0, 1, true, "CCCC"), Some(&r.owner)).await.unwrap();
    r.h.process(&answer("r1"), Some(&r.owner)).await.unwrap();
    // then
    assert!(wait_for(|| requester.frames().len() == 3).await, "{:?}", requester.frames());
    let sent = requester.fake.sink.sent.lock().unwrap().clone();
    assert_eq!(
        sent,
        [
            r#"{"type": "screen_share_snapshot_part", "request_id": "r1", "index": 0, "seq": 0, "last": false, "data": "AAAA"}"#,
            r#"{"type": "screen_share_snapshot_part", "request_id": "r1", "index": 0, "seq": 1, "last": true, "data": "CCCC"}"#,
            r#"{"type": "screen_share_snapshot", "request_id": "r1", "status": "ok", "own_sharing": false, "shares": [{"index": 0, "name": "Alice", "status": "ok", "mime_type": "image/png", "width": 1920, "height": 1080, "bytes": 3, "parts": 1}, {"index": 1, "name": "Bob", "status": "no_frame"}]}"#,
        ]
    );
    assert!(other_sink.frames().is_empty());
    assert!(r.h.bridge.pending_snapshots().is_empty());
}

#[tokio::test]
async fn given_a_malformed_part_when_relayed_then_the_request_fails() {
    for bad in [
        r#"{"type": "screen_share_snapshot_part", "request_id": "r1", "index": 4, "seq": 0, "last": true, "data": "AAAA"}"#,
        r#"{"type": "screen_share_snapshot_part", "request_id": "r1", "index": 0, "seq": -1, "last": true, "data": "AAAA"}"#,
        r#"{"type": "screen_share_snapshot_part", "request_id": "r1", "index": 0, "seq": 0, "last": 1, "data": "AAAA"}"#,
        r#"{"type": "screen_share_snapshot_part", "request_id": "r1", "index": 0, "seq": 0, "last": true, "data": 7}"#,
    ] {
        // given
        let r = rig(JOIN).await;
        let requester = connect_requester(&r.h).await;
        requester.ask("r1", "m1").await;
        // when
        r.h.process(bad, Some(&r.owner)).await.unwrap();
        // then
        last_frame_is(&requester, "r1", "bad_part").await;
        assert!(r.h.bridge.pending_snapshots().is_empty());
    }
}

#[tokio::test]
async fn given_parts_over_the_request_volume_when_relayed_then_the_request_fails() {
    // given
    let r = rig(JOIN).await;
    let requester = connect_requester(&r.h).await;
    requester.ask("r1", "m1").await;
    let data = "A".repeat(recog_core::image_parts::PART_BYTES / 3 * 4);
    let parts = recog_core::image_parts::MAX_REQUEST_BYTES / recog_core::image_parts::PART_BYTES;
    // when
    for seq in 0..=parts {
        r.h.process(&part("r1", 0, seq, false, &data), Some(&r.owner)).await.unwrap();
    }
    // then
    last_frame_is(&requester, "r1", "over_limit").await;
}

#[tokio::test]
async fn given_no_frame_for_the_idle_time_when_periodic_runs_then_the_request_times_out() {
    // given
    let r = rig(JOIN).await;
    let requester = connect_requester(&r.h).await;
    requester.ask("r1", "m1").await;
    r.h.clock.advance(SNAPSHOT_IDLE.as_secs_f64() - 1.0);
    r.h.process(&part("r1", 0, 0, false, "AAAA"), Some(&r.owner)).await.unwrap();
    r.h.clock.advance(SNAPSHOT_IDLE.as_secs_f64() - 1.0);
    r.h.bridge.periodic().await;
    assert_eq!(r.h.bridge.pending_snapshots(), ["r1"]);
    // when
    r.h.clock.advance(2.0);
    r.h.bridge.periodic().await;
    // then
    last_frame_is(&requester, "r1", "timeout").await;
}

#[tokio::test]
async fn given_parts_that_keep_coming_when_the_total_time_passes_then_the_request_times_out() {
    // given
    let r = rig(JOIN).await;
    let requester = connect_requester(&r.h).await;
    requester.ask("r1", "m1").await;
    let mut seq = 0;
    while r.h.bridge.pending_snapshots().len() == 1 {
        assert!(seq < 100);
        // when
        r.h.clock.advance(1.0);
        r.h.process(&part("r1", 0, seq, false, "AAAA"), Some(&r.owner)).await.unwrap();
        r.h.bridge.periodic().await;
        seq += 1;
    }
    // then
    assert_eq!(seq, usize::try_from(SNAPSHOT_TOTAL.as_secs()).unwrap() + 1);
    last_frame_is(&requester, "r1", "timeout").await;
}

#[tokio::test]
async fn given_a_pending_request_when_the_owner_leaves_the_meeting_then_it_fails() {
    // given
    let r = rig(JOIN).await;
    let requester = connect_requester(&r.h).await;
    requester.ask("r1", "m1").await;
    // when
    r.h.process(r#"{"type": "meeting_leave"}"#, Some(&r.owner)).await.unwrap();
    // then
    last_frame_is(&requester, "r1", "meeting_ended").await;
    // and a part of the old request is dropped
    r.h.process(&part("r1", 0, 0, true, "AAAA"), Some(&r.owner)).await.unwrap();
    settle().await;
    assert_eq!(requester.frames().len(), 1);
}

#[tokio::test]
async fn given_a_pending_request_when_the_same_room_is_entered_again_then_it_fails() {
    // given: the owner left, the storage reopened the same meeting id on the next join
    let r = rig(JOIN).await;
    let requester = connect_requester(&r.h).await;
    r.h.process(r#"{"type": "meeting_leave"}"#, Some(&r.owner)).await.unwrap();
    r.h.process(JOIN, Some(&r.owner)).await.unwrap();
    requester.ask("r1", "m1").await;
    assert_eq!(r.h.bridge.pending_snapshots(), ["r1"]);
    // when: the room is entered again without a leave (a reload of the call)
    *r.store.join_result.lock().unwrap() = (Some("m1".into()), Some(std::path::PathBuf::from("/meetings/m1-b")));
    r.h.process(JOIN, Some(&r.owner)).await.unwrap();
    // then
    last_frame_is(&requester, "r1", "meeting_changed").await;
}

#[tokio::test]
async fn given_parts_queued_when_the_owner_disconnects_then_the_requester_gets_the_error_after_the_sent_parts() {
    // given
    let r = rig(JOIN).await;
    let requester = connect_requester(&r.h).await;
    requester.ask("r1", "m1").await;
    r.h.process(&part("r1", 0, 0, false, "AAAA"), Some(&r.owner)).await.unwrap();
    // when
    r.h.bridge.disconnect_client(&r.owner).await;
    // then
    last_frame_is(&requester, "r1", "owner_gone").await;
    let types: Vec<_> = requester.frames().iter().map(|f| field(f, "type").as_str().unwrap().to_owned()).collect();
    assert!(types.iter().all(|t| t == "screen_share_snapshot_part" || t == "screen_share_snapshot"));
    assert_eq!(types.last().map(String::as_str), Some("screen_share_snapshot"));
}

#[tokio::test]
async fn given_a_pending_request_when_the_requester_disconnects_then_its_record_goes_and_late_parts_are_dropped() {
    // given
    let r = rig(JOIN).await;
    let requester = connect_requester(&r.h).await;
    requester.ask("r1", "m1").await;
    // when
    requester.fake.close();
    requester.task.await.unwrap();
    // then
    assert!(r.h.bridge.pending_snapshots().is_empty());
    assert!(r.h.logged("[KTalk Bridge] Snapshot requester disconnected"));
    assert_eq!(r.h.bridge.clients_in(Role::Extension), [r.owner.id]);
    assert_eq!(r.h.bridge.meeting_owner(), Some(r.owner.id));
    r.h.process(&part("r1", 0, 0, true, "AAAA"), Some(&r.owner)).await.unwrap();
}

#[tokio::test]
async fn given_an_abandoned_request_when_its_id_is_asked_again_then_refused_as_a_duplicate() {
    // given: the owner may still answer the first request under this id
    let r = rig(JOIN).await;
    let first = connect_requester(&r.h).await;
    first.ask("r1", "m1").await;
    first.fake.close();
    first.task.await.unwrap();
    let second = connect_requester(&r.h).await;
    // when
    second.ask("r1", "m1").await;
    // then
    last_frame_is(&second, "r1", "duplicate").await;
    assert_eq!(r.owner_sink.of_type("screen_share_snapshot_request").len(), 1);
}

#[tokio::test]
async fn given_screens_not_allowed_by_the_settings_when_asked_then_refused_and_the_owner_asked_nothing() {
    for word in ["ai_off", "privacy", "settings_unreadable"] {
        // given
        let r = rig(JOIN).await;
        r.h.policy.set_screens(Err(word));
        let requester = connect_requester(&r.h).await;
        // when
        requester.ask("r1", "m1").await;
        // then
        last_frame_is(&requester, "r1", word).await;
        assert!(r.owner_sink.frames().is_empty());
        assert!(r.h.bridge.pending_snapshots().is_empty());
    }
}

#[tokio::test]
async fn given_a_capable_owner_and_a_refused_second_tab_when_asked_then_the_owner_gets_the_request() {
    // given
    let r = rig(JOIN).await;
    let (second_sink, second) = r.h.add(Role::Extension);
    r.h.process(
        r#"{"type": "meeting_join", "url": "https://test.ktalk.ru/room-2", "platform": "ktalk"}"#,
        Some(&second),
    )
    .await
    .unwrap();
    assert!(second_sink.frames().iter().any(|f| field(f, "reason").as_str() == Some("another_tab_active")));
    let requester = connect_requester(&r.h).await;
    // when
    requester.ask("r1", "m1").await;
    // then
    assert_eq!(r.owner_sink.of_type("screen_share_snapshot_request").len(), 1);
    assert!(second_sink.of_type("screen_share_snapshot_request").is_empty());
}

#[tokio::test]
async fn given_a_capable_owner_gone_and_an_old_extension_owning_when_asked_then_unsupported_at_once() {
    // given
    let r = rig(JOIN).await;
    let (_old_sink, old) = r.h.add(Role::Extension);
    r.h.bridge.disconnect_client(&r.owner).await;
    r.h.process(JOIN_OLD, Some(&old)).await.unwrap();
    assert_eq!(r.h.bridge.meeting_owner(), Some(old.id));
    let requester = connect_requester(&r.h).await;
    // when
    requester.ask("r1", "m1").await;
    // then
    last_frame_is(&requester, "r1", "unsupported").await;
}

/// A sink that takes `delay` for every send.
struct SlowSink {
    delay: Duration,
    sent: Arc<Mutex<Vec<String>>>,
}

impl ClientSink for SlowSink {
    fn send(&self, text: String) -> BoxFuture<Result<(), SendError>> {
        let (delay, sent) = (self.delay, self.sent.clone());
        Box::pin(async move {
            tokio::time::sleep(delay).await;
            sent.lock().unwrap().push(text);
            Ok(())
        })
    }

    fn close(&self, _code: u16, _reason: String) -> BoxFuture<Result<(), SendError>> {
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn given_a_requester_slow_on_every_send_when_twenty_parts_come_then_all_and_the_answer_arrive_in_order() {
    // given
    let r = rig(JOIN).await;
    let sink = Arc::new(SlowSink { delay: Duration::from_millis(50), sent: Arc::new(Mutex::new(Vec::new())) });
    let (fake, connection) = FakeConnection::with_path(RecordingSink::new(), SNAPSHOT_PATH, ADDRESS, None);
    let connection = recog_bridge::Connection { sink: sink.clone(), ..connection };
    let bridge = r.h.bridge.clone();
    let _task = tokio::spawn(async move { bridge.handle_client(connection).await });
    fake.idle().await;
    fake.send_text(r#"{"type": "screen_share_snapshot_request", "request_id": "r1", "meeting_id": "m1"}"#);
    fake.idle().await;
    let data = "A".repeat(recog_core::image_parts::PART_BYTES / 3 * 4);
    // when
    for seq in 0..20 {
        r.h.process(&part("r1", 0, seq, seq == 19, &data), Some(&r.owner)).await.unwrap();
    }
    r.h.process(&answer("r1"), Some(&r.owner)).await.unwrap();
    // then
    for _ in 0..300 {
        if sink.sent.lock().unwrap().len() == 21 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let sent = sink.sent.lock().unwrap().clone();
    assert_eq!(sent.len(), 21);
    for (seq, text) in sent.iter().take(20).enumerate() {
        assert!(text.contains(&format!(r#""seq": {seq}, "#)), "{seq}");
    }
    assert!(sent[20].starts_with(r#"{"type": "screen_share_snapshot", "request_id": "r1", "status": "ok""#));
}

#[tokio::test]
async fn given_a_golden_recorder_when_parts_an_answer_and_a_requester_come_then_none_is_recorded() {
    // given
    let r = rig(JOIN).await;
    let golden = Arc::new(RecordingGolden::default());
    r.h.bridge.set_golden(Some(golden.clone()));
    let (owner_fake, owner_task) = r.h.connect(None).await;
    owner_fake.send_text(JOIN);
    owner_fake.idle().await;
    let requester = connect_requester(&r.h).await;
    requester.ask("r1", "m1").await;
    // when: the answer names the sharers and could carry anything else
    owner_fake.send_text(&part("r1", 0, 0, true, "AAAA"));
    owner_fake.send_text(&answer("r1"));
    owner_fake.idle().await;
    // then
    let events = golden.events.lock().unwrap().clone();
    let types: Vec<String> = events
        .iter()
        .filter_map(|e| e.as_object()?.get("data")?.as_object()?.get("type")?.as_str().map(str::to_owned))
        .collect();
    assert_eq!(types, ["meeting_join"]);
    assert_eq!(events.iter().filter(|e| field(e, "event").as_str() == Some("connect")).count(), 1);
    owner_fake.close();
    owner_task.await.unwrap();
}

#[tokio::test]
async fn given_a_request_id_already_pending_when_asked_again_then_refused_as_duplicate() {
    // given
    let r = rig(JOIN).await;
    let requester = connect_requester(&r.h).await;
    requester.ask("r1", "m1").await;
    // when
    requester.ask("r1", "m1").await;
    // then
    last_frame_is(&requester, "r1", "duplicate").await;
    assert_eq!(r.h.bridge.pending_snapshots(), ["r1"]);
}

#[tokio::test]
async fn given_an_owner_whose_socket_fails_when_asked_then_the_request_fails_at_once() {
    // given
    let r = rig(JOIN).await;
    r.owner_sink.set_mode(recog_bridge::testing::SendMode::Fail("socket gone".into()));
    let requester = connect_requester(&r.h).await;
    // when
    requester.ask("r1", "m1").await;
    // then
    last_frame_is(&requester, "r1", "owner_unreachable").await;
    assert!(r.h.bridge.pending_snapshots().is_empty());
}

#[tokio::test]
async fn given_the_call_owned_by_another_client_when_the_asked_owner_answers_then_the_request_fails() {
    // given
    let r = rig(JOIN).await;
    let (_sink, other) = r.h.add(Role::Extension);
    let requester = connect_requester(&r.h).await;
    requester.ask("r1", "m1").await;
    r.h.bridge.set_meeting_owner(Some(other.id));
    // when
    r.h.process(&part("r1", 0, 0, true, "AAAA"), Some(&r.owner)).await.unwrap();
    // then
    last_frame_is(&requester, "r1", "owner_changed").await;
}

#[tokio::test]
async fn given_an_answer_with_an_unknown_status_when_relayed_then_the_request_fails() {
    // given
    let r = rig(JOIN).await;
    let requester = connect_requester(&r.h).await;
    requester.ask("r1", "m1").await;
    // when
    r.h.process(r#"{"type": "screen_share_snapshot", "request_id": "r1", "status": "maybe"}"#, Some(&r.owner))
        .await
        .unwrap();
    // then
    last_frame_is(&requester, "r1", "bad_answer").await;
}

#[tokio::test]
async fn given_an_error_answer_from_the_owner_when_relayed_then_the_requester_gets_its_reason() {
    // given
    let r = rig(JOIN).await;
    let requester = connect_requester(&r.h).await;
    requester.ask("r1", "m1").await;
    // when
    r.h.process(
        r#"{"type": "screen_share_snapshot", "request_id": "r1", "status": "error", "reason": "capture_failed", "shares": [1, {"name": null, "width": "wide"}]}"#,
        Some(&r.owner),
    )
    .await
    .unwrap();
    // then
    assert!(wait_for(|| requester.frames().len() == 1).await);
    assert_eq!(
        *requester.fake.sink.sent.lock().unwrap(),
        [
            r#"{"type": "screen_share_snapshot", "request_id": "r1", "status": "error", "reason": "capture_failed", "shares": [{"name": null}]}"#
        ]
    );
}
