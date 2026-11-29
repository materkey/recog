//! Exercise the installed updater without depending on a real account in CI.
mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

#[test]
fn private_release_when_updating_then_only_verified_bytes_reach_setup() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("home/.local/share/recog/runtime");
    fs::create_dir_all(root.join("bin")).unwrap();
    fs::write(root.join("recog-release"), "v1.0.0").unwrap();
    common::place_recog(&root.join("bin/recog"));
    let gh = dir.path().join("gh");
    fs::write(
        &gh,
        r#"#!/bin/sh
case "$*" in
 "release view --json tagName --jq .tagName --repo github.com/materkey/recog") echo "$LATEST";;
 "release download v1.0.1 --pattern SHA256SUMS --output - --repo github.com/materkey/recog")
    printf '%064d  %s\n' 0 "$ASSET";;
 "release download v1.0.1 --pattern $ASSET --output - --repo github.com/materkey/recog") echo corrupt;;
 *) exit 9;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o755)).unwrap();
    let run = |tag: &str| {
        Command::new(root.join("bin/recog"))
            .arg("update")
            .env_clear()
            .envs(std::env::var_os("LLVM_PROFILE_FILE").map(|v| ("LLVM_PROFILE_FILE", v)))
            .env("PATH", dir.path())
            .env("HOME", dir.path().join("home"))
            .env("LATEST", tag)
            .env(
                "ASSET",
                format!(
                    "recog-v1.0.1-{}.tar.gz",
                    if cfg!(target_os = "macos") { "macos-arm64" } else { "linux-x86_64" }
                ),
            )
            .output()
            .unwrap()
    };
    let current = run("v1.0.0");
    assert!(current.status.success(), "{}", String::from_utf8_lossy(&current.stderr));
    let oversized = run(&"v".repeat(2048));
    assert!(!oversized.status.success());
    assert!(String::from_utf8_lossy(&oversized.stderr).contains("size limit"));
    let corrupt = run("v1.0.1");
    assert!(!corrupt.status.success());
    assert!(String::from_utf8_lossy(&corrupt.stderr).contains("checksum mismatch"));
    fs::write(&gh, "#!/bin/sh\nexit 1\n").unwrap();
    let denied = run("v1.0.1");
    assert!(String::from_utf8_lossy(&denied.stderr).contains("repository access"));
    fs::remove_file(&gh).unwrap();
    let missing = run("v1.0.1");
    assert!(String::from_utf8_lossy(&missing.stderr).contains("Install GitHub CLI"));
    assert_eq!(fs::read_to_string(root.join("recog-release")).unwrap(), "v1.0.0");
}

fn stub(path: &std::path::Path, script: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, script).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn homebrew_release_when_updating_then_the_formula_is_upgraded_and_its_setup_runs() {
    // given
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("home/.local/share/recog/runtime");
    fs::create_dir_all(root.join("bin")).unwrap();
    fs::write(root.join("recog-release"), "v1.0.0").unwrap();
    fs::write(root.join("recog-homebrew"), "").unwrap();
    common::place_recog(&root.join("bin/recog"));
    let stubs = dir.path().join("stubs");
    let prefix = dir.path().join("Cellar/recog");
    stub(&prefix.join("libexec/bin/recog"), "#!/bin/sh\necho \"new $*\" >> \"$LOG\"\n");
    let log = dir.path().join("log");
    let run = |prefix_rc: &str| {
        stub(
            &stubs.join("brew"),
            &format!(
                "#!/bin/sh\necho \"brew $*\" >> \"$LOG\"\n[ \"$1\" = --prefix ] && echo \"$PREFIX\" && exit {prefix_rc}\nexit 0\n"
            ),
        );
        Command::new(root.join("bin/recog"))
            .arg("update")
            .env_clear()
            .envs(std::env::var_os("LLVM_PROFILE_FILE").map(|v| ("LLVM_PROFILE_FILE", v)))
            .env("PATH", format!("{}:/usr/bin:/bin", stubs.display()))
            .env("HOME", dir.path().join("home"))
            .env("SVC_UNIT_DIR", dir.path().join("units"))
            .env("LOG", &log)
            .env("PREFIX", &prefix)
            .output()
            .unwrap()
    };
    // when
    let updated = run("0");
    let calls = fs::read_to_string(&log).unwrap();
    fs::remove_file(&log).unwrap();
    let lost = run("1");
    // then
    assert!(updated.status.success(), "{}", String::from_utf8_lossy(&updated.stderr));
    assert_eq!(calls, "brew update\nbrew upgrade materkey/apps/recog\nbrew --prefix recog\nnew setup\n");
    assert!(!lost.status.success());
    assert!(String::from_utf8_lossy(&lost.stderr).contains("Cannot locate the Homebrew installation"));
    assert!(!fs::read_to_string(&log).unwrap().contains("new setup"));
}
