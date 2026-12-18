//! Meeting storage — the port of `recog/meeting_storage.py` (ADR-0011).
//!
//! One directory per meeting under `<data dir>/meetings`: `meta.json` (written
//! atomically through a unique temp file, its mode kept), `transcript.jsonl` (one
//! segment per line, appended; `update_segments` rewrites it through
//! `transcript.jsonl.tmp` and a rename), the WAVs, and `index.json` listing ended
//! meetings. The JSON is the bytes Python's `json.dumps` writes (see `pyjson`).
//!
//! Lifecycle: `start_session` closes the stale sessions of earlier runs, deletes
//! audio older than the retention and opens the first meeting; a conference join
//! opens, reopens (the same room left within ten minutes the same day) or retitles a
//! meeting; leaving or a silence timeout ends it and opens an orphan; an ended meeting
//! without segments is deleted.
//!
//! Title generation (an LLM call in Python) is not here: [`TitleGenerator`] is the
//! hook, run on a background thread like Python's executor, and the storage persists
//! what it returns as Python does.
//!
//! Errors are Python's exceptions ([`StorageError`]): where Python catches some kinds
//! (a malformed `meta.json` skipped by a scan) the port catches the same kinds, and
//! messages printed for them have Python's text.
//!
//! Known differences from Python:
//! - the OS error text inside printed warnings is Rust's (`[Errno 13] Permission
//!   denied: '<path>'` is built the same way but strerror wording may differ);
//! - JSON limits of `pyjson` apply (integers beyond i128, lone surrogates);
//! - `shutil.copy2` copies extended attributes, the port only the permissions and the
//!   access and modification times;
//! - an external index cache that is not UTF-8 or not a JSON object is rebuilt
//!   (Python raises on the first and returns garbage for the second);
//! - `update_segments` takes typed rows: Python would also accept, say, a non-bool
//!   `uncertain` and write it as given;
//! - with the title thread, which Python runs on an executor too, the lines a title
//!   prints may come before or after the operation's own lines.

mod lock;
mod pyops;

use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;

use md5::{Digest as _, Md5};

use crate::paths;
use crate::py;
use crate::pyjson::{self, Map, Value};
use crate::time::{self, Clock, PyDateTime, SystemClock, TimeError};
use crate::url::urlparse;

use lock::Locked;
#[cfg(test)]
use lock::unlocked_save_json as save_json;
use pyops::{add_int, compare_int, get, get_or_empty, item, item_mut, items, set, sort_desc};

/// Rejoining a room reopens its ended meeting only within this window: it covers
/// reconnects and conference flaps, while a permanent room hosts unrelated meetings
/// on the same day that must stay separate.
pub const SAME_ROOM_REOPEN_WINDOW_MICROS: i64 = 10 * 60 * 1_000_000;

/// Sources of extension-driven conference meetings; "orphan" and "local" are plain
/// recordings.
pub const CONFERENCE_SOURCES: [&str; 6] = crate::platforms::PLATFORMS;

/// A Python exception the storage raised, by kind, with `str(exception)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StorageError {
    /// `json.JSONDecodeError` (a `ValueError`).
    Json(String),
    /// `UnicodeDecodeError` (a `ValueError`).
    Unicode(String),
    Value(String),
    /// `KeyError`: the key's repr.
    Key(String),
    Type(String),
    Attribute(String),
    /// `OSError`.
    Os(String),
    /// The live process can keep capturing until the volume is writable again.
    Full(String),
}

impl StorageError {
    /// Caught by `except ValueError`.
    #[must_use]
    pub fn is_value_error(&self) -> bool {
        matches!(self, Self::Json(_) | Self::Unicode(_) | Self::Value(_))
    }

    fn os(error: &io::Error, path: &Path) -> Self {
        let message = paths::os_error_message(error, path);
        if error.kind() == io::ErrorKind::StorageFull { Self::Full(message) } else { Self::Os(message) }
    }
}

impl std::fmt::Display for StorageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Json(m)
            | Self::Unicode(m)
            | Self::Value(m)
            | Self::Key(m)
            | Self::Type(m)
            | Self::Attribute(m)
            | Self::Full(m)
            | Self::Os(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for StorageError {}

impl From<TimeError> for StorageError {
    fn from(error: TimeError) -> Self {
        match error {
            TimeError::Value(m) => Self::Value(m),
            TimeError::Type(m) => Self::Type(m),
        }
    }
}

type Result<T, E = StorageError> = std::result::Result<T, E>;

/// Which stream a message goes to: Python prints most to stdout, warnings of the
/// external scan and the title thread to stderr.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    Stdout,
    Stderr,
}

/// What the title hook gets: the transcript as text and the prompt variables.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TitleRequest {
    /// The data root (`base_path.parent`), where the AI settings live.
    pub data_dir: PathBuf,
    pub meeting_path: PathBuf,
    /// `[HH:MM:SS] Speaker: text` lines, system events left out.
    pub transcript: String,
    /// The local participants' names, comma-separated.
    pub user_name: String,
    /// Every participant's name, comma-separated.
    pub participants: String,
    /// The meeting's title so far, or empty.
    pub meeting_title: String,
}

/// A generated title and its provenance, merged into `meta.json` as `title`,
/// `title_source`, `title_model`, `title_settings_revision`.
#[derive(Debug, Clone, PartialEq)]
pub struct GeneratedTitle {
    pub title: String,
    pub provider: String,
    pub model: Value,
    pub settings_revision: Value,
}

/// Generates the title of an ended untitled meeting (the later `recog-ai` crate).
pub trait TitleGenerator: Send + Sync {
    /// A title, None for none, or the failure's text (printed as
    /// `Warning: Title generation failed: …`).
    ///
    /// # Errors
    /// Whatever made generation fail.
    fn generate(&self, request: &TitleRequest) -> Result<Option<GeneratedTitle>, String>;
}

/// The capture configuration a session records in `meta.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionMode {
    pub mic: bool,
    pub system_audio: bool,
    pub ktalk: bool,
    pub screencapture: bool,
    pub system_audio_backend: String,
    pub chunk_duration_ms: i64,
    pub recording_policy: crate::platforms::RecordingPolicy,
}

impl Default for SessionMode {
    fn default() -> Self {
        Self {
            mic: false,
            system_audio: false,
            ktalk: false,
            screencapture: false,
            system_audio_backend: "none".into(),
            chunk_duration_ms: 3000,
            recording_policy: Default::default(),
        }
    }
}

/// One row of `update_segments`: the keys present are applied.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SegmentUpdate {
    pub segment_id: i64,
    /// Sets both `speaker` and `speaker_id`.
    pub speaker: Option<String>,
    pub uncertain: Option<bool>,
    pub uncertain_reason: Option<String>,
    /// Sets `text` and `refined: true`, and moves the words count.
    pub text: Option<String>,
}

/// A new transcript segment, `append_segment`'s arguments.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NewSegment {
    pub speaker: String,
    pub speaker_id: String,
    pub text: String,
    pub is_local: bool,
    pub is_continuation: bool,
    pub uncertain: bool,
    pub uncertain_reason: String,
    pub audio_offset_ms: i64,
    /// Speech time as Unix seconds; None for events emitted now.
    pub captured_at: Option<f64>,
    /// A refine will rewrite the row (a participant's own audio): the row says so, and
    /// shows as preliminary until then.
    pub refinable: bool,
}

type Logger = Arc<dyn Fn(Stream, &str) + Send + Sync>;

/// How a storage is set up beyond its directory.
#[derive(Clone)]
pub struct StorageOptions {
    /// Read-only meeting directories of other sources and the source they report.
    pub external_paths: Vec<(PathBuf, Option<String>)>,
    /// `[sources.aliases]`: legacy source names and their platform.
    pub source_aliases: Vec<(String, String)>,
    /// Where the indexes of the external directories are cached
    /// (`~/.cache/recog/external_indexes`).
    pub external_index_cache_dir: PathBuf,
    pub clock: Arc<dyn Clock>,
    /// The eight characters after the time in a meeting id (`uuid4().hex[:8]`).
    pub meeting_suffix: Arc<dyn Fn() -> String + Send + Sync>,
    pub title_generator: Option<Arc<dyn TitleGenerator>>,
    /// Where Python's `print` lines go.
    pub log: Logger,
}

impl StorageOptions {
    /// The defaults of the Python module: the system clock, random ids, no title
    /// hook, the cache under `$HOME/.cache`, messages printed.
    #[must_use]
    pub fn new(home: &Path) -> Self {
        Self {
            external_paths: Vec::new(),
            source_aliases: Vec::new(),
            external_index_cache_dir: home.join(".cache/recog/external_indexes"),
            clock: Arc::new(SystemClock),
            meeting_suffix: Arc::new(|| uuid::Uuid::new_v4().simple().to_string()[..8].to_owned()),
            title_generator: None,
            log: Arc::new(|stream, line| match stream {
                Stream::Stdout => {
                    let _ = writeln!(io::stdout().lock(), "{line}");
                }
                Stream::Stderr => {
                    let _ = writeln!(io::stderr().lock(), "{line}");
                }
            }),
        }
    }
}

/// `get_external_paths()`: entries `path:source` or `path` (the source then is the
/// parent directory's name).
#[must_use]
pub fn external_paths(entries: &[String]) -> Vec<(PathBuf, Option<String>)> {
    entries
        .iter()
        .map(|entry| match entry.rsplit_once(':') {
            Some((path, source)) => (paths::normalize(py::strip(path)), Some(py::strip(source).to_owned())),
            None => {
                let path = paths::normalize(entry);
                let text = path.to_string_lossy().into_owned();
                let parts: Vec<&str> = text.split('/').filter(|p| !p.is_empty()).collect();
                let parent =
                    if parts.len() >= 2 && text != "." { Some(parts[parts.len() - 2].to_owned()) } else { None };
                (path, parent)
            }
        })
        .collect()
}

struct Inner {
    current_meeting_id: Option<String>,
    /// Earlier recordings of this uninterrupted background capture, never conferences.
    silence_splits: std::collections::HashSet<String>,
    current_meeting_path: Option<PathBuf>,
    segment_counter: i64,
    mode: Map,
    chunk_duration_ms: Option<i64>,
    titles: Option<TitleWorker>,
}

struct TitleWorker {
    jobs: mpsc::Sender<TitleJob>,
    thread: JoinHandle<()>,
}

enum TitleJob {
    Meeting(PathBuf),
    Barrier(mpsc::Sender<()>),
}

struct Shared {
    base_path: PathBuf,
    options: StorageOptions,
    inner: Mutex<Inner>,
}

/// `MeetingStorage(base_path, external_paths)`.
pub struct MeetingStorage {
    shared: Arc<Shared>,
}

fn read_text(path: &Path) -> Result<String> {
    let raw = fs::read(path).map_err(|e| StorageError::os(&e, path))?;
    let text = std::str::from_utf8(&raw).map_err(|e| StorageError::Unicode(pyjson::utf8_error_message(&raw, &e)))?;
    Ok(text.replace("\r\n", "\n").replace('\r', "\n"))
}

fn loads(text: &str) -> Result<Value> {
    pyjson::loads(text).map_err(|e| StorageError::Json(e.0))
}

fn read_json(path: &Path) -> Result<Value> {
    loads(&read_text(path)?)
}

fn is_dir_entries(path: &Path) -> Result<Vec<PathBuf>> {
    let entries = fs::read_dir(path).map_err(|e| StorageError::os(&e, path))?;
    Ok(entries.filter_map(std::result::Result::ok).map(|e| e.path()).filter(|p| p.is_dir()).collect())
}

