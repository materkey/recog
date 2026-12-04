//! Images pasted into the Copilot chat through the bridge
//! (docs/plans/2026-12-04-screen-share-snapshot.md, B1): the parts of a question go to
//! every Copilot channel ahead of the question, rebuilt from their checked fields; the
//! question and its echo carry the number of images, never their pixels; a part with
//! the Copilot off, from a client that is not a chat page, malformed, past the volume,
//! or left behind by its sender goes nowhere.

mod common;

use std::sync::Arc;

use common::{Harness, field, settle, wait_for};
use recog_bridge::chat_images::CHAT_PARTS_IDLE;
use recog_bridge::testing::{FakeStore, RecordingGolden, RecordingSink, SendMode};
use recog_bridge::{Client, Role};
use recog_core::image_parts::{MAX_REQUEST_BYTES, PART_BYTES};
use recog_core::pyjson::Value;

const JOIN: &str =
    r#"{"type": "meeting_join", "url": "https://test.ktalk.ru/room-1", "title": "Weekly", "platform": "ktalk"}"#;

fn part(request_id: &str, index: usize, seq: usize, last: bool, data: &str) -> String {
    format!(
        r#"{{"type": "copilot_chat_image_part", "request_id": "{request_id}", "index": {index}, "seq": {seq}, "last": {last}, "data": "{data}"}}"#
    )
}

fn chat(request_id: &str, text: &str, image_count: &str) -> String {
    format!(
        r#"{{"type": "copilot_chat_message", "request_id": "{request_id}", "text": "{text}", "image_count": {image_count}, "created_at": 1700000000000.0}}"#
    )
}

fn types(sink: &RecordingSink) -> Vec<String> {
    sink.frames().iter().map(|f| field(f, "type").as_str().unwrap_or_default().to_owned()).collect()
}

/// A channel, a subscriber tab and the extension that asks.
struct Rig {
    h: Harness,
    channel: Arc<RecordingSink>,
    subscriber: Arc<RecordingSink>,
    extension_sink: Arc<RecordingSink>,
    extension: Arc<Client>,
}

fn rig() -> Rig {
    let h = Harness::new();
    let (channel, _c) = h.add(Role::Channel);
    let (subscriber, _s) = h.add(Role::Subscriber);
    let (extension_sink, extension) = h.add(Role::Extension);
    Rig { h, channel, subscriber, extension_sink, extension }
}

#[tokio::test]
async fn given_parts_then_a_question_when_relayed_then_the_channel_gets_the_parts_first_and_the_count() {
    // given
    let r = rig();
    // when
    r.h.process(&part("q1", 0, 0, false, "AAAA"), Some(&r.extension)).await.unwrap();
    r.h.process(&part("q1", 0, 1, true, "BBBB"), Some(&r.extension)).await.unwrap();
    r.h.process(&part("q1", 1, 0, true, "CCCC"), Some(&r.extension)).await.unwrap();
    r.h.process(&chat("q1", "что на слайде?", "2"), Some(&r.extension)).await.unwrap();
    // then
    assert!(wait_for(|| r.channel.frames().len() == 4).await, "{:?}", r.channel.frames());
    let sent = r.channel.sent.lock().unwrap().clone();
    assert_eq!(
        sent[..3],
        [
            r#"{"type": "copilot_chat_image_part", "request_id": "q1", "index": 0, "seq": 0, "last": false, "data": "AAAA"}"#,
            r#"{"type": "copilot_chat_image_part", "request_id": "q1", "index": 0, "seq": 1, "last": true, "data": "BBBB"}"#,
            r#"{"type": "copilot_chat_image_part", "request_id": "q1", "index": 1, "seq": 0, "last": true, "data": "CCCC"}"#,
        ]
    );
    let question = &r.channel.frames()[3];
    assert_eq!(field(question, "type").as_str(), Some("copilot_user_message"));
    assert_eq!(field(question, "text").as_str(), Some("что на слайде?"));
    assert_eq!(field(question, "image_count"), &Value::Int(2));
    let echo = &r.subscriber.frames()[0];
    assert_eq!(field(echo, "type").as_str(), Some("copilot_chat_echo"));
    assert_eq!(field(echo, "image_count"), &Value::Int(2));
    assert!(!r.subscriber.sent.lock().unwrap()[0].contains("AAAA"));
    assert!(r.h.bridge.pending_chat_images().is_empty());
}

#[tokio::test]
async fn given_a_question_of_images_only_when_relayed_then_forwarded_with_empty_text() {
    // given
    let r = rig();
    r.h.process(&part("q1", 0, 0, true, "AAAA"), Some(&r.extension)).await.unwrap();
    // when
    r.h.process(&chat("q1", "", "1"), Some(&r.extension)).await.unwrap();
    // then
    assert!(wait_for(|| r.channel.frames().len() == 2).await, "{:?}", r.channel.frames());
    let question = &r.channel.frames()[1];
    assert_eq!(field(question, "text").as_str(), Some(""));
    assert_eq!(field(question, "image_count"), &Value::Int(1));
}

