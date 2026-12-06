//! What the shell scripts of an installation without Python (`[install] runtime =
//! "rust"`) ask the `recog` binary instead of the interpreter: the readiness check of
//! `scripts/deps.sh` (`recog check`), the values `scripts/data-dir.sh`,
//! `scripts/config-path.sh`, `recog copilot` and the extension build print
//! (`recog config …`), the build of `Recog.app` (`recog launcher`, in place of
//! `python -m recog.macos_launcher`), the model download (`recog prefetch`) and the
//! KTalk desktop subcommands (`recog desktop …`, run by `recog-desktop`).
//!
//! Each answers as the Python snippet it replaces: the same lines, on the same stream,
//! with the same exit status.

use std::path::{Path, PathBuf};

use recog_ai::install::LegacyEnv;
use recog_ai::json::{self, Value};
use recog_ai::settings::{AiSettingsStore, Fallback, validate_models};
use recog_core::data_dir::get_data_dir;
use recog_core::install_config::{self, AsrModel, Environ, InstallConfig};
use recog_core::user_profile::UserProfileStore;
use recog_zoom::helper_app::{BuildError, PlistValue, SystemToolchain, Toolchain, build_app, find_or_build_app};

use crate::asr::WavoEngine;
use crate::cli::args::ConfigQuery;
use crate::cli::meetings::Printed;

const LAUNCHER_ICON: &[u8] = include_bytes!("../../macos/Recog.icns");
/// The application the live service runs under on macOS (`recog/macos_launcher.py`).
pub const LAUNCHER_APP: &str = "Recog.app";
/// The permissions are recorded under the bundle identifier, so it must not change.
pub const LAUNCHER_BUNDLE_ID: &str = "com.recog.live";
pub const LAUNCHER_NAME: &str = "Recog";
pub const LAUNCHER_EXECUTABLE: &str = "recog_launcher";
pub const LAUNCHER_SOURCE: &str = "crates/recog-live/macos/recog_launcher.swift";
/// Beside the bundle, not in it: everything inside is sealed by the signature.
pub const LAUNCHER_STAMP: &str = "Recog.source-sha256";

fn printed(stdout: impl Into<String>, stderr: impl Into<String>, code: i32) -> Printed {
    Printed { stdout: stdout.into(), stderr: stderr.into(), code }
}

fn line(text: impl std::fmt::Display) -> String {
    format!("{text}\n")
}

/// Prints what a command produced and gives its exit status.
#[must_use]
pub fn print(outcome: Printed) -> i32 {
    print!("{}", outcome.stdout);
    eprint!("{}", outcome.stderr);
    outcome.code
}

const BACKUP_HELP: &str = "usage: recog backup [--dest DIR] [--remote HOST:DIR] [--with-logs]";
const MIGRATE_HELP: &str = "usage: recog migrate-data [--apply]\nStop services and manual writers before --apply.";

/// What the arguments of a command ask for.
#[derive(Debug, PartialEq)]
enum Parsed<T> {
    Run(T),
    Help,
    Usage,
}

pub(super) fn backup(root: &Path, env: &Environ, args: &[String]) -> i32 {
    let home = recog_core::paths::expanduser("~", env);
    let opts = match backup_options(recog_install::backup::Backup::new(&home), args) {
        Parsed::Run(opts) => opts,
        other => return usage(&other, BACKUP_HELP),
    };
    let config = install_config::config_path(root, env);
    let done = super::data_dir(root, env)
        .and_then(|data| recog_install::backup::snapshot(root, &data, &config, &opts).map_err(|e| e.to_string()));
    if let Err(e) = done {
        eprintln!("Backup failed: {e}");
        return 1;
    }
    0
}

/// Help on stdout and status 0, or a usage error on stderr and status 2.
fn usage<T>(parsed: &Parsed<T>, help: &str) -> i32 {
    if matches!(parsed, Parsed::Help) {
        println!("{help}");
        return 0;
    }
    eprintln!("{help}");
    2
}

