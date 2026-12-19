//! A chat's reading position in the current call (`recog context`): one private cursor
//! file per chat under `<data dir>/context/`, holding the meeting, where the chat
//! attached, how far it has read, what it was given of every row, and the speaker
//! aliases it has numbered.

#![forbid(unsafe_code)]

mod scan;
pub use scan::*;
mod screens;
pub use screens::*;

use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use recog_core::pyjson::{self, Map, Value, object};
use recog_core::{paths, privacy};

/// A cursor nobody read for this long belongs to a chat that is gone; the next attach
/// removes it.
pub const STALE_CURSOR_DAYS: u64 = 7;

/// One read of a cursor: the changed and the new rows, whether a further page waits,
/// and, once the call ended, when reading stopped and whether the meeting has been
/// opened again since. `cursor` is set while the call is followed; `aliases` are the
/// meeting's speakers as this cursor numbered them ([`privacy::extend_aliases`]), kept
/// from read to read so that a relabelled row never renumbers a speaker.
#[derive(Debug, Clone, PartialEq)]
pub struct Batch {
    pub meeting_id: String,
    pub cursor: Option<String>,
    pub corrections: Vec<Value>,
    pub rows: Vec<Value>,
    pub more: bool,
    pub stopped: Option<String>,
    pub reopened: bool,
    pub aliases: Map,
}

/// What a cursor's call is now, without reading it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peek {
    pub meeting_id: String,
    /// The call goes on ([`call_going_on`]).
    pub live: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextError {
    UnknownCursor(String),
    MeetingGone(String),
    /// A file or directory that could not be read or written, with the OS's reason.
    Io(String),
}

impl fmt::Display for ContextError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownCursor(cursor) => write!(
                f,
                "Курсор {cursor} закрыт или не найден: звонок закончился или подписку отключили. \
                 Чтобы слушать новый звонок, подключитесь заново."
            ),
            Self::MeetingGone(id) => write!(f, "Встреча {id} удалена, курсор закрыт."),
            Self::Io(text) => f.write_str(text),
        }
    }
}

impl std::error::Error for ContextError {}

fn io_error(path: &Path) -> impl FnOnce(io::Error) -> ContextError + '_ {
    move |error| ContextError::Io(format!("{}: {error}", path.display()))
}

/// The file's text, `None` when it does not exist.
fn read_optional(path: &Path) -> Result<Option<String>, ContextError> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(io_error(path)(error)),
    }
}

