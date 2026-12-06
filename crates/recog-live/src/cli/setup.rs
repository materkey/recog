//! Build a checkout, then let its freshly built binary install it.
use std::fs;
use std::io;
#[cfg(target_os = "macos")]
use std::io::IsTerminal;
#[cfg(any(target_os = "macos", test))]
use std::io::Write;
use std::os::unix::fs::symlink;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use recog_core::install_config::{Environ, InstallConfig};
use recog_core::meeting_storage::MeetingStorage;
use recog_install::readiness::{PROGRAMS, checks, executable};
use recog_install::services::{Manager, NAMES, State};

use super::{install, storage_options};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const HELP: &str = "usage: recog setup [--dry-run] [--no-services] [--no-extension] [--no-prefetch] [--no-env] [--force] | --permissions";

fn run(cmd: &mut Command) -> Result<()> {
    let status = cmd.status()?;
    if !status.success() {
        return Err(format!("{} exited with {status}", cmd.get_program().to_string_lossy()).into());
    }
    Ok(())
}

fn manager() -> Result<Manager> {
    let backend = install::service_backend()?;
    let home = std::env::var_os("HOME").ok_or("HOME is missing")?;
    Ok(Manager { backend, dir: backend.unit_dir(home.as_ref()) })
}

fn guard(root: &Path, config: &InstallConfig, env: &Environ, force: bool) -> Result<()> {
    if force || !matches!(manager()?.state("live")?, State::Running(_)) {
        return Ok(());
    }
    if conference_active(root, config, env)? {
        return Err("A conference is active. Run this command after the call or pass --force.".into());
    }
    Ok(())
}

fn conference_active(root: &Path, config: &InstallConfig, env: &Environ) -> Result<bool> {
    let data = super::private_data_dir(root, env)?;
    let store = MeetingStorage::new(&data.join("meetings"), storage_options(config, env))?;
    let active = store.list_active_meetings()?;
    Ok(active.iter().any(|meeting| {
        store.is_conference_source(meeting.as_object().and_then(|m| m.get("source")).and_then(|s| s.as_str()))
    }))
}

fn programs() -> Vec<&'static str> {
    let mut names = PROGRAMS.to_vec();
    if cfg!(target_os = "macos") {
        names.push("recog-mic");
    }
    names
}
fn release_dir(root: &Path) -> Result<PathBuf> {
    let out =
        Command::new("cargo").args(["metadata", "--no-deps", "--format-version", "1"]).current_dir(root).output()?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned().into());
    }
    release_of(&out.stdout)
}

/// The release build directory under the target directory `cargo metadata` reports.
fn release_of(metadata: &[u8]) -> Result<PathBuf> {
    let value = recog_core::pyjson::loads(std::str::from_utf8(metadata)?)?;
    let dir = value
        .as_object()
        .and_then(|o| o.get("target_directory"))
        .and_then(|v| v.as_str())
        .ok_or("cargo metadata did not report a target directory")?;
    Ok(Path::new(dir).join("release"))
}

fn build(root: &Path, args: &[String]) -> Result<()> {
    let mut cmd = Command::new("cargo");
    cmd.current_dir(root).args(["build", "--release", "--locked"]);
    for name in programs() {
        cmd.args(["--bin", name]);
    }
    run(&mut cmd)?;
    let dir = release_dir(root)?;
    Err(Command::new(dir.join("recog"))
        .current_dir(root)
        .env("RECOG_REPO_DIR", root)
        .arg("__install-built")
        .args(args)
        .exec()
        .into())
}

/// `~/.local/bin/recog` for the installed program, when that directory is on PATH.
fn link_command(root: &Path, home: &Path, search_path: &std::ffi::OsStr) -> Result<()> {
    let dir = home.join(".local/bin");
    if !std::env::split_paths(search_path).any(|p| p == dir) {
        println!("Add {} to PATH to run recog from any directory", dir.display());
        return Ok(());
    }
    fs::create_dir_all(&dir)?;
    let link = dir.join("recog");
    let program = root.join("bin/recog");
    match symlink(&program, &link) {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            keep_link(&link, &program);
            Ok(())
        }
        other => Ok(other?),
    }
}

