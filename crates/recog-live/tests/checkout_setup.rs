//! A real freshly built CLI and stub Cargo, always under a temporary installation.
mod common;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::Output;
use std::{fs, path::Path, process::Command};
fn write_exec(path: &Path, script: &str) {
    fs::write(path, script).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

/// A throwaway checkout whose programs are stubs beside the real `recog` and whose
/// Cargo is a stub, with the home its commands run in.
struct Checkout {
    dir: tempfile::TempDir,
}

impl Checkout {
    fn new() -> Self {
        let checkout = Self { dir: tempfile::tempdir().unwrap() };
        let (root, release, stubs) = (checkout.root(), checkout.release(), checkout.stubs());
        for p in [&root.join("crates/recog-live/macos"), &release, &stubs, &checkout.home()] {
            fs::create_dir_all(p).unwrap();
        }
        fs::write(root.join("crates/recog-live/Cargo.toml"), "").unwrap();
        common::place_recog(&release.join("recog"));
        for name in [
            "recog-web",
            "recog-copilot-channel",
            "recog-copilot-supervisor",
            "recog-copilot-codex",
            "recog-desktop",
            "recog-mic",
        ] {
            write_exec(&release.join(name), "#!/bin/sh\nexit 0\n");
        }
        write_exec(&root.join("sck_audio_capture"), "#!/bin/sh\nexit 0\n");
        fs::write(root.join("crates/recog-live/macos/recog_launcher.swift"), "print(1)").unwrap();
        write_exec(
            &stubs.join("cargo"),
            "#!/bin/sh\ncase $1 in build) exit 0;; metadata) printf '{\"target_directory\":\"%s\"}\\n' \"$TEST_TARGET\";; *) exit 12;; esac\n",
        );
        fs::write(root.join("crates/recog-live/macos/recog_permission_probe.swift"), "print(1)").unwrap();
        fs::write(root.join("crates/recog-live/macos/recog_permissions_window.swift"), "print(1)").unwrap();
        checkout
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("checkout")
    }

    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    fn release(&self) -> PathBuf {
        self.dir.path().join("build/release")
    }

    fn stubs(&self) -> PathBuf {
        self.dir.path().join("tools")
    }

    fn run(&self, args: &[&str]) -> Output {
        common::under_usual_umask(&self.release().join("recog"))
            .env_clear()
            .envs(std::env::var_os("LLVM_PROFILE_FILE").map(|v| ("LLVM_PROFILE_FILE", v)))
            .env("HOME", self.home())
            .env("RECOG_REPO_DIR", self.root())
            .env("TEST_TARGET", self.release().parent().unwrap())
            .env("PATH", format!("{}:/usr/bin:/bin", self.stubs().display()))
            .args(args)
            .current_dir(self.home())
            .output()
            .unwrap()
    }
}

/// A setup that neither builds the extension, fetches a model nor touches services.
const SETUP: [&str; 5] = ["setup", "--no-env", "--no-extension", "--no-prefetch", "--no-services"];

#[test]
fn given_release_sources_when_packed_then_both_apps_target_ventura_and_use_ad_hoc_signatures() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    for (project, file) in [("recog-live", "recog_launcher.swift"), ("recog-zoom", "zoom_ax_probe.swift")] {
        let mac = root.join("crates").join(project).join("macos");
        fs::create_dir_all(&mac).unwrap();
        fs::write(mac.join(file), "print(1)").unwrap();
    }
    write_exec(
        &root.join("swiftc"),
        r#"#!/bin/sh
case "$*" in *"-target arm64-apple-macosx13.0"*) ;; *) exit 1;; esac
while [ "$1" != -o ]; do shift; done
echo built > "$2"
"#,
    );
    write_exec(
        &root.join("codesign"),
        r#"#!/bin/sh
[ "$2" = --sign ] && [ "$3" = - ] || exit 1
mkdir -p "$6/Contents/_CodeSignature"
echo sealed > "$6/Contents/_CodeSignature/CodeResources"
"#,
    );
    let output = Command::new(env!("CARGO_BIN_EXE_recog"))
        .arg("__package-macos-apps")
        .arg(root)
        .env("PATH", format!("{}:/usr/bin:/bin", root.display()))
        .env("RECOG_CODESIGN_IDENTITY", "must not be used")
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    for name in ["Recog", "RecogZoomHelper"] {
        assert!(root.join(format!("{name}.app/Contents/_CodeSignature/CodeResources")).is_file());
        assert!(root.join(format!("{name}.source-sha256")).is_file());
    }
}
#[test]
fn checkout_when_setup_runs_then_build_is_handed_off_and_no_services_flag_preserves_units() {
    let checkout = Checkout::new();
    let (root, home) = (checkout.root(), checkout.home());
    let dry = checkout.run(&["setup", "--dry-run"]);
    assert!(dry.status.success(), "{}", String::from_utf8_lossy(&dry.stderr));
    assert!(!root.join("bin").exists());
    let setup = checkout.run(&SETUP);
    assert!(setup.status.success(), "{}", String::from_utf8_lossy(&setup.stderr));
    assert!(root.join("bin/recog-web").is_file());
    assert!(!home.join("Library/LaunchAgents").exists());
    assert!(!home.join(".config/systemd/user").exists());
    assert!(!root.join(".env").exists());
}

