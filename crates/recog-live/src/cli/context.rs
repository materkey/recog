//! `recog context attach | read <cursor> | detach <cursor>`: an agent's chat follows one
//! call of the current conference from the moment it attaches to the end of that call
//! (docs/usage.md, "Following a call in an agent's chat"). Every attach and read
//! applies the AI functions level and every read the Privacy setting as they are at
//! that moment; the output is plain lines, header lines first, meeting text one line
//! per row.

use std::path::Path;

use recog_ai::settings::{AiSettingsStore, access_of};
use recog_core::meeting_context::{Batch, ContextStore};
use recog_core::meeting_storage::MeetingStorage;
use recog_core::privacy::{self, PrivacySource as _, PrivacyStore};
use recog_core::pyjson::{Map, Value};
use recog_core::time::Clock;

use crate::cli::args::ContextArgs;
use crate::cli::meetings::{Printed, ts_to_local, uncertain_suffix};

/// How much one read prints, by `row_cost`: under the 30 000 characters Claude Code
/// shows a model whole.
pub const READ_BUDGET_CHARS: usize = 20_000;

const NO_CONFERENCE: &str = "Сейчас нет конференции: подключиться можно, когда звонок уже идёт.";

/// Runs one `recog context` action against the data directory's settings and cursors.
#[must_use]
pub fn run(storage: &MeetingStorage, data_dir: &Path, args: &ContextArgs, zone: &dyn Clock) -> Printed {
    let result = match args {
        ContextArgs::Attach => attach(storage, data_dir),
        ContextArgs::Read(cursor) => read(data_dir, cursor, zone),
        ContextArgs::Detach(cursor) => detach(data_dir, cursor),
    };
    match result {
        Ok(stdout) => Printed { stdout, stderr: String::new(), code: 0 },
        Err(message) => Printed { stdout: String::new(), stderr: format!("{message}\n"), code: 1 },
    }
}

/// The AI functions level allows a manual request; an unreadable settings file refuses
/// as `copilot_launch` does, never read as a level.
fn allow_ai(data_dir: &Path) -> Result<(), String> {
    let snapshot = AiSettingsStore::new(data_dir, None).read().map_err(|e| e.to_string())?;
    if access_of(&snapshot).allows_manual() { Ok(()) } else { Err(recog_ai::error::DISABLED.to_owned()) }
}

fn privacy_on(data_dir: &Path) -> Result<bool, String> {
    let store = PrivacyStore::new(data_dir);
    let privacy =
        store.read().map_err(|e| format!("Не удалось прочитать настройку Privacy: {}: {e}", store.path.display()))?;
    Ok(privacy.enabled)
}

/// The newest meeting not ended whose source is a conference.
fn current_conference(storage: &MeetingStorage) -> Result<Value, String> {
    let active = storage.list_active_meetings().map_err(|e| e.to_string())?;
    let conference = |meeting: &&Value| storage.is_conference_source(meeting.get("source").and_then(Value::as_str));
    active.iter().find(conference).cloned().ok_or_else(|| NO_CONFERENCE.to_owned())
}

/// The text with every control character a space, so meeting content stays on its line.
fn one_line(text: &str) -> String {
    text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect()
}

fn text_of<'a>(row: &'a Value, key: &str) -> &'a str {
    row.get(key).and_then(Value::as_str).unwrap_or("")
}

fn next_line(cursor: &str, more: bool) -> String {
    if more {
        format!("next: run \"recog context read {cursor}\" again now: the rest is not printed yet\n")
    } else {
        format!("next: run \"recog context read {cursor}\" before answering the next message in this chat\n")
    }
}

fn attach(storage: &MeetingStorage, data_dir: &Path) -> Result<String, String> {
    allow_ai(data_dir)?;
    let meeting = current_conference(storage)?;
    let id = text_of(&meeting, "id");
    let cursor = ContextStore::new(data_dir).attach(id).map_err(|e| e.to_string())?;
    let mut out = format!("cursor: {cursor}\nmeeting: {id}\n");
    let title = one_line(text_of(&meeting, "title"));
    if !title.is_empty() {
        out.push_str(&format!("title: {title}\n"));
    }
    out.push_str(&next_line(&cursor, false));
    Ok(out)
}

fn read(data_dir: &Path, cursor: &str, zone: &dyn Clock) -> Result<String, String> {
    allow_ai(data_dir)?;
    let privacy = privacy_on(data_dir)?;
    let batch = ContextStore::new(data_dir).read(cursor, READ_BUDGET_CHARS).map_err(|e| e.to_string())?;
    let aliases = privacy.then_some(&batch.aliases);
    let mut out = header(&batch, privacy, zone);
    for row in &batch.corrections {
        out.push_str(&format!("corrected {}\n", row_line(row, aliases, zone, "(текст удалён)")));
    }
    for row in &batch.rows {
        out.push_str(&format!("{}\n", row_line(row, aliases, zone, "")));
    }
    Ok(out)
}

fn detach(data_dir: &Path, cursor: &str) -> Result<String, String> {
    ContextStore::new(data_dir).detach(cursor).map_err(|e| e.to_string())?;
    Ok(format!("detached: {cursor}\n"))
}

/// The lines before the rows: what Recog says about this read.
fn header(batch: &Batch, privacy: bool, zone: &dyn Clock) -> String {
    let status = if batch.cursor.is_some() { "live" } else { "ended" };
    let mut out = format!("status: {status}\n");
    if let Some(cursor) = &batch.cursor {
        out.push_str(&format!("cursor: {cursor}\n"));
    }
    out.push_str(&format!("meeting: {}\n", batch.meeting_id));
    let flags = [(privacy, "privacy: on\n"), (batch.more, "more: yes\n")];
    out.extend(flags.iter().filter(|(on, _)| *on).map(|(_, line)| *line));
    if let Some(stopped) = &batch.stopped {
        out.push_str(&format!("stopped: [{}]\n", ts_to_local(stopped, zone)));
    }
    if batch.reopened {
        out.push_str("reopened: yes\n");
    }
    if let Some(cursor) = &batch.cursor {
        out.push_str(&next_line(cursor, batch.more));
    }
    out
}

/// `#<id> [HH:MM:SS] <speaker><suffix>: <text>`, the speaker aliased when Privacy is
/// on, `empty` in place of an empty text.
fn row_line(row: &Value, aliases: Option<&Map>, zone: &dyn Clock, empty: &str) -> String {
    let row = aliases.map_or_else(|| row.clone(), |aliases| privacy::mask_row(row, aliases));
    let id = row.get("id").map(Value::py_str).unwrap_or_default();
    let local = ts_to_local(text_of(&row, "ts"), zone);
    let time = if local.is_empty() { one_line(text_of(&row, "ts_display")) } else { local };
    let speaker = one_line(text_of(&row, "speaker"));
    let text = one_line(text_of(&row, "text"));
    let text = if text.is_empty() { empty.to_owned() } else { text };
    format!("#{id} [{time}] {speaker}{}: {text}", uncertain_suffix(&row))
}