fn dir_name(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn mtime_seconds(meta: &fs::Metadata) -> Option<f64> {
    let since = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    #[allow(clippy::cast_precision_loss)]
    Some(since.as_secs() as f64 + f64::from(since.subsec_nanos()) * 1e-9)
}

impl Shared {
    /// The state alone, for reading it.
    fn state(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The state and the cross-process lock, for an operation that rewrites files.
    fn lock(&self) -> Result<Locked<'_>> {
        Locked::acquire(&self.base_path, &self.inner)
    }

    fn print(&self, line: &str) {
        (self.options.log)(Stream::Stdout, line);
    }

    fn eprint(&self, line: &str) {
        (self.options.log)(Stream::Stderr, line);
    }

    fn now(&self) -> PyDateTime {
        time::now_utc(self.options.clock.as_ref())
    }

    fn now_iso(&self) -> Value {
        Value::from(self.now().isoformat())
    }

    fn canonical(&self, source: &Value) -> Value {
        match source {
            Value::Str(s) => Value::from(
                self.options.source_aliases.iter().find(|(name, _)| name == s).map_or(s.as_str(), |(_, p)| p.as_str()),
            ),
            other => other.clone(),
        }
    }

    fn canonical_str<'a>(&'a self, source: &'a str) -> &'a str {
        self.options.source_aliases.iter().find(|(name, _)| name == source).map_or(source, |(_, p)| p.as_str())
    }

    fn is_conference(&self, source: Option<&Value>) -> bool {
        matches!(self.canonical(source.unwrap_or(&Value::Null)), Value::Str(s) if CONFERENCE_SOURCES.contains(&s.as_str()))
    }

    fn meta_path(inner: &Inner) -> Result<PathBuf> {
        inner
            .current_meeting_path
            .as_ref()
            .map(|p| p.join("meta.json"))
            .ok_or_else(|| StorageError::Type("unsupported operand type(s) for /: 'NoneType' and 'str'".into()))
    }

    fn load_meta(inner: &Inner) -> Result<Value> {
        read_json(&Self::meta_path(inner)?)
    }

    fn save_meta(inner: &Locked, meta: &Value) -> Result<()> {
        inner.save_json(&Self::meta_path(inner)?, meta)
    }

    fn wants_generated_title(&self, meta: &Value) -> Result<bool> {
        if get(meta, "title")?.is_some_and(Value::truthy)
            || compare_int(item(item(meta, "stats")?, "segment_count")?, 0, "<=")?.is_le()
        {
            return Ok(false);
        }
        let source = get(meta, "source")?;
        Ok(source.and_then(Value::as_str) == Some("orphan") || self.is_conference(source))
    }

    // ---- lifecycle ----

    fn close_stale_sessions(&self, locked: &Locked) -> Result<()> {
        let mut closed = 0;
        for meeting_dir in is_dir_entries(&self.base_path)? {
            let meta_path = meeting_dir.join("meta.json");
            if !meta_path.exists() {
                continue;
            }
            match self.close_stale(locked, &meta_path) {
                Ok(true) => closed += 1,
                Ok(false) => {}
                Err(e) if skipped_by_scan(&e) => {
                    self.print(&format!("Warning: Could not close stale session {}: {e}", dir_name(&meeting_dir)));
                }
                Err(e) => return Err(e),
            }
        }
        if closed > 0 {
            self.print(&format!("Closed {closed} stale session(s) from previous runs"));
        }
        Ok(())
    }

    /// Ends a session an earlier run left open; false for one already ended.
    fn close_stale(&self, locked: &Locked, meta_path: &Path) -> Result<bool> {
        let mut meta = read_json(meta_path)?;
        if get(&meta, "ended_at")?.is_some_and(|v| !v.is_null()) {
            return Ok(false);
        }
        end_as_stale(&mut meta, &self.now())?;
        locked.save_json(meta_path, &meta)?;
        self.update_index(locked, &meta)?;
        Ok(true)
    }

    fn create_meeting(&self, inner: &mut Locked, source: &str, prev_meeting_id: Option<&str>) -> Result<String> {
        let now = self.now();
        let meeting_id =
            format!("{}_{}", time::format_wall(now.wall_micros, "%Y-%m-%d_%H%M%S"), (self.options.meeting_suffix)());
        let meeting_path = self.base_path.join(&meeting_id);
        fs::create_dir(&meeting_path).map_err(|e| StorageError::os(&e, &meeting_path))?;
        let null = Value::Null;
        let mut meta = Map::new();
        meta.insert("id", Value::from(meeting_id.as_str()));
        meta.insert("version", Value::Int(1));
        meta.insert("created_at", Value::from(now.isoformat()));
        meta.insert("ended_at", null.clone());
        meta.insert("updated_at", Value::from(now.isoformat()));
        meta.insert("source", Value::from(self.canonical_str(source)));
        meta.insert("end_reason", null.clone());
        meta.insert("mode", Value::Object(inner.mode.clone()));
        meta.insert("chunk_duration_ms", Value::from(inner.chunk_duration_ms.unwrap_or(3000)));
        let conference: Map = ["live_url", "live_id", "host"].iter().map(|k| ((*k).to_owned(), null.clone())).collect();
        meta.insert("conference", Value::Object(conference));
        meta.insert("title", null.clone());
        meta.insert("title_source", null.clone());
        meta.insert("prev_meeting_id", Value::from(prev_meeting_id));
        meta.insert("next_meeting_id", null);
        meta.insert("participants", Value::Object(Map::new()));
        let stats: Map = ["segment_count", "duration_seconds", "words_count"]
            .iter()
            .map(|k| ((*k).to_owned(), Value::Int(0)))
            .collect();
        meta.insert("stats", Value::Object(stats));
        inner.save_json(&meeting_path.join("meta.json"), &Value::Object(meta))?;
        let transcript = meeting_path.join("transcript.jsonl");
        fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&transcript)
            .map_err(|e| StorageError::os(&e, &transcript))?;
        if let Some(prev) = prev_meeting_id.filter(|p| !p.is_empty()) {
            let prev_path = self.base_path.join(prev).join("meta.json");
            if prev_path.exists() {
                let mut prev_meta = read_json(&prev_path)?;
                set(&mut prev_meta, "next_meeting_id", Value::from(meeting_id.as_str()))?;
                inner.save_json(&prev_path, &prev_meta)?;
            }
        }
        inner.current_meeting_id = Some(meeting_id.clone());
        inner.current_meeting_path = Some(meeting_path);
        inner.segment_counter = 0;
        Ok(meeting_id)
    }

    fn stored_host(&self, conference: &Value) -> Result<Value> {
        match get(conference, "host")? {
            Some(host) if host.truthy() => Ok(host.clone()),
            _ => {
                let url = match get(conference, "live_url")? {
                    Some(Value::Str(s)) if !s.is_empty() => s.clone(),
                    Some(v) if v.truthy() => {
                        return Err(StorageError::Type(format!(
                            "Cannot mix str and non-str arguments ({})",
                            v.type_name()
                        )));
                    }
                    _ => String::new(),
                };
                Ok(Value::from(urlparse(&url).map_err(StorageError::Value)?.0.netloc))
            }
        }
    }

    fn find_same_day_meeting(&self, live_id: &str, platform: &str, host: &str) -> Result<Option<String>> {
        if live_id.is_empty() {
            return Ok(None);
        }
        let now = self.now();
        let today = time::wall_date(now.local_wall(self.options.clock.as_ref()));
        for meeting_dir in is_dir_entries(&self.base_path)? {
            let meta_path = meeting_dir.join("meta.json");
            if !meta_path.exists() {
                continue;
            }
            match read_json(&meta_path)
                .and_then(|meta| self.same_day_match(&meta, live_id, platform, host, &now, today))
            {
                Ok(Some(id)) => return Ok(Some(id)),
                Ok(None) => {}
                Err(e) if skipped_by_scan(&e) => {}
                Err(e) => return Err(e),
            }
        }
        Ok(None)
    }

    /// The id of an ended meeting of the same room that may be reopened.
    fn same_day_match(
        &self,
        meta: &Value,
        live_id: &str,
        platform: &str,
        host: &str,
        now: &PyDateTime,
        today: (i32, u32, u32),
    ) -> Result<Option<String>> {
        if get(meta, "ended_at")?.is_none_or(Value::is_null)
            || !self.same_room(meta, live_id, platform, host)?
            || !self.ended_recently_today(meta, now, today)?
        {
            return Ok(None);
        }
        Ok(Some(item(meta, "id")?.py_str()))
    }

    /// The same platform (aliases resolved), room and host.
    fn same_room(&self, meta: &Value, live_id: &str, platform: &str, host: &str) -> Result<bool> {
        let empty = Value::Object(Map::new());
        let source = self.canonical(get(meta, "source")?.unwrap_or(&Value::Null));
        if source != Value::from(self.canonical_str(platform)) {
            return Ok(false);
        }
        let conference = get_or_empty(meta, "conference", &empty)?;
        if get(conference, "live_id")?.is_none_or(|v| *v != Value::from(live_id)) {
            return Ok(false);
        }
        Ok(self.stored_host(conference)? == Value::from(host))
    }

    /// Ended within the reopen window, and created on the local `today`.
    fn ended_recently_today(&self, meta: &Value, now: &PyDateTime, today: (i32, u32, u32)) -> Result<bool> {
        let ended_at = parse_iso(item(meta, "ended_at")?)?;
        if now.minus(&ended_at)? > SAME_ROOM_REOPEN_WINDOW_MICROS {
            return Ok(false);
        }
        let created_at = parse_iso(item(meta, "created_at")?)?;
        Ok(time::wall_date(created_at.local_wall(self.options.clock.as_ref())) == today)
    }

    fn reopen_meeting(&self, inner: &mut Locked, meeting_id: &str) -> Result<bool> {
        let meeting_path = self.base_path.join(meeting_id);
        let meta_path = meeting_path.join("meta.json");
        if !meta_path.exists() {
            return Ok(false);
        }
        let mut meta = read_json(&meta_path)?;
        self.reset_for_reopen(&mut meta, inner.chunk_duration_ms)?;
        inner.save_json(&meta_path, &meta)?;
        self.unindex_reopened(inner, meeting_id)?;
        let transcript = meeting_path.join("transcript.jsonl");
        inner.current_meeting_id = Some(meeting_id.to_owned());
        inner.current_meeting_path = Some(meeting_path);
        inner.segment_counter = count_lines(&transcript)?;
        self.append_system_event(inner, "session_resume", "Сессия возобновлена")?;
        Ok(true)
    }

    /// The meta of a reopened meeting: not ended, updated now, its chunk duration kept.
    fn reset_for_reopen(&self, meta: &mut Value, chunk_duration_ms: Option<i64>) -> Result<()> {
        set(meta, "ended_at", Value::Null)?;
        set(meta, "end_reason", Value::Null)?;
        set(meta, "updated_at", self.now_iso())?;
        // Keep the original chunk duration so old segments stay aligned.
        if let Some(chunk) = chunk_duration_ms
            && !pyops::contains(meta, "chunk_duration_ms")?
        {
            set(meta, "chunk_duration_ms", Value::from(chunk))?;
        }
        Ok(())
    }

    /// A reopened meeting leaves `index.json`, which lists ended ones.
    fn unindex_reopened(&self, locked: &Locked, meeting_id: &str) -> Result<()> {
        let index_path = self.base_path.join("index.json");
        if !index_path.exists() {
            return Ok(());
        }
        let mut index = read_json(&index_path)?;
        let kept = match item(&index, "meetings")? {
            Value::Array(meetings) => meetings
                .iter()
                .map(|m| item(m, "id").map(|id| (m, *id != Value::from(meeting_id))))
                .collect::<Result<Vec<_>>>()?
                .into_iter()
                .filter(|(_, keep)| *keep)
                .map(|(m, _)| m.clone())
                .collect(),
            other => return Err(not_iterable(other)),
        };
        set(&mut index, "meetings", Value::Array(kept))?;
        locked.save_json(&index_path, &index)
    }

    /// What a join does to the current meeting; true when a meeting must then be
    /// opened or reopened for the conference.
    fn leave_for_join(self: &Arc<Self>, inner: &mut Locked, live_id: &str, host: &str, platform: &str) -> Result<bool> {
        let mut meta = Self::load_meta(inner)?;
        match self.join_step(&meta, live_id, host, platform)? {
            JoinStep::End(reason) => {
                self.end_current_meeting(inner, reason)?;
                Ok(true)
            }
            JoinStep::AdoptOrphan => {
                self.adopt_orphan(inner, &mut meta, live_id, host, platform)?;
                Ok(false)
            }
            JoinStep::Keep => Ok(false),
        }
    }

    /// Another conference ends the current one, an orphan with speech ends before the
    /// conference, an empty orphan becomes it.
    fn join_step(&self, meta: &Value, live_id: &str, host: &str, platform: &str) -> Result<JoinStep> {
        if self.conference_changed(meta, live_id, host, platform)? {
            return Ok(JoinStep::End("changed_meeting"));
        }
        let Some(segment_count) = orphan_segments(meta)? else { return Ok(JoinStep::Keep) };
        if compare_int(&segment_count, 0, ">")?.is_gt() {
            return Ok(JoinStep::End("meeting_join"));
        }
        Ok(if pyops::equals_int(&segment_count, 0) { JoinStep::AdoptOrphan } else { JoinStep::Keep })
    }

    /// The current meeting records another room, host or platform.
    fn conference_changed(&self, meta: &Value, live_id: &str, host: &str, platform: &str) -> Result<bool> {
        let empty = Value::Object(Map::new());
        let conference = get_or_empty(meta, "conference", &empty)?;
        let current_live_id = get(conference, "live_id")?.cloned().unwrap_or(Value::Null);
        let current_host = self.stored_host(conference)?;
        Ok(current_live_id.truthy()
            && (current_live_id != Value::from(live_id)
                || current_host != Value::from(host)
                || self.canonical(get(meta, "source")?.unwrap_or(&Value::Null))
                    != Value::from(self.canonical_str(platform))))
    }

    /// An empty orphan joining a room: the room's meeting left minutes ago reopens and
    /// the orphan goes, or the orphan becomes the conference's meeting.
    fn adopt_orphan(
        self: &Arc<Self>,
        inner: &mut Locked,
        meta: &mut Value,
        live_id: &str,
        host: &str,
        platform: &str,
    ) -> Result<()> {
        if let Some(existing) = self.find_same_day_meeting(live_id, platform, host)? {
            let orphan_path = inner.current_meeting_path.clone();
            self.reopen_meeting(inner, &existing)?;
            if let Some(path) = orphan_path.filter(|p| p.exists()) {
                let _ = fs::remove_dir_all(path);
            }
            self.print(&format!("Reopened same-day meeting: {existing}"));
        } else {
            set(meta, "source", Value::from(self.canonical_str(platform)))?;
            Self::save_meta(inner, meta)?;
        }
        Ok(())
    }

    /// The room's meeting left minutes ago reopens, or a new one is created.
    fn open_for_join(&self, inner: &mut Locked, live_id: &str, host: &str, platform: &str) -> Result<()> {
        if let Some(existing) = self.find_same_day_meeting(live_id, platform, host)? {
            self.reopen_meeting(inner, &existing)?;
            self.print(&format!("Reopened same-day meeting: {existing}"));
        } else {
            self.create_meeting(inner, platform, None)?;
        }
        Ok(())
    }

    /// The conference's URL, room and host, and its title when the meeting has none.
    fn record_conference(
        &self,
        inner: &Locked,
        url: &str,
        live_id: &str,
        host: &str,
        title: Option<&str>,
        platform: &str,
    ) -> Result<()> {
        let mut meta = Self::load_meta(inner)?;
        let conference = item_mut(&mut meta, "conference")?;
        set(conference, "live_url", Value::from(url))?;
        set(conference, "live_id", Value::from(live_id))?;
        set(conference, "host", Value::from(host))?;
        if let Some(title) = title.filter(|t| !t.is_empty()) {
            adopt_title(&mut meta, title, platform)?;
        }
        set(&mut meta, "updated_at", self.now_iso())?;
        Self::save_meta(inner, &meta)
    }

    fn end_current_meeting(self: &Arc<Self>, inner: &mut Locked, end_reason: &str) -> Result<Option<String>> {
        let Some(meeting_path) = inner.current_meeting_path.clone() else { return Ok(None) };
        let mut meta = Self::load_meta(inner)?;
        self.pause_conference(inner, &meta, end_reason)?;
        end_now(&mut meta, &self.now(), end_reason)?;
        Self::save_meta(inner, &meta)?;
        self.update_index(inner, &meta)?;
        // AI work must not delay a lifecycle transition; pin the closed recording.
        if self.wants_generated_title(&meta)? {
            self.submit_title(inner, meeting_path);
        }
        Ok(inner.current_meeting_id.clone())
    }

    /// A conference that may be reopened gets a pause marker, unless the session ends.
    fn pause_conference(&self, inner: &mut Locked, meta: &Value, end_reason: &str) -> Result<()> {
        if self.is_conference(get(meta, "source")?) && end_reason != "session_end" {
            self.append_system_event(inner, "session_pause", "Сессия приостановлена")?;
        }
        Ok(())
    }

    fn submit_title(self: &Arc<Self>, inner: &mut Inner, meeting_path: PathBuf) {
        let worker = inner.titles.get_or_insert_with(|| {
            let (jobs, queue) = mpsc::channel::<TitleJob>();
            let shared = Arc::clone(self);
            let thread = std::thread::Builder::new()
                .name("recog-title".into())
                .spawn(move || {
                    for job in queue {
                        match job {
                            TitleJob::Meeting(path) => shared.finish_meeting_title(&path),
                            TitleJob::Barrier(done) => {
                                let _ = done.send(());
                            }
                        }
                    }
                })
                .unwrap_or_else(|e| panic!("cannot start the title thread: {e}"));
            TitleWorker { jobs, thread }
        });
        let _ = worker.jobs.send(TitleJob::Meeting(meeting_path));
    }

    fn finish_meeting_title(&self, meeting_path: &Path) {
        let Some(title) = self.generate_title_for_meeting(meeting_path) else { return };
        if let Err(e) = self.persist_title(meeting_path, title) {
            self.eprint(&format!("Warning: Title persistence failed: {e}"));
        }
    }

    /// The title into the meta and the index, unless the meeting was reopened or
    /// titled meanwhile.
    fn persist_title(&self, meeting_path: &Path, title: GeneratedTitle) -> Result<()> {
        let locked = self.lock()?;
        let meta_path = meeting_path.join("meta.json");
        let mut meta = read_json(&meta_path)?;
        if !get(&meta, "ended_at")?.is_some_and(Value::truthy) || get(&meta, "title")?.is_some_and(Value::truthy) {
            return Ok(());
        }
        set_generated_title(&mut meta, title)?;
        locked.save_json(&meta_path, &meta)?;
        self.update_index(&locked, &meta)
    }

    fn generate_title_for_meeting(&self, meeting_path: &Path) -> Option<GeneratedTitle> {
        let Some(generator) = self.options.title_generator.clone() else {
            self.print("Warning: title_generator not available");
            return None;
        };
        match self.ask_for_title(generator.as_ref(), meeting_path) {
            Ok(Some(title)) => {
                self.print(&format!("Generated title: {}", title.title));
                Some(title)
            }
            Ok(None) => None,
            Err(e) => {
                self.print(&format!("Warning: Title generation failed: {e}"));
                None
            }
        }
    }

    /// The hook's title for a meeting with speech; None without speech or for an
    /// empty title.
    fn ask_for_title(
        &self,
        generator: &dyn TitleGenerator,
        meeting_path: &Path,
    ) -> Result<Option<GeneratedTitle>, String> {
        let transcript = transcript_as_text(meeting_path).map_err(|e| e.to_string())?;
        if transcript.is_empty() {
            return Ok(None);
        }
        let request = self.title_request(meeting_path, transcript).map_err(|e| e.to_string())?;
        let title = generator.generate(&request)?;
        Ok(title.filter(|t| !t.title.is_empty()))
    }

    fn title_request(&self, meeting_path: &Path, transcript: String) -> Result<TitleRequest> {
        let meta = read_json(&meeting_path.join("meta.json"))?;
        let empty = Value::Object(Map::new());
        let (user_names, names) = local_and_all_names(get_or_empty(&meta, "participants", &empty)?)?;
        Ok(TitleRequest {
            data_dir: self.base_path.parent().unwrap_or(Path::new("")).to_path_buf(),
            meeting_path: meeting_path.to_path_buf(),
            transcript,
            user_name: pyops::join_strings(&user_names)?,
            participants: pyops::join_strings(&names)?,
            meeting_title: match get(&meta, "title")? {
                Some(title) if title.truthy() => title.py_str(),
                _ => String::new(),
            },
        })
    }

    fn append_system_event(&self, inner: &mut Locked, event_type: &str, message: &str) -> Result<()> {
        let Some(meeting_path) = inner.current_meeting_path.clone() else { return Ok(()) };
        let segment_id = inner.segment_counter + 1;
        let now = self.now();
        let mut event = Map::new();
        event.insert("id", Value::from(segment_id));
        event.insert("ts", Value::from(now.isoformat()));
        event.insert("ts_display", Value::from(time::hms(now.local_wall(self.options.clock.as_ref()))));
        event.insert("speaker", Value::from("Система"));
        event.insert("speaker_id", Value::from("__system__"));
        event.insert("text", Value::from(message));
        event.insert("is_local", Value::Bool(false));
        event.insert("cont", Value::Bool(false));
        event.insert("uncertain", Value::Bool(false));
        event.insert("uncertain_reason", Value::from(""));
        event.insert("event_type", Value::from(event_type));
        append_line(&meeting_path.join("transcript.jsonl"), &pyjson::dumps(&Value::Object(event), None))?;
        inner.segment_counter = segment_id;
        let meta_path = meeting_path.join("meta.json");
        let mut meta = read_json(&meta_path)?;
        set(item_mut(&mut meta, "stats")?, "segment_count", Value::from(segment_id))?;
        set(&mut meta, "updated_at", Value::from(now.isoformat()))?;
        inner.save_json(&meta_path, &meta)
    }

    /// A transcript row: spoken at its capture time, else now.
    fn segment_row(&self, segment_id: i64, segment: &NewSegment, now: &PyDateTime) -> Value {
        let spoken = segment.captured_at.map_or(*now, time::from_timestamp);
        let mut row = Map::new();
        row.insert("id", Value::from(segment_id));
        row.insert("ts", Value::from(spoken.isoformat()));
        row.insert("ts_display", Value::from(time::hms(spoken.local_wall(self.options.clock.as_ref()))));
        row.insert("speaker", Value::from(segment.speaker.as_str()));
        row.insert("speaker_id", Value::from(segment.speaker_id.as_str()));
        row.insert("text", Value::from(segment.text.as_str()));
        row.insert("is_local", Value::Bool(segment.is_local));
        row.insert("cont", Value::Bool(segment.is_continuation));
        row.insert("uncertain", Value::Bool(segment.uncertain));
        row.insert("uncertain_reason", Value::from(segment.uncertain_reason.as_str()));
        // A missing chunk must not point into the next successful write.
        row.insert(
            "audio_offset_ms",
            if segment.audio_offset_ms < 0 { Value::Null } else { Value::from(segment.audio_offset_ms) },
        );
        row.insert("refined", Value::Bool(false));
        if segment.refinable {
            row.insert("refinable", Value::Bool(true));
        }
        Value::Object(row)
    }

    fn update_index(&self, locked: &Locked, meta: &Value) -> Result<()> {
        let index_path = self.base_path.join("index.json");
        let (index, id, mut meetings) = index_without(&index_path, meta)?;
        let stats = item(meta, "stats")?;
        if pyops::equals_int(item(stats, "segment_count")?, 0) {
            save_index_rows(locked, &index_path, index, meetings)?;
            self.remove_meeting_dir(id);
            return Ok(());
        }
        meetings.push(index_entry(meta, id, stats)?);
        sort_desc(&mut meetings, |m| item(m, "created_at").cloned())?;
        save_index_rows(locked, &index_path, index, meetings)
    }

    /// An ended meeting without segments is not kept.
    fn remove_meeting_dir(&self, id: &Value) {
        let meeting_path = self.base_path.join(id.py_str());
        if meeting_path.exists() {
            let _ = fs::remove_dir_all(&meeting_path);
        }
    }
}