/// An existing link is left in place; said when it leads elsewhere.
fn keep_link(link: &Path, program: &Path) {
    if fs::canonicalize(link).ok() != fs::canonicalize(program).ok() {
        eprintln!("Keeping existing {}", link.display());
    }
}

fn install_programs(root: &Path) -> Result<()> {
    let this = fs::canonicalize(std::env::current_exe()?)?;
    let release = this.parent().ok_or("no build directory")?;
    let bin = root.join("bin");
    fs::create_dir_all(&bin)?;
    let stage = tempfile::tempdir_in(&bin)?;
    stage_programs(release, stage.path())?;
    publish(stage.path(), &bin)
}

/// Every program is copied beside `bin/` before any replaces an installed one.
fn stage_programs(release: &Path, stage: &Path) -> Result<()> {
    for name in programs() {
        let src = release.join(name);
        if !executable(&src) {
            return Err(format!("Missing built executable: {}", src.display()).into());
        }
        fs::copy(src, stage.join(name))?;
    }
    Ok(())
}

fn publish(stage: &Path, bin: &Path) -> Result<()> {
    for name in programs() {
        fs::rename(stage.join(name), bin.join(name))?;
    }
    Ok(())
}

/// A first installation starts from `.env.example`; an existing `.env`, even a
/// dangling link, is the user's.
fn copy_initial_env(root: &Path) -> Result<()> {
    if root.join(".env").symlink_metadata().is_ok() || !root.join(".env.example").is_file() {
        return Ok(());
    }
    let mut temp = tempfile::NamedTempFile::new_in(root)?;
    io::copy(&mut fs::File::open(root.join(".env.example"))?, &mut temp)?;
    match temp.persist_noclobber(root.join(".env")) {
        Err(e) if e.error.kind() != io::ErrorKind::AlreadyExists => Err(e.into()),
        _ => Ok(()),
    }
}

#[cfg(target_os = "macos")]
fn confirm_permission() -> Result<bool> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    read_confirmation(stdin.is_terminal() && stdout.is_terminal(), stdin.lock(), stdout.lock())
}

#[cfg(any(target_os = "macos", test))]
fn read_confirmation(interactive: bool, mut input: impl io::BufRead, mut output: impl Write) -> Result<bool> {
    if !interactive {
        return Ok(false);
    }
    write!(output, "Нажмите Enter для запроса или введите s, чтобы пропустить: ")?;
    output.flush()?;
    let mut answer = String::new();
    Ok(input.read_line(&mut answer)? > 0 && answer.trim().is_empty())
}

#[cfg(any(target_os = "macos", test))]
fn guide_grant(
    label: &str,
    granted: bool,
    hint: &str,
    confirm: impl FnOnce() -> Result<bool>,
    request: impl FnOnce() -> Result<bool>,
) -> Result<()> {
    if granted {
        println!("{label}: доступ выдан.");
        return Ok(());
    }
    println!("{label}: требуется разрешение.");
    if confirm()? && request()? {
        println!("{label}: доступ выдан.");
    } else {
        println!("{hint}");
    }
    Ok(())
}

#[cfg(not(target_os = "macos"))]
fn permissions(_: &Path, _: &InstallConfig, _: bool) -> Result<()> {
    Err("macOS permission setup is available on a Mac".into())
}

#[cfg(target_os = "macos")]
fn permissions(root: &Path, config: &InstallConfig, explicit: bool) -> Result<()> {
    if super::macos_permissions::local_terminal() {
        match super::macos_permissions::window(root, config, explicit) {
            Ok(()) => return Ok(()),
            Err(e) => eprintln!("Не удалось открыть окно разрешений: {e}. Продолжаем в терминале."),
        }
    }
    guide_permissions(root, config)
}

