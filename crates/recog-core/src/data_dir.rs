//! The shared data root — the port of `get_data_dir()` in `recog/config.py`, which
//! `scripts/data-dir.sh` prints for the shell scripts.
//!
//! `~/.recog`, or the absolute (or `~/…`) `RECOG_DATA_DIR`. Without an explicit
//! override an installation whose data still lives in the checkout keeps the whole
//! root there, with a warning; data in both roots is a fatal conflict until
//! `recog migrate-data` resolves it.
//!
//! The environment is the one after `.env` is loaded (`install_config::load`, or
//! [`get_data_dir_process`]): Python imports `install_config` before resolving, so a
//! `RECOG_DATA_DIR` in `.env` counts there too. Known difference: Python's import also
//! fails on a malformed `config.toml`, which this resolution does not read.

use std::fmt;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use crate::install_config::Environ;
use crate::paths;
use crate::py;

/// Why no data root can be chosen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DataDirError {
    /// Python's `ValueError`: `RECOG_DATA_DIR` is relative.
    Relative(String),
    /// Python's `RuntimeError`: data in both roots.
    Conflict(String),
}

impl fmt::Display for DataDirError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Relative(message) | Self::Conflict(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for DataDirError {}

fn exists_or_symlink(path: &Path) -> bool {
    path.exists() || path.is_symlink()
}

/// `data_entries(root)`: the movable data, old speaker databases included, without
/// `.env`.
#[must_use]
pub fn data_entries(root: &Path) -> Vec<PathBuf> {
    let mut speakers: Vec<PathBuf> = fs::read_dir(root)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .filter(|name| name.starts_with("speakers") && name.ends_with(".json") && name.len() >= 13)
                .map(|name| root.join(name))
                .collect()
        })
        .unwrap_or_default();
    speakers.sort();
    ["meetings", "logs", "user-profile.json", "ai-settings.json", "privacy.json"]
        .iter()
        .map(|name| root.join(name))
        .chain(speakers)
        .filter(|path| exists_or_symlink(path))
        .collect()
}

/// The root Recog names by itself, when `RECOG_DATA_DIR` names no other.
fn own_root(environ: &Environ) -> PathBuf {
    paths::expanduser("~", environ).join(".recog")
}

/// `data_dir_target()`: the new root, the same for the CLI, setup and services
/// whatever the working directory.
///
/// # Errors
/// A relative `RECOG_DATA_DIR`.
pub fn data_dir_target(environ: &Environ) -> Result<PathBuf, DataDirError> {
    let value = py::strip(environ.get("RECOG_DATA_DIR").map_or("", String::as_str));
    let path = if value.is_empty() { own_root(environ) } else { paths::expanduser(value, environ) };
    if !path.is_absolute() {
        return Err(DataDirError::Relative("RECOG_DATA_DIR must be an absolute path (or start with ~/)".into()));
    }
    Ok(path)
}

/// `get_data_dir(repo_dir)`: only an explicit migration or the override moves an old
/// installation. The legacy warning goes to `warn`.
///
/// # Errors
/// A relative override, or data in both the checkout and the new root.
pub fn get_data_dir(repo_dir: &Path, environ: &Environ, warn: &mut dyn FnMut(String)) -> Result<PathBuf, DataDirError> {
    let target = data_dir_target(environ)?;
    if !py::strip(environ.get("RECOG_DATA_DIR").map_or("", String::as_str)).is_empty() {
        return Ok(target);
    }
    let legacy = data_entries(repo_dir);
    if !legacy.is_empty() && paths::resolve(repo_dir) != paths::resolve(&target) {
        if !data_entries(&target).is_empty() {
            return Err(DataDirError::Conflict(format!(
                "Recog data exists in both {} and {}; resolve the conflict before starting services \
                 (recog migrate-data).",
                repo_dir.display(),
                target.display()
            )));
        }
        warn(format!(
            "Recog: using legacy data in {}; run recog migrate-data to move it outside the checkout.",
            repo_dir.display()
        ));
        return Ok(repo_dir.to_path_buf());
    }
    Ok(target)
}

