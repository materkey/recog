//! Exercise service operations in a throwaway checkout with stub OS managers.
mod common;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

fn stub(path: &Path, script: &str) {
    std::fs::write(path, script).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A throwaway checkout holding the real `recog`, a home and a directory for stub
/// service managers: the program, the home and the stubs' directory.
fn installation(dir: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let root = dir.join("root");
    let home = dir.join("home");
    let bin = dir.join("stubs");
    for path in [&bin, &home, &root.join("bin"), &root.join("crates/recog-live")] {
        std::fs::create_dir_all(path).unwrap();
    }
    std::fs::write(root.join("crates/recog-live/Cargo.toml"), "").unwrap();
    let recog = root.join("bin/recog");
    common::place_recog(&recog);
    (recog, home, bin)
}

#[test]
fn installed_services_when_restarted_or_stopped_then_readiness_and_cleanup_follow_user_intent() {
    for os in ["Linux", "Darwin"] {
        let dir = tempfile::tempdir().unwrap();
        let (recog, home, bin) = installation(dir.path());
        let log = dir.path().join("commands");
        for name in ["launchctl", "systemctl", "tmux"] {
            stub(
                &bin.join(name),
                &format!(
                    "#!/bin/sh\necho '{name}' \"$@\" >> \"$TEST_LOG\"\ncase \"$*\" in *has-session*) exit 1;; esac\n"
                ),
            );
        }
        let run = |args: &[&str], skip: bool| {
            Command::new(&recog)
                .env_clear()
                .envs(std::env::var_os("LLVM_PROFILE_FILE").map(|v| ("LLVM_PROFILE_FILE", v)))
                .env("HOME", &home)
                .env("PATH", &bin)
                .env("TEST_LOG", &log)
                .env("RECOG_SERVICE_OS", os)
                .env("RECOG_SKIP_READINESS", if skip { "1" } else { "0" })
                .args(args)
                .current_dir(&home)
                .output()
                .unwrap()
        };
        let installed = run(&["service", "install"], false);
        assert!(installed.status.success(), "{}", String::from_utf8_lossy(&installed.stderr));
        let before = std::fs::read_to_string(&log).unwrap_or_default();
        assert!(!before.contains(" load ") && !before.contains("--now"));
        assert!(!run(&["service", "restart", "live"], false).status.success());
        assert_eq!(before, std::fs::read_to_string(&log).unwrap_or_default());
        assert!(run(&["service", "restart", "live"], true).status.success());
        assert!(!std::fs::read_to_string(&log).unwrap().contains("kill-session"));
        let config = home.join(".config/recog/config.toml");
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        std::fs::write(config, "invalid = [").unwrap();
        assert!(run(&["service", "stop"], false).status.success());
        let after = std::fs::read_to_string(&log).unwrap();
        assert!(after.contains("kill-session -t =copilot-manual"));
    }
}

#[test]
fn installed_linux_services_when_their_state_is_asked_then_each_is_listed_and_bad_selections_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (recog, home, bin) = installation(dir.path());
    stub(&bin.join("systemctl"), "#!/bin/sh\ncase \"$*\" in *MainPID*recog-live*) echo 41;; esac\n");
    let run = |args: &[&str]| {
        let out = Command::new(&recog)
            .env_clear()
            .envs(std::env::var_os("LLVM_PROFILE_FILE").map(|v| ("LLVM_PROFILE_FILE", v)))
            .env("HOME", &home)
            .env("PATH", &bin)
            .env("USER", "example")
            .env("RECOG_SERVICE_OS", "Linux")
            .env("RECOG_DATA_DIR", dir.path().join("data"))
            .args(args)
            .current_dir(&home)
            .output()
            .unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    };
    assert!(run(&["service", "install"]).0);
    let (ok, status, _) = run(&["service", "status"]);
    assert!(ok);
    assert!(status.contains("live: Running(41)\n") && status.contains("frontend: Loaded\n"), "{status}");
    assert!(status.contains("loginctl enable-linger example"));
    let (ok, one, _) = run(&["service", "status", "frontend"]);
    assert!(ok && one.starts_with("frontend: Loaded\n") && !one.contains("live:"), "{one}");
    let (ok, _, missing) = run(&["service", "logs", "live", "--stdout"]);
    assert!(!ok && missing.contains("Log file not found") && missing.contains("live.stdout.log"), "{missing}");
    let (ok, _, usage) = run(&["service", "start", "live", "frontend"]);
    assert!(!ok && usage.contains("usage: recog service"), "{usage}");
    let rendered = dir.path().join("rendered");
    let (ok, written, _) = run(&["service", "render", rendered.to_str().unwrap()]);
    assert!(ok && written.lines().count() == 4 && written.contains("recog-live.service"), "{written}");
    std::fs::write(dir.path().join("file"), "").unwrap();
    let (ok, _, refused) = run(&["service", "render", dir.path().join("file/units").to_str().unwrap()]);
    assert!(!ok && !refused.is_empty());
    let (ok, report, _) = run(&["doctor"]);
    assert!(!ok);
    assert!(report.contains("[missing]") && report.contains("live: Running(41)"), "{report}");
}

#[test]
fn data_directory_when_services_are_installed_then_it_is_made_for_its_owner_and_an_existing_one_keeps_its_mode() {
    // given
    let dir = tempfile::tempdir().unwrap();
    let (recog, home, bin) = installation(dir.path());
    let data = dir.path().join("data");
    stub(&bin.join("systemctl"), "#!/bin/sh\n");
    let run = |args: &[&str]| {
        common::under_usual_umask(&recog)
            .env_clear()
            .envs(std::env::var_os("LLVM_PROFILE_FILE").map(|v| ("LLVM_PROFILE_FILE", v)))
            .env("HOME", &home)
            .env("PATH", &bin)
            .env("RECOG_SERVICE_OS", "Linux")
            .env("RECOG_SKIP_READINESS", "1")
            .env("RECOG_DATA_DIR", &data)
            .args(args)
            .current_dir(&home)
            .output()
            .unwrap()
    };
    let mode = || std::fs::metadata(&data).unwrap().permissions().mode() & 0o777;
    // when: the install creates the directory; a restart finds one its owner opened to others
    let installed = run(&["service", "install"]);
    let created = mode();
    std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o755)).unwrap();
    let restarted = run(&["service", "restart", "live"]);
    // then: a service command changes no directory that exists
    let said = String::from_utf8_lossy(&restarted.stderr).into_owned();
    assert!(installed.status.success(), "{}", String::from_utf8_lossy(&installed.stderr));
    assert_eq!(created, 0o700);
    assert!(restarted.status.success(), "{said}");
    assert_eq!(mode(), 0o755);
    assert!(!said.contains("data directory"), "{said}");
}