#[cfg(target_os = "macos")]
fn guide_permissions(root: &Path, config: &InstallConfig) -> Result<()> {
    use recog_install::permissions::probe;
    let grants = probe(root, None)?;
    guide_grant(
        "Recog — микрофон для вашей речи",
        grants.microphone == "granted",
        "Настройки системы → Конфиденциальность и безопасность → Микрофон → Recog. Затем повторите recog setup --permissions.",
        confirm_permission,
        || Ok(probe(root, Some("microphone"))?.microphone == "granted"),
    )?;
    guide_grant(
        "Recog — запись экрана и системного звука для речи других участников",
        grants.system_audio == "granted",
        "Настройки системы → Конфиденциальность и безопасность → Запись экрана и системного звука → Recog. Затем повторите recog setup --permissions.",
        confirm_permission,
        || Ok(probe(root, Some("system-audio"))?.system_audio == "granted"),
    )?;
    if config.live.zoom_app {
        guide_zoom_access(
            root,
            &config.macos.codesign_identity,
            confirm_permission,
            recog_zoom::helper_link::accessibility,
        )?;
    }
    Ok(())
}

#[cfg(any(target_os = "macos", test))]
pub(super) fn zoom_helper(root: &Path, identity: &str) -> Result<PathBuf> {
    Ok(recog_zoom::helper_app::find_or_build_helper(
        root,
        if identity.is_empty() { "-" } else { identity },
        &recog_zoom::helper_app::SystemToolchain,
        &recog_zoom::log::Logger::stderr(),
    )?)
}

#[cfg(any(target_os = "macos", test))]
fn guide_zoom_access(
    root: &Path,
    identity: &str,
    confirm: impl FnOnce() -> Result<bool>,
    probe: impl Fn(&Path, bool) -> std::result::Result<bool, recog_zoom::helper_link::LaunchError>,
) -> Result<()> {
    let app = zoom_helper(root, identity)?;
    guide_grant(
        "Recog Zoom Helper — универсальный доступ для настольного Zoom",
        probe(&app, false)?,
        "Настройки системы → Конфиденциальность и безопасность → Универсальный доступ → Recog Zoom Helper. Затем запустите recog doctor.",
        confirm,
        || Ok(probe(&app, true)?),
    )
}

const FLAGS: [&str; 6] = ["--force", "--no-services", "--no-env", "--no-extension", "--no-prefetch", "--dry-run"];

/// `--help`, `--permissions` and an unknown flag end a setup before it starts.
fn preamble(root: &Path, config: &InstallConfig, args: &[String]) -> Option<Result<()>> {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{HELP}");
        return Some(Ok(()));
    }
    if args == ["--permissions"] {
        return Some(permissions(root, config, true));
    }
    let known = args.iter().all(|a| FLAGS.contains(&a.as_str()));
    (!known).then(|| Err(HELP.into()))
}

fn flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

/// The configuration check's report as an error.
fn configuration(root: &Path, config: &InstallConfig, env: &Environ) -> Result<()> {
    let checked = install::check(root, config, env);
    if checked.code != 0 {
        return Err(format!("{}{}", checked.stdout, checked.stderr).into());
    }
    Ok(())
}

pub(super) fn setup(root: &Path, config: &InstallConfig, env: &Environ, args: &[String], built: bool) -> Result<()> {
    if let Some(done) = preamble(root, config, args) {
        return done;
    }
    if !recog_core::install::is_checkout(root) {
        return Err("Source setup needs a recog checkout".into());
    }
    if flag(args, "--dry-run") {
        print_plan(root, args);
        return Ok(());
    }
    if !built {
        return build(root, args);
    }
    configuration(root, config, env)?;
    guard(root, config, env, flag(args, "--force"))?;
    install_programs(root)?;
    finish(root, config, env, args, false)
}

fn print_plan(root: &Path, args: &[String]) {
    println!(
        "Would build and check the programs, install them into {}, prepare permissions and the data directory.",
        root.join("bin").display()
    );
    println!(
        "Extension: {}; prefetch: {}; service activation: {}",
        !flag(args, "--no-extension"),
        !flag(args, "--no-prefetch"),
        !flag(args, "--no-services")
    );
}

