//! An archive has its own resource root. Installed services, permission-bearing
//! helpers and the unpacked extension need user-owned paths stable across upgrades.
use std::path::{Path, PathBuf};
use std::{fs, io};

#[cfg(target_os = "macos")]
mod macos;

pub fn runtime(home: &Path) -> PathBuf {
    home.join(".local/share/recog/runtime")
}
pub fn is_release(root: &Path) -> bool {
    root.join("recog-release").is_file()
}

fn copy_tree(source: &Path, dest: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(source)?;
    if meta.is_dir() {
        copy_dir(source, dest)
    } else if meta.is_file() {
        copy_file(source, dest)
    } else {
        Err(io::Error::other(format!("Unexpected release entry: {}", source.display())))
    }
}

fn copy_dir(source: &Path, dest: &Path) -> io::Result<()> {
    fs::create_dir_all(dest)?;
    for item in fs::read_dir(source)? {
        let item = item?;
        copy_tree(&item.path(), &dest.join(item.file_name()))?;
    }
    Ok(())
}

/// Through a temporary file beside the destination, so that a running program
/// is replaced, never rewritten in place.
fn copy_file(source: &Path, dest: &Path) -> io::Result<()> {
    let parent = dest.parent().ok_or_else(|| io::Error::other("No installation directory"))?;
    fs::create_dir_all(parent)?;
    let tmp = tempfile::NamedTempFile::new_in(parent)?;
    fs::copy(source, tmp.path())?;
    tmp.persist(dest)?;
    Ok(())
}

/// The program resources of a release, relative to its root.
const RESOURCES: [&str; 11] = [
    "bin",
    "crates/recog-web/static",
    "crates/recog-ai/prompts",
    "crates/speexdsp-aec/LICENSE",
    "crates/silero-vad/assets/LICENSE-silero",
    "crates/recog-live/macos",
    "crates/recog-zoom/macos",
    ".claude",
    "CHANGELOG.md",
    "LICENSE",
    ".env.example",
];

/// Only declared program resources are installed. Local settings and recordings
/// belong to the user.
pub fn prepare(source: &Path, dest: &Path, extension: bool) -> io::Result<()> {
    if source == dest {
        return Ok(());
    }
    fs::create_dir_all(dest)?;
    let lock = fs::File::open(dest)?;
    lock.lock()?;
    #[cfg(target_os = "macos")]
    macos::install_apps(source, dest)?;
    let platform = cfg!(target_os = "macos").then_some("sck_audio_capture");
    let dist = extension.then_some("browser-extension/dist");
    for path in RESOURCES.into_iter().chain(platform).chain(dist) {
        copy_tree(&source.join(path), &dest.join(path))?;
    }
    for marker in ["recog-homebrew", PACKAGE_MARKER] {
        mirror(&source.join(marker), &dest.join(marker))?;
    }
    copy_tree(&source.join("recog-release"), &dest.join("recog-release"))
}

/// A marker of how the release was installed follows the release installed
/// last: copied when it has one, removed when it has none.
fn mirror(source: &Path, dest: &Path) -> io::Result<()> {
    if source.is_file() {
        return copy_tree(source, dest);
    }
    fs::remove_file(dest).or_else(|e| if e.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(e) })
}

/// Written by the Linux packages (`deploy/linux/packages`): the package
/// manager that installed the release, `apt` or `pacman`.
const PACKAGE_MARKER: &str = "recog-package";

/// The package manager that owns this release, if a system package installed it.
pub fn package_manager(root: &Path) -> Option<String> {
    fs::read_to_string(root.join(PACKAGE_MARKER)).ok().map(|s| s.trim().to_owned())
}

/// The release the services were last started with. `recog-release` changes
/// as soon as the files are copied, before the services restart, so
/// `recog-upgrade.service` of the Linux packages compares the package with this.
pub const SERVICES_RELEASE: &str = "services-release";

/// Record that the services now run this root's release.
pub fn record_services_release(root: &Path) -> io::Result<()> {
    copy_tree(&root.join("recog-release"), &root.join(SERVICES_RELEASE))
}

/// The checked-in manifest contains built-in hosts. Custom matches are scoped
/// exactly like the checkout build, including Element's call iframe.
pub fn configure_extension(root: &Path, jitsi: &[String], matrix: &[String]) -> io::Result<()> {
    use serde_json::{Value, json};
    let mut manifest: Value = serde_json::from_str(include_str!("../../../browser-extension/manifest.json"))?;
    let jitsi: Vec<_> = jitsi.iter().map(|h| format!("{h}/*")).collect();
    let matrix_frames: Vec<_> = matrix.iter().map(|h| format!("{h}/widgets/element-call/*")).collect();
    manifest["host_permissions"].as_array_mut().unwrap().extend(jitsi.iter().chain(&matrix_frames).map(|s| json!(s)));
    manifest["content_scripts"][0]["matches"].as_array_mut().unwrap().extend(jitsi.iter().map(|s| json!(s)));
    if !matrix.is_empty() {
        manifest["content_scripts"]
            .as_array_mut()
            .unwrap()
            .push(json!({"js":["content.js"],"all_frames":true,"matches":matrix_frames,"run_at":"document_idle"}));
    }
    manifest["web_accessible_resources"][0]["matches"]
        .as_array_mut()
        .unwrap()
        .extend(jitsi.iter().map(|s| json!(s)).chain(matrix.iter().map(|h| json!(format!("{h}/*")))));
    let dir = root.join("browser-extension/dist");
    let temp = tempfile::NamedTempFile::new_in(&dir)?;
    serde_json::to_writer_pretty(temp.as_file(), &manifest)?;
    temp.persist(dir.join("manifest.json"))?;
    Ok(())
}

#[cfg(test)]
mod services_release_tests {
    use super::*;