fn backup_options(mut opts: recog_install::backup::Backup, args: &[String]) -> Parsed<recog_install::backup::Backup> {
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--with-logs" => opts.with_logs = true,
            "-h" | "--help" => return Parsed::Help,
            "--dest" | "--remote" => {
                let Some(value) = it.next().filter(|s| !s.is_empty() && !s.starts_with("--")) else {
                    return Parsed::Usage;
                };
                if arg == "--dest" {
                    opts.destination = value.into();
                } else {
                    opts.remote = Some(value.clone());
                }
            }
            _ => return Parsed::Usage,
        }
    }
    Parsed::Run(opts)
}

pub(super) fn migrate(repo: &Path, environ: &Environ, args: &[String]) -> i32 {
    let apply = match migrate_options(args) {
        Parsed::Run(apply) => apply,
        other => return usage(&other, MIGRATE_HELP),
    };
    match migration(repo, environ, apply) {
        Ok(moves) => {
            print!("{}", migration_report(&moves, apply));
            0
        }
        Err(message) => {
            eprintln!("Migration refused: {message}");
            1
        }
    }
}

/// The moves of the legacy data, made when `apply`. The target gets setup's step
/// ([`super::close_data_dir`]) before the first of them, and only when the plan was not
/// refused. A target the person chose keeps its mode, and the move goes on after the
/// notice about it, as it always did: refusing would stop every migration into a
/// directory shared on purpose.
fn migration(repo: &Path, environ: &Environ, apply: bool) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    let target = recog_core::data_dir::data_dir_target(environ).map_err(|e| e.to_string())?;
    let run = |apply| recog_install::migrate::migrate(repo, &target, apply).map_err(|e| e.to_string());
    let planned = run(false)?;
    if !apply || planned.is_empty() {
        return Ok(planned);
    }
    super::close_data_dir(&target, environ).map_err(|e| e.to_string())?;
    run(true)
}

fn migrate_options(args: &[String]) -> Parsed<bool> {
    match args {
        [] => Parsed::Run(false),
        [arg] if arg == "--apply" => Parsed::Run(true),
        [arg] if arg == "--help" || arg == "-h" => Parsed::Help,
        _ => Parsed::Usage,
    }
}

/// Each move, then what to do next.
fn migration_report(moves: &[(PathBuf, PathBuf)], apply: bool) -> String {
    let verb = if apply { "Moved" } else { "Would move" };
    let mut report: String =
        moves.iter().map(|(source, dest)| line(format!("{verb} {} -> {}", source.display(), dest.display()))).collect();
    report.push_str(&line(match (moves.is_empty(), apply) {
        (true, _) => "No legacy data to move.",
        (false, true) => "Reinstall and restart the services to use the new paths.",
        (false, false) => "Dry run only. Stop services and manual writers, then repeat with --apply.",
    }));
    report
}

pub(super) fn service_backend() -> Result<recog_install::units::Backend, String> {
    use recog_install::units::Backend;
    let backend = match std::env::var("RECOG_SERVICE_OS").as_deref() {
        Ok("Darwin") => Backend::Launchd,
        Ok("Linux") => Backend::Systemd,
        Err(_) | Ok("") if cfg!(target_os = "macos") => Backend::Launchd,
        Err(_) | Ok("") if cfg!(target_os = "linux") => Backend::Systemd,
        _ => return Err("Unsupported service OS (expected Darwin or Linux)".into()),
    };
    Ok(backend)
}

pub(super) fn render_units(root: &Path, environ: &Environ, dest: &Path) -> Result<Vec<PathBuf>, String> {
    use recog_install::units::Layout;
    let backend = service_backend()?;
    let home = std::env::var_os("HOME").ok_or("HOME is missing")?;
    let path = std::env::var_os("PATH").unwrap_or_default();
    let data = get_data_dir(root, environ, &mut |warning| eprintln!("{warning}")).map_err(|e| e.to_string())?;
    let logs = data.join("logs");
    let unit_dir = backend.unit_dir(home.as_ref());
    backend
        .render(
            &Layout { root, home: Path::new(&home), data: &data, logs: &logs, search_path: &path, unit_dir: &unit_dir },
            dest,
        )
        .map_err(|e| e.to_string())
}

fn prompts_dir(repo_root: &Path) -> PathBuf {
    repo_root.join("crates").join("recog-ai").join("prompts")
}