fn finish(root: &Path, config: &InstallConfig, env: &Environ, args: &[String], packaged: bool) -> Result<()> {
    let manager = manager()?;
    prepare_home(root, env, &manager, packaged, flag(args, "--no-env"))?;
    if !flag(args, "--no-extension") {
        extension(root, config, packaged)?;
    }
    #[cfg(target_os = "macos")]
    macos_programs(root, config, &manager, packaged, flag(args, "--no-services"))?;
    prefetch(&root.join("bin/recog"), flag(args, "--no-prefetch"));
    if flag(args, "--no-services") {
        return Ok(());
    }
    start_services(root, &manager)
}

/// The first `.env`, the data directory and the command on PATH; a Homebrew
/// release has its own command.
fn prepare_home(root: &Path, env: &Environ, manager: &Manager, packaged: bool, no_env: bool) -> Result<()> {
    let installed = NAMES.iter().any(|n| manager.unit(n).is_file());
    if !installed && !no_env {
        copy_initial_env(root)?;
    }
    let data = recog_core::data_dir::get_data_dir_process(root)?;
    super::close_data_dir(&data, env)?;
    if !(packaged && root.join("recog-homebrew").is_file()) {
        let home = recog_core::paths::expanduser("~", env);
        link_command(root, &home, &std::env::var_os("PATH").unwrap_or_default())?;
    }
    Ok(())
}

/// A release configures its built extension for the installation's hosts; a
/// checkout builds it.
fn extension(root: &Path, config: &InstallConfig, packaged: bool) -> Result<()> {
    let ext = root.join("browser-extension");
    if packaged {
        recog_install::distribution::configure_extension(root, &config.jitsi, &config.matrix)?;
    } else if ext.is_dir() {
        build_extension(&ext)?;
    } else {
        return Ok(());
    }
    println!(
        "Chrome: chrome://extensions → Developer mode → Load unpacked → {} (Reload after changes)",
        ext.join("dist").display()
    );
    Ok(())
}

fn build_extension(ext: &Path) -> Result<()> {
    run(Command::new("npm").arg(npm_install(ext)).current_dir(ext))?;
    run(Command::new("npm").args(["run", "build"]).current_dir(ext))
}

fn npm_install(ext: &Path) -> &'static str {
    if ext.join("package-lock.json").is_file() { "ci" } else { "install" }
}

#[cfg(target_os = "macos")]
fn macos_programs(
    root: &Path,
    config: &InstallConfig,
    manager: &Manager,
    packaged: bool,
    no_services: bool,
) -> Result<()> {
    use crate::capture::sck::{self, OsToolchain};
    if !packaged {
        sck::find_or_build_sck_utility(root, &OsToolchain, &crate::log::Logger::stderr()).map_err(|e| e.to_string())?;
    }
    run(Command::new(root.join("bin/recog")).arg("launcher"))?;
    if !packaged {
        build_permission_tools(root)?;
    }
    if !no_services && manager.backend == recog_install::units::Backend::Launchd {
        permissions(root, config, false)?;
    }
    Ok(())
}

/// The model download; a failure only delays the first transcription.
fn prefetch(bin: &Path, skip: bool) {
    if skip {
        return;
    }
    if let Err(e) = run(Command::new(bin).arg("prefetch")) {
        eprintln!("Model prefetch: {e}; transcription will retry");
    }
}

/// Installs the units, then (re)starts each service once every required
/// program and setting is there: running ones restart, the others start.
fn start_services(root: &Path, manager: &Manager) -> Result<()> {
    let bin = root.join("bin/recog");
    let running = NAMES
        .iter()
        .map(|n| manager.state(n).map(|s| matches!(s, State::Running(_))))
        .collect::<io::Result<Vec<_>>>()?;
    run(Command::new(&bin).args(["service", "install"]))?;
    if !programs_ready(root, manager.backend) {
        return Err("Install incomplete; services left untouched".into());
    }
    run(Command::new(&bin).arg("check"))?;
    for (name, restart) in NAMES.iter().zip(running) {
        manager.activate(name, restart)?;
    }
    println!("Live transcript: http://127.0.0.1:9080");
    Ok(())
}

/// Reports the missing programs up to the first required one; whether there is none.
fn programs_ready(root: &Path, backend: recog_install::units::Backend) -> bool {
    checks(root, &std::env::var_os("PATH").unwrap_or_default(), backend).iter().filter(|r| !r.ready).all(|row| {
        eprintln!("{}: {}", row.name, row.hint);
        !row.required
    })
}