/// What `scripts/data-dir.sh` prints: [`get_data_dir`] over the process environment
/// with the repository's `.env` filling unset variables, as importing `recog.config`
/// does in Python (a `RECOG_DATA_DIR` in `.env` counts). The warning goes to stderr.
///
/// # Errors
/// As [`get_data_dir`].
pub fn get_data_dir_process(repo_dir: &Path) -> Result<PathBuf, DataDirError> {
    let mut environ: Environ = std::env::vars().collect();
    crate::install_config::load_dotenv(&repo_dir.join(".env"), &mut environ);
    get_data_dir(repo_dir, &environ, &mut |warning| eprintln!("{warning}"))
}

/// The data root for a command about to write into it: a missing root is created with
/// mode 0700, an existing one is left as it is. Meetings, recordings and logs are
/// written under the root with the default mode, so the root's mode is what keeps
/// another account of the same computer out of them.
///
/// # Errors
/// The root cannot be created.
pub fn create_private(root: &Path) -> io::Result<()> {
    paths::mkdir_parents(root, 0o700)
}

/// Setup's step: [`create_private`], and the repair of a root an earlier Recog created
/// with the default mode. Only `~/.recog`, the directory Recog names by itself, loses
/// the group's and others' bits. A root the person chose (`RECOG_DATA_DIR`, a link in
/// place of `~/.recog`, the checkout of an installation not migrated yet) may hold
/// other things or be shared on purpose, and no rule tells such a directory from one
/// given to Recog: its mode stays, and `notice` hears what to do. A mode that cannot
/// be changed is told the same way and stops nothing.
///
/// # Errors
/// The root cannot be created.
pub fn make_private(root: &Path, environ: &Environ, notice: &mut dyn FnMut(String)) -> io::Result<()> {
    create_private(root)?;
    if let Some(line) = closing_notice(root, &close_to_others(root, is_own_root(root, environ))) {
        notice(line);
    }
    Ok(())
}

/// Whether `root` is `~/.recog` itself: by that name, and a directory there, not a link.
fn is_own_root(root: &Path, environ: &Environ) -> bool {
    root == own_root(environ) && fs::symlink_metadata(root).is_ok_and(|found| found.is_dir())
}

/// What became of an existing root's mode.
#[derive(Debug)]
enum Closing {
    /// It had no group's or others' bits.
    Private,
    /// The group's and others' bits were taken off this mode.
    Closed(u32),
    /// It keeps this mode with its group's or others' bits: the person chose it.
    LeftOpen(u32),
    /// Its mode could not be read or changed.
    Failed(io::Error),
}

fn close_to_others(root: &Path, own: bool) -> Closing {
    let mode = match fs::metadata(root) {
        Ok(found) => found.permissions().mode() & 0o7777,
        Err(e) => return Closing::Failed(e),
    };
    if mode & 0o077 == 0 {
        return Closing::Private;
    }
    if !own {
        return Closing::LeftOpen(mode);
    }
    match fs::set_permissions(root, fs::Permissions::from_mode(mode & 0o7700)) {
        Ok(()) => Closing::Closed(mode),
        Err(e) => Closing::Failed(e),
    }
}

