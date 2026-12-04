//! `recog context attach | read <cursor> | detach <cursor>`: an agent's chat follows one
//! call of the current conference from the moment it attaches to the end of that call
//! (docs/usage.md, "Following a call in an agent's chat"). Every attach and read
//! applies the AI functions level and every read the Privacy setting as they are at
//! that moment; the output is plain lines, header lines first, meeting text one line
//! per row. `screenshot [<cursor>]` gives the chat a frame of each screen share of the
//! other participants, saved under `<data dir>/context/screens/` for a day.

use std::path::Path;

use recog_ai::settings::{AiSettingsStore, access_of};
use recog_core::meeting_context::{Batch, ContextStore, ScreenStore};
use recog_core::meeting_storage::MeetingStorage;
use recog_core::privacy::{self, PrivacySource as _, PrivacyStore};
use recog_core::pyjson::{Map, Value};
use recog_core::time::Clock;

use crate::cli::args::ContextArgs;
use crate::cli::meetings::{Printed, ts_to_local, uncertain_suffix};
use crate::cli::snapshot_client::{self, BridgeTarget, Share, Snapshot, SnapshotError};

/// How much one read prints, by `row_cost`: under the 30 000 characters Claude Code
/// shows a model whole.
pub const READ_BUDGET_CHARS: usize = 20_000;

const NO_CONFERENCE: &str = "Сейчас нет конференции: подключиться можно, когда звонок уже идёт.";
const NO_CONFERENCE_TO_SHOOT: &str =
    "Сейчас нет конференции: снимок демонстрации можно получить, когда звонок уже идёт.";
const PRIVACY_NO_SCREENS: &str = "Включена настройка Privacy: снимок экрана не выдаётся. Имена и лица участников \
     видны в самом кадре, а псевдонимы Privacy к картинке не применить.";
const OLD_SERVICE: &str =
    "Снимок не получен: служба Recog старше команды, выполните `recog service restart` вне звонка.";
const CALL_CHANGED: &str = "Звонок закончился или сменился, пока шёл запрос снимка.";
const NOT_IN_TIME: &str = "Снимок не пришёл вовремя: расширение в звонке не ответило.";
const UNSUPPORTED: &str = "Расширение Recog в этом звонке не умеет снимать демонстрацию экрана: обновите расширение \
     в Chrome (Reload в chrome://extensions) и в настольном Толке (`bin/recog desktop enable --app …`, затем \
     перезапуск Толка).";
/// Characters of a sharer's name printed on its `by:` line.
const NAME_CHARS: usize = 100;