#[cfg(target_os = "macos")]
fn build_permission_tools(root: &Path) -> Result<()> {
    let stage = tempfile::tempdir_in(root.join("bin"))?;
    for (source, name) in [
        ("recog_permission_probe.swift", "recog-permission-probe"),
        ("recog_permissions_window.swift", "recog-permissions"),
    ] {
        let target = stage.path().join(name);
        run(Command::new("swiftc").arg(root.join("crates/recog-live/macos").join(source)).arg("-o").arg(&target))?;
        fs::rename(target, root.join("bin").join(name))?;
    }
    Ok(())
}

pub(super) fn archive_setup(
    package: &Path,
    root: &Path,
    config: &InstallConfig,
    env: &Environ,
    args: &[String],
) -> Result<()> {
    if let Some(done) = preamble(root, config, args) {
        return done;
    }
    if flag(args, "--dry-run") {
        let release = fs::read_to_string(package.join("recog-release"))?;
        println!("Would install release {} in {}", release.trim(), root.display());
        return Ok(());
    }
    refuse_foreign_live(root)?;
    configuration(root, config, env)?;
    guard(root, config, env, flag(args, "--force"))?;
    recog_install::distribution::prepare(package, root, !flag(args, "--no-extension"))?;
    finish(root, config, env, args, true).and_then(|()| started(root, args))
}

fn refuse_foreign_live(root: &Path) -> Result<()> {
    let existing = manager()?.unit("live");
    if existing.is_file() && !owns(&fs::read_to_string(existing)?, root) {
        return Err("The installed live service belongs to another checkout. Update it there with recog update. Preserve its settings and data before switching installations.".into());
    }
    Ok(())
}

/// Whether the installed live unit runs from `root`, as systemd or launchd writes it.
fn owns(unit: &str, root: &Path) -> bool {
    let path = root.display().to_string();
    let xml = path.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    unit.lines()
        .any(|line| line == format!("WorkingDirectory={path}") || line.trim() == format!("<string>{xml}</string>"))
}

fn started(root: &Path, args: &[String]) -> Result<()> {
    let backend = manager()?.backend;
    let mut systemctl = |a: &[&str]| run(Command::new("systemctl").args(a));
    keep_up_with_package(root, args, backend, Path::new("/usr/lib/systemd/user"), &mut systemctl)
}

/// Once setup has started a release's services: where a Linux package
/// installed `recog-upgrade.path` (in `system_units`), enable it for this
/// user, then record the release the services run, which the watcher compares
/// with the package. The service is only enabled, for the check at login:
/// starting it here would wait on itself when it is what runs setup.
fn keep_up_with_package(
    root: &Path,
    args: &[String],
    backend: recog_install::units::Backend,
    system_units: &Path,
    systemctl: &mut dyn FnMut(&[&str]) -> Result<()>,
) -> Result<()> {
    use recog_install::services::{UPGRADE_SERVICE, UPGRADE_WATCH};
    if args.iter().any(|a| a == "--no-services") {
        return Ok(());
    }
    if backend == recog_install::units::Backend::Systemd && system_units.join(UPGRADE_WATCH).is_file() {
        systemctl(&["--user", "enable", UPGRADE_SERVICE])?;
        systemctl(&["--user", "enable", "--now", UPGRADE_WATCH])?;
    }
    Ok(recog_install::distribution::record_services_release(root)?)
}

const UPDATE_USAGE: &str = "usage: recog update [--force]";

pub(super) fn update(root: &Path, config: &InstallConfig, env: &Environ, args: &[String]) -> Result<()> {
    if let Some(done) = update_preamble(root, args) {
        return done;
    }
    guard(root, config, env, args == ["--force"])?;
    if !recog_install::distribution::is_release(root) {
        return update_checkout(root, args);
    }
    if root.join("recog-homebrew").is_file() {
        return update_homebrew(args);
    }
    super::release_update::update(root, args)
}