/// The data directory with the legacy warning collected for stderr.
fn data_dir(repo_root: &Path, environ: &Environ, warnings: &mut String) -> Result<PathBuf, String> {
    get_data_dir(repo_root, environ, &mut |warning| warnings.push_str(&line(warning))).map_err(|e| e.to_string())
}

/// `recog check`: nothing and status 0 when the settings can serve, else the first
/// problem on stdout and status 1, as `deps_asr_config_check` printed them.
///
/// An unreadable `config.toml` or `.env` value is reported by the caller, which loads
/// the configuration before the command runs. Of the Python probe's `[asr]` checks
/// only the remote one has a counterpart (a gateway without an address): the Rust live
/// process runs ASR on wavo, which is part of the binary, for any other backend.
#[must_use]
pub fn check(repo_root: &Path, config: &InstallConfig, environ: &Environ) -> Printed {
    if let Some(problem) = runtime_problem(&config.install.runtime) {
        return printed(line(problem), "", 1);
    }
    let mut warnings = String::new();
    let problem = data_dir(repo_root, environ, &mut warnings)
        .and_then(|dir| settings_problem(repo_root, &dir, config).map_or(Ok(()), Err));
    match problem {
        Ok(()) => printed("", warnings, 0),
        Err(problem) => printed(line(problem), warnings, 1),
    }
}