#[test]
fn no_data_directory_when_setup_runs_then_it_is_created_for_its_owner_only() {
    // given
    let checkout = Checkout::new();
    let data = checkout.home().join(".recog");
    // when
    let setup = checkout.run(&SETUP);
    // then
    let said = String::from_utf8_lossy(&setup.stderr).into_owned();
    assert!(setup.status.success(), "{said}");
    assert_eq!(fs::metadata(&data).unwrap().permissions().mode() & 0o777, 0o700);
    assert!(!said.contains("data directory"), "{said}");
}

#[test]
fn data_directory_open_to_other_accounts_when_setup_runs_then_it_is_closed_and_setup_says_so_once() {
    // given: what a setup before this change left
    let checkout = Checkout::new();
    let data = checkout.home().join(".recog");
    fs::create_dir_all(data.join("meetings")).unwrap();
    fs::set_permissions(&data, fs::Permissions::from_mode(0o755)).unwrap();
    // when
    let first = checkout.run(&SETUP);
    let second = checkout.run(&SETUP);
    // then
    let (first_said, second_said) = (String::from_utf8_lossy(&first.stderr), String::from_utf8_lossy(&second.stderr));
    assert!(first.status.success() && second.status.success(), "{first_said}{second_said}");
    assert_eq!(fs::metadata(&data).unwrap().permissions().mode() & 0o777, 0o700);
    let changed = format!("changed the mode of the data directory {} from 755 to 700", data.display());
    assert!(first_said.contains(&changed), "{first_said}");
    assert_eq!(first_said.matches("data directory").count(), 1, "{first_said}");
    assert!(!second_said.contains("data directory"), "{second_said}");
}

#[test]
fn active_conference_when_updating_or_installing_then_checkout_and_binaries_stay_untouched() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    let bin = dir.path().join("stubs");
    let units = dir.path().join("units");
    for path in [&bin, &units, &root.join("crates/recog-live"), &dir.path().join("data/meetings/m")] {
        fs::create_dir_all(path).unwrap();
    }
    fs::write(root.join("crates/recog-live/Cargo.toml"), "").unwrap();
    fs::write(units.join("recog-live.service"), "test").unwrap();
    fs::write(
        dir.path().join("data/meetings/m/meta.json"),
        r#"{"id":"m","created_at":"2026-11-18T10:00:00","source":"gmeet"}"#,
    )
    .unwrap();
    write_exec(&bin.join("systemctl"), "#!/bin/sh\necho 123\n");
    let program = dir.path().join("recog");
    common::place_recog(&program);
    for action in ["update", "__install-built"] {
        let result = Command::new(&program)
            .arg(action)
            .env_clear()
            .envs(std::env::var_os("LLVM_PROFILE_FILE").map(|v| ("LLVM_PROFILE_FILE", v)))
            .env("HOME", dir.path())
            .env("PATH", &bin)
            .env("RECOG_REPO_DIR", &root)
            .env("RECOG_DATA_DIR", dir.path().join("data"))
            .env("SVC_UNIT_DIR", &units)
            .env("RECOG_SERVICE_OS", "Linux")
            .output()
            .unwrap();
        assert!(!result.status.success());
        assert!(
            String::from_utf8_lossy(&result.stderr).contains("conference is active"),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert!(!root.join("bin").exists());
    }
}

#[test]
fn checkout_when_updated_then_it_fast_forwards_shows_the_changelog_and_sets_up_again() {
    // given
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    let stubs = dir.path().join("stubs");
    for path in [&stubs, &root.join("crates/recog-live"), &root.join("bin")] {
        fs::create_dir_all(path).unwrap();
    }
    fs::write(root.join("crates/recog-live/Cargo.toml"), "").unwrap();
    common::place_recog(&root.join("bin/recog"));
    write_exec(&stubs.join("cargo"), "#!/bin/sh\necho \"cargo $*\" >> \"$LOG\"\n");
    let log = dir.path().join("log");
    let run = |rev_parse_rc: &str| {
        write_exec(
            &stubs.join("git"),
            &format!(
                "#!/bin/sh\necho \"git $*\" >> \"$LOG\"\n[ \"$1\" = rev-parse ] && echo 0abc && exit {rev_parse_rc}\nexit 0\n"
            ),
        );
        Command::new(root.join("bin/recog"))
            .arg("update")
            .env_clear()
            .envs(std::env::var_os("LLVM_PROFILE_FILE").map(|v| ("LLVM_PROFILE_FILE", v)))
            .env("HOME", dir.path())
            .env("PATH", format!("{}:/usr/bin:/bin", stubs.display()))
            .env("SVC_UNIT_DIR", dir.path().join("units"))
            .env("RECOG_DATA_DIR", dir.path().join("data"))
            .env("LOG", &log)
            .output()
            .unwrap()
    };
    // when
    let updated = run("0");
    let calls = fs::read_to_string(&log).unwrap();
    fs::remove_file(&log).unwrap();
    let unresolved = run("1");
    // then
    assert!(updated.status.success(), "{}", String::from_utf8_lossy(&updated.stderr));
    assert_eq!(
        calls,
        "git rev-parse HEAD\ngit pull --ff-only\ngit diff --no-color --unified=0 0abc HEAD -- CHANGELOG.md\ncargo setup\n"
    );
    assert!(!unresolved.status.success());
    assert!(String::from_utf8_lossy(&unresolved.stderr).contains("Cannot resolve checkout revision"));
    assert_eq!(fs::read_to_string(&log).unwrap(), "git rev-parse HEAD\n");
}