#[tokio::test]
async fn given_an_empty_question_without_a_valid_count_when_relayed_then_ignored() {
    for count in ["null", "0", "5", r#""1""#, "1.0", "true"] {
        // given
        let r = rig();
        // when
        r.h.process(&chat("q1", "", count), Some(&r.extension)).await.unwrap();
        settle().await;
        // then
        assert!(r.channel.frames().is_empty(), "{count}");
        assert!(r.subscriber.frames().is_empty(), "{count}");
    }
}

#[tokio::test]
async fn given_a_text_question_with_a_count_out_of_range_when_relayed_then_forwarded_without_a_count() {
    // given
    let r = rig();
    // when
    r.h.process(&chat("q1", "вопрос", "7"), Some(&r.extension)).await.unwrap();
    // then
    let frames = r.channel.frames();
    assert_eq!(frames.len(), 1);
    assert!(frames[0].as_object().unwrap().get("image_count").is_none());
    assert!(r.subscriber.frames()[0].as_object().unwrap().get("image_count").is_none());
}

#[tokio::test]
async fn given_the_copilot_off_when_parts_come_then_dropped_without_a_word() {
    // given
    let r = rig();
    r.h.policy.set_enabled(false);
    let (_sink, settings_tab) = r.h.add(Role::Subscriber);
    r.h.process(r#"{"type": "ai_settings_refresh"}"#, Some(&settings_tab)).await.unwrap();
    settle().await;
    r.channel.clear();
    r.extension_sink.clear();
    // when
    r.h.process(&part("q1", 0, 0, true, "AAAA"), Some(&r.extension)).await.unwrap();
    settle().await;
    // then
    assert!(r.channel.frames().is_empty(), "{:?}", r.channel.frames());
    assert!(r.extension_sink.frames().is_empty());
    assert!(r.h.bridge.pending_chat_images().is_empty());
}

#[tokio::test]
async fn given_a_part_from_a_channel_or_a_supervisor_when_relayed_then_ignored() {
    for role in [Role::Channel, Role::Supervisor] {
        // given
        let r = rig();
        let (_sink, sender) = r.h.add(role);
        // when
        r.h.process(&part("q1", 0, 0, true, "AAAA"), Some(&sender)).await.unwrap();
        settle().await;
        // then
        assert!(r.channel.frames().is_empty());
        assert!(r.h.bridge.pending_chat_images().is_empty());
    }
}

#[tokio::test]
async fn given_a_part_from_a_subscriber_when_relayed_then_the_channel_gets_it() {
    // given
    let r = rig();
    let (_sink, tab) = r.h.add(Role::Subscriber);
    // when
    r.h.process(&part("q1", 0, 0, true, "AAAA"), Some(&tab)).await.unwrap();
    // then
    assert!(wait_for(|| r.channel.frames().len() == 1).await);
    assert_eq!(r.h.bridge.pending_chat_images(), ["q1"]);
}

#[tokio::test]
async fn given_a_malformed_part_when_relayed_then_the_request_goes_no_further() {
    for bad in [
        part("q1", 4, 0, true, "AAAA"),
        part("q1", 0, 0, true, "AAAA").replace("\"seq\": 0", "\"seq\": -1"),
        part("q1", 0, 0, true, "AAAA").replace("\"last\": true", "\"last\": 1"),
        part("q1", 0, 0, true, "AAAA").replace("\"AAAA\"", "7"),
    ] {
        // given
        let r = rig();
        r.h.process(&part("q1", 0, 0, false, "AAAA"), Some(&r.extension)).await.unwrap();
        // when
        r.h.process(&bad, Some(&r.extension)).await.unwrap();
        r.h.process(&part("q1", 0, 1, true, "BBBB"), Some(&r.extension)).await.unwrap();
        settle().await;
        // then
        assert!(!r.channel.sent.lock().unwrap().iter().any(|f| f.contains("BBBB")), "{bad}");
        assert!(r.h.bridge.pending_chat_images().is_empty(), "{bad}");
    }
}

#[tokio::test]
async fn given_a_complete_image_then_a_bad_part_when_asked_then_the_sender_gets_an_error() {
    let r = rig();
    r.h.process(&part("q1", 0, 0, true, "AAAA"), Some(&r.extension)).await.unwrap();
    r.h.process(&part("q1", 0, 1, true, "BBBB"), Some(&r.extension)).await.unwrap();

    r.h.process(&chat("q1", "слайд?", "1"), Some(&r.extension)).await.unwrap();
    settle().await;

    assert_images_lost(&r, &r.extension_sink);
    assert!(r.subscriber.of_type("copilot_chat_echo").is_empty());
}

#[tokio::test]
async fn given_parts_past_the_request_volume_when_relayed_then_the_request_goes_no_further() {
    // given
    let r = rig();
    let data = "A".repeat(PART_BYTES / 3 * 4);
    // when
    for seq in 0..=MAX_REQUEST_BYTES / PART_BYTES {
        r.h.process(&part("q1", 0, seq, false, &data), Some(&r.extension)).await.unwrap();
    }
    // then
    assert!(r.h.bridge.pending_chat_images().is_empty());
    assert!(r.h.logged("[KTalk Bridge] Chat images q1 dropped: over_limit"), "{:?}", r.h.logs());
}

#[tokio::test]
async fn given_eight_questions_with_parts_when_a_ninth_starts_then_the_oldest_makes_room() {
    // given
    let r = rig();
    for n in 1..=8 {
        r.h.process(&part(&format!("q{n}"), 0, 0, false, "AAAA"), Some(&r.extension)).await.unwrap();
    }
    // when
    r.h.process(&part("q9", 0, 0, false, "AAAA"), Some(&r.extension)).await.unwrap();
    // then
    let pending = r.h.bridge.pending_chat_images();
    assert_eq!(pending.len(), 8);
    assert!(!pending.contains(&"q1".to_owned()));
    assert!(pending.contains(&"q9".to_owned()));
    assert!(r.h.logged("[KTalk Bridge] Chat images q1 dropped: busy"), "{:?}", r.h.logs());
}

#[tokio::test]
async fn given_a_question_from_another_client_under_the_id_of_pending_parts_when_relayed_then_ignored() {
    // given: the channel would give that question the parts of its id
    let r = rig();
    let (_other_sink, other) = r.h.add(Role::Extension);
    r.h.process(&part("q1", 0, 0, true, "AAAA"), Some(&r.extension)).await.unwrap();
    // when
    r.h.process(&chat("q1", "чужой вопрос", "1"), Some(&other)).await.unwrap();
    settle().await;
    // then
    assert_eq!(types(&r.channel), ["copilot_chat_image_part"]);
    assert_eq!(r.h.bridge.pending_chat_images(), ["q1"]);
    assert!(r.h.logged("[KTalk Bridge] copilot_chat_message under another client's request_id — ignored"));
}

#[tokio::test]
async fn given_a_question_still_waiting_for_its_reply_when_its_id_comes_again_then_ignored() {
    // given
    let r = rig();
    let (_other_sink, other) = r.h.add(Role::Extension);
    r.h.process(&part("q1", 0, 0, true, "AAAA"), Some(&r.extension)).await.unwrap();
    r.h.process(&chat("q1", "что на слайде?", "1"), Some(&r.extension)).await.unwrap();
    assert!(wait_for(|| r.channel.frames().len() == 2).await);
    // when
    r.h.process(&chat("q1", "чужой вопрос", "0"), Some(&other)).await.unwrap();
    settle().await;
    // then
    assert_eq!(types(&r.channel), ["copilot_chat_image_part", "copilot_user_message"]);
    assert!(r.h.logged("[KTalk Bridge] copilot_chat_message with a request_id already waiting — ignored"));
}

#[tokio::test]
async fn given_a_question_that_took_its_parts_when_more_parts_of_its_id_come_then_they_go_nowhere() {
    // given
    let r = rig();
    r.h.process(&part("q1", 0, 0, true, "AAAA"), Some(&r.extension)).await.unwrap();
    r.h.process(&chat("q1", "что на слайде?", "1"), Some(&r.extension)).await.unwrap();
    assert!(wait_for(|| r.channel.frames().len() == 2).await);
    // when
    r.h.process(&part("q1", 1, 0, true, "BBBB"), Some(&r.extension)).await.unwrap();
    settle().await;
    // then
    assert_eq!(types(&r.channel), ["copilot_chat_image_part", "copilot_user_message"]);
    assert!(r.h.bridge.pending_chat_images().is_empty());
}

#[tokio::test]
async fn given_parts_on_their_way_when_a_meeting_starts_then_they_go_no_further() {
    // given: a question being pasted in the web panel
    let r = rig();
    r.h.bridge.set_meeting_storage(FakeStore::with_source("orphan"));
    let (_tab_sink, tab) = r.h.add(Role::Subscriber);
    r.h.process(&part("q1", 0, 0, false, "AAAA"), Some(&tab)).await.unwrap();
    assert!(wait_for(|| r.channel.frames().len() == 1).await);
    // when
    r.h.process(JOIN, Some(&r.extension)).await.unwrap();
    r.h.process(&part("q1", 0, 1, true, "BBBB"), Some(&tab)).await.unwrap();
    settle().await;
    // then
    assert!(r.h.bridge.pending_chat_images().is_empty());
    let parts: Vec<String> = r
        .channel
        .frames()
        .iter()
        .filter(|f| field(f, "type").as_str() == Some("copilot_chat_image_part"))
        .map(|f| field(f, "data").as_str().unwrap().to_owned())
        .collect();
    assert_eq!(parts, ["AAAA"]);
    assert!(r.h.logged("[KTalk Bridge] Chat images q1 dropped: meeting_changed"));
}

#[tokio::test]
async fn given_a_question_begun_before_a_meeting_starts_when_it_comes_then_refused_to_its_sender_and_not_forwarded() {
    // given: its text, title and transcript excerpt belong to the meeting before
    let r = rig();
    r.h.bridge.set_meeting_storage(FakeStore::with_source("orphan"));
    let (tab_sink, tab) = r.h.add(Role::Subscriber);
    r.h.process(&part("q1", 0, 0, true, "AAAA"), Some(&tab)).await.unwrap();
    assert!(wait_for(|| r.channel.frames().len() == 1).await);
    r.h.process(JOIN, Some(&r.extension)).await.unwrap();
    // when
    r.h.process(&chat("q1", "что на слайде?", "1"), Some(&tab)).await.unwrap();
    settle().await;
    // then
    assert!(!types(&r.channel).iter().any(|t| t == "copilot_user_message"));
    let refusal = tab_sink
        .of_type("copilot_status")
        .into_iter()
        .find(|f| field(f, "request_id").as_str() == Some("q1"))
        .expect("a refusal to the sender");
    assert_eq!(field(&refusal, "status"), &Value::from("error"));
    assert!(field(&refusal, "message").as_str().unwrap().contains("встреча сменилась"), "{refusal:?}");
}

/// A channel that reads slowly: every send waits for the returned gate.
fn slow_channel(h: &Harness) -> (Arc<RecordingSink>, Arc<tokio::sync::Semaphore>) {
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let (channel, _c) = h.add(Role::Channel);
    channel.set_mode(SendMode::Held(gate.clone()));
    (channel, gate)
}

/// Opens the gate a little later, while the caller waits on a send it holds.
fn open_later(gate: &Arc<tokio::sync::Semaphore>) {
    let gate = gate.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        gate.add_permits(1000);
    });
}