/// `--help`, a usage error, or a release a system package owns end an update.
fn update_preamble(root: &Path, args: &[String]) -> Option<Result<()>> {
    if args == ["--help"] || args == ["-h"] {
        println!("{UPDATE_USAGE}");
        return Some(Ok(()));
    }
    if !args.is_empty() && args != ["--force"] {
        return Some(Err(UPDATE_USAGE.into()));
    }
    recog_install::distribution::package_manager(root).map(|manager| Err(package_update(&manager).into()))
}

/// Homebrew upgrades the formula; the new release's own setup moves the services.
fn update_homebrew(args: &[String]) -> Result<()> {
    run(Command::new("brew").arg("update"))?;
    run(Command::new("brew").args(["upgrade", "materkey/apps/recog"]))?;
    let prefix = Command::new("brew").args(["--prefix", "recog"]).output()?;
    if !prefix.status.success() {
        return Err("Cannot locate the Homebrew installation".into());
    }
    let program = Path::new(std::str::from_utf8(&prefix.stdout)?.trim()).join("libexec/bin/recog");
    run(Command::new(program).arg("setup").args(args))
}

/// A fast-forward of the checkout, what it changed in CHANGELOG.md, then its setup.
fn update_checkout(root: &Path, args: &[String]) -> Result<()> {
    let old = Command::new("git").args(["rev-parse", "HEAD"]).current_dir(root).output()?;
    if !old.status.success() {
        return Err("Cannot resolve checkout revision".into());
    }
    let old = std::str::from_utf8(&old.stdout)?.trim().to_owned();
    run(Command::new("git").args(["pull", "--ff-only"]).current_dir(root))?;
    run(Command::new("git")
        .args(["diff", "--no-color", "--unified=0", &old, "HEAD", "--", "CHANGELOG.md"])
        .current_dir(root))?;
    run(Command::new("cargo").arg("setup").args(args).current_dir(root))
}

/// How to update a release that a system package installed: the package
/// manager owns the files, and `recog-upgrade.path` moves the services over.
fn package_update(manager: &str) -> String {
    let command = match manager {
        "apt" => "sudo apt update && sudo apt upgrade",
        "pacman" => "sudo pacman -Syu",
        _ => "your package manager",
    };
    format!(
        "Recog was installed as a system package. Update it with {command}; the services switch to the new version by themselves."
    )
}

#[cfg(test)]
mod package_tests {
    use super::*;
    use recog_install::distribution::SERVICES_RELEASE;
    use recog_install::services::UPGRADE_WATCH;
    use recog_install::units::Backend;

    /// The systemctl calls and the recorded release after setup has started the services.
    fn after_start(args: &[&str], backend: Backend, watcher: bool) -> (Vec<String>, Option<String>) {
        let root = tempfile::tempdir().unwrap();
        let units = tempfile::tempdir().unwrap();
        fs::write(root.path().join("recog-release"), "v1.2.3\n").unwrap();
        if watcher {
            fs::write(units.path().join(UPGRADE_WATCH), "").unwrap();
        }
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        let mut calls = Vec::new();
        let mut systemctl = |a: &[&str]| {
            calls.push(a.join(" "));
            Ok(())
        };
        keep_up_with_package(root.path(), &args, backend, units.path(), &mut systemctl).unwrap();
        (calls, fs::read_to_string(root.path().join(SERVICES_RELEASE)).ok())
    }

    #[test]
    fn linux_package_when_its_services_have_started_then_the_upgrade_watcher_is_enabled_and_the_release_recorded() {
        let (calls, recorded) = after_start(&[], Backend::Systemd, true);
        assert_eq!(calls, ["--user enable recog-upgrade.service", "--user enable --now recog-upgrade.path"]);
        assert_eq!(recorded.as_deref(), Some("v1.2.3\n"));
    }

    #[test]
    fn archive_or_mac_install_when_its_services_have_started_then_only_the_release_is_recorded() {
        for (backend, watcher) in [(Backend::Systemd, false), (Backend::Launchd, true)] {
            let (calls, recorded) = after_start(&[], backend, watcher);
            assert!(calls.is_empty());
            assert_eq!(recorded.as_deref(), Some("v1.2.3\n"));
        }
    }

