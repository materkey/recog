//! One request of `recog context screenshot` to the bridge
//! (docs/plans/2026-12-04-screen-share-snapshot.md, A3): connect to `<bridge>/snapshot`,
//! ask for a frame of each screen share of the meeting, gather the parts, and check the
//! answer as untrusted before anything is written.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::{SinkExt as _, StreamExt as _};
use recog_bridge::snapshot::{MAX_SHARES, SNAPSHOT_PATH, SNAPSHOT_TOTAL};
use recog_core::image_parts::{Image, ImageAssembler};
use recog_core::install_config::InstallConfig;
use recog_core::protocol;
use recog_core::pyjson::{self, Map, Value, object};
use tokio_tungstenite::tungstenite::Message;

/// How long the command waits for the whole answer: the bridge's own limit and a
/// margin, so that the bridge's `timeout` reaches the command first.
pub const DEADLINE: Duration = Duration::from_secs(SNAPSHOT_TOTAL.as_secs() + 2);
const _: () = assert!(DEADLINE.as_secs() > SNAPSHOT_TOTAL.as_secs());

/// Characters kept of a reason word of the answer.
const MAX_REASON: usize = 40;

/// The bridge to ask and how long to wait for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeTarget {
    /// `ws://host:port` of the bridge; the request goes to its `/snapshot`.
    pub url: String,
    pub deadline: Duration,
}

impl BridgeTarget {
    /// The bridge of this installation (`[web] bridge_ws_url`).
    #[must_use]
    pub fn installed(config: &InstallConfig) -> Self {
        Self { url: config.web.bridge_ws_url.clone(), deadline: DEADLINE }
    }
}

/// One share as the answer lists it, its frame checked against its parts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Share {
    /// Its place in the extension's list, from 0.
    pub index: usize,
    pub name: Option<String>,
    /// The frame, or the word for why there is none (`no_frame`, `over_limit`).
    pub frame: Result<Image, String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snapshot {
    /// The user shows their own screen, which is never captured.
    pub own_sharing: bool,
    pub shares: Vec<Share>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SnapshotError {
    /// No bridge answered at the address, with the reason.
    Unreachable(String),
    /// A frame of another protocol: a bridge from before the snapshot took the command
    /// for an extension.
    OldService,
    /// The bridge closed the connection before the answer.
    Closed,
    /// No answer within the deadline.
    Timeout,
    /// The answer's error word, from the bridge or the extension.
    Refused(String),
    /// What failed the checks of a part or of the answer.
    Invalid(String),
}

/// Asks the bridge for a frame of each screen share of the meeting.
///
/// # Errors
/// See [`SnapshotError`].
pub fn request(target: &BridgeTarget, meeting_id: &str) -> Result<Snapshot, SnapshotError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| SnapshotError::Unreachable(e.to_string()))?;
    runtime.block_on(async {
        tokio::time::timeout(target.deadline, exchange(&target.url, meeting_id))
            .await
            .unwrap_or(Err(SnapshotError::Timeout))
    })
}

fn request_id() -> String {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    format!("snapshot_{}_{nanos}", std::process::id())
}

async fn exchange(url: &str, meeting_id: &str) -> Result<Snapshot, SnapshotError> {
    let address = format!("{}{SNAPSHOT_PATH}", url.trim_end_matches('/'));
    let (mut ws, _) = tokio_tungstenite::connect_async(address.as_str())
        .await
        .map_err(|e| SnapshotError::Unreachable(e.to_string()))?;
    let mut collector = Collector::new(request_id());
    let frame = object([
        ("type", Value::from(protocol::SCREEN_SHARE_SNAPSHOT_REQUEST)),
        ("request_id", Value::from(collector.request_id.as_str())),
        ("meeting_id", Value::from(meeting_id)),
    ]);
    ws.send(Message::text(pyjson::dumps(&frame, None))).await.map_err(|_| SnapshotError::Closed)?;
    let answer = receive_answer(&mut ws, &mut collector).await?;
    let _ = ws.close(None).await;
    collector.finish(&answer)
}