/// Runs one `recog context` action against the data directory's settings and cursors;
/// `screenshot` asks `bridge`.
#[must_use]
pub fn run(
    storage: &MeetingStorage,
    data_dir: &Path,
    args: &ContextArgs,
    zone: &dyn Clock,
    bridge: &BridgeTarget,
) -> Printed {
    let result = match args {
        ContextArgs::Attach => attach(storage, data_dir),
        ContextArgs::Read(cursor) => read(data_dir, cursor, zone),
        ContextArgs::Detach(cursor) => detach(data_dir, cursor),
        ContextArgs::Screenshot(cursor) => screenshot(storage, data_dir, cursor.as_deref(), bridge),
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

/// The newest meeting not ended whose source is a conference; `none` without one.
fn current_conference(storage: &MeetingStorage, none: &str) -> Result<Value, String> {
    let active = storage.list_active_meetings().map_err(|e| e.to_string())?;
    let conference = |meeting: &&Value| storage.is_conference_source(meeting.get("source").and_then(Value::as_str));
    active.iter().find(conference).cloned().ok_or_else(|| none.to_owned())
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
    let meeting = current_conference(storage, NO_CONFERENCE)?;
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

/// The AI functions level allows the request and Privacy is off: a frame shows names
/// and faces that no alias covers. Checked before the request and again before
/// anything is written.
fn allow_screens(data_dir: &Path) -> Result<(), String> {
    allow_ai(data_dir)?;
    if privacy_on(data_dir)? { Err(PRIVACY_NO_SCREENS.to_owned()) } else { Ok(()) }
}

/// The meeting of the cursor's call while that call goes on; the cursor stays as it is.
fn call_of_cursor(data_dir: &Path, cursor: &str) -> Result<String, String> {
    let peek = ContextStore::new(data_dir).peek(cursor).map_err(|e| e.to_string())?;
    if peek.live {
        Ok(peek.meeting_id)
    } else {
        Err(format!(
            "Звонок курсора {cursor} закончился или был перезапущен: снимок экрана этого звонка уже не получить."
        ))
    }
}

fn screenshot(
    storage: &MeetingStorage,
    data_dir: &Path,
    cursor: Option<&str>,
    bridge: &BridgeTarget,
) -> Result<String, String> {
    let screens = ScreenStore::new(data_dir);
    screens.remove_old();
    allow_screens(data_dir)?;
    let meeting_id = meeting_to_shoot(storage, data_dir, cursor)?;
    let snapshot = snapshot_client::request(bridge, &meeting_id).map_err(refusal)?;
    // A frame that came after the settings or the call changed is not written.
    allow_screens(data_dir)?;
    if let Some(cursor) = cursor {
        call_of_cursor(data_dir, cursor)?;
    }
    snapshot_lines(&screens, &meeting_id, &snapshot)
}

/// The cursor's meeting while its call goes on, else the current conference.
fn meeting_to_shoot(storage: &MeetingStorage, data_dir: &Path, cursor: Option<&str>) -> Result<String, String> {
    match cursor {
        Some(cursor) => call_of_cursor(data_dir, cursor),
        None => Ok(text_of(&current_conference(storage, NO_CONFERENCE_TO_SHOOT)?, "id").to_owned()),
    }
}

/// The answer's lines, each share's frame saved.
fn snapshot_lines(screens: &ScreenStore, meeting_id: &str, snapshot: &Snapshot) -> Result<String, String> {
    let status = if snapshot.shares.is_empty() { "none" } else { "ok" };
    let mut out = format!("status: {status}\nmeeting: {meeting_id}\n");
    for share in &snapshot.shares {
        out.push_str(&share_lines(screens, share)?);
    }
    if snapshot.own_sharing {
        out.push_str("own: yes\n");
    }
    Ok(out)
}

/// `share:`, `by:` when the sharer is named, then `image:` and `size:` of the saved
/// frame or `missing:` with why there is none.
fn share_lines(screens: &ScreenStore, share: &Share) -> Result<String, String> {
    let mut out = format!("share: {}\n", share.index + 1);
    let name: String = one_line(share.name.as_deref().unwrap_or("")).trim().chars().take(NAME_CHARS).collect();
    if !name.is_empty() {
        out.push_str(&format!("by: {name}\n"));
    }
    match &share.frame {
        Ok(image) => {
            let path = screens.save(image.format, &image.bytes).map_err(|e| e.to_string())?;
            out.push_str(&format!("image: {}\nsize: {}x{}\n", path.display(), image.width, image.height));
        }
        Err(reason) => out.push_str(&format!("missing: {reason}\n")),
    }
    Ok(out)
}

fn refusal(error: SnapshotError) -> String {
    match error {
        SnapshotError::Unreachable(reason) => format!("Не удалось связаться со службой Recog: {reason}"),
        SnapshotError::OldService => OLD_SERVICE.to_owned(),
        SnapshotError::Closed => "Служба Recog закрыла соединение, не прислав снимок.".to_owned(),
        SnapshotError::Timeout => NOT_IN_TIME.to_owned(),
        SnapshotError::Refused(reason) => refused(&reason),
        SnapshotError::Invalid(detail) => format!("Ответ расширения не прошёл проверку: {detail}"),
    }
}

/// The error word of the answer, from the bridge or the extension, as the user reads it.
fn refused(reason: &str) -> String {
    REFUSALS
        .iter()
        .find(|(words, _)| words.contains(&reason))
        .map_or_else(|| format!("Снимок не получен: {reason}."), |(_, text)| (*text).to_owned())
}

/// The error words of an answer and what the user reads for each.
const REFUSALS: [(&[&str], &str); 8] = [
    (&["privacy"], PRIVACY_NO_SCREENS),
    (&["ai_off"], recog_ai::error::DISABLED),
    (&["settings_unreadable"], "Не удалось прочитать настройки Recog: снимок экрана не выдаётся."),
    (&["unsupported"], UNSUPPORTED),
    (&["no_meeting"], NO_CONFERENCE_TO_SHOOT),
    (&["meeting_changed", "meeting_ended", "owner_gone", "owner_changed"], CALL_CHANGED),
    (&["busy"], "Служба Recog уже ждёт несколько снимков: повторите запрос чуть позже."),
    (&["timeout"], NOT_IN_TIME),
];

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
