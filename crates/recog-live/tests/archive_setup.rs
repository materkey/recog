//! `recog setup` run from an unpacked release: it installs the release into the
//! user's runtime directory. Linux only: on macOS the release also carries signed
//! applications, which this layout does not build.
#![cfg(target_os = "linux")]

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Output;

/// What `recog_install::distribution::prepare` copies on Linux, as files.
const RELEASE_FILES: [&str; 13] = [
    "crates/recog-web/static/index.html",
    "crates/recog-ai/prompts/summary.md",
    "crates/speexdsp-aec/LICENSE",
    "crates/silero-vad/assets/LICENSE-silero",
    "crates/recog-live/macos/recog_launcher.swift",
    "crates/recog-zoom/macos/zoom_ax_probe.swift",
    ".claude/agents/copilot-session.md",
    "CHANGELOG.md",
    "LICENSE",
    ".env.example",
    "browser-extension/dist/manifest.json",
    "browser-extension/dist/injected.js",
    "recog-release",
];

struct Release {
    temp: tempfile::TempDir,
    package: PathBuf,
}

impl Release {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let package = temp.path().join("recog");
        for path in RELEASE_FILES {
            let file = package.join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, path).unwrap();
        }
        fs::write(package.join("recog-release"), "v9.9.9\n").unwrap();
        fs::write(package.join(".env.example"), "EXAMPLE=1\n").unwrap();
        fs::write(
            package.join("browser-extension/dist/manifest.json"),
            include_str!("../../../browser-extension/manifest.json"),
        )
        .unwrap();
        fs::create_dir_all(package.join("bin")).unwrap();
        common::place_recog(&package.join("bin/recog"));
        for dir in ["home", "units"] {
            fs::create_dir_all(temp.path().join(dir)).unwrap();
        }
        Self { temp, package }
    }

    fn runtime(&self) -> PathBuf {
        self.temp.path().join("home/.local/share/recog/runtime")
    }

    fn units(&self) -> PathBuf {
        self.temp.path().join("units")
    }

    fn setup(&self, args: &[&str]) -> Output {
        let home = self.temp.path().join("home");
        common::under_usual_umask(&self.package.join("bin/recog"))
            .arg("setup")
            .args(args)
            .env_clear()
            .envs(std::env::var_os("LLVM_PROFILE_FILE").map(|v| ("LLVM_PROFILE_FILE", v)))
            .env("HOME", &home)
            .env("PATH", "/usr/bin:/bin")
            .env("RECOG_SERVICE_OS", "Linux")
            .env("SVC_UNIT_DIR", self.units())
            .env("RECOG_DATA_DIR", self.temp.path().join("data"))
            .env("RECOG_CONFIG_FILE", self.temp.path().join("none.toml"))
            .current_dir(&home)
            .output()
            .unwrap()
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn unpacked_release_when_set_up_without_services_then_it_is_installed_into_the_runtime() {
    // given
    let release = Release::new();
    // when
    let plan = release.setup(&["--dry-run"]);
    let installed = release.setup(&["--no-services", "--no-prefetch"]);
    // then
    assert!(plan.status.success(), "{}", text(&plan.stderr));
    assert_eq!(text(&plan.stdout), format!("Would install release v9.9.9 in {}\n", release.runtime().display()));
    assert!(installed.status.success(), "{}", text(&installed.stderr));
    let runtime = release.runtime();
    assert!(Path::new(&runtime.join("bin/recog")).is_file());
    assert_eq!(fs::read_to_string(runtime.join("recog-release")).unwrap(), "v9.9.9\n");
    assert_eq!(fs::read_to_string(runtime.join(".env")).unwrap(), "EXAMPLE=1\n");
    let manifest: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(runtime.join("browser-extension/dist/manifest.json")).unwrap())
            .unwrap();
    assert!(manifest["content_scripts"].is_array());
    assert!(text(&installed.stdout).contains("Load unpacked"));
    let data = fs::metadata(release.temp.path().join("data")).unwrap();
    assert_eq!((data.is_dir(), data.permissions().mode() & 0o777), (true, 0o700));
    assert!(!runtime.join("services-release").exists());
}

#[test]
fn live_service_of_another_checkout_when_a_release_is_set_up_then_nothing_is_installed() {
    // given
    let release = Release::new();
    fs::write(release.units().join("recog-live.service"), "[Service]\nWorkingDirectory=/elsewhere\n").unwrap();
    // when
    let refused = release.setup(&["--no-services", "--no-prefetch", "--no-extension"]);
    // then
    assert!(!refused.status.success());
    assert!(text(&refused.stderr).contains("belongs to another checkout"), "{}", text(&refused.stderr));
    assert!(!release.runtime().join("bin").exists());
}

#[test]
fn help_or_unknown_flag_when_a_release_is_set_up_then_usage_and_nothing_is_installed() {
    let release = Release::new();
    let help = release.setup(&["--help"]);
    assert!(help.status.success());
    assert!(text(&help.stdout).starts_with("usage: recog setup"));
    assert!(!release.setup(&["--now"]).status.success());
    assert!(!release.runtime().exists());
}