#[tokio::test]
async fn given_a_question_queued_behind_its_parts_when_a_meeting_starts_then_it_never_reaches_the_channel() {
    // given
    let h = Harness::new();
    h.bridge.set_meeting_storage(FakeStore::with_source("orphan"));
    let (channel, gate) = slow_channel(&h);
    let (_extension_sink, extension) = h.add(Role::Extension);
    let (_tab_sink, tab) = h.add(Role::Subscriber);
    h.process(&part("q1", 0, 0, true, "AAAA"), Some(&tab)).await.unwrap();
    h.process(&chat("q1", "что на слайде?", "1"), Some(&tab)).await.unwrap();
    settle().await;
    // when
    open_later(&gate);
    h.process(JOIN, Some(&extension)).await.unwrap();
    settle().await;
    // then
    assert!(types(&channel).contains(&"copilot_chat_image_part".to_owned()));
    assert!(!types(&channel).iter().any(|t| t == "copilot_user_message"), "{:?}", types(&channel));
}

/// The refusal its sender got for `request_id`, if any.
fn refusal(sink: &RecordingSink, request_id: &str) -> Option<Value> {
    sink.of_type("copilot_status")
        .into_iter()
        .find(|f| field(f, "request_id").as_str() == Some(request_id) && field(f, "status").as_str() == Some("error"))
}