fn runtime_problem(runtime: &str) -> Option<String> {
    if runtime == "python" {
        return Some(
            r#"[install] runtime = "python" is no longer available: recog installs without Python; delete the key"#
                .into(),
        );
    }
    let repr = recog_core::py::repr(runtime);
    (runtime != "rust").then(|| format!(r#"[install] runtime must be "rust", not {repr}"#))
}

/// The first setting under the data directory or in the configuration that cannot serve.
fn settings_problem(repo_root: &Path, data_dir: &Path, config: &InstallConfig) -> Option<String> {
    if let Err(e) = UserProfileStore::new(data_dir).read() {
        return Some(format!("Invalid user profile: {e}"));
    }
    if let Err(e) = AiSettingsStore::new(data_dir, Some(prompts_dir(repo_root))).read() {
        return Some(format!("Invalid AI settings: {e}"));
    }
    for (provider, model) in [("claude", &config.ai.claude_model), ("codex", &config.ai.codex_model)] {
        if let Err(e) = validate_models(&json::object([(provider, Value::from(model.as_str()))])) {
            return Some(format!("Invalid [ai] {provider}_model: {e}"));
        }
    }
    let remote_without_url = config.asr.backend == "remote" && recog_core::py::strip(&config.asr.remote_url).is_empty();
    remote_without_url.then(|| {
        "RECOG_ASR_BACKEND=remote but RECOG_ASR_REMOTE_URL is empty — add the gateway URL as [asr] \
         remote_url to config.toml (build_asr() refuses to fall back to the local model silently: \
         different RAM and latency)"
            .into()
    })
}

/// `recog config <query>`: one value on stdout.
#[must_use]
pub fn config(query: ConfigQuery, repo_root: &Path, config: &InstallConfig, environ: &Environ) -> Printed {
    match query {
        ConfigQuery::DataDir => {
            let mut warnings = String::new();
            match data_dir(repo_root, environ, &mut warnings) {
                Ok(dir) => printed(line(dir.display()), warnings, 0),
                Err(e) => printed("", warnings + &line(e), 1),
            }
        }
        ConfigQuery::ConfigPath => printed(line(install_config::config_path(repo_root, environ).display()), "", 0),
        ConfigQuery::Conferences => printed(line(config.hosts_json()), "", 0),
        ConfigQuery::InstallRuntime => printed(line(&config.install.runtime), "", 0),
        ConfigQuery::CopilotLaunch => copilot_launch(repo_root, config, environ),
    }
}

/// The Copilot's Claude model and effort (`auto` without one) on two lines, as
/// `recog copilot` read them from Python; status 1 when Copilot is off.
fn copilot_launch(repo_root: &Path, config: &InstallConfig, environ: &Environ) -> Printed {
    let mut warnings = String::new();
    let data_dir = match data_dir(repo_root, environ, &mut warnings) {
        Ok(dir) => dir,
        Err(e) => return printed("", warnings + &line(e), 1),
    };
    let legacy = LegacyEnv::of_install(config, environ);
    let store = AiSettingsStore::new(&data_dir, Some(prompts_dir(repo_root))).with_legacy_env(legacy);
    let task = match store.resolve_task("copilot", None, Fallback::default()) {
        Ok(task) => task,
        Err(e) => return printed("", warnings + &line(e), 1),
    };
    if !task.access.allows_manual() {
        return printed("", warnings + recog_ai::error::DISABLED + "\n", 1);
    }
    if task.enabled == Some(false) {
        return printed("", warnings + "Copilot выключен в настройках.\n", 1);
    }
    let model = task.models.get("claude").cloned().unwrap_or_default();
    let effort = if task.claude_effort.is_empty() { "auto".to_owned() } else { task.claude_effort };
    printed(format!("{model}\n{effort}\n"), warnings, 0)
}

/// `Info.plist` of `Recog.app`, the entries of `_launcher_info()` in
/// `recog/macos_launcher.py`: the bytes are sealed by the signature.
#[must_use]
pub fn launcher_info() -> Vec<(&'static str, PlistValue)> {
    vec![
        ("CFBundleIdentifier", PlistValue::String(LAUNCHER_BUNDLE_ID)),
        ("CFBundleIconFile", PlistValue::String("Recog.icns")),
        ("CFBundleName", PlistValue::String(LAUNCHER_NAME)),
        ("CFBundleDisplayName", PlistValue::String(LAUNCHER_NAME)),
        ("CFBundleExecutable", PlistValue::String(LAUNCHER_EXECUTABLE)),
        ("CFBundlePackageType", PlistValue::String("APPL")),
        ("CFBundleShortVersionString", PlistValue::String("1.0")),
        // No Dock icon, no menu bar: it only runs the service.
        ("LSBackgroundOnly", PlistValue::Bool(true)),
        // Shown in the microphone dialog, which macOS refuses to show without it.
        ("NSMicrophoneUsageDescription", PlistValue::String("Recog transcribes your side of the conversation.")),
    ]
}

/// `recog launcher`: `Recog.app` under `repo_root`, built when it is missing or its
/// source changed (never otherwise: a new signature costs the user the Screen
/// Recording and microphone permissions); its executable on stdout.
#[must_use]
pub fn launcher(repo_root: &Path, config: &InstallConfig) -> Printed {
    let identity =
        if config.macos.codesign_identity.is_empty() { "-" } else { config.macos.codesign_identity.as_str() };
    match launcher_bundle(repo_root, identity, &SystemToolchain) {
        Ok(app) => printed(line(app.join("Contents/MacOS").join(LAUNCHER_EXECUTABLE).display()), "", 0),
        Err(e) => printed("", line(e), 1),
    }
}

fn launcher_bundle(repo_root: &Path, identity: &str, toolchain: &impl Toolchain) -> Result<PathBuf, BuildError> {
    let app = repo_root.join(LAUNCHER_APP);
    find_or_build_app(
        &app,
        &repo_root.join(LAUNCHER_SOURCE),
        &repo_root.join(LAUNCHER_STAMP),
        Some(LAUNCHER_ICON),
        toolchain,
        |app, source| {
            eprintln!("Building {LAUNCHER_APP} from {}...", source.display());
            build_app(app, source, &launcher_info(), Some(LAUNCHER_ICON), &[], identity, toolchain)?;
            eprintln!(
                "Built {LAUNCHER_APP}: macOS asks again for Screen Recording and the microphone, now for \"{LAUNCHER_NAME}\""
            );
            Ok(())
        },
    )
}

/// Called only by the archive builder, in its fresh staging directory. Never
/// read a developer's signing identity or start either permission holder here.
pub fn package_macos_apps(root: &Path) -> Result<(), BuildError> {
    use recog_zoom::helper_app::{CommandOutcome, find_or_build_helper};
    use std::ffi::OsString;

    struct ReleaseTools;
    impl Toolchain for ReleaseTools {
        fn which(&self, name: &str) -> Option<PathBuf> {
            SystemToolchain.which(name)
        }
        fn run(&self, command: &[OsString]) -> std::io::Result<CommandOutcome> {
            if command[0] != "swiftc" {
                return SystemToolchain.run(command);
            }
            let mut compile = command.to_vec();
            compile.extend(["-target".into(), "arm64-apple-macosx13.0".into()]);
            SystemToolchain.run(&compile)
        }
    }
    launcher_bundle(root, "-", &ReleaseTools)?;
    find_or_build_helper(root, "-", &ReleaseTools, &recog_zoom::log::Logger::stderr())?;
    Ok(())
}

/// `recog prefetch`: the ASR model in the Hugging Face cache (`HF_HOME`), downloaded
/// when it is missing; its path on stdout.
#[must_use]
pub fn prefetch(model: AsrModel) -> Printed {
    let path = WavoEngine::fetch(model, || eprintln!("Downloading the ASR model {}...", model.name()));
    match path {
        Ok(path) => printed(line(path.display()), "", 0),
        Err(e) => printed("", line(format!("Could not download the ASR model: {e}")), 1),
    }
}

pub(super) fn copilot(repo_root: &Path) -> i32 {
    use std::os::unix::process::CommandExt as _;
    let program = recog_core::install::program(repo_root, "recog-copilot-supervisor");
    let error = std::process::Command::new(&program).args(["foreground", "--repo-root"]).arg(repo_root).exec();
    eprintln!("recog copilot: cannot run {}: {error}", program.display());
    1
}

/// `recog desktop …`: becomes `recog-desktop` of the same installation with the
/// checkout and the arguments; returns only when it cannot run.
#[must_use]
pub fn desktop(repo_root: &Path, args: &[String]) -> i32 {
    use std::os::unix::process::CommandExt as _;
    let program = recog_core::install::program(repo_root, "recog-desktop");
    if !program.is_file() {
        eprintln!("recog desktop runs {}, which is not built: cargo setup builds it", program.display());
        return 2;
    }
    let error = std::process::Command::new(&program).arg("--repo-root").arg(repo_root).args(args).exec();
    eprintln!("recog desktop: cannot run {}: {error}", program.display());
    1
}

#[cfg(test)]
mod tests {
    use super::*;
    use recog_zoom::helper_app::info_plist;

    /// Plist sealed into the signed launcher bundle.
    const LAUNCHER_PLIST: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>CFBundleDisplayName</key>
	<string>Recog</string>
	<key>CFBundleExecutable</key>
	<string>recog_launcher</string>
	<key>CFBundleIconFile</key>
	<string>Recog.icns</string>
	<key>CFBundleIdentifier</key>
	<string>com.recog.live</string>
	<key>CFBundleName</key>
	<string>Recog</string>
	<key>CFBundlePackageType</key>
	<string>APPL</string>
	<key>CFBundleShortVersionString</key>
	<string>1.0</string>
	<key>LSBackgroundOnly</key>
	<true/>
	<key>NSMicrophoneUsageDescription</key>
	<string>Recog transcribes your side of the conversation.</string>
</dict>
</plist>
"#;

    fn environ(pairs: &[(&str, &str)]) -> Environ {
        pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
    }

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|a| (*a).to_owned()).collect()
    }

    fn backup_defaults() -> recog_install::backup::Backup {
        recog_install::backup::Backup::new(Path::new("/home/example"))
    }

    #[test]
    fn backup_arguments_when_parsed_then_destination_remote_and_logs_are_set() {
        let Parsed::Run(opts) =
            backup_options(backup_defaults(), &args(&["--dest", "/b", "--remote", "host:dir", "--with-logs"]))
        else {
            panic!("not parsed")
        };
        assert_eq!(opts.destination, Path::new("/b"));
        assert_eq!(opts.remote.as_deref(), Some("host:dir"));
        assert!(opts.with_logs);
    }

    #[test]
    fn backup_arguments_when_help_or_malformed_then_help_or_usage() {
        assert!(matches!(backup_options(backup_defaults(), &args(&["-h"])), Parsed::Help));
        for bad in [&["--dest"][..], &["--dest", "--with-logs"], &["--remote", ""], &["--nope"]] {
            assert!(matches!(backup_options(backup_defaults(), &args(bad)), Parsed::Usage), "{bad:?}");
        }
        assert_eq!(backup(Path::new("/"), &environ(&[]), &args(&["--help"])), 0);
        assert_eq!(backup(Path::new("/"), &environ(&[]), &args(&["--nope"])), 2);
    }

    #[test]
    fn data_outside_the_destination_when_backed_up_then_status_0_and_a_refused_destination_1() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("privacy.json"), "{}").unwrap();
        let env = environ(&[("RECOG_DATA_DIR", data.to_str().unwrap()), ("HOME", dir.path().to_str().unwrap())]);
        let dest = dir.path().join("backup");
        assert_eq!(backup(dir.path(), &env, &args(&["--dest", dest.to_str().unwrap()])), 0);
        assert!(dest.join("privacy.json").is_file());
        assert_eq!(backup(dir.path(), &env, &args(&["--dest", data.to_str().unwrap()])), 1);
    }

    #[test]
    fn migrate_arguments_when_parsed_then_dry_run_apply_help_or_usage() {
        assert_eq!(migrate_options(&args(&[])), Parsed::Run(false));
        assert_eq!(migrate_options(&args(&["--apply"])), Parsed::Run(true));
        assert_eq!(migrate_options(&args(&["--help"])), Parsed::Help);
        assert_eq!(migrate_options(&args(&["--apply", "--apply"])), Parsed::Usage);
        assert_eq!(migrate(Path::new("/"), &environ(&[]), &args(&["-h"])), 0);
        assert_eq!(migrate(Path::new("/"), &environ(&[]), &args(&["--now"])), 2);
    }

    #[test]
    fn legacy_entries_when_migrated_or_planned_then_each_move_and_the_next_step() {
        let moves = [(PathBuf::from("/repo/meetings"), PathBuf::from("/data/meetings"))];
        assert_eq!(
            migration_report(&moves, false),
            "Would move /repo/meetings -> /data/meetings\n\
             Dry run only. Stop services and manual writers, then repeat with --apply.\n"
        );
        assert!(migration_report(&moves, true).ends_with("Reinstall and restart the services to use the new paths.\n"));
        assert_eq!(migration_report(&[], true), "No legacy data to move.\n");
    }

    #[test]
    fn recogs_own_root_with_others_bits_when_legacy_data_is_migrated_then_it_loses_them_and_a_dry_run_leaves_them() {
        use std::os::unix::fs::PermissionsExt as _;
        // given
        let dir = tempfile::tempdir().unwrap();
        let (repo, home) = (dir.path().join("repo"), dir.path().join("home"));
        let target = home.join(".recog");
        std::fs::create_dir_all(repo.join("meetings")).unwrap();
        std::fs::create_dir_all(&target).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).unwrap();
        let env = environ(&[("HOME", home.to_str().unwrap())]);
        let mode = || std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
        // when
        let planned = (migrate(&repo, &env, &[]), mode());
        let applied = (migrate(&repo, &env, &args(&["--apply"])), mode());
        // then
        assert_eq!((planned, applied), ((0, 0o755), (0, 0o700)));
        assert!(target.join("meetings").is_dir());
    }

    #[test]
    fn checkout_with_legacy_data_when_migrated_then_it_is_listed_and_moved_with_apply() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(repo.join("meetings")).unwrap();
        let target = dir.path().join("data");
        let env = environ(&[("RECOG_DATA_DIR", target.to_str().unwrap()), ("HOME", dir.path().to_str().unwrap())]);
        assert_eq!(migrate(&repo, &env, &[]), 0);
        assert!(repo.join("meetings").is_dir());
        assert_eq!(migrate(&repo, &env, &args(&["--apply"])), 0);
        assert!(target.join("meetings").is_dir() && !repo.join("meetings").exists());
        assert_eq!(migrate(&repo, &environ(&[("RECOG_DATA_DIR", "relative")]), &[]), 1);
    }

    #[test]
    fn launcher_info_when_written_then_names_the_icon_and_permission_owner() {
        // given / when / then
        assert_eq!(info_plist(&launcher_info()), LAUNCHER_PLIST);
    }

    #[test]
    fn built_launcher_with_its_stamp_when_asked_then_kept_and_named() {
        // given
        let repo = tempfile::tempdir().unwrap();
        let source = repo.path().join(LAUNCHER_SOURCE);
        std::fs::create_dir_all(source.parent().unwrap()).unwrap();
        std::fs::write(&source, "// launcher\n").unwrap();
        let signature = repo.path().join("Recog.app/Contents/_CodeSignature/CodeResources");
        std::fs::create_dir_all(signature.parent().unwrap()).unwrap();
        std::fs::write(&signature, "sealed").unwrap();
        let digest: String = {
            use sha2::Digest as _;
            sha2::Sha256::new()
                .chain_update(b"// launcher\n\0")
                .chain_update(LAUNCHER_ICON)
                .finalize()
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect()
        };
        std::fs::write(repo.path().join(LAUNCHER_STAMP), &digest).unwrap();
        // when
        let outcome = launcher(repo.path(), &InstallConfig::default());
        // then
        assert_eq!(outcome.code, 0, "{}", outcome.stderr);
        assert_eq!(outcome.stdout, line(repo.path().join("Recog.app/Contents/MacOS/recog_launcher").display()));
        assert_eq!(std::fs::read_to_string(&signature).unwrap(), "sealed");
    }

    #[test]
    fn data_dir_and_install_runtime_when_queried_then_one_line_each() {
        // given
        let repo = tempfile::tempdir().unwrap();
        let data = repo.path().join("data");
        let env = environ(&[("RECOG_DATA_DIR", data.to_str().unwrap()), ("HOME", "/home/u")]);
        let mut config = InstallConfig::default();
        config.install.runtime = "rust".into();
        config.jitsi = vec!["https://meet.example.org".into()];
        // when / then
        assert_eq!(super::config(ConfigQuery::DataDir, repo.path(), &config, &env).stdout, line(data.display()));
        assert_eq!(super::config(ConfigQuery::InstallRuntime, repo.path(), &config, &env).stdout, "rust\n");
        assert_eq!(
            super::config(ConfigQuery::Conferences, repo.path(), &config, &env).stdout,
            "{\"jitsi\": [\"https://meet.example.org\"], \"matrix\": []}\n"
        );
        let env = environ(&[("RECOG_CONFIG_FILE", "/etc/recog.toml")]);
        assert_eq!(super::config(ConfigQuery::ConfigPath, repo.path(), &config, &env).stdout, "/etc/recog.toml\n");
    }

    #[test]
    fn relative_data_dir_when_queried_or_checked_then_an_error_and_status_1() {
        // given
        let repo = tempfile::tempdir().unwrap();
        let env = environ(&[("RECOG_DATA_DIR", "relative")]);
        // when
        let queried = super::config(ConfigQuery::DataDir, repo.path(), &InstallConfig::default(), &env);
        let checked = check(repo.path(), &InstallConfig::default(), &env);
        // then
        assert_eq!((queried.code, queried.stdout.as_str()), (1, ""));
        assert!(queried.stderr.contains("RECOG_DATA_DIR must be an absolute path"));
        assert_eq!(checked.code, 1);
        assert!(checked.stdout.contains("RECOG_DATA_DIR must be an absolute path"));
    }

    #[test]
    fn valid_or_absent_settings_when_checked_then_nothing_and_no_file_written() {
        // given
        let repo = tempfile::tempdir().unwrap();
        let data = repo.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let env = environ(&[("RECOG_DATA_DIR", data.to_str().unwrap())]);
        // when
        let absent = check(repo.path(), &InstallConfig::default(), &env);
        let payload = r#"{"version":1,"revision":"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa","models":{},"tasks":{}}"#;
        std::fs::write(data.join("ai-settings.json"), payload).unwrap();
        let saved = check(repo.path(), &InstallConfig::default(), &env);
        // then
        assert_eq!((absent.code, absent.stdout.as_str()), (0, ""));
        assert_eq!((saved.code, saved.stdout.as_str()), (0, ""));
        let mut names: Vec<_> = std::fs::read_dir(&data).unwrap().map(|e| e.unwrap().file_name()).collect();
        names.sort();
        assert_eq!(names, vec![std::ffi::OsString::from("ai-settings.json")]);
        assert_eq!(std::fs::read_to_string(data.join("ai-settings.json")).unwrap(), payload);
    }

    #[test]
    fn broken_profile_ai_settings_or_runtime_when_checked_then_the_problem_and_status_1() {
        // given
        let repo = tempfile::tempdir().unwrap();
        let data = repo.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let env = environ(&[("RECOG_DATA_DIR", data.to_str().unwrap())]);
        let mut odd = InstallConfig::default();
        odd.install.runtime = "go".into();
        let mut python = InstallConfig::default();
        python.install.runtime = "python".into();
        // when
        let runtime = check(repo.path(), &odd, &env);
        let gone = check(repo.path(), &python, &env);
        std::fs::write(data.join("ai-settings.json"), "broken JSON").unwrap();
        let ai = check(repo.path(), &InstallConfig::default(), &env);
        std::fs::write(data.join("user-profile.json"), "{").unwrap();
        let profile = check(repo.path(), &InstallConfig::default(), &env);
        // then
        assert_eq!(runtime.stdout, "[install] runtime must be \"rust\", not 'go'\n");
        assert!(gone.stdout.contains("no longer available"), "{}", gone.stdout);
        assert_eq!(gone.code, 1);
        assert!(ai.stdout.starts_with("Invalid AI settings: "), "{}", ai.stdout);
        assert!(profile.stdout.starts_with("Invalid user profile: "), "{}", profile.stdout);
        assert_eq!((runtime.code, ai.code, profile.code), (1, 1, 1));
    }

    #[test]
    fn model_of_the_configuration_with_a_space_when_checked_then_its_key_and_status_1() {
        // given
        let repo = tempfile::tempdir().unwrap();
        let data = repo.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let env = environ(&[("RECOG_DATA_DIR", data.to_str().unwrap())]);
        let mut spaced = InstallConfig::default();
        spaced.ai.codex_model = "gpt 6".into();
        let mut named = InstallConfig::default();
        named.ai.codex_model = "gpt-6".into();
        // when
        let invalid = check(repo.path(), &spaced, &env);
        let valid = check(repo.path(), &named, &env);
        // then
        assert!(invalid.stdout.starts_with("Invalid [ai] codex_model: Model must be "), "{}", invalid.stdout);
        assert_eq!((invalid.code, valid.code, valid.stdout.as_str()), (1, 0, ""));
    }

    #[test]
    fn copilot_switched_off_or_on_when_asked_for_its_launch_then_refused_or_model_and_effort() {
        // given
        let repo = tempfile::tempdir().unwrap();
        let data = repo.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let env = environ(&[("RECOG_DATA_DIR", data.to_str().unwrap())]);
        let mut installed = InstallConfig::default();
        installed.ai.claude_model = "installed-model".into();
        let settings = |copilot: &str| {
            format!(
                r#"{{"version":1,"revision":"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa","models":{{}},"tasks":{{"copilot":{copilot}}}}}"#
            )
        };
        // when
        std::fs::write(data.join("ai-settings.json"), settings(r#"{"enabled":false}"#)).unwrap();
        let off = config(ConfigQuery::CopilotLaunch, repo.path(), &installed, &env);
        std::fs::write(data.join("ai-settings.json"), settings(r#"{"claude_effort":"high"}"#)).unwrap();
        let on = config(ConfigQuery::CopilotLaunch, repo.path(), &installed, &env);
        // then
        assert_eq!((off.code, off.stdout.as_str(), off.stderr.as_str()), (1, "", "Copilot выключен в настройках.\n"));
        assert_eq!((on.code, on.stdout.as_str()), (0, "installed-model\nhigh\n"));
    }

    #[test]
    fn access_off_when_copilot_launch_then_refused_with_disabled_text() {
        // given
        let repo = tempfile::tempdir().unwrap();
        let data = repo.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let env = environ(&[("RECOG_DATA_DIR", data.to_str().unwrap())]);
        std::fs::write(
            data.join("ai-settings.json"),
            r#"{"version":1,"revision":"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa","models":{},"tasks":{},"access":"off"}"#,
        )
        .unwrap();
        // when
        let off = config(ConfigQuery::CopilotLaunch, repo.path(), &InstallConfig::default(), &env);
        // then
        assert_eq!(
            (off.code, off.stdout.as_str(), off.stderr.as_str()),
            (1, "", "AI-функции выключены в настройках recog.\n")
        );
    }
}