fn parse_iso(value: &Value) -> Result<PyDateTime> {
    match value {
        Value::Str(s) => Ok(time::fromisoformat(s)?),
        other => Err(StorageError::Type(format!("fromisoformat: argument must be str, not {}", other.type_name()))),
    }
}

// A retry must not duplicate markers if only the metadata write failed.
fn append_gap_rows(inner: &Locked, transcript: &Path, lines: &str, meta_path: &Path, meta: &Value) -> Result<()> {
    let (file, before) = append_line(transcript, lines)?;
    if let Err(e) = inner.save_json(meta_path, meta) {
        file.set_len(before).map_err(|e| StorageError::os(&e, transcript))?;
        return Err(e);
    }
    Ok(())
}

fn append_line(path: &Path, line: &str) -> Result<(fs::File, u64)> {
    let mut file =
        fs::OpenOptions::new().create(true).append(true).open(path).map_err(|e| StorageError::os(&e, path))?;
    let before = file.metadata().map_err(|e| StorageError::os(&e, path))?.len();
    // A short write followed by ENOSPC would swallow the next row too.
    if let Err(e) = file.write_all(format!("{line}\n").as_bytes()) {
        file.set_len(before).map_err(|e| StorageError::os(&e, path))?;
        return Err(StorageError::os(&e, path));
    }
    Ok((file, before))
}