/// The request's answer, its parts collected on the way; `Closed` when the bridge
/// closes first.
async fn receive_answer(
    ws: &mut tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
    collector: &mut Collector,
) -> Result<Map, SnapshotError> {
    while let Some(message) = ws.next().await {
        let Some(text) = frame_text(message.map_err(|_| SnapshotError::Closed)?)? else { continue };
        if let Some(answer) = collector.take(&text)? {
            return Ok(answer);
        }
    }
    Err(SnapshotError::Closed)
}

/// The text of a data frame, `None` for a control frame; a close ends the exchange.
fn frame_text(message: Message) -> Result<Option<String>, SnapshotError> {
    match message {
        Message::Text(text) => Ok(Some(text.as_str().to_owned())),
        Message::Binary(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
        Message::Close(_) => Err(SnapshotError::Closed),
        _ => Ok(None),
    }
}

/// A reason word of the answer as printed: lowercase letters, digits and `_`, else
/// `unknown`.
fn word(value: Option<&Value>) -> String {
    let word = value.and_then(Value::as_str).unwrap_or("");
    let plain = (1..=MAX_REASON).contains(&word.len())
        && word.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
    if plain { word.to_owned() } else { "unknown".to_owned() }
}

fn index_of(value: &Map, key: &str) -> Option<usize> {
    value.get(key).and_then(Value::as_int).and_then(|n| usize::try_from(n).ok())
}

/// The frames of one request as they come.
struct Collector {
    request_id: String,
    assembler: ImageAssembler,
    parts: BTreeMap<usize, i128>,
}

impl Collector {
    fn new(request_id: String) -> Self {
        Self { request_id, assembler: ImageAssembler::new(), parts: BTreeMap::new() }
    }

    /// The answer once it comes; a part is gathered, a frame of another request
    /// skipped, and any other frame means a bridge from before the snapshot.
    fn take(&mut self, text: &str) -> Result<Option<Map>, SnapshotError> {
        let Ok(Value::Object(frame)) = pyjson::loads(text) else { return Err(SnapshotError::OldService) };
        let kind = frame.get("type").and_then(Value::as_str);
        let answer = kind == Some(protocol::SCREEN_SHARE_SNAPSHOT);
        if !answer && kind != Some(protocol::SCREEN_SHARE_SNAPSHOT_PART) {
            return Err(SnapshotError::OldService);
        }
        if frame.get("request_id").and_then(Value::as_str) != Some(self.request_id.as_str()) {
            return Ok(None);
        }
        if answer {
            return Ok(Some(frame));
        }
        self.push(&frame).map_err(|e| SnapshotError::Invalid(format!("part: {e}")))?;
        Ok(None)
    }

    fn push(&mut self, part: &Map) -> Result<(), String> {
        let index = index_of(part, "index").ok_or("no index")?;
        let seq = index_of(part, "seq").ok_or("no seq")?;
        let Some(Value::Bool(last)) = part.get("last") else { return Err("no last".into()) };
        let data = part.get("data").and_then(Value::as_str).ok_or("no data")?;
        self.assembler.push(index, seq, *last, data)?;
        *self.parts.entry(index).or_default() += 1;
        Ok(())
    }

    fn finish(self, answer: &Map) -> Result<Snapshot, SnapshotError> {
        match answer.get("status").and_then(Value::as_str) {
            Some("ok") => {}
            Some("error") => return Err(SnapshotError::Refused(word(answer.get("reason")))),
            _ => return Err(SnapshotError::Invalid("an answer without a status".into())),
        }
        let images = self.assembler.finish().map_err(SnapshotError::Invalid)?;
        let mut images: BTreeMap<usize, Image> = images.into_iter().map(|image| (image.index, image)).collect();
        let shares = match answer.get("shares") {
            Some(Value::Array(list)) => shares(list, &mut images, &self.parts).map_err(SnapshotError::Invalid)?,
            None => Vec::new(),
            Some(_) => return Err(SnapshotError::Invalid("shares is not a list".into())),
        };
        if let Some(index) = images.keys().next() {
            return Err(SnapshotError::Invalid(format!("frame {} came without its share", index + 1)));
        }
        Ok(Snapshot { own_sharing: answer.get("own_sharing") == Some(&Value::Bool(true)), shares })
    }
}

fn shares(
    list: &[Value],
    images: &mut BTreeMap<usize, Image>,
    parts: &BTreeMap<usize, i128>,
) -> Result<Vec<Share>, String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(list.len());
    for entry in list {
        let entry = entry.as_object().ok_or("a share that is not an object")?;
        let index = share_index(entry, &mut seen)?;
        let name = entry.get("name").and_then(Value::as_str).map(str::to_owned);
        let frame = share_frame(entry, index, images, parts)?;
        out.push(Share { index, name, frame });
    }
    Ok(out)
}