/// What the person is told; nothing about a root without group's or others' bits. The
/// notices name modes and claim no more: who can in fact open the root also depends on
/// the directories above it and on access lists, which are not read.
fn closing_notice(root: &Path, closing: &Closing) -> Option<String> {
    let root = root.display();
    match closing {
        Closing::Private => None,
        Closing::Closed(mode) => {
            Some(format!("Recog: changed the mode of the data directory {root} from {mode:o} to {:o}.", mode & 0o7700))
        }
        Closing::LeftOpen(mode) => Some(format!(
            "Recog: the data directory {root} has mode {mode:o}, which gives other accounts of this computer \
             permissions on it. Recog does not change the mode of a directory you chose (RECOG_DATA_DIR, a link, \
             the checkout): if nothing but Recog's data is in it, run chmod go-rwx on it."
        )),
        Closing::Failed(e) => Some(format!("Recog: cannot change the mode of the data directory {root}: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roots() -> (tempfile::TempDir, PathBuf, Environ) {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        let home = dir.path().join("home");
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(&home).unwrap();
        let environ: Environ = [("HOME".to_owned(), home.to_string_lossy().into_owned())].into();
        (dir, repo, environ)
    }

    fn quiet() -> impl FnMut(String) {
        |_| {}
    }

    #[test]
    fn fresh_checkout_when_resolving_then_data_is_outside_repo() {
        // given
        let (_dir, repo, environ) = roots();
        // when
        let root = get_data_dir(&repo, &environ, &mut quiet()).unwrap();
        // then
        assert_eq!(root, PathBuf::from(&environ["HOME"]).join(".recog"));
    }

    #[test]
    fn explicit_override_when_resolving_then_home_expands() {
        // given
        let (_dir, repo, mut environ) = roots();
        environ.insert("RECOG_DATA_DIR".into(), " ~/data ".into());
        // when / then
        assert_eq!(get_data_dir(&repo, &environ, &mut quiet()).unwrap(), PathBuf::from(&environ["HOME"]).join("data"));
    }

    #[test]
    fn relative_override_when_resolving_then_rejected() {
        // given
        let (_dir, repo, mut environ) = roots();
        environ.insert("RECOG_DATA_DIR".into(), "data".into());
        // when / then
        assert!(matches!(get_data_dir(&repo, &environ, &mut quiet()), Err(DataDirError::Relative(_))));
    }

    #[test]
    fn legacy_data_when_resolving_then_whole_root_stays_with_warning() {
        for entry in ["meetings", "logs", "user-profile.json", "ai-settings.json", "privacy.json", "speakers_old.json"]
        {
            // given
            let (_dir, repo, environ) = roots();
            if entry.ends_with(".json") {
                fs::write(repo.join(entry), "{}").unwrap();
            } else {
                fs::create_dir(repo.join(entry)).unwrap();
            }
            let mut warnings = Vec::new();
            // when
            let root = get_data_dir(&repo, &environ, &mut |w| warnings.push(w)).unwrap();
            // then
            assert_eq!(root, repo, "{entry}");
            assert!(warnings[0].contains("recog migrate-data"), "{entry}");
        }
    }

    #[test]
    fn two_populated_roots_when_resolving_then_conflict_is_visible() {
        // given
        let (_dir, repo, environ) = roots();
        fs::create_dir(repo.join("meetings")).unwrap();
        let target = PathBuf::from(&environ["HOME"]).join(".recog");
        fs::create_dir_all(target.join("logs")).unwrap();
        // when
        let error = get_data_dir(&repo, &environ, &mut quiet()).unwrap_err();
        // then
        assert!(matches!(&error, DataDirError::Conflict(m) if m.contains("both")));
    }

    #[test]
    fn leftover_settings_lock_when_resolving_then_not_mistaken_for_legacy_data() {
        // given
        let (_dir, repo, environ) = roots();
        fs::write(repo.join("ai-settings.json.lock"), "").unwrap();
        fs::write(repo.join("speakers.txt"), "").unwrap();
        // when / then
        assert_eq!(
            get_data_dir(&repo, &environ, &mut quiet()).unwrap(),
            PathBuf::from(&environ["HOME"]).join(".recog")
        );
    }

    #[test]
    fn a_broken_symlink_counts_as_legacy_data() {
        // given
        let (_dir, repo, environ) = roots();
        std::os::unix::fs::symlink(repo.join("nowhere"), repo.join("logs")).unwrap();
        // when / then
        assert_eq!(data_entries(&repo), vec![repo.join("logs")]);
        assert_eq!(get_data_dir(&repo, &environ, &mut quiet()).unwrap(), repo);
    }

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }

    fn directory(path: &Path, mode: u32) {
        fs::create_dir_all(path).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    /// The notices of setup's step for `root`.
    fn made_private(root: &Path, environ: &Environ) -> Vec<String> {
        let mut notices = Vec::new();
        make_private(root, environ, &mut |notice| notices.push(notice)).unwrap();
        notices
    }

    fn left_open(root: &Path, mode: &str) -> String {
        format!(
            "Recog: the data directory {} has mode {mode}, which gives other accounts of this computer \
             permissions on it. Recog does not change the mode of a directory you chose (RECOG_DATA_DIR, a link, \
             the checkout): if nothing but Recog's data is in it, run chmod go-rwx on it.",
            root.display()
        )
    }

    #[test]
    fn no_data_root_when_created_or_made_private_then_it_is_made_for_its_owner_and_nothing_is_said() {
        // given
        let (dir, _repo, environ) = roots();
        let (chosen, own) = (dir.path().join("volume/data"), own_root(&environ));
        // when
        create_private(&chosen).unwrap();
        let notices = [made_private(&own, &environ), made_private(&own, &environ)].concat();
        // then
        assert_eq!((mode(&chosen), mode(&own)), (0o700, 0o700));
        assert_eq!(notices, Vec::<String>::new());
    }

    #[test]
    fn recogs_own_root_with_others_bits_when_made_private_then_only_the_root_loses_them_and_the_notice_gives_both_modes()
     {
        // given
        let (_dir, _repo, environ) = roots();
        let own = own_root(&environ);
        directory(&own.join("meetings"), 0o755);
        directory(&own, 0o755);
        // when
        let notices = made_private(&own, &environ);
        // then
        assert_eq!((mode(&own), mode(&own.join("meetings"))), (0o700, 0o755));
        assert_eq!(
            notices,
            [format!("Recog: changed the mode of the data directory {} from 755 to 700.", own.display())]
        );
    }

    #[test]
    fn existing_root_with_others_bits_when_only_created_then_its_mode_stays() {
        // given
        let (_dir, _repo, environ) = roots();
        let own = own_root(&environ);
        directory(&own, 0o755);
        // when
        create_private(&own).unwrap();
        // then
        assert_eq!(mode(&own), 0o755);
    }

    #[test]
    fn root_the_person_chose_when_made_private_then_its_mode_stays_and_the_notice_says_what_to_do() {
        // given: a directory named in RECOG_DATA_DIR, the checkout, and a link in place of ~/.recog
        let (dir, repo, environ) = roots();
        let (named, disk, link) = (dir.path().join("shared"), dir.path().join("disk"), own_root(&environ));
        directory(&named, 0o775);
        directory(&repo, 0o755);
        directory(&disk, 0o750);
        std::os::unix::fs::symlink(&disk, &link).unwrap();
        // when
        let notices = [&named, &repo, &link].map(|root| made_private(root, &environ));
        // then
        assert_eq!([mode(&named), mode(&repo), mode(&disk)], [0o775, 0o755, 0o750]);
        assert_eq!(
            notices,
            [vec![left_open(&named, "775")], vec![left_open(&repo, "755")], vec![left_open(&link, "750")]]
        );
    }

    #[test]
    fn chosen_root_without_others_bits_when_made_private_then_nothing_is_said() {
        // given
        let (dir, _repo, environ) = roots();
        let named = dir.path().join("named");
        directory(&named, 0o700);
        // when
        let notices = made_private(&named, &environ);
        // then
        assert_eq!((mode(&named), notices), (0o700, Vec::new()));
    }

    #[test]
    fn data_root_that_cannot_be_made_when_made_private_then_the_error_is_returned() {
        // given
        let (dir, _repo, environ) = roots();
        let file = dir.path().join("file");
        fs::write(&file, "").unwrap();
        // when
        let made = make_private(&file, &environ, &mut quiet());
        // then
        assert!(made.is_err());
        assert_eq!(mode(&file) & 0o700, 0o600);
    }

    #[test]
    fn data_root_whose_mode_cannot_be_read_or_changed_when_reported_then_the_notice_says_why() {
        // given
        let root = Path::new("/disk/data");
        // when
        let unread = close_to_others(Path::new("/recog-no-such-directory"), true);
        let notice = closing_notice(root, &Closing::Failed(io::Error::other("Operation not permitted")));
        // then
        assert!(matches!(unread, Closing::Failed(ref e) if e.kind() == io::ErrorKind::NotFound), "{unread:?}");
        assert_eq!(
            notice.as_deref(),
            Some("Recog: cannot change the mode of the data directory /disk/data: Operation not permitted")
        );
    }
}