/// `_get_transcript_as_text(meeting_path)`.
fn transcript_as_text(meeting_path: &Path) -> Result<String> {
    let path = meeting_path.join("transcript.jsonl");
    if !path.exists() {
        return Ok(String::new());
    }
    let content = read_text(&path)?;
    let mut lines = Vec::new();
    for line in py::strip(&content).split('\n') {
        if let Some(text) = transcript_text_line(line)? {
            lines.push(text);
        }
    }
    Ok(lines.join("\n"))
}

/// One transcript row as `[ts] Speaker: text`; None for a blank line, a line that is
/// not JSON and a system row.
fn transcript_text_line(line: &str) -> Result<Option<String>> {
    if line.is_empty() {
        return Ok(None);
    }
    let Ok(segment) = pyjson::loads(line) else { return Ok(None) };
    if get(&segment, "speaker_id")?.is_some_and(|v| *v == Value::from("__system__")) {
        return Ok(None);
    }
    let field = |key: &str, default: &str| -> Result<String> {
        Ok(get(&segment, key)?.map_or_else(|| default.to_owned(), Value::py_str))
    };
    Ok(Some(format!("[{}] {}: {}", field("ts_display", "")?, field("speaker", "Unknown")?, field("text", "")?)))
}

/// The transcript's rows, as `get_current_transcript` and `get_meeting` read them.
fn read_rows(path: &Path) -> Result<Vec<Value>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let content = read_text(path)?;
    let content = py::strip(&content);
    if content.is_empty() {
        return Ok(Vec::new());
    }
    content.split('\n').filter(|l| !l.is_empty()).map(loads).collect()
}

fn copy2(from: &Path, to: &Path) -> Result<()> {
    fs::copy(from, to).map_err(|e| StorageError::os(&e, from))?;
    let meta = fs::metadata(from).map_err(|e| StorageError::os(&e, from))?;
    let times = fs::FileTimes::new()
        .set_accessed(meta.accessed().map_err(|e| StorageError::os(&e, from))?)
        .set_modified(meta.modified().map_err(|e| StorageError::os(&e, from))?);
    let file = fs::OpenOptions::new().write(true).open(to).map_err(|e| StorageError::os(&e, to))?;
    file.set_times(times).map_err(|e| StorageError::os(&e, to))
}

/// Python's `TypeError` for iterating over a value that is not a list.
fn not_iterable(value: &Value) -> StorageError {
    StorageError::Type(format!("'{}' object is not iterable", value.type_name()))
}

/// `index.get("meetings", [])`, which must be a list.
fn index_rows(index: &Value) -> Result<Vec<Value>> {
    match get(index, "meetings")? {
        Some(Value::Array(list)) => Ok(list.clone()),
        None => Ok(Vec::new()),
        Some(other) => Err(not_iterable(other)),
    }
}

/// The sort key of a listing: `created_at`, or `""` without one.
fn created_or_empty(meeting: &Value) -> Result<Value> {
    Ok(get(meeting, "created_at")?.cloned().unwrap_or_else(|| Value::from("")))
}

/// `meta.get("conference", meta.get("ktalk", {}))`: the legacy key of old meetings.
fn conference_of<'a>(meta: &'a Value, empty: &'a Value) -> Result<&'a Value> {
    match get(meta, "conference")? {
        Some(conference) => Ok(conference),
        None => get_or_empty(meta, "ktalk", empty),
    }
}

/// `[p["name"] for p in participants.values()]`.
fn participant_names(participants: &Value) -> Result<Vec<Value>> {
    items(participants, "values")?.values().map(|p| item(p, "name").cloned()).collect()
}

/// `[p.get("name", pid) for pid, p in participants.items()]`.
fn names_or_ids(participants: &Value) -> Result<Vec<Value>> {
    items(participants, "items")?
        .iter()
        .map(|(pid, p)| Ok(get(p, "name")?.cloned().unwrap_or_else(|| Value::from(pid.as_str()))))
        .collect()
}

/// Whether `list_active_meetings` lists a meeting: not ended, and recording when the
/// session only follows a conference.
fn listed_as_active(meta: &Value) -> Result<bool> {
    if get(meta, "ended_at")?.is_some_and(|v| !v.is_null()) {
        return Ok(false);
    }
    let empty = Value::Object(Map::new());
    // Live owns the capture state; a joined room alone does not mean its
    // devices started.
    let mode = get_or_empty(meta, "mode", &empty)?;
    let gated = get(mode, "ktalk_only")?.is_some_and(Value::truthy)
        || get(mode, "conferences_only")?.is_some_and(Value::truthy);
    Ok(!(gated && !get(meta, "recording_active")?.is_some_and(Value::truthy)))
}

/// `md5(f"{ext_path}:{source_override}")`'s first eight hex digits: the name of an
/// external directory's cached index.
fn external_cache_key(ext_path: &Path, source_override: Option<&str>) -> String {
    let key_text = format!("{}:{}", ext_path.display(), source_override.unwrap_or("None"));
    let digest = Md5::digest(key_text.as_bytes());
    digest.iter().map(|b| format!("{b:02x}")).collect::<String>()[..8].to_owned()
}

/// The cached index of an external directory, None when the directory changed after
/// it was written or it cannot be read; a cache without a list of meetings lists none.
fn fresh_external_cache(cache_file: &Path, ext_path: &Path) -> Option<Vec<Value>> {
    if mtime_of(cache_file)? < mtime_of(ext_path)? {
        return None;
    }
    let data = read_json(cache_file).ok()?;
    match get(&data, "meetings").ok()? {
        Some(Value::Array(list)) => Some(list.clone()),
        _ => Some(Vec::new()),
    }
}

fn mtime_of(path: &Path) -> Option<f64> {
    mtime_seconds(&fs::metadata(path).ok()?)
}

/// What a scan of meeting directories skips a meeting for: Python's `except
/// (ValueError, KeyError)`.
fn skipped_by_scan(error: &StorageError) -> bool {
    error.is_value_error() || matches!(error, StorageError::Key(_))
}

/// A session left open: ended at its last update (now without one), as stale.
fn end_as_stale(meta: &mut Value, now: &PyDateTime) -> Result<()> {
    let created = parse_iso(item(meta, "created_at")?)?;
    let ended = match get(meta, "updated_at")? {
        Some(v) if v.truthy() => v.clone(),
        _ => Value::from(now.isoformat()),
    };
    set(meta, "ended_at", ended)?;
    set(meta, "end_reason", Value::from("stale_session"))?;
    set_duration_to_end(meta, &created)
}

/// `stats.duration_seconds` from `created` to the stored `ended_at`.
fn set_duration_to_end(meta: &mut Value, created: &PyDateTime) -> Result<()> {
    let duration = parse_iso(item(meta, "ended_at")?)?.minus(created)?;
    set(item_mut(meta, "stats")?, "duration_seconds", Value::from(duration / 1_000_000))
}

/// A meeting ended `now` for `end_reason`, its duration counted from its creation.
fn end_now(meta: &mut Value, now: &PyDateTime, end_reason: &str) -> Result<()> {
    set(meta, "ended_at", Value::from(now.isoformat()))?;
    set(meta, "end_reason", Value::from(end_reason))?;
    let created = parse_iso(item(meta, "created_at")?)?;
    let duration = now.minus(&created)? / 1_000_000;
    set(item_mut(meta, "stats")?, "duration_seconds", Value::from(duration))
}

/// The rows of a transcript, which a reopened meeting's ids continue.
fn count_lines(transcript: &Path) -> Result<i64> {
    if !transcript.exists() {
        return Ok(0);
    }
    let content = read_text(transcript)?;
    let content = py::strip(&content);
    Ok(if content.is_empty() { 0 } else { i64::try_from(content.split('\n').count()).unwrap_or(i64::MAX) })
}

fn set_generated_title(meta: &mut Value, title: GeneratedTitle) -> Result<()> {
    set(meta, "title", Value::from(title.title))?;
    set(meta, "title_source", Value::from(title.provider))?;
    set(meta, "title_model", title.model)?;
    set(meta, "title_settings_revision", title.settings_revision)
}

/// The local participants' names and everyone's, a missing name read as the id.
fn local_and_all_names(participants: &Value) -> Result<(Vec<Value>, Vec<Value>)> {
    let mut user_names = Vec::new();
    let mut names = Vec::new();
    for (pid, info) in items(participants, "items")?.iter() {
        let name = get(info, "name")?.cloned().unwrap_or_else(|| Value::from(pid.as_str()));
        if get(info, "is_local")?.is_some_and(Value::truthy) {
            user_names.push(name.clone());
        }
        names.push(name);
    }
    Ok((user_names, names))
}