/// The share's index: below the limit and not listed before.
fn share_index(entry: &Map, seen: &mut BTreeSet<usize>) -> Result<usize, String> {
    let index = index_of(entry, "index").ok_or("a share without an index")?;
    if index >= MAX_SHARES {
        return Err(format!("a share index past {MAX_SHARES}"));
    }
    if !seen.insert(index) {
        return Err(format!("share {} listed twice", index + 1));
    }
    Ok(index)
}

/// The frame of a share that has one, as stated; else the word for why there is none.
fn share_frame(
    entry: &Map,
    index: usize,
    images: &mut BTreeMap<usize, Image>,
    parts: &BTreeMap<usize, i128>,
) -> Result<Result<Image, String>, String> {
    if entry.get("status").and_then(Value::as_str) != Some("ok") {
        return Ok(Err(word(entry.get("status"))));
    }
    let image = images.remove(&index).ok_or_else(|| format!("share {} has no frame", index + 1))?;
    check_declared(entry, &image, parts.get(&index).copied().unwrap_or(0))?;
    Ok(Ok(image))
}

/// The format, size, length and part count the answer states for a frame are those of
/// the frame that came.
fn check_declared(entry: &Map, image: &Image, parts: i128) -> Result<(), String> {
    let int = |key: &str| entry.get(key).and_then(Value::as_int);
    let declared =
        (entry.get("mime_type").and_then(Value::as_str), int("width"), int("height"), int("bytes"), int("parts"));
    let actual = (
        Some(image.format.mime_type()),
        Some(i128::from(image.width)),
        Some(i128::from(image.height)),
        i128::try_from(image.bytes.len()).ok(),
        Some(parts),
    );
    if declared == actual {
        Ok(())
    } else {
        Err(format!("share {}: stated {declared:?}, came {actual:?}", image.index + 1))
    }
}