    #[test]
    fn installation_hosts_when_the_extension_is_configured_then_its_manifest_matches_them() {
        let root = tempfile::tempdir().unwrap();
        let dist = root.path().join("browser-extension/dist");
        fs::create_dir_all(&dist).unwrap();
        let jitsi = ["https://meet.example.org".to_owned()];
        let matrix = ["https://element.example.org".to_owned()];
        configure_extension(root.path(), &jitsi, &matrix).unwrap();
        let manifest: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(dist.join("manifest.json")).unwrap()).unwrap();
        let has = |list: &serde_json::Value, value: &str| list.as_array().unwrap().iter().any(|v| v == value);
        assert!(has(&manifest["host_permissions"], "https://meet.example.org/*"));
        assert!(has(&manifest["host_permissions"], "https://element.example.org/widgets/element-call/*"));
        assert!(has(&manifest["content_scripts"][0]["matches"], "https://meet.example.org/*"));
        let element = manifest["content_scripts"].as_array().unwrap().last().unwrap();
        assert_eq!(element["all_frames"], true);
        assert!(has(&element["matches"], "https://element.example.org/widgets/element-call/*"));
        assert!(has(&manifest["web_accessible_resources"][0]["matches"], "https://element.example.org/*"));
    }

    #[test]
    fn no_installation_hosts_when_the_extension_is_configured_then_no_frame_script_is_added() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir_all(root.path().join("browser-extension/dist")).unwrap();
        configure_extension(root.path(), &[], &[]).unwrap();
        let written: serde_json::Value = serde_json::from_str(
            &fs::read_to_string(root.path().join("browser-extension/dist/manifest.json")).unwrap(),
        )
        .unwrap();
        let shipped: serde_json::Value =
            serde_json::from_str(include_str!("../../../browser-extension/manifest.json")).unwrap();
        assert_eq!(written["content_scripts"], shipped["content_scripts"]);
    }

    #[test]
    fn marker_when_the_installed_release_has_it_or_not_then_the_runtime_follows() {
        let release = tempfile::tempdir().unwrap();
        let runtime = tempfile::tempdir().unwrap();
        let (source, dest) = (release.path().join("recog-homebrew"), runtime.path().join("recog-homebrew"));
        fs::write(&source, "brew\n").unwrap();
        mirror(&source, &dest).unwrap();
        assert_eq!(fs::read_to_string(&dest).unwrap(), "brew\n");
        fs::remove_file(&source).unwrap();
        mirror(&source, &dest).unwrap();
        assert!(!dest.exists());
        mirror(&source, &dest).unwrap();
    }

    #[test]
    fn release_root_when_its_services_have_started_then_their_version_is_recorded_apart_from_its_files() {
        let root = tempfile::tempdir().unwrap();
        let recorded = || fs::read_to_string(root.path().join(SERVICES_RELEASE)).ok();
        fs::write(root.path().join("recog-release"), "v1.2.3\n").unwrap();
        assert_eq!(recorded(), None);
        record_services_release(root.path()).unwrap();
        assert_eq!(recorded().as_deref(), Some("v1.2.3\n"));
        fs::write(root.path().join("recog-release"), "v1.2.4\n").unwrap();
        assert_eq!(recorded().as_deref(), Some("v1.2.3\n"));
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    const RELEASE_FILES: [&str; 14] = [
        "bin/recog",
        "crates/recog-web/static/index.html",
        "crates/recog-ai/prompts/test",
        "crates/recog-live/macos/recog_launcher.swift",
        "crates/recog-zoom/macos/zoom_ax_probe.swift",
        "crates/speexdsp-aec/LICENSE",
        "crates/silero-vad/assets/LICENSE-silero",
        ".claude/agents/copilot-session.md",
        "CHANGELOG.md",
        "LICENSE",
        ".env.example",
        "browser-extension/dist/manifest.json",
        "recog-homebrew",
        "recog-release",
    ];

    fn unpacked() -> tempfile::TempDir {
        let package = tempfile::tempdir().unwrap();
        for path in RELEASE_FILES {
            let file = package.path().join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, path).unwrap();
        }
        package
    }

    #[test]
    fn given_an_archive_when_installed_twice_then_resources_and_notices_are_kept_with_the_runtime() {
        let package = unpacked();
        let home = tempfile::tempdir().unwrap();
        let root = runtime(home.path());
        prepare(package.path(), &root, false).unwrap();
        assert!(!root.join("browser-extension/dist").exists());
        prepare(package.path(), &root, true).unwrap();
        assert!(is_release(&root));
        assert!(root.join("browser-extension/dist/manifest.json").is_file());
        assert_eq!(fs::read(root.join("crates/speexdsp-aec/LICENSE")).unwrap(), b"crates/speexdsp-aec/LICENSE");
        assert_eq!(
            fs::read(root.join("crates/silero-vad/assets/LICENSE-silero")).unwrap(),
            b"crates/silero-vad/assets/LICENSE-silero"
        );
        assert!(!root.join("Recog.app").exists());
        prepare(&root, &root, true).unwrap();
    }

    #[test]
    fn given_a_package_install_when_an_archive_replaces_it_then_the_package_manager_is_forgotten() {
        let home = tempfile::tempdir().unwrap();
        let root = runtime(home.path());
        let release = |marker: Option<&str>| {
            let package = unpacked();
            if let Some(marker) = marker {
                fs::write(package.path().join("recog-package"), format!("{marker}\n")).unwrap();
            }
            package
        };
        prepare(release(Some("apt")).path(), &root, false).unwrap();
        assert_eq!(package_manager(&root).as_deref(), Some("apt"));
        prepare(release(None).path(), &root, false).unwrap();
        assert_eq!(package_manager(&root), None);
    }
}