    #[test]
    fn setup_without_services_when_finished_then_nothing_is_enabled_or_recorded() {
        let (calls, recorded) = after_start(&["--no-services"], Backend::Systemd, true);
        assert!(calls.is_empty());
        assert_eq!(recorded, None);
    }

    #[test]
    fn package_install_when_updated_then_the_package_manager_command_is_named() {
        assert!(package_update("apt").contains("sudo apt update && sudo apt upgrade"));
        assert!(package_update("pacman").contains("sudo pacman -Syu"));
        assert!(package_update("dnf").contains("your package manager"));
    }
}

#[cfg(test)]
mod grant_tests {
    use super::*;
    #[test]
    fn terminal_input_when_reading_confirmation_then_only_enter_requests_a_grant() {
        for (terminal, input, want) in
            [(false, "\n", false), (true, "", false), (true, "s\n", false), (true, "\n", true)]
        {
            let mut out = Vec::new();
            assert_eq!(read_confirmation(terminal, input.as_bytes(), &mut out).unwrap(), want);
            assert_eq!(!out.is_empty(), terminal);
        }
    }

    #[test]
    fn installed_zoom_helper_when_access_is_missing_then_only_confirmation_requests_access() {
        use recog_zoom::helper_app::{HELPER_APP, HELPER_SOURCE, HELPER_STAMP};
        use sha2::{Digest, Sha256};
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join(HELPER_SOURCE);
        let app = dir.path().join(HELPER_APP);
        fs::create_dir_all(source.parent().unwrap()).unwrap();
        fs::write(source, b"test").unwrap();
        let signature = app.join("Contents/_CodeSignature/CodeResources");
        fs::create_dir_all(signature.parent().unwrap()).unwrap();
        fs::write(signature, b"fixture").unwrap();
        fs::write(dir.path().join(HELPER_STAMP), format!("{:x}", Sha256::digest(b"test"))).unwrap();
        for confirm in [false, true] {
            let calls = std::cell::RefCell::new(Vec::new());
            guide_zoom_access(
                dir.path(),
                "",
                || Ok(confirm),
                |path, prompt| {
                    assert_eq!(path, app);
                    calls.borrow_mut().push(prompt);
                    Ok(prompt)
                },
            )
            .unwrap();
            assert_eq!(calls.into_inner(), if confirm { vec![false, true] } else { vec![false] });
        }
    }
    #[test]
    fn permission_step_when_granted_skipped_or_requested_then_only_a_confirmed_missing_grant_prompts() {
        for (granted, confirm, expect_request) in [(true, false, false), (false, false, false), (false, true, true)] {
            for answer in [false, true] {
                let called = std::cell::Cell::new(false);
                guide_grant(
                    "Recog",
                    granted,
                    "settings",
                    || {
                        assert!(!granted);
                        Ok(confirm)
                    },
                    || {
                        called.set(true);
                        Ok(answer)
                    },
                )
                .unwrap();
                assert_eq!(called.get(), expect_request);
            }
        }
        assert!(guide_grant("Recog", false, "settings", || Ok(true), || Err("probe failed".into())).is_err());
    }
}

