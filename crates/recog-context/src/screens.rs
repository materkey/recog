//! The frames `recog context screenshot` gives an agent's chat: private files under
//! `<data dir>/context/screens/`, outside the meeting archive, kept for a day. Each
//! command and the live service's hourly cleanup remove the older ones.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::{ContextError, age, io_error};
use recog_core::image_parts::Format;
use recog_core::paths;

/// How long a saved frame stays.
pub const SCREEN_RETENTION: Duration = Duration::from_secs(24 * 3600);

/// The saved frames of one data directory.
pub struct ScreenStore {
    dir: PathBuf,
}

impl ScreenStore {
    #[must_use]
    pub fn new(data_dir: &Path) -> Self {
        Self { dir: data_dir.join("context").join("screens") }
    }

    /// Saves `bytes` under a new name of the format's extension and returns its full
    /// path; the name never comes from the frame's sender.
    ///
    /// # Errors
    /// The directory or the file cannot be created or written, or the directory is
    /// a link: someone else's pixels go nowhere but this private directory.
    pub fn save(&self, format: Format, bytes: &[u8]) -> Result<PathBuf, ContextError> {
        let dir = &self.dir;
        paths::mkdir_parents(dir, 0o700).map_err(io_error(dir))?;
        if !fs::symlink_metadata(dir).map_err(io_error(dir))?.is_dir() {
            let link = std::io::Error::other("the screens directory is a link, not a directory");
            return Err(io_error(dir)(link));
        }
        let name = format!("screen-{}.{}", uuid::Uuid::new_v4().simple(), format.extension());
        let path = dir.join(name);
        let temp = paths::create_unique(dir, ".", ".tmp", 0o600).map_err(io_error(dir))?;
        paths::replace_with(&path, temp, bytes, false, None).map_err(io_error(&path))?;
        Ok(path)
    }

    /// Removes every frame [`Self::save`] wrote, and every temp file a failed save
    /// left, older than [`SCREEN_RETENTION`]; best effort, a file that cannot be
    /// removed now goes next time. Nothing else is touched: no file of another name,
    /// and nothing at all when the directory is a link to somewhere else. How many
    /// were removed.
    pub fn remove_old(&self) -> usize {
        if fs::symlink_metadata(&self.dir).map_or(true, |meta| !meta.is_dir()) {
            return 0;
        }
        let Ok(entries) = fs::read_dir(&self.dir) else {
            return 0;
        };
        let ours = |entry: &fs::DirEntry| {
            entry.file_type().is_ok_and(|kind| kind.is_file()) && entry.file_name().to_str().is_some_and(written_here)
        };
        let old = |path: &Path| age(path).is_some_and(|age| age > SCREEN_RETENTION);
        entries
            .flatten()
            .filter(ours)
            .map(|entry| entry.path())
            .filter(|path| old(path) && fs::remove_file(path).is_ok())
            .count()
    }
}

/// A name [`ScreenStore::save`] gives: `screen-<32 hex>.png|jpg`, or its temp file
/// `.<32 hex>.tmp`.
fn written_here(name: &str) -> bool {
    let hex = |s: &str| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit());
    let frame = name
        .strip_prefix("screen-")
        .and_then(|rest| rest.strip_suffix(".png").or_else(|| rest.strip_suffix(".jpg")))
        .is_some_and(hex);
    frame || name.strip_prefix('.').and_then(|rest| rest.strip_suffix(".tmp")).is_some_and(hex)
}