#[cfg(test)]
mod tests {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD as B64;

    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        out.extend_from_slice(&13u32.to_be_bytes());
        out.extend_from_slice(b"IHDR");
        out.extend_from_slice(&width.to_be_bytes());
        out.extend_from_slice(&height.to_be_bytes());
        out.extend_from_slice(&[8, 2, 0, 0, 0, 0, 0, 0, 0]);
        out.extend_from_slice(b"\0\0\0\0IEND\xaeB`\x82");
        out
    }

    fn part(index: usize, bytes: &[u8]) -> String {
        format!(
            r#"{{"type": "screen_share_snapshot_part", "request_id": "r1", "index": {index}, "seq": 0, "last": true, "data": "{}"}}"#,
            B64.encode(bytes)
        )
    }

    fn ok_share(index: usize, bytes: usize) -> String {
        format!(
            r#"{{"index": {index}, "name": "A", "status": "ok", "mime_type": "image/png", "width": 4, "height": 3, "bytes": {bytes}, "parts": 1}}"#
        )
    }

    /// What the collector makes of `frames`, the last being the answer.
    fn collect(frames: &[String]) -> Result<Snapshot, SnapshotError> {
        let mut collector = Collector::new("r1".into());
        for frame in frames {
            if let Some(answer) = collector.take(frame)? {
                return collector.finish(&answer);
            }
        }
        panic!("no answer in {frames:?}")
    }

    fn answer(shares: &str) -> String {
        format!(r#"{{"type": "screen_share_snapshot", "request_id": "r1", "status": "ok", "shares": [{shares}]}}"#)
    }

    #[test]
    fn a_frame_of_another_request_when_collected_then_skipped() {
        let image = png(4, 3);
        let other = part(0, &image).replace("\"r1\"", "\"r2\"");

        let snapshot = collect(&[other, part(0, &image), answer(&ok_share(0, image.len()))]).unwrap();

        assert_eq!(snapshot.shares[0].frame.as_ref().map(|i| i.bytes.len()), Ok(image.len()));
        assert!(!snapshot.own_sharing);
    }

    #[test]
    fn a_share_listed_twice_or_a_frame_without_its_share_when_collected_then_invalid() {
        let image = png(4, 3);
        let twice = format!("{}, {}", ok_share(0, image.len()), r#"{"index": 0, "status": "no_frame"}"#);

        let listed_twice = collect(&[part(0, &image), answer(&twice)]);
        let unlisted = collect(&[part(0, &image), answer("")]);

        assert_eq!(listed_twice, Err(SnapshotError::Invalid("share 1 listed twice".into())));
        assert_eq!(unlisted, Err(SnapshotError::Invalid("frame 1 came without its share".into())));
    }

    #[test]
    fn an_ok_share_without_its_frame_or_with_another_part_count_when_collected_then_invalid() {
        let image = png(4, 3);
        let two_parts = ok_share(0, image.len()).replace("\"parts\": 1", "\"parts\": 2");

        let without = collect(&[answer(&ok_share(0, image.len()))]);
        let miscounted = collect(&[part(0, &image), answer(&two_parts)]);

        assert_eq!(without, Err(SnapshotError::Invalid("share 1 has no frame".into())));
        assert!(matches!(miscounted, Err(SnapshotError::Invalid(e)) if e.starts_with("share 1: stated")));
    }

    #[test]
    fn a_missing_share_with_an_index_past_any_share_count_when_collected_then_invalid() {
        let huge = format!(r#"{{"index": {}, "status": "no_frame"}}"#, u64::MAX);

        let result = collect(&[answer(&huge)]);

        assert!(matches!(&result, Err(SnapshotError::Invalid(e)) if e.contains("index")), "{result:?}");
    }

    #[test]
    fn a_reason_word_with_odd_characters_when_read_then_unknown() {
        let odd = |reason: &str| {
            let frame = format!(
                r#"{{"type": "screen_share_snapshot", "request_id": "r1", "status": "error", "reason": {reason}}}"#
            );
            collect(&[frame])
        };

        assert_eq!(odd(r#""no_frame""#), Err(SnapshotError::Refused("no_frame".into())));
        assert_eq!(odd(r#""Drop\nall""#), Err(SnapshotError::Refused("unknown".into())));
        assert_eq!(odd("7"), Err(SnapshotError::Refused("unknown".into())));
    }

    #[test]
    fn a_broken_part_or_a_frame_that_is_not_json_when_collected_then_invalid_or_old_service() {
        let mut collector = Collector::new("r1".into());
        let broken = r#"{"type": "screen_share_snapshot_part", "request_id": "r1", "index": 0, "seq": 0, "last": "yes", "data": ""}"#;

        assert_eq!(collector.take(broken), Err(SnapshotError::Invalid("part: no last".into())));
        assert_eq!(collector.take("not json"), Err(SnapshotError::OldService));
    }
}