/// What a join does to the current meeting.
enum JoinStep {
    /// End it for this reason; the conference opens after it.
    End(&'static str),
    /// An empty orphan: the conference takes it over.
    AdoptOrphan,
    Keep,
}

/// The room of a conference URL: the last path segment, else the `#/room/<id>` of
/// an Element URL.
fn live_id_of(url: &str, path: &str) -> String {
    let live_id = path.trim_matches('/').rsplit('/').next().unwrap_or("").to_owned();
    if !live_id.is_empty() {
        return live_id;
    }
    // re.search(r"#/room/([^/?]+)", url): the first occurrence with a room.
    url.match_indices("#/room/")
        .map(|(at, _)| url[at + 7..].chars().take_while(|c| *c != '/' && *c != '?').collect::<String>())
        .find(|room| !room.is_empty())
        .unwrap_or(live_id)
}

/// An orphan's segment count, None for a meeting that is not an orphan.
fn orphan_segments(meta: &Value) -> Result<Option<Value>> {
    if *item(meta, "source")? != Value::from("orphan") {
        return Ok(None);
    }
    Ok(Some(item(item(meta, "stats")?, "segment_count")?.clone()))
}

/// The conference's title, kept only by a meeting without one.
fn adopt_title(meta: &mut Value, title: &str, platform: &str) -> Result<()> {
    if !get(meta, "title")?.is_some_and(Value::truthy) {
        set_title(meta, title, platform)?;
    }
    Ok(())
}

fn set_title(meta: &mut Value, title: &str, source: &str) -> Result<()> {
    set(meta, "title", Value::from(title))?;
    set(meta, "title_source", Value::from(source))
}

/// No title yet, or the "Joining…" a conference shows before its name.
fn has_placeholder_title(meta: &Value) -> Result<bool> {
    let current = match get(meta, "title")? {
        Some(t) if t.truthy() => t.clone(),
        _ => Value::from(""),
    };
    match &current {
        Value::Str(s) => Ok(s.is_empty() || s.starts_with("Joining")),
        other => Err(pyops::attribute_error(other, "startswith")),
    }
}

/// `index.json` (a new one when missing), the meeting's id, and the index's rows
/// other than the meeting's.
fn index_without<'a>(index_path: &Path, meta: &'a Value) -> Result<(Value, &'a Value, Vec<Value>)> {
    let index = if index_path.exists() {
        read_json(index_path)?
    } else {
        pyjson::loads(r#"{"meetings": []}"#).unwrap_or(Value::Null)
    };
    let id = item(meta, "id")?;
    let kept = match item(&index, "meetings")? {
        Value::Array(list) => rows_without(list, id)?,
        other => return Err(not_iterable(other)),
    };
    Ok((index, id, kept))
}

fn rows_without(rows: &[Value], id: &Value) -> Result<Vec<Value>> {
    let mut kept = Vec::new();
    for m in rows {
        if !item(m, "id")?.py_eq(id) {
            kept.push(m.clone());
        }
    }
    Ok(kept)
}

fn save_index_rows(locked: &Locked, index_path: &Path, mut index: Value, rows: Vec<Value>) -> Result<()> {
    set(&mut index, "meetings", Value::Array(rows))?;
    locked.save_json(index_path, &index)
}

/// The `index.json` row of an ended meeting.
fn index_entry(meta: &Value, id: &Value, stats: &Value) -> Result<Value> {
    let empty = Value::Object(Map::new());
    let conference = conference_of(meta, &empty)?;
    let names = participant_names(item(meta, "participants")?)?;
    let mut entry = index_fields(meta, id, stats, conference)?;
    entry.insert("participants", Value::Array(names));
    Ok(Value::Object(entry))
}

/// An index row's fields from `id` to `segment_count`, every one required but the URL.
fn index_fields(meta: &Value, id: &Value, stats: &Value, conference: &Value) -> Result<Map> {
    let mut entry = Map::new();
    entry.insert("id", id.clone());
    entry.insert("created_at", item(meta, "created_at")?.clone());
    entry.insert("ended_at", item(meta, "ended_at")?.clone());
    entry.insert("duration_seconds", item(stats, "duration_seconds")?.clone());
    entry.insert("title", item(meta, "title")?.clone());
    entry.insert("source", item(meta, "source")?.clone());
    entry.insert("end_reason", item(meta, "end_reason")?.clone());
    entry.insert("ktalk_live_url", get(conference, "live_url")?.cloned().unwrap_or(Value::Null));
    entry.insert("segment_count", item(stats, "segment_count")?.clone());
    Ok(entry)
}

/// The stats of a meeting after a segment: its count, the words added.
fn count_segment(meta: &mut Value, segment_id: i64, text: &str, now: &PyDateTime) -> Result<()> {
    let words = i64::try_from(py::split_whitespace(text).count()).unwrap_or(i64::MAX);
    let stats = item_mut(meta, "stats")?;
    set(stats, "segment_count", Value::from(segment_id))?;
    let total = add_int(item(stats, "words_count")?, words)?;
    set(stats, "words_count", total)?;
    set(meta, "updated_at", Value::from(now.isoformat()))
}

/// The segment's speaker among the participants: added, renamed by id, or, for a
/// second local id, the local participant already known renamed.
fn register_speaker(participants: &mut Value, segment: &NewSegment, first_seen: &Value) -> Result<()> {
    let (speaker, speaker_id) = (segment.speaker.as_str(), segment.speaker_id.as_str());
    if pyops::contains(participants, speaker_id)? {
        return rename_speaker(item_mut(participants, speaker_id)?, speaker);
    }
    let local = if segment.is_local { first_local(participants)?.filter(|pid| !pid.is_empty()) } else { None };
    let Some(local) = local else {
        let mut p = Map::new();
        p.insert("name", Value::from(speaker));
        p.insert("is_local", Value::Bool(segment.is_local));
        p.insert("first_seen", first_seen.clone());
        return set(participants, speaker_id, Value::Object(p));
    };
    // Already a local participant: rename it instead of adding another.
    if speaker.is_empty() {
        return Ok(());
    }
    rename_speaker(item_mut(participants, &local)?, speaker)
}

fn rename_speaker(entry: &mut Value, speaker: &str) -> Result<()> {
    if *item(entry, "name")? != Value::from(speaker) {
        set(entry, "name", Value::from(speaker))?;
    }
    Ok(())
}

/// The id of the first local participant.
fn first_local(participants: &Value) -> Result<Option<String>> {
    for (pid, p) in items(participants, "items")?.iter() {
        if get(p, "is_local")?.is_some_and(Value::truthy) {
            return Ok(Some(pid.clone()));
        }
    }
    Ok(None)
}

/// A participant the conference reports, merged into the stored ones.
fn merge_participant(stored: &mut Value, pid: &str, pinfo: &Value, is_local: Value, now: &Value) -> Result<()> {
    if pyops::contains(stored, pid)? {
        return rename_participant(stored, pid, pinfo);
    }
    if is_local.truthy() && merge_into_local(stored, pid, pinfo)? {
        return Ok(());
    }
    let mut p = Map::new();
    p.insert("name", get(pinfo, "name")?.cloned().unwrap_or_else(|| Value::from(format!("Participant_{pid}"))));
    p.insert("is_local", is_local);
    p.insert("first_seen", now.clone());
    set(stored, pid, Value::Object(p))
}

/// A known participant takes the conference's name, when it reports one.
fn rename_participant(stored: &mut Value, pid: &str, pinfo: &Value) -> Result<()> {
    if let Some(name) = get(pinfo, "name")?.filter(|n| n.truthy()) {
        let entry = item_mut(stored, pid)?;
        if !name.py_eq(item(entry, "name")?) {
            set(entry, "name", name.clone())?;
        }
    }
    Ok(())
}

/// Another id of the local user renames the local participant already known instead
/// of adding one; true when merged.
fn merge_into_local(stored: &mut Value, pid: &str, pinfo: &Value) -> Result<bool> {
    let Some(existing) = first_local(stored)?.filter(|id| !id.is_empty() && id != pid) else { return Ok(false) };
    // The conference's name of the local user is the more accurate.
    if let Some(name) = get(pinfo, "name")?.filter(|n| n.truthy()) {
        set(item_mut(stored, &existing)?, "name", name.clone())?;
    }
    Ok(true)
}

/// The transcript's lines with the updates applied (the last update of an id wins),
/// blank lines dropped and lines that are not JSON kept; and the words gained.
fn rewrite_rows(content: &str, updates: &[SegmentUpdate]) -> Result<(Vec<String>, i64)> {
    let mut new_lines = Vec::new();
    let mut words_delta: i64 = 0;
    for line in py::strip(content).split('\n') {
        if line.is_empty() {
            continue;
        }
        let Ok(mut segment) = pyjson::loads(line) else {
            new_lines.push(line.to_owned());
            continue;
        };
        let id = get(&segment, "id")?.cloned().unwrap_or(Value::Null);
        if let Some(update) = updates.iter().rev().find(|u| pyops::equals_int(&id, u.segment_id)) {
            words_delta += apply_update(&mut segment, update)?;
        }
        new_lines.push(pyjson::dumps(&segment, None));
    }
    Ok((new_lines, words_delta))
}

/// One update on its row; the words its text gains.
fn apply_update(segment: &mut Value, update: &SegmentUpdate) -> Result<i64> {
    apply_labels(segment, update)?;
    match &update.text {
        Some(text) => refine_text(segment, text),
        None => Ok(0),
    }
}

fn apply_labels(segment: &mut Value, update: &SegmentUpdate) -> Result<()> {
    if let Some(speaker) = &update.speaker {
        set(segment, "speaker", Value::from(speaker.as_str()))?;
        set(segment, "speaker_id", Value::from(speaker.as_str()))?;
    }
    if let Some(uncertain) = update.uncertain {
        set(segment, "uncertain", Value::Bool(uncertain))?;
    }
    if let Some(reason) = &update.uncertain_reason {
        set(segment, "uncertain_reason", Value::from(reason.as_str()))?;
    }
    Ok(())
}

/// A refined text replaces the row's; the words it gains.
fn refine_text(segment: &mut Value, text: &str) -> Result<i64> {
    let old = get(segment, "text")?.map_or_else(String::new, Value::py_str);
    let delta = py::split_whitespace(text).count() as i64 - py::split_whitespace(&old).count() as i64;
    set(segment, "text", Value::from(text))?;
    set(segment, "refined", Value::Bool(true))?;
    Ok(delta)
}

/// The meeting's transcript with the updates applied, replaced through
/// `transcript.jsonl.tmp` and a rename, and the words it gained counted; nothing
/// without a transcript.
fn rewrite_transcript(locked: &Locked, target: &Path, updates: &[SegmentUpdate]) -> Result<()> {
    let transcript_path = target.join("transcript.jsonl");
    if !transcript_path.exists() {
        return Ok(());
    }
    let content = read_text(&transcript_path)?;
    let (new_lines, words_delta) = rewrite_rows(&content, updates)?;
    let temp = target.join("transcript.jsonl.tmp");
    fs::write(&temp, format!("{}\n", new_lines.join("\n"))).map_err(|e| StorageError::os(&e, &temp))?;
    fs::rename(&temp, &transcript_path).map_err(|e| StorageError::os(&e, &transcript_path))?;
    if words_delta != 0 {
        add_words(locked, &target.join("meta.json"), words_delta)?;
    }
    Ok(())
}

/// `stats.words_count` moved by `delta`, never below zero, when the meeting has a
/// meta.
fn add_words(locked: &Locked, meta_path: &Path, delta: i64) -> Result<()> {
    if !meta_path.exists() {
        return Ok(());
    }
    let mut meta = read_json(meta_path)?;
    let stats = stats_setdefault(&mut meta)?;
    let current = pyops::to_int(get(stats, "words_count")?.unwrap_or(&Value::Int(0)))?;
    set(stats, "words_count", Value::from((current + delta).max(0)))?;
    locked.save_json(meta_path, &meta)
}

/// `meta.setdefault("stats", {})`.
fn stats_setdefault(meta: &mut Value) -> Result<&mut Value> {
    let stats = items(meta, "setdefault")?.get("stats").cloned();
    if stats.is_none() {
        set(meta, "stats", Value::Object(Map::new()))?;
    }
    item_mut(meta, "stats")
}

/// The meta of a meeting about to be deleted, None without one; one still being
/// recorded cannot be deleted.
fn ended_meta(meta_path: &Path) -> Result<Option<Value>> {
    if !meta_path.exists() {
        return Ok(None);
    }
    let meta = read_json(meta_path)?;
    if get(&meta, "ended_at")?.is_none_or(Value::is_null) {
        return Err(StorageError::Value("Cannot delete an active meeting".into()));
    }
    Ok(Some(meta))
}

/// Index rows whose `id` is not `meeting_id` (rows without one kept).
fn rows_other_than(rows: &[Value], meeting_id: &str) -> Result<Vec<Value>> {
    let mut kept = Vec::new();
    for m in rows {
        if get(m, "id")?.is_none_or(|id| *id != Value::from(meeting_id)) {
            kept.push(m.clone());
        }
    }
    Ok(kept)
}

/// The neighbour's `field` names `own` (missing counts when `own` is null).
fn links_to(other: &Value, field: &str, own: &Value) -> Result<bool> {
    Ok(get(other, field)?.is_some_and(|v| v.py_eq(own)) || (get(other, field)?.is_none() && own.is_null()))
}

/// The meeting's WAVs last written before `cutoff` (Unix seconds).
fn stale_tracks(meeting_dir: &Path, cutoff: f64) -> Vec<(&'static str, PathBuf)> {
    let mut stale = Vec::new();
    for track in ["mic", "system"] {
        let wav = meeting_dir.join(format!("audio_{track}.wav"));
        if let Ok(meta) = fs::metadata(&wav)
            && mtime_seconds(&meta).is_some_and(|m| m < cutoff)
        {
            stale.push((track, wav));
        }
    }
    stale
}

/// The first index row of `meeting_id` takes `title`.
fn retitle_row(rows: &mut [Value], meeting_id: &str, title: Value) -> Result<()> {
    for row in rows.iter_mut() {
        if get(row, "id")? == Some(&Value::from(meeting_id)) {
            return set(row, "title", title);
        }
    }
    Ok(())
}

impl MeetingStorage {
    /// `MeetingStorage(base_path, external_paths)`: the directory is created.
    ///
    /// # Errors
    /// The directory cannot be created.
    pub fn new(base_path: &Path, options: StorageOptions) -> Result<Self> {
        fs::create_dir_all(base_path).map_err(|e| StorageError::os(&e, base_path))?;
        let inner = Inner {
            current_meeting_id: None,
            silence_splits: Default::default(),
            current_meeting_path: None,
            segment_counter: 0,
            mode: Map::new(),
            chunk_duration_ms: None,
            titles: None,
        };
        Ok(Self { shared: Arc::new(Shared { base_path: base_path.to_path_buf(), options, inner: Mutex::new(inner) }) })
    }

    #[must_use]
    pub fn base_path(&self) -> &Path {
        &self.shared.base_path
    }

    #[must_use]
    pub fn current_meeting_id(&self) -> Option<String> {
        self.shared.state().current_meeting_id.clone()
    }

    #[must_use]
    pub fn current_meeting_path(&self) -> Option<PathBuf> {
        self.shared.state().current_meeting_path.clone()
    }

    /// Check the actual transitions observed by this recorder, independent of
    /// archive edits and without reading the recording history on the bridge thread.
    #[must_use]
    pub fn is_earlier_silence_split(&self, earlier: &str, current: &str) -> bool {
        let inner = self.shared.state();
        inner.current_meeting_id.as_deref() == Some(current) && inner.silence_splits.contains(earlier)
    }

    /// `is_conference_source(source)`.
    #[must_use]
    pub fn is_conference_source(&self, source: Option<&str>) -> bool {
        self.shared.is_conference(source.map(Value::from).as_ref())
    }

    /// `start_session(...)`: close stale sessions, delete old audio, open the first
    /// meeting (an orphan awaiting a conference when `ktalk`).
    ///
    /// # Errors
    /// As Python raises.
    pub fn start_session(&self, mode: &SessionMode) -> Result<String> {
        let mut inner = self.shared.lock()?;
        self.shared.close_stale_sessions(&inner)?;
        self.cleanup_audio(&inner, 24.0)?;
        let mut map = Map::new();
        map.insert("mic", Value::Bool(mode.mic));
        map.insert("system_audio", Value::Bool(mode.system_audio));
        map.insert("ktalk", Value::Bool(mode.ktalk));
        map.insert("screencapture", Value::Bool(mode.screencapture));
        map.insert("system_audio_backend", Value::from(mode.system_audio_backend.as_str()));
        if mode.recording_policy.gated() {
            map.insert(mode.recording_policy.name(), Value::Bool(true));
        }
        inner.silence_splits.clear();
        inner.mode = map;
        inner.chunk_duration_ms = Some(mode.chunk_duration_ms);
        let source = if mode.ktalk {
            "orphan"
        } else if mode.system_audio && !mode.mic {
            "diarized"
        } else {
            "local"
        };
        self.shared.create_meeting(&mut inner, source, None)
    }

    /// `on_meeting_join(url, title, platform)`: the extension entered a conference.
    ///
    /// # Errors
    /// As Python raises.
    pub fn on_meeting_join(&self, url: &str, title: Option<&str>, platform: &str) -> Result<Option<String>> {
        let shared = &self.shared;
        let mut guard = shared.lock()?;
        let inner = &mut guard;
        let (parsed, _) = urlparse(url).map_err(StorageError::Value)?;
        let live_id = live_id_of(url, &parsed.path);
        let host = parsed.netloc.clone();
        inner.silence_splits.clear();
        let need_new_or_reopen =
            inner.current_meeting_path.is_none() || shared.leave_for_join(inner, &live_id, &host, platform)?;
        if need_new_or_reopen {
            shared.open_for_join(inner, &live_id, &host, platform)?;
        }
        shared.record_conference(inner, url, &live_id, &host, title, platform)?;
        Ok(inner.current_meeting_id.clone())
    }

    /// `on_ktalk_join(url, title)`: the deprecated alias for KTalk.
    ///
    /// # Errors
    /// As [`Self::on_meeting_join`].
    pub fn on_ktalk_join(&self, url: &str, title: Option<&str>) -> Result<Option<String>> {
        self.on_meeting_join(url, title, "ktalk")
    }

    /// `on_ktalk_leave(reason)`: end the meeting and open an orphan after it.
    ///
    /// # Errors
    /// As Python raises.
    pub fn on_ktalk_leave(&self, reason: &str) -> Result<String> {
        let mut guard = self.shared.lock()?;
        let inner = &mut guard;
        if inner.current_meeting_path.is_none() {
            return self.shared.create_meeting(inner, "orphan", None);
        }
        inner.silence_splits.clear();
        let prev = self.shared.end_current_meeting(inner, reason)?;
        self.shared.create_meeting(inner, "orphan", prev.as_deref())
    }

    /// `split_on_silence_timeout()`: an orphan with segments ends and a new one opens.
    ///
    /// # Errors
    /// As Python raises.
    pub fn split_on_silence_timeout(&self) -> Result<Option<String>> {
        let mut guard = self.shared.lock()?;
        let inner = &mut guard;
        if inner.current_meeting_path.is_none() {
            return Ok(None);
        }
        let meta = Shared::load_meta(inner)?;
        let Some(count) = orphan_segments(&meta)? else { return Ok(None) };
        if pyops::equals_int(&count, 0) {
            return Ok(None);
        }
        let prev = self.shared.end_current_meeting(inner, "silence_timeout")?;
        let next = self.shared.create_meeting(inner, "orphan", prev.as_deref())?;
        inner.silence_splits.extend(prev);
        Ok(Some(next))
    }

    /// `end_session()`: end the meeting, then wait for title jobs outside the lock.
    ///
    /// # Errors
    /// As Python raises.
    pub fn end_session(&self) -> Result<Option<String>> {
        let (meeting_id, titles) = {
            let mut guard = self.shared.lock()?;
            let inner = &mut guard;
            // A failure leaves the meeting current, as Python's exception skips the rest.
            let meeting_id = if inner.current_meeting_path.is_some() {
                self.shared.end_current_meeting(inner, "session_end")?
            } else {
                None
            };
            inner.current_meeting_id = None;
            inner.current_meeting_path = None;
            (meeting_id, inner.titles.take())
        };
        if let Some(worker) = titles {
            drop(worker.jobs);
            let _ = worker.thread.join();
        }
        Ok(meeting_id)
    }

    /// Wait until the title jobs submitted so far are done (Python has no such call;
    /// its executor drains only at `end_session`).
    pub fn drain_titles(&self) {
        let (done, wait) = mpsc::channel();
        {
            let inner = self.shared.state();
            let Some(worker) = inner.titles.as_ref() else { return };
            if worker.jobs.send(TitleJob::Barrier(done)).is_err() {
                return;
            }
        }
        let _ = wait.recv();
    }

    /// `append_segment(...)`: the segment's id.
    ///
    /// # Errors
    /// As Python raises.
    pub fn append_segment(&self, segment: &NewSegment) -> Result<i64> {
        let shared = &self.shared;
        let mut guard = shared.lock()?;
        let inner = &mut guard;
        if inner.current_meeting_path.is_none() {
            shared.create_meeting(inner, "orphan", None)?;
        }
        let meeting_path = inner.current_meeting_path.clone().unwrap_or_default();
        let segment_id = inner.segment_counter + 1;
        let now = shared.now();
        let row = shared.segment_row(segment_id, segment, &now);
        append_line(&meeting_path.join("transcript.jsonl"), &pyjson::dumps(&row, None))?;
        inner.segment_counter = segment_id;

        let meta_path = meeting_path.join("meta.json");
        let mut meta = read_json(&meta_path)?;
        count_segment(&mut meta, segment_id, &segment.text, &now)?;
        register_speaker(item_mut(&mut meta, "participants")?, segment, &Value::from(now.isoformat()))?;
        inner.save_json(&meta_path, &meta)?;
        Ok(segment_id)
    }

    /// Persist both ends of a disk outage together, even if the meeting
    /// switched while the disk was full. Never recreate a deleted recording.
    ///
    /// # Errors
    /// The meeting or its transcript cannot be read or written.
    pub fn append_disk_gap(&self, path: &Path, lost: &NewSegment, recovered: &NewSegment) -> Result<()> {
        let mut inner = self.shared.lock()?;
        let meta_path = path.join("meta.json");
        let mut meta = read_json(&meta_path)?;
        let transcript = path.join("transcript.jsonl");
        let current = inner.current_meeting_path.as_deref() == Some(path);
        let first = if current { inner.segment_counter } else { count_lines(&transcript)? } + 1;
        let now = self.shared.now();
        let lines = [lost, recovered]
            .into_iter()
            .zip(first..)
            .map(|(segment, id)| pyjson::dumps(&self.shared.segment_row(id, segment, &now), None))
            .collect::<Vec<_>>()
            .join("\n");
        set(item_mut(&mut meta, "stats")?, "segment_count", Value::from(first + 1))?;
        append_gap_rows(&inner, &transcript, &lines, &meta_path, &meta)?;
        if current {
            inner.segment_counter = first + 1;
        }
        Ok(())
    }

    /// `update_segments(updates, meeting_path)`: rewrite matching rows in place; an
    /// explicit `meeting_path` pins the meeting against a switch in between.
    ///
    /// # Errors
    /// As Python raises.
    pub fn update_segments(&self, updates: &[SegmentUpdate], meeting_path: Option<&Path>) -> Result<()> {
        let target = meeting_path.map(Path::to_path_buf).or_else(|| self.shared.state().current_meeting_path.clone());
        let Some(target) = target else { return Ok(()) };
        if updates.is_empty() {
            return Ok(());
        }
        rewrite_transcript(&self.shared.lock()?, &target, updates)
    }

    /// `update_title(title)`: only an unset title or a "Joining…" placeholder changes.
    ///
    /// # Errors
    /// As Python raises.
    pub fn update_title(&self, title: &str) -> Result<()> {
        let inner = self.shared.lock()?;
        if inner.current_meeting_path.is_none() || title.is_empty() {
            return Ok(());
        }
        let mut meta = Shared::load_meta(&inner)?;
        if has_placeholder_title(&meta)? {
            set_title(&mut meta, title, "ktalk")?;
            set(&mut meta, "updated_at", self.shared.now_iso())?;
            Shared::save_meta(&inner, &meta)?;
        }
        Ok(())
    }

    /// `update_participants(participants)`: `{id: {"name", "is_local", …}}` from the
    /// conference.
    ///
    /// # Errors
    /// As Python raises.
    pub fn update_participants(&self, participants: &Map) -> Result<()> {
        let inner = self.shared.lock()?;
        if inner.current_meeting_path.is_none() {
            return Ok(());
        }
        let mut meta = Shared::load_meta(&inner)?;
        let now = self.shared.now_iso();
        for (pid, pinfo) in participants.iter() {
            let is_local = get(pinfo, "is_local")?.cloned().unwrap_or(Value::Bool(false));
            merge_participant(item_mut(&mut meta, "participants")?, pid, pinfo, is_local, &now)?;
        }
        set(&mut meta, "updated_at", now)?;
        Shared::save_meta(&inner, &meta)
    }

    /// `_load_meta()`: the current meeting's `meta.json`, as the bridge reads it for the
    /// meeting's source and title.
    ///
    /// # Errors
    /// No current meeting (Python's `TypeError`), or the file cannot be read or parsed.
    pub fn load_meta(&self) -> Result<Value> {
        Shared::load_meta(&self.shared.state())
    }

    /// `get_current_transcript()`.
    ///
    /// # Errors
    /// As Python raises.
    pub fn get_current_transcript(&self) -> Result<Vec<Value>> {
        let Some(path) = self.current_meeting_path() else { return Ok(Vec::new()) };
        read_rows(&path.join("transcript.jsonl"))
    }

    /// `list_meetings(include_active, refresh_cache)`: ended meetings from the index,
    /// the external directories' (cached) indexes, and the active ones, newest first.
    ///
    /// # Errors
    /// As Python raises.
    pub fn list_meetings(&self, include_active: bool, refresh_cache: bool) -> Result<Vec<Value>> {
        let mut meetings = self.ended_meetings(refresh_cache)?;
        if include_active {
            let mut active = self.list_active_meetings()?;
            active.extend(meetings);
            meetings = active;
        }
        sort_desc(&mut meetings, created_or_empty)?;
        meetings.into_iter().map(|meeting| self.with_canonical_source(&meeting)).collect()
    }

    /// The index's meetings, then each external directory's.
    fn ended_meetings(&self, refresh_cache: bool) -> Result<Vec<Value>> {
        let index_path = self.shared.base_path.join("index.json");
        let mut meetings: Vec<Value> = Vec::new();
        if index_path.exists() {
            meetings = index_rows(&read_json(&index_path)?)?;
        }
        for (ext_path, source_override) in &self.shared.options.external_paths {
            if ext_path.exists() {
                meetings.extend(self.external_index(ext_path, source_override.as_deref(), refresh_cache)?);
            }
        }
        Ok(meetings)
    }

    /// A copy of a listed meeting with its source canonical.
    fn with_canonical_source(&self, meeting: &Value) -> Result<Value> {
        let source = self.shared.canonical(get(meeting, "source")?.unwrap_or(&Value::Null));
        let mut copy = items(meeting, "items")?.clone();
        copy.insert("source", source);
        Ok(Value::Object(copy))
    }

    fn external_index(&self, ext_path: &Path, source_override: Option<&str>, refresh: bool) -> Result<Vec<Value>> {
        let cache_dir = &self.shared.options.external_index_cache_dir;
        let cache_file = cache_dir.join(format!("{}.json", external_cache_key(ext_path, source_override)));
        if !refresh
            && cache_file.exists()
            && let Some(meetings) = fresh_external_cache(&cache_file, ext_path)
        {
            return Ok(meetings);
        }
        let meetings = self.scan_external_meetings(ext_path, source_override)?;
        fs::create_dir_all(cache_dir).map_err(|e| StorageError::os(&e, cache_dir))?;
        let mut cache = Map::new();
        cache.insert("path", Value::from(ext_path.to_string_lossy().into_owned()));
        cache.insert("source_override", Value::from(source_override));
        cache.insert("meetings", Value::Array(meetings.clone()));
        cache.insert("updated_at", self.shared.now_iso());
        fs::write(&cache_file, pyjson::dumps(&Value::Object(cache), Some(2)))
            .map_err(|e| StorageError::os(&e, &cache_file))?;
        Ok(meetings)
    }

    fn scan_external_meetings(&self, path: &Path, source_override: Option<&str>) -> Result<Vec<Value>> {
        let mut meetings = Vec::new();
        for meeting_dir in is_dir_entries(path)? {
            let meta_path = meeting_dir.join("meta.json");
            if !meta_path.exists() {
                continue;
            }
            match read_json(&meta_path).and_then(|meta| self.external_entry(&meta, path, source_override)) {
                Ok(entry) => meetings.push(entry),
                Err(e @ (StorageError::Json(_) | StorageError::Key(_))) => {
                    self.shared.eprint(&format!("Warning: Failed to load {}: {e}", meta_path.display()));
                }
                Err(e) => return Err(e),
            }
        }
        Ok(meetings)
    }

    /// The listing of a meeting in an external directory.
    fn external_entry(&self, meta: &Value, path: &Path, source_override: Option<&str>) -> Result<Value> {
        let empty = Value::Object(Map::new());
        let source = match source_override.filter(|s| !s.is_empty()) {
            Some(s) => Value::from(s),
            None => get(meta, "source")?.cloned().unwrap_or_else(|| Value::from("unknown")),
        };
        let stats = get_or_empty(meta, "stats", &empty)?;
        let conference = conference_of(meta, &empty)?;
        let names = names_or_ids(get_or_empty(meta, "participants", &empty)?)?;
        let mut entry = self.external_fields(meta, stats, conference, &source)?;
        entry.insert("participants", Value::Array(names));
        entry.insert("_external", Value::Bool(true));
        entry.insert("_external_path", Value::from(path.to_string_lossy().into_owned()));
        Ok(Value::Object(entry))
    }

    /// An external listing's fields from `id` to `segment_count`, missing ones null
    /// (counts 0).
    fn external_fields(&self, meta: &Value, stats: &Value, conference: &Value, source: &Value) -> Result<Map> {
        let mut entry = Map::new();
        entry.insert("id", item(meta, "id")?.clone());
        entry.insert("created_at", get(meta, "created_at")?.cloned().unwrap_or(Value::Null));
        entry.insert("ended_at", get(meta, "ended_at")?.cloned().unwrap_or(Value::Null));
        entry.insert("duration_seconds", get(stats, "duration_seconds")?.cloned().unwrap_or(Value::Int(0)));
        entry.insert("title", get(meta, "title")?.cloned().unwrap_or(Value::Null));
        entry.insert("source", self.shared.canonical(source));
        entry.insert("end_reason", get(meta, "end_reason")?.cloned().unwrap_or(Value::Null));
        entry.insert("conference_url", get(conference, "live_url")?.cloned().unwrap_or(Value::Null));
        entry.insert("segment_count", get(stats, "segment_count")?.cloned().unwrap_or(Value::Int(0)));
        Ok(entry)
    }

    /// `list_active_meetings()`: meetings not ended, newest first.
    ///
    /// # Errors
    /// As Python raises.
    pub fn list_active_meetings(&self) -> Result<Vec<Value>> {
        let mut active = Vec::new();
        for meeting_dir in is_dir_entries(&self.shared.base_path)? {
            let meta_path = meeting_dir.join("meta.json");
            if !meta_path.exists() {
                continue;
            }
            match read_json(&meta_path).and_then(|meta| self.active_entry(&meta)) {
                Ok(Some(entry)) => active.push(entry),
                Ok(None) | Err(StorageError::Json(_) | StorageError::Key(_)) => {}
                Err(e) => return Err(e),
            }
        }
        sort_desc(&mut active, |m| item(m, "created_at").cloned())?;
        Ok(active)
    }

    /// The listing of a meeting not ended, None for one not listed.
    fn active_entry(&self, meta: &Value) -> Result<Option<Value>> {
        if !listed_as_active(meta)? {
            return Ok(None);
        }
        Ok(Some(self.active_listing(meta)?))
    }

    fn active_listing(&self, meta: &Value) -> Result<Value> {
        let empty = Value::Object(Map::new());
        let created_at = item(meta, "created_at")?.clone();
        let conference = conference_of(meta, &empty)?;
        let stats = get_or_empty(meta, "stats", &empty)?;
        let names = participant_names(get_or_empty(meta, "participants", &empty)?)?;
        let mut entry = Map::new();
        entry.insert("id", item(meta, "id")?.clone());
        entry.insert("created_at", created_at.clone());
        entry.insert("ended_at", Value::Null);
        entry.insert("duration_seconds", Value::from(self.calc_duration(&created_at)));
        self.active_fields(&mut entry, meta, conference, stats)?;
        entry.insert("participants", Value::Array(names));
        entry.insert("is_active", Value::Bool(true));
        Ok(Value::Object(entry))
    }

    /// An active listing's fields from `title` to `segment_count`.
    fn active_fields(&self, entry: &mut Map, meta: &Value, conference: &Value, stats: &Value) -> Result<()> {
        entry.insert("title", get(meta, "title")?.cloned().unwrap_or(Value::Null));
        entry.insert("source", self.shared.canonical(get(meta, "source")?.unwrap_or(&Value::Null)));
        entry.insert("end_reason", Value::Null);
        entry.insert("ktalk_live_url", get(conference, "live_url")?.cloned().unwrap_or(Value::Null));
        entry.insert("segment_count", get(stats, "segment_count")?.cloned().unwrap_or(Value::Int(0)));
        Ok(())
    }

    fn calc_duration(&self, created_at: &Value) -> i64 {
        parse_iso(created_at).and_then(|created| Ok(self.shared.now().minus(&created)?)).map_or(0, |d| d / 1_000_000)
    }

    /// `get_meeting(meeting_id)`: `{"meta", "segments"}` from the base path or an
    /// external one.
    ///
    /// # Errors
    /// As Python raises.
    pub fn get_meeting(&self, meeting_id: &str) -> Result<Option<Value>> {
        let Some(path) = self.find_meeting_path(meeting_id) else { return Ok(None) };
        let meta = self.read_meeting_meta(&path)?;
        let segments = read_rows(&path.join("transcript.jsonl"))?;
        let mut map = Map::new();
        map.insert("meta", meta);
        map.insert("segments", Value::Array(segments));
        Ok(Some(Value::Object(map)))
    }

    /// `find_meeting_path(meeting_id)`: the base path first, then the external ones.
    #[must_use]
    pub fn find_meeting_path(&self, meeting_id: &str) -> Option<PathBuf> {
        std::iter::once(self.shared.base_path.as_path())
            .chain(self.shared.options.external_paths.iter().map(|(p, _)| p.as_path()))
            .map(|root| root.join(meeting_id))
            .find(|p| p.exists())
    }

    /// `_read_meeting_meta`: WAVs resolved beside the meeting, the stored file
    /// untouched.
    fn read_meeting_meta(&self, meeting_path: &Path) -> Result<Value> {
        let mut meta = read_json(&meeting_path.join("meta.json"))?;
        if pyops::contains(&meta, "source")? {
            let source = self.shared.canonical(item(&meta, "source")?);
            set(&mut meta, "source", source)?;
        }
        for track in ["mic", "system"] {
            let audio = meeting_path.join(format!("audio_{track}.wav"));
            if audio.is_file() {
                set(&mut meta, &format!("audio_{track}_path"), Value::from(audio.to_string_lossy().into_owned()))?;
            }
        }
        Ok(meta)
    }

    /// `set_recording_active(active)`.
    ///
    /// # Errors
    /// As Python raises.
    pub fn set_recording_active(&self, active: bool) -> Result<()> {
        let inner = self.shared.lock()?;
        if inner.current_meeting_path.is_none() {
            return Ok(());
        }
        let mut meta = Shared::load_meta(&inner)?;
        // A same-day meeting may have been created with another policy.
        set(&mut meta, "mode", Value::Object(inner.mode.clone()))?;
        set(&mut meta, "recording_active", Value::Bool(active))?;
        Shared::save_meta(&inner, &meta)
    }

    /// `set_audio_paths(mic_path, system_path, meeting_path=)`.
    ///
    /// # Errors
    /// As Python raises.
    pub fn set_audio_paths(&self, mic: Option<&str>, system: Option<&str>, meeting_path: Option<&Path>) -> Result<()> {
        let inner = self.shared.lock()?;
        let Some(path) = meeting_path.map(Path::to_path_buf).or_else(|| inner.current_meeting_path.clone()) else {
            return Ok(());
        };
        let meta_path = path.join("meta.json");
        if !meta_path.exists() {
            return Ok(());
        }
        let mut meta = read_json(&meta_path)?;
        if let Some(mic) = mic.filter(|m| !m.is_empty()) {
            set(&mut meta, "audio_mic_path", Value::from(mic))?;
        }
        if let Some(system) = system.filter(|s| !s.is_empty()) {
            set(&mut meta, "audio_system_path", Value::from(system))?;
        }
        set(&mut meta, "updated_at", self.shared.now_iso())?;
        inner.save_json(&meta_path, &meta)
    }

    /// `get_audio_paths(meeting_id)`: the recorded WAVs that still exist.
    ///
    /// # Errors
    /// As Python raises.
    pub fn get_audio_paths(&self, meeting_id: &str) -> Result<(Option<PathBuf>, Option<PathBuf>)> {
        let meeting_path = self.shared.base_path.join(meeting_id);
        if !meeting_path.join("meta.json").exists() {
            return Ok((None, None));
        }
        let meta = self.read_meeting_meta(&meeting_path)?;
        let existing = |key: &str| -> Result<Option<PathBuf>> {
            Ok(match get(&meta, key)? {
                Some(Value::Str(p)) if !p.is_empty() && Path::new(p).exists() => Some(PathBuf::from(p)),
                _ => None,
            })
        };
        Ok((existing("audio_mic_path")?, existing("audio_system_path")?))
    }

    /// `create_transcript_backup(meeting_id)`: an existing backup is kept.
    ///
    /// # Errors
    /// As Python raises.
    pub fn create_transcript_backup(&self, meeting_id: &str) -> Result<Option<PathBuf>> {
        let locked = self.shared.lock()?;
        let meeting_path = self.shared.base_path.join(meeting_id);
        let transcript = meeting_path.join("transcript.jsonl");
        let backup = meeting_path.join("transcript.jsonl.backup");
        if !transcript.exists() {
            return Ok(None);
        }
        if backup.exists() {
            return Ok(Some(backup));
        }
        copy2(&transcript, &backup)?;
        let meta_path = meeting_path.join("meta.json");
        let mut meta = read_json(&meta_path)?;
        set(&mut meta, "transcript_backup_path", Value::from(backup.to_string_lossy().into_owned()))?;
        set(&mut meta, "updated_at", self.shared.now_iso())?;
        locked.save_json(&meta_path, &meta)?;
        Ok(Some(backup))
    }

    /// `restore_transcript_backup(meeting_id)`.
    ///
    /// # Errors
    /// As Python raises.
    pub fn restore_transcript_backup(&self, meeting_id: &str) -> Result<bool> {
        let locked = self.shared.lock()?;
        let meeting_path = self.shared.base_path.join(meeting_id);
        let backup = meeting_path.join("transcript.jsonl.backup");
        if !backup.exists() {
            return Ok(false);
        }
        copy2(&backup, &meeting_path.join("transcript.jsonl"))?;
        fs::remove_file(&backup).map_err(|e| StorageError::os(&e, &backup))?;
        self.forget_backup(&locked, &meeting_path.join("meta.json"))?;
        Ok(true)
    }

    /// A restored transcript's meta: no backup, no diarization of the transcript it
    /// replaced.
    fn forget_backup(&self, locked: &Locked, meta_path: &Path) -> Result<()> {
        let mut meta = read_json(meta_path)?;
        let map = meta.as_object_mut().ok_or_else(|| pyops::attribute_error(&Value::Null, "pop"))?;
        for key in ["diarization_mic", "diarization_system", "transcript_backup_path"] {
            map.remove(key);
        }
        set(&mut meta, "updated_at", self.shared.now_iso())?;
        locked.save_json(meta_path, &meta)
    }

    /// `cleanup_old_audio(retention_hours)`: delete WAVs whose last write is older
    /// than the retention (an actively written file is always fresh), parsing
    /// `meta.json` only where audio was deleted. Returns how many files went.
    ///
    /// # Errors
    /// As Python raises.
    pub fn cleanup_old_audio(&self, retention_hours: f64) -> Result<usize> {
        self.cleanup_audio(&self.shared.lock()?, retention_hours)
    }

    /// `cleanup_old_audio` under the lock already held.
    fn cleanup_audio(&self, locked: &Locked, retention_hours: f64) -> Result<usize> {
        #[allow(clippy::cast_precision_loss)]
        let now = self.shared.options.clock.now_micros() as f64 / 1e6;
        let cutoff = now - retention_hours * 3600.0;
        let mut deleted = 0;
        for meeting_dir in is_dir_entries(&self.shared.base_path)? {
            let stale = stale_tracks(&meeting_dir, cutoff);
            if stale.is_empty() {
                continue;
            }
            match self.forget_audio(locked, &meeting_dir, &stale, &mut deleted) {
                Ok(()) => {}
                Err(e @ (StorageError::Json(_) | StorageError::Full(_) | StorageError::Os(_))) => {
                    self.shared.print(&format!("Warning: Cleanup error for {}: {e}", dir_name(&meeting_dir)));
                }
                Err(e) => return Err(e),
            }
        }
        if deleted > 0 {
            self.shared
                .print(&format!("Cleaned up {deleted} audio file(s) older than {}h", pyops::format_g(retention_hours)));
        }
        Ok(deleted)
    }

    /// The stale WAVs deleted, each counted, and their paths nulled in the meta.
    fn forget_audio(
        &self,
        locked: &Locked,
        meeting_dir: &Path,
        stale: &[(&str, PathBuf)],
        deleted: &mut usize,
    ) -> Result<()> {
        for (_, wav) in stale {
            fs::remove_file(wav).map_err(|e| StorageError::os(&e, wav))?;
            *deleted += 1;
        }
        let meta_path = meeting_dir.join("meta.json");
        if meta_path.exists() {
            self.null_audio_paths(locked, &meta_path, stale)?;
        }
        Ok(())
    }

    fn null_audio_paths(&self, locked: &Locked, meta_path: &Path, stale: &[(&str, PathBuf)]) -> Result<()> {
        let mut meta = read_json(meta_path)?;
        for (track, _) in stale {
            set(&mut meta, &format!("audio_{track}_path"), Value::Null)?;
        }
        set(&mut meta, "audio_deleted_at", self.shared.now_iso())?;
        set(&mut meta, "updated_at", self.shared.now_iso())?;
        locked.save_json(meta_path, &meta)
    }

    /// `delete_meeting(meeting_id)`: the directory and its index entry; false for an
    /// unknown (or external) meeting.
    ///
    /// # Errors
    /// `ValueError` for a meeting still being recorded, and what Python raises.
    pub fn delete_meeting(&self, meeting_id: &str) -> Result<bool> {
        let locked = self.shared.lock()?;
        let meeting_path = self.shared.base_path.join(meeting_id);
        if !meeting_path.is_dir() {
            return Ok(false);
        }
        if let Some(meta) = ended_meta(&meeting_path.join("meta.json"))? {
            self.relink_neighbors(&locked, &meta)?;
        }
        self.unindex_deleted(&locked, meeting_id)?;
        let _ = fs::remove_dir_all(&meeting_path);
        Ok(true)
    }

    /// A deleted meeting's row leaves `index.json`; an index without it is not
    /// rewritten.
    fn unindex_deleted(&self, locked: &Locked, meeting_id: &str) -> Result<()> {
        let index_path = self.shared.base_path.join("index.json");
        if !index_path.exists() {
            return Ok(());
        }
        let mut index = read_json(&index_path)?;
        let all = index_rows(&index)?;
        let kept = rows_other_than(&all, meeting_id)?;
        if kept.len() != all.len() {
            set(&mut index, "meetings", Value::Array(kept))?;
            locked.save_json(&index_path, &index)?;
        }
        Ok(())
    }

    fn relink_neighbors(&self, locked: &Locked, meta: &Value) -> Result<()> {
        let prev = get(meta, "prev_meeting_id")?.cloned().unwrap_or(Value::Null);
        let next = get(meta, "next_meeting_id")?.cloned().unwrap_or(Value::Null);
        let own = get(meta, "id")?.cloned().unwrap_or(Value::Null);
        for (neighbor, field, target) in [(&prev, "next_meeting_id", &next), (&next, "prev_meeting_id", &prev)] {
            self.relink(locked, neighbor, field, target, &own)?;
        }
        Ok(())
    }

    /// A neighbour that linked to the deleted meeting links past it.
    fn relink(&self, locked: &Locked, neighbor: &Value, field: &str, target: &Value, own: &Value) -> Result<()> {
        if !neighbor.truthy() {
            return Ok(());
        }
        let path = self.shared.base_path.join(neighbor.py_str()).join("meta.json");
        if !path.exists() {
            return Ok(());
        }
        let mut other = read_json(&path)?;
        if links_to(&other, field, own)? {
            set(&mut other, field, target.clone())?;
            locked.save_json(&path, &other)?;
        }
        Ok(())
    }

    /// `set_diarization_result(meeting_id, track, speakers_found)`.
    ///
    /// # Errors
    /// As Python raises.
    pub fn set_diarization_result(&self, meeting_id: &str, track: &str, speakers_found: i64) -> Result<()> {
        let locked = self.shared.lock()?;
        let meta_path = self.shared.base_path.join(meeting_id).join("meta.json");
        if !meta_path.exists() {
            return Ok(());
        }
        let mut meta = read_json(&meta_path)?;
        let mut result = Map::new();
        result.insert("performed_at", self.shared.now_iso());
        result.insert("speakers_found", Value::from(speakers_found));
        set(&mut meta, &format!("diarization_{track}"), Value::Object(result))?;
        set(&mut meta, "updated_at", self.shared.now_iso())?;
        locked.save_json(&meta_path, &meta)
    }

    /// The web's generated title: `fields` (the title and its provenance) merged into
    /// the meeting's `meta.json` with `updated_at` as `datetime.now()` writes it (local,
    /// without an offset), and the title copied into its `index.json` row once the
    /// meeting has ended. Both files go through `save_json`, so a reader never sees half
    /// a file. No `meta.json`: nothing is written.
    ///
    /// The live process rewrites the same `meta.json`: both go through the storage's
    /// lock, so neither drops the other's change.
    ///
    /// # Errors
    /// As Python raises.
    pub fn store_title(&self, meeting_id: &str, fields: &Map) -> Result<()> {
        let locked = self.shared.lock()?;
        let meta_path = self.shared.base_path.join(meeting_id).join("meta.json");
        if !meta_path.exists() {
            return Ok(());
        }
        let mut meta = read_json(&meta_path)?;
        for (key, value) in fields.iter() {
            set(&mut meta, key, value.clone())?;
        }
        let clock = self.shared.options.clock.as_ref();
        let now = PyDateTime { wall_micros: self.shared.now().local_wall(clock), offset_micros: None };
        set(&mut meta, "updated_at", Value::from(now.isoformat()))?;
        locked.save_json(&meta_path, &meta)?;
        if !get(&meta, "ended_at")?.is_some_and(Value::truthy) {
            return Ok(());
        }
        self.title_into_index(&locked, meeting_id, fields.get("title").cloned().unwrap_or(Value::Null))
    }

    /// The stored title copied into the meeting's `index.json` row, when there is an
    /// index.
    fn title_into_index(&self, locked: &Locked, meeting_id: &str, title: Value) -> Result<()> {
        let index_path = self.shared.base_path.join("index.json");
        if !index_path.exists() {
            return Ok(());
        }
        let mut index = read_json(&index_path)?;
        if let Some(Value::Array(rows)) = index.as_object_mut().and_then(|m| m.get_mut("meetings")) {
            retitle_row(rows, meeting_id, title)?;
        } else if let Some(other) = get(&index, "meetings")? {
            return Err(not_iterable(other));
        }
        locked.save_json(&index_path, &index)
    }
}

/// How [`local_participant_names`] names a local participant without a `name`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnnamedLocal {
    /// `""`, as the web server read it (`p.get("name", "")`): its prompts fall back to
    /// "User" or skip the empty name.
    Empty,
    /// The participant's id, as increments read it (`info.get("name", pid)`): the name
    /// is also stored as the increment's `participant_name`, so it must name someone.
    ParticipantId,
}

/// The names of the local participants (`is_local` true) of a meeting's `meta.json`,
/// in its order; a name that is not text is returned as it is.
///
/// # Errors
/// Participants of the wrong shape.
pub fn local_participant_names(meta: &Value, unnamed: UnnamedLocal) -> Result<Vec<Value>> {
    let empty = Value::Object(Map::new());
    let participants = items(get_or_empty(meta, "participants", &empty)?, "values")?;
    let mut names = Vec::new();
    for (pid, info) in participants.iter() {
        if get(info, "is_local")?.is_some_and(Value::truthy) {
            let name = get(info, "name")?.cloned().unwrap_or_else(|| match unnamed {
                UnnamedLocal::Empty => Value::from(""),
                UnnamedLocal::ParticipantId => Value::from(pid.as_str()),
            });
            names.push(name);
        }
    }
    Ok(names)
}

impl Drop for MeetingStorage {
    fn drop(&mut self) {
        // Python's executor thread outlives nothing either: let queued titles finish.
        let titles = self.shared.state().titles.take();
        if let Some(worker) = titles {
            drop(worker.jobs);
            let _ = worker.thread.join();
        }
    }
}

#[cfg(test)]
mod tests;