/// A cursor is 16 lowercase hex digits; anything else names no file.
fn is_cursor(text: &str) -> bool {
    text.len() == 16 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_cursor_file(path: &Path) -> bool {
    path.extension() == Some(OsStr::new("json")) && path.file_stem().and_then(OsStr::to_str).is_some_and(is_cursor)
}

fn age(path: &Path) -> Option<Duration> {
    SystemTime::now().duration_since(fs::metadata(path).ok()?.modified().ok()?).ok()
}

fn index_field(value: &Value, key: &str) -> Option<usize> {
    usize::try_from(value.get(key)?.as_int()?).ok()
}

fn seen_field(value: &Value) -> Option<Vec<String>> {
    value.get("seen")?.as_array()?.iter().map(|s| s.as_str().map(str::to_owned)).collect()
}

/// What a cursor file holds.
struct Cursor {
    meeting_id: String,
    position: Position,
    aliases: Map,
}

/// `None` for a file that is not a cursor.
fn parse_cursor(text: &str) -> Option<Cursor> {
    let value = pyjson::loads(text).ok()?;
    let meeting_id = value.get("meeting_id")?.as_str()?.to_owned();
    let position = Position {
        start: index_field(&value, "start")?,
        next: index_field(&value, "next")?,
        seen: seen_field(&value)?,
    };
    Some(Cursor { meeting_id, position, aliases: value.get("aliases")?.as_object()?.clone() })
}

/// The meeting's `ended_at`, `None` while it is open; the outer `None` when the meeting
/// is gone. Read before the transcript, so a close written in between is seen next time.
fn ended_at(meeting: &Path) -> Result<Option<Option<String>>, ContextError> {
    let path = meeting.join("meta.json");
    let Some(text) = read_optional(&path)? else {
        return Ok(None);
    };
    let meta = pyjson::loads(&text).map_err(|e| ContextError::Io(format!("{}: {e}", path.display())))?;
    Ok(Some(meta.get("ended_at").and_then(Value::as_str).map(str::to_owned)))
}

fn transcript_rows(meeting: &Path) -> Result<Vec<Option<Value>>, ContextError> {
    let text = read_optional(&meeting.join("transcript.jsonl"))?;
    Ok(complete_rows(&text.unwrap_or_default()))
}

impl Batch {
    fn of(meeting_id: String, cursor: &str, scan: Scan, ended_at: Option<String>, aliases: Map) -> Self {
        let ended = scan.state == CallState::Ended;
        Self {
            meeting_id,
            cursor: (!ended).then(|| cursor.to_owned()),
            corrections: scan.corrections,
            rows: scan.rows,
            more: scan.more,
            stopped: if ended { scan.stopped.or(ended_at) } else { None },
            reopened: scan.reopened,
            aliases,
        }
    }
}

/// The cursors of one data directory and the meetings they read.
pub struct ContextStore {
    meetings: PathBuf,
    cursors: PathBuf,
}

impl ContextStore {
    #[must_use]
    pub fn new(data_dir: &Path) -> Self {
        Self { meetings: data_dir.join("meetings"), cursors: data_dir.join("context") }
    }

    fn cursor_path(&self, cursor: &str) -> PathBuf {
        self.cursors.join(format!("{cursor}.json"))
    }

    /// A new cursor on the meeting, positioned after its rows so far. Cursors older
    /// than [`STALE_CURSOR_DAYS`] are removed first.
    ///
    /// # Errors
    /// The transcript or the cursor directory cannot be read or written.
    pub fn attach(&self, meeting_id: &str) -> Result<String, ContextError> {
        self.remove_stale();
        let count = transcript_rows(&self.meetings.join(meeting_id))?.len();
        let cursor = uuid::Uuid::new_v4().simple().to_string()[..16].to_owned();
        let position = Position { start: count, next: count, seen: Vec::new() };
        self.save(&cursor, &Cursor { meeting_id: meeting_id.to_owned(), position, aliases: Map::new() })?;
        Ok(cursor)
    }

    /// One page of what the cursor has not been given yet; the position moves past
    /// what the page holds, and the cursor is removed with the last page of its call.
    ///
    /// # Errors
    /// The cursor is unknown, its meeting is gone (the cursor is removed), or a file
    /// cannot be read or written.
    pub fn read(&self, cursor: &str, budget: usize) -> Result<Batch, ContextError> {
        let Cursor { meeting_id, position, mut aliases } = self.load(cursor)?;
        let meeting = self.meetings.join(&meeting_id);
        let Some(ended_at) = ended_at(&meeting)? else {
            let _ = self.remove(cursor);
            return Err(ContextError::MeetingGone(meeting_id));
        };
        let rows = transcript_rows(&meeting)?;
        privacy::extend_aliases(&mut aliases, rows.iter().flatten());
        let scan = scan(&rows, ended_at.is_some(), &position, budget);
        if scan.state == CallState::Ended {
            self.remove(cursor)?;
        } else {
            let kept =
                Cursor { meeting_id: meeting_id.clone(), position: scan.position.clone(), aliases: aliases.clone() };
            self.save(cursor, &kept)?;
        }
        Ok(Batch::of(meeting_id, cursor, scan, ended_at, aliases))
    }

    /// The cursor's meeting and whether its call goes on; the cursor is neither moved
    /// nor removed, so the chat still reads the rest of its call.
    ///
    /// # Errors
    /// The cursor is unknown, its meeting is gone, or a file cannot be read.
    pub fn peek(&self, cursor: &str) -> Result<Peek, ContextError> {
        let Cursor { meeting_id, position, .. } = self.load(cursor)?;
        let meeting = self.meetings.join(&meeting_id);
        let Some(ended_at) = ended_at(&meeting)? else {
            return Err(ContextError::MeetingGone(meeting_id));
        };
        let live = call_going_on(&transcript_rows(&meeting)?, ended_at.is_some(), position.start);
        Ok(Peek { meeting_id, live })
    }

    /// Removes the cursor.
    ///
    /// # Errors
    /// The cursor is unknown, or its file cannot be removed.
    pub fn detach(&self, cursor: &str) -> Result<(), ContextError> {
        if is_cursor(cursor) && self.remove(cursor)? {
            return Ok(());
        }
        Err(ContextError::UnknownCursor(cursor.to_owned()))
    }

    fn load(&self, cursor: &str) -> Result<Cursor, ContextError> {
        let unknown = || ContextError::UnknownCursor(cursor.to_owned());
        if !is_cursor(cursor) {
            return Err(unknown());
        }
        let text = read_optional(&self.cursor_path(cursor))?.ok_or_else(unknown)?;
        parse_cursor(&text).ok_or_else(unknown)
    }

    fn save(&self, cursor: &str, state: &Cursor) -> Result<(), ContextError> {
        let dir = &self.cursors;
        paths::mkdir_parents(dir, 0o700).map_err(io_error(dir))?;
        let Cursor { meeting_id, position, aliases } = state;
        let value = object([
            ("meeting_id", Value::from(meeting_id.as_str())),
            ("start", Value::Int(position.start as i128)),
            ("next", Value::Int(position.next as i128)),
            ("seen", Value::from(position.seen.clone())),
            ("aliases", Value::Object(aliases.clone())),
        ]);
        let path = self.cursor_path(cursor);
        let temp = paths::create_unique(dir, ".", ".tmp", 0o600).map_err(io_error(dir))?;
        paths::replace_with(&path, temp, pyjson::dumps(&value, None).as_bytes(), false, None).map_err(io_error(&path))
    }

    /// Whether there was a file to remove.
    fn remove(&self, cursor: &str) -> Result<bool, ContextError> {
        let path = self.cursor_path(cursor);
        match fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(io_error(&path)(error)),
        }
    }

    /// Best effort: a cursor that cannot be removed now is tried again next attach.
    fn remove_stale(&self) {
        let Ok(entries) = fs::read_dir(&self.cursors) else {
            return;
        };
        let limit = Duration::from_secs(STALE_CURSOR_DAYS * 86_400);
        for path in entries.flatten().map(|entry| entry.path()) {
            if is_cursor_file(&path) && age(&path).is_some_and(|age| age > limit) {
                let _ = fs::remove_file(path);
            }
        }
    }
}

#[cfg(test)]
mod tests;