#[tokio::test]
async fn given_a_question_whose_meeting_ended_and_its_room_reopened_when_it_comes_then_refused_to_its_sender() {
    // given: the reopened room keeps the meeting id, but its images went nowhere
    let r = rig();
    r.h.bridge.set_meeting_storage(FakeStore::with_source("orphan"));
    let (tab_sink, tab) = r.h.add(Role::Subscriber);
    r.h.process(JOIN, Some(&r.extension)).await.unwrap();
    r.h.process(&part("q1", 0, 0, true, "AAAA"), Some(&tab)).await.unwrap();
    assert!(wait_for(|| types(&r.channel).contains(&"copilot_chat_image_part".to_owned())).await);
    r.h.process(r#"{"type": "meeting_leave"}"#, Some(&r.extension)).await.unwrap();
    r.h.process(JOIN, Some(&r.extension)).await.unwrap();
    // when
    r.h.process(&chat("q1", "что на слайде?", "1"), Some(&tab)).await.unwrap();
    settle().await;
    // then
    assert!(!types(&r.channel).iter().any(|t| t == "copilot_user_message"), "{:?}", types(&r.channel));
    let refusal = refusal(&tab_sink, "q1").expect("a refusal to the sender");
    assert!(field(&refusal, "message").as_str().unwrap().contains("встреча сменилась"), "{refusal:?}");
}

#[tokio::test]
async fn given_a_question_queued_behind_its_parts_when_a_meeting_starts_then_its_sender_told_and_nothing_left_waiting()
{
    // given: the sender already has the echo, so only an error ends its wait
    let h = Harness::new();
    h.bridge.set_meeting_storage(FakeStore::with_source("orphan"));
    let (_channel, gate) = slow_channel(&h);
    let (_extension_sink, extension) = h.add(Role::Extension);
    let (tab_sink, tab) = h.add(Role::Subscriber);
    h.process(&part("q1", 0, 0, true, "AAAA"), Some(&tab)).await.unwrap();
    h.process(&chat("q1", "что на слайде?", "1"), Some(&tab)).await.unwrap();
    settle().await;
    assert_eq!(tab_sink.of_type("copilot_chat_echo").len(), 1);
    // when
    open_later(&gate);
    h.process(JOIN, Some(&extension)).await.unwrap();
    // then
    assert!(wait_for(|| refusal(&tab_sink, "q1").is_some()).await, "{:?}", tab_sink.frames());
    let message = refusal(&tab_sink, "q1").unwrap();
    assert!(field(&message, "message").as_str().unwrap().contains("встреча сменилась"), "{message:?}");
    assert!(!h.bridge.pending_requests().iter().any(|(id, _)| id == "q1"), "{:?}", h.bridge.pending_requests());
}

#[tokio::test]
async fn given_a_question_delivered_before_a_meeting_starts_when_it_starts_then_its_sender_not_told() {
    // given
    let h = Harness::new();
    h.bridge.set_meeting_storage(FakeStore::with_source("orphan"));
    let (channel, _c) = h.add(Role::Channel);
    let (_extension_sink, extension) = h.add(Role::Extension);
    let (tab_sink, tab) = h.add(Role::Subscriber);
    h.process(&part("q1", 0, 0, true, "AAAA"), Some(&tab)).await.unwrap();
    h.process(&chat("q1", "что на слайде?", "1"), Some(&tab)).await.unwrap();
    assert!(wait_for(|| types(&channel).iter().any(|t| t == "copilot_user_message")).await);
    // when
    h.process(JOIN, Some(&extension)).await.unwrap();
    settle().await;
    // then
    assert!(refusal(&tab_sink, "q1").is_none(), "{:?}", tab_sink.frames());
}

#[tokio::test]
async fn given_a_question_queued_behind_its_parts_and_its_sender_gone_when_a_meeting_starts_then_it_never_reaches_the_channel()
 {
    // given
    let h = Harness::new();
    h.bridge.set_meeting_storage(FakeStore::with_source("orphan"));
    let (channel, gate) = slow_channel(&h);
    let (_extension_sink, extension) = h.add(Role::Extension);
    let (_tab_sink, tab) = h.add(Role::Subscriber);
    h.process(&part("q1", 0, 0, true, "AAAA"), Some(&tab)).await.unwrap();
    h.process(&chat("q1", "что на слайде?", "1"), Some(&tab)).await.unwrap();
    settle().await;
    h.bridge.disconnect_client(&tab).await;
    // when
    open_later(&gate);
    h.process(JOIN, Some(&extension)).await.unwrap();
    settle().await;
    // then
    assert!(!types(&channel).iter().any(|t| t == "copilot_user_message"), "{:?}", types(&channel));
}

#[tokio::test]
async fn given_a_question_naming_images_none_of_which_came_when_it_comes_then_refused_to_its_sender() {
    // given: its parts were lost on the way (a link down, the idle time)
    let r = rig();
    let (tab_sink, tab) = r.h.add(Role::Subscriber);
    // when
    r.h.process(&chat("q1", "что на слайде?", "1"), Some(&tab)).await.unwrap();
    settle().await;
    // then
    assert!(r.channel.frames().is_empty(), "{:?}", r.channel.frames());
    let refusal = refusal(&tab_sink, "q1").expect("a refusal to the sender");
    assert!(field(&refusal, "message").as_str().unwrap().contains("Картинки не дошли"), "{refusal:?}");
    assert!(r.h.bridge.pending_requests().is_empty());
}

/// The question was refused to its sender as one whose images did not all come, and
/// no channel got it.
fn assert_images_lost(r: &Rig, tab_sink: &RecordingSink) {
    assert!(!types(&r.channel).iter().any(|t| t == "copilot_user_message"), "{:?}", types(&r.channel));
    let refusal = refusal(tab_sink, "q1").expect("a refusal to the sender");
    assert!(field(&refusal, "message").as_str().unwrap().contains("Картинки не дошли"), "{refusal:?}");
    assert!(!r.h.bridge.pending_requests().iter().any(|(id, _)| id == "q1"), "{:?}", r.h.bridge.pending_requests());
}

#[tokio::test]
async fn given_a_question_whose_first_part_was_lost_when_it_comes_then_refused_to_its_sender() {
    // given: the web server dropped the first part while its link was down
    let r = rig();
    let (tab_sink, tab) = r.h.add(Role::Subscriber);
    r.h.process(&part("q1", 0, 1, true, "BBBB"), Some(&tab)).await.unwrap();
    // when
    r.h.process(&chat("q1", "что на слайде?", "1"), Some(&tab)).await.unwrap();
    settle().await;
    // then
    assert_images_lost(&r, &tab_sink);
}

#[tokio::test]
async fn given_a_question_whose_last_image_was_lost_when_it_comes_then_refused_to_its_sender() {
    // given
    let r = rig();
    let (tab_sink, tab) = r.h.add(Role::Subscriber);
    r.h.process(&part("q1", 0, 0, true, "AAAA"), Some(&tab)).await.unwrap();
    // when
    r.h.process(&chat("q1", "что на слайдах?", "2"), Some(&tab)).await.unwrap();
    settle().await;
    // then
    assert_images_lost(&r, &tab_sink);
}

#[tokio::test]
async fn given_an_upload_resumed_after_a_meeting_change_and_the_idle_time_when_its_question_comes_then_refused() {
    // given: its first image went in the meeting before, its record expired since
    let r = rig();
    let store = FakeStore::with_source("orphan");
    r.h.bridge.set_meeting_storage(store.clone());
    let (tab_sink, tab) = r.h.add(Role::Subscriber);
    r.h.process(JOIN, Some(&r.extension)).await.unwrap();
    r.h.process(&part("q1", 0, 0, true, "AAAA"), Some(&tab)).await.unwrap();
    assert!(wait_for(|| types(&r.channel).contains(&"copilot_chat_image_part".to_owned())).await);
    *store.join_result.lock().unwrap() = (Some("m2".into()), Some("/meetings/m2".into()));
    r.h.process(&JOIN.replace("room-1", "room-2"), Some(&r.extension)).await.unwrap();
    r.h.clock.advance(CHAT_PARTS_IDLE.as_secs_f64() + 1.0);
    r.h.bridge.periodic().await;
    r.h.process(&part("q1", 1, 0, true, "BBBB"), Some(&tab)).await.unwrap();
    // when
    r.h.process(&chat("q1", "что на слайдах?", "2"), Some(&tab)).await.unwrap();
    settle().await;
    // then
    assert_images_lost(&r, &tab_sink);
}

#[tokio::test]
async fn given_a_question_one_channel_failed_to_take_and_another_still_held_when_a_meeting_starts_then_its_sender_told()
{
    // given: neither channel has the question
    let h = Harness::new();
    h.bridge.set_meeting_storage(FakeStore::with_source("orphan"));
    let (failing, failing_client) = h.add(Role::Channel);
    let (held, gate) = slow_channel(&h);
    let (_extension_sink, extension) = h.add(Role::Extension);
    let (tab_sink, tab) = h.add(Role::Subscriber);
    h.process(&part("q1", 0, 0, true, "AAAA"), Some(&tab)).await.unwrap();
    assert!(wait_for(|| types(&failing).contains(&"copilot_chat_image_part".to_owned())).await);
    failing.set_mode(SendMode::Fail("peer closed".into()));
    h.process(&chat("q1", "что на слайде?", "1"), Some(&tab)).await.unwrap();
    settle().await;
    h.bridge.disconnect_client(&failing_client).await;
    // when
    open_later(&gate);
    h.process(JOIN, Some(&extension)).await.unwrap();
    // then
    assert!(wait_for(|| refusal(&tab_sink, "q1").is_some()).await, "{:?}", tab_sink.frames());
    assert!(!types(&held).iter().any(|t| t == "copilot_user_message"), "{:?}", types(&held));
    assert!(!h.bridge.pending_requests().iter().any(|(id, _)| id == "q1"), "{:?}", h.bridge.pending_requests());
}

#[tokio::test]
async fn given_a_question_queued_behind_its_parts_when_the_copilot_is_switched_off_then_it_never_reaches_the_channel() {
    // given
    let h = Harness::new();
    let (channel, gate) = slow_channel(&h);
    let (_tab_sink, tab) = h.add(Role::Subscriber);
    h.process(&part("q1", 0, 0, true, "AAAA"), Some(&tab)).await.unwrap();
    h.process(&chat("q1", "что на слайде?", "1"), Some(&tab)).await.unwrap();
    settle().await;
    // when
    h.policy.set_enabled(false);
    open_later(&gate);
    h.process(r#"{"type": "ai_settings_refresh"}"#, Some(&tab)).await.unwrap();
    settle().await;
    // then
    assert!(!types(&channel).iter().any(|t| t == "copilot_user_message"), "{:?}", types(&channel));
}

/// A question being written to one channel (in `mode` once its parts went) and still
/// queued for a slow one when a meeting starts, both writes let go just after; the
/// sender's sink.
async fn question_in_flight_at_a_meeting_start(
    h: &Harness,
    mode: fn(Arc<tokio::sync::Semaphore>) -> SendMode,
) -> Arc<RecordingSink> {
    h.bridge.set_meeting_storage(FakeStore::with_source("orphan"));
    let (writing, _w) = h.add(Role::Channel);
    let (_held, held_gate) = slow_channel(h);
    let (_extension_sink, extension) = h.add(Role::Extension);
    let (tab_sink, tab) = h.add(Role::Subscriber);
    h.process(&part("q1", 0, 0, true, "AAAA"), Some(&tab)).await.unwrap();
    assert!(wait_for(|| types(&writing).contains(&"copilot_chat_image_part".to_owned())).await);
    let writing_gate = Arc::new(tokio::sync::Semaphore::new(0));
    writing.set_mode(mode(writing_gate.clone()));
    h.process(&chat("q1", "что на слайде?", "1"), Some(&tab)).await.unwrap();
    settle().await;
    open_later(&held_gate);
    open_later(&writing_gate);
    h.process(JOIN, Some(&extension)).await.unwrap();
    settle().await;
    h.bridge.periodic().await;
    tab_sink
}

#[tokio::test]
async fn given_a_question_being_written_when_a_meeting_starts_and_that_write_fails_then_its_sender_told() {
    // given
    let h = Harness::new();
    // when
    let tab_sink = question_in_flight_at_a_meeting_start(&h, SendMode::HeldThenFail).await;
    // then
    assert!(wait_for(|| refusal(&tab_sink, "q1").is_some()).await, "{:?}", tab_sink.frames());
    assert!(!h.bridge.pending_requests().iter().any(|(id, _)| id == "q1"), "{:?}", h.bridge.pending_requests());
    assert!(h.bridge.queued_chat_questions().is_empty());
}

#[tokio::test]
async fn given_a_question_being_written_when_a_meeting_starts_and_that_write_succeeds_then_its_sender_not_told() {
    // given
    let h = Harness::new();
    // when
    let tab_sink = question_in_flight_at_a_meeting_start(&h, SendMode::Held).await;
    settle().await;
    // then
    assert!(refusal(&tab_sink, "q1").is_none(), "{:?}", tab_sink.frames());
    assert!(h.bridge.queued_chat_questions().is_empty());
}

/// The sender was told and nothing waits for `q1` any more.
fn assert_told_and_let_go(h: &Harness, tab_sink: &RecordingSink) -> Value {
    assert!(!h.bridge.pending_requests().iter().any(|(id, _)| id == "q1"), "{:?}", h.bridge.pending_requests());
    assert!(h.bridge.queued_chat_questions().is_empty(), "{:?}", h.bridge.queued_chat_questions());
    refusal(tab_sink, "q1").expect("a refusal to the sender")
}

#[tokio::test]
async fn given_a_question_being_written_when_periodic_runs_and_then_a_meeting_starts_and_that_write_fails_then_its_sender_told()
 {
    // given: periodic runs while its only copy is being written
    let h = Harness::new();
    h.bridge.set_meeting_storage(FakeStore::with_source("orphan"));
    let (writing, _w) = h.add(Role::Channel);
    let (_extension_sink, extension) = h.add(Role::Extension);
    let (tab_sink, tab) = h.add(Role::Subscriber);
    h.process(&part("q1", 0, 0, true, "AAAA"), Some(&tab)).await.unwrap();
    assert!(wait_for(|| types(&writing).contains(&"copilot_chat_image_part".to_owned())).await);
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    writing.set_mode(SendMode::HeldThenFail(gate.clone()));
    h.process(&chat("q1", "что на слайде?", "1"), Some(&tab)).await.unwrap();
    settle().await;
    h.bridge.periodic().await;
    // when
    h.process(JOIN, Some(&extension)).await.unwrap();
    gate.add_permits(1000);
    settle().await;
    h.bridge.periodic().await;
    // then
    assert!(wait_for(|| refusal(&tab_sink, "q1").is_some()).await, "{:?}", tab_sink.frames());
    assert_told_and_let_go(&h, &tab_sink);
}

#[tokio::test]
async fn given_a_question_a_late_channel_failed_to_take_directly_when_a_meeting_starts_then_its_sender_told() {
    // given: a channel that came after the parts failed to take it, the other still holds it
    let h = Harness::new();
    h.bridge.set_meeting_storage(FakeStore::with_source("orphan"));
    let (held, gate) = slow_channel(&h);
    let (_extension_sink, extension) = h.add(Role::Extension);
    let (tab_sink, tab) = h.add(Role::Subscriber);
    h.process(&part("q1", 0, 0, true, "AAAA"), Some(&tab)).await.unwrap();
    let (late, _l) = h.add(Role::Channel);
    late.set_mode(SendMode::Fail("peer closed".into()));
    h.process(&chat("q1", "что на слайде?", "1"), Some(&tab)).await.unwrap();
    settle().await;
    // when
    open_later(&gate);
    h.process(JOIN, Some(&extension)).await.unwrap();
    settle().await;
    h.bridge.periodic().await;
    // then
    assert!(wait_for(|| refusal(&tab_sink, "q1").is_some()).await, "{:?}", tab_sink.frames());
    assert!(!types(&held).iter().any(|t| t == "copilot_user_message"), "{:?}", types(&held));
    assert_told_and_let_go(&h, &tab_sink);
}

#[tokio::test]
async fn given_a_question_whose_parts_channel_left_and_whose_direct_write_failed_when_periodic_runs_then_its_sender_told()
 {
    // given: the channel that took its parts left before it, and the one that joined after them failed to take it
    let h = Harness::new();
    let (with_parts, with_parts_client) = h.add(Role::Channel);
    let (tab_sink, tab) = h.add(Role::Subscriber);
    h.process(&part("q1", 0, 0, true, "AAAA"), Some(&tab)).await.unwrap();
    assert!(wait_for(|| types(&with_parts).contains(&"copilot_chat_image_part".to_owned())).await);
    let (late, _l) = h.add(Role::Channel);
    late.set_mode(SendMode::Fail("peer closed".into()));
    h.bridge.disconnect_client(&with_parts_client).await;
    h.process(&chat("q1", "что на слайде?", "1"), Some(&tab)).await.unwrap();
    settle().await;
    // when
    h.bridge.periodic().await;
    // then
    assert!(wait_for(|| refusal(&tab_sink, "q1").is_some()).await, "{:?}", tab_sink.frames());
    assert_told_and_let_go(&h, &tab_sink);
}

#[tokio::test]
async fn given_a_question_every_channel_failed_to_take_when_periodic_runs_then_its_sender_told() {
    // given
    let h = Harness::new();
    let (failing, _f) = h.add(Role::Channel);
    let (tab_sink, tab) = h.add(Role::Subscriber);
    h.process(&part("q1", 0, 0, true, "AAAA"), Some(&tab)).await.unwrap();
    assert!(wait_for(|| types(&failing).contains(&"copilot_chat_image_part".to_owned())).await);
    failing.set_mode(SendMode::Fail("peer closed".into()));
    h.process(&chat("q1", "что на слайде?", "1"), Some(&tab)).await.unwrap();
    settle().await;
    // when
    h.bridge.periodic().await;
    // then
    assert!(wait_for(|| refusal(&tab_sink, "q1").is_some()).await, "{:?}", tab_sink.frames());
    let refused = assert_told_and_let_go(&h, &tab_sink);
    assert!(field(&refused, "message").as_str().unwrap().contains("не дошёл"), "{refused:?}");
}

#[tokio::test]
async fn given_a_question_queued_behind_its_parts_when_its_channel_takes_it_then_periodic_lets_it_go() {
    // given
    let h = Harness::new();
    let (channel, gate) = slow_channel(&h);
    let (_tab_sink, tab) = h.add(Role::Subscriber);
    h.process(&part("q1", 0, 0, true, "AAAA"), Some(&tab)).await.unwrap();
    h.process(&chat("q1", "что на слайде?", "1"), Some(&tab)).await.unwrap();
    settle().await;
    h.bridge.periodic().await;
    assert_eq!(h.bridge.queued_chat_questions(), ["q1"]);
    // when
    gate.add_permits(1000);
    assert!(wait_for(|| types(&channel).iter().any(|t| t == "copilot_user_message")).await);
    h.bridge.periodic().await;
    // then
    assert!(h.bridge.queued_chat_questions().is_empty());
}

#[tokio::test]
async fn given_a_question_queued_behind_its_parts_when_its_sender_leaves_then_it_still_reaches_the_channel() {
    // given
    let h = Harness::new();
    let (channel, gate) = slow_channel(&h);
    let (_tab_sink, tab) = h.add(Role::Subscriber);
    h.process(&part("q1", 0, 0, true, "AAAA"), Some(&tab)).await.unwrap();
    h.process(&chat("q1", "что на слайде?", "1"), Some(&tab)).await.unwrap();
    settle().await;
    // when
    h.bridge.disconnect_client(&tab).await;
    gate.add_permits(1000);
    // then
    assert!(wait_for(|| types(&channel).iter().any(|t| t == "copilot_user_message")).await);
}

#[tokio::test]
async fn given_a_browser_page_saying_it_is_a_channel_when_images_are_pasted_then_it_gets_none() {
    // given
    let r = rig();
    let (page, task) = r.h.connect(Some("https://test.ktalk.ru")).await;
    page.send_text(r#"{"type": "copilot_channel_hello"}"#);
    page.idle().await;
    // when
    r.h.process(&part("q1", 0, 0, true, "AAAA"), Some(&r.extension)).await.unwrap();
    r.h.process(&chat("q1", "", "1"), Some(&r.extension)).await.unwrap();
    assert!(wait_for(|| r.channel.frames().len() == 2).await);
    settle().await;
    // then
    assert!(!types(&page.sink).iter().any(|t| t == "copilot_chat_image_part" || t == "copilot_user_message"));
    assert!(r.h.logged("[KTalk Bridge] copilot_channel_hello from a browser page — ignored"));
    page.close();
    task.await.unwrap();
}

#[tokio::test]
async fn given_parts_whose_sender_left_when_it_disconnects_then_dropped() {
    // given
    let r = rig();
    r.h.process(&part("q1", 0, 0, false, "AAAA"), Some(&r.extension)).await.unwrap();
    // when
    r.h.bridge.disconnect_client(&r.extension).await;
    // then
    assert!(r.h.bridge.pending_chat_images().is_empty());
}

#[tokio::test]
async fn given_parts_with_no_question_for_the_idle_time_when_periodic_runs_then_dropped() {
    // given
    let r = rig();
    r.h.process(&part("q1", 0, 0, false, "AAAA"), Some(&r.extension)).await.unwrap();
    r.h.clock.advance(CHAT_PARTS_IDLE.as_secs_f64() - 1.0);
    r.h.bridge.periodic().await;
    assert_eq!(r.h.bridge.pending_chat_images(), ["q1"]);
    // when
    r.h.clock.advance(2.0);
    r.h.bridge.periodic().await;
    // then
    assert!(r.h.bridge.pending_chat_images().is_empty());
}

#[tokio::test]
async fn given_a_golden_recorder_when_a_question_with_images_comes_then_only_the_question_is_recorded() {
    // given
    let h = Harness::new();
    let (_channel, _c) = h.add(Role::Channel);
    let golden = Arc::new(RecordingGolden::default());
    h.bridge.set_golden(Some(golden.clone()));
    let (fake, task) = h.connect(None).await;
    // when
    fake.send_text(&part("q1", 0, 0, true, "AAAA"));
    fake.send_text(&chat("q1", "", "1"));
    fake.idle().await;
    // then
    let types: Vec<String> = golden
        .events
        .lock()
        .unwrap()
        .iter()
        .filter_map(|e| e.as_object()?.get("data")?.as_object()?.get("type")?.as_str().map(str::to_owned))
        .collect();
    assert_eq!(types, ["copilot_chat_message"]);
    fake.close();
    task.await.unwrap();
}

#[tokio::test]
async fn given_a_new_connection_when_primed_then_the_agent_state_says_images_can_be_pasted() {
    // given
    let h = Harness::new();
    // when
    let (fake, task) = h.connect(None).await;
    // then
    let primer = fake
        .sink
        .frames()
        .into_iter()
        .find(|f| f.as_object().and_then(|m| m.get("status")).and_then(Value::as_str) == Some("agent_state"))
        .expect("an agent_state primer");
    assert_eq!(field(&primer, "chat_images"), &Value::Bool(true));
    assert!(types(&fake.sink).iter().all(|t| t == "copilot_status"), "{:?}", types(&fake.sink));
    fake.close();
    task.await.unwrap();
}