#[cfg(test)]
mod step_tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|a| (*a).to_owned()).collect()
    }

    #[test]
    fn setup_flags_when_checked_then_help_and_unknown_flags_end_it_and_known_ones_go_on() {
        let root = Path::new("/nonexistent");
        let config = InstallConfig::default();
        assert!(matches!(preamble(root, &config, &args(&["--no-env", "-h"])), Some(Ok(()))));
        assert!(matches!(preamble(root, &config, &args(&["--nope"])), Some(Err(_))));
        assert!(preamble(root, &config, &args(&FLAGS)).is_none());
        assert!(preamble(root, &config, &[]).is_none());
    }

    #[test]
    fn cargo_metadata_when_read_then_the_release_directory_or_an_error() {
        assert_eq!(release_of(br#"{"target_directory":"/t"}"#).unwrap(), Path::new("/t/release"));
        assert!(release_of(b"{}").is_err());
        assert!(release_of(b"\xff").is_err());
    }

    #[test]
    fn workspace_or_other_directory_when_asking_cargo_then_its_release_directory_or_an_error() {
        let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        assert!(release_dir(&workspace).unwrap().ends_with("release"));
        assert!(release_dir(tempfile::tempdir().unwrap().path()).is_err());
    }

    #[test]
    fn local_bin_on_path_or_not_when_linking_then_a_link_once_or_a_hint() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        let home = dir.path().join("home");
        fs::create_dir_all(root.join("bin")).unwrap();
        fs::write(root.join("bin/recog"), "").unwrap();
        link_command(&root, &home, std::ffi::OsStr::new("/usr/bin")).unwrap();
        assert!(!home.join(".local/bin").exists());
        let path = std::env::join_paths([home.join(".local/bin")]).unwrap();
        link_command(&root, &home, &path).unwrap();
        let link = home.join(".local/bin/recog");
        assert_eq!(fs::read_link(&link).unwrap(), root.join("bin/recog"));
        link_command(&root, &home, &path).unwrap();
        fs::remove_file(&link).unwrap();
        symlink(dir.path(), &link).unwrap();
        link_command(&root, &home, &path).unwrap();
        assert_eq!(fs::read_link(&link).unwrap(), dir.path());
    }

    #[test]
    fn first_install_or_existing_env_when_preparing_then_only_a_missing_env_comes_from_the_example() {
        let dir = tempfile::tempdir().unwrap();
        copy_initial_env(dir.path()).unwrap();
        assert!(!dir.path().join(".env").exists());
        fs::write(dir.path().join(".env.example"), "EXAMPLE=1\n").unwrap();
        copy_initial_env(dir.path()).unwrap();
        assert_eq!(fs::read_to_string(dir.path().join(".env")).unwrap(), "EXAMPLE=1\n");
        fs::write(dir.path().join(".env"), "OWN=1\n").unwrap();
        copy_initial_env(dir.path()).unwrap();
        assert_eq!(fs::read_to_string(dir.path().join(".env")).unwrap(), "OWN=1\n");
    }

    #[test]
    fn extension_with_or_without_a_lock_when_installed_then_npm_ci_or_install() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(npm_install(dir.path()), "install");
        fs::write(dir.path().join("package-lock.json"), "{}").unwrap();
        assert_eq!(npm_install(dir.path()), "ci");
    }

    #[test]
    fn checkout_without_an_extension_when_set_up_then_nothing_is_built() {
        let dir = tempfile::tempdir().unwrap();
        extension(dir.path(), &InstallConfig::default(), false).unwrap();
    }

    #[test]
    fn installed_live_unit_when_compared_with_a_release_root_then_both_unit_formats_are_read() {
        let root = Path::new("/home/u/R&D <x>");
        assert!(owns("[Service]\nWorkingDirectory=/home/u/R&D <x>\n", root));
        assert!(owns("    <string>/home/u/R&amp;D &lt;x&gt;</string>\n", root));
        assert!(!owns("WorkingDirectory=/elsewhere\n", root));
    }

    #[test]
    fn missing_executable_when_staging_then_nothing_is_staged_past_it() {
        let release = tempfile::tempdir().unwrap();
        let stage = tempfile::tempdir().unwrap();
        let error = stage_programs(release.path(), stage.path()).unwrap_err();
        assert!(error.to_string().contains("Missing built executable"));
    }

    #[test]
    fn update_arguments_or_a_system_package_when_updating_then_it_ends_before_the_guard() {
        let dir = tempfile::tempdir().unwrap();
        assert!(matches!(update_preamble(dir.path(), &args(&["-h"])), Some(Ok(()))));
        assert!(matches!(update_preamble(dir.path(), &args(&["--now"])), Some(Err(_))));
        assert!(update_preamble(dir.path(), &args(&["--force"])).is_none());
        fs::write(dir.path().join("recog-package"), "apt\n").unwrap();
        let owned = update_preamble(dir.path(), &[]).unwrap().unwrap_err();
        assert!(owned.to_string().contains("sudo apt update"));
    }

    #[test]
    fn skipped_prefetch_when_finishing_then_no_program_runs() {
        prefetch(Path::new("/nonexistent/recog"), true);
        prefetch(Path::new("/nonexistent/recog"), false);
    }
}
