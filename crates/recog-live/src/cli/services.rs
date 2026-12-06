use std::io;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;

use super::{args, install};
use recog_core::install_config::{Environ, InstallConfig};
use recog_install::readiness::{Check, checks};
use recog_install::services::{Manager, NAMES, State, log_path};

pub(super) fn command(root: &Path, config: &InstallConfig, env: &Environ, args: &[String]) -> i32 {
    match run(root, config, env, args) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("{e}");
            1
        }
    }
}

fn run(root: &Path, config: &InstallConfig, env: &Environ, args: &[String]) -> Result<(), String> {
    let backend = install::service_backend()?;
    let home = std::env::var_os("HOME").ok_or("HOME is missing")?;
    let manager = Manager { backend, dir: backend.unit_dir(home.as_ref()) };
    let action = args.first().map_or("", String::as_str);
    let selection = select(action, &args[1..])?;
    if matches!(action, "stop" | "uninstall") {
        return stop(&manager, &selection.names, action == "uninstall");
    }
    let data = super::data_dir(root, env)?;
    let logs = data.join("logs");
    dispatch(Context { root, config, env, manager: &manager, data: &data, logs: &logs }, action, selection)
}

/// What a service command acts on.
struct Context<'a> {
    root: &'a Path,
    config: &'a InstallConfig,
    env: &'a Environ,
    manager: &'a Manager,
    data: &'a Path,
    logs: &'a Path,
}

fn dispatch(cx: Context, action: &str, selection: Selection) -> Result<(), String> {
    match action {
        "install" => install_units(&cx),
        "logs" => follow_log(cx.logs, selection.names[0], selection.stdout),
        "debug" => debug(),
        "status" => status(cx.manager, &selection.names),
        "doctor" | "start" | "restart" => ready_then(&cx, action, selection),
        _ => Err(args::SERVICE_USAGE.into()),
    }
}

/// The services named after the action (one at most, every one by default) and
/// whether `logs` follows the standard output instead of the error stream.
#[derive(Debug, PartialEq)]
struct Selection {
    names: Vec<&'static str>,
    selected: bool,
    stdout: bool,
}

fn select(action: &str, rest: &[String]) -> Result<Selection, String> {
    let mut selection = Selection { names: NAMES.to_vec(), selected: false, stdout: false };
    for arg in rest {
        let named = NAMES.iter().find(|name| **name == arg.as_str());
        if arg == "--stdout" && action == "logs" && !selection.stdout {
            selection.stdout = true;
        } else if let Some(name) = named.filter(|_| !selection.selected && selects(action)) {
            selection.names = vec![name];
            selection.selected = true;
        } else {
            return Err(args::SERVICE_USAGE.into());
        }
    }
    Ok(selection)
}

fn selects(action: &str) -> bool {
    matches!(action, "start" | "stop" | "restart" | "status" | "logs")
}

fn fail(e: io::Error) -> String {
    e.to_string()
}

fn stop(manager: &Manager, names: &[&str], uninstall: bool) -> Result<(), String> {
    for name in names {
        manager.stop(name, uninstall).map_err(fail)?;
    }
    if uninstall {
        manager.forget_upgrades();
        manager.reload().map_err(fail)?;
    }
    if names.contains(&"copilot-supervisor") {
        manager.reap_copilot().map_err(fail)?;
    }
    Ok(())
}

/// The log directory, in a data root made with mode 0700 when it is missing.
fn make_log_dir(cx: &Context) -> Result<(), String> {
    recog_core::data_dir::create_private(cx.data).map_err(fail)?;
    std::fs::create_dir_all(cx.logs).map_err(fail)
}

fn install_units(cx: &Context) -> Result<(), String> {
    make_log_dir(cx)?;
    for file in install::render_units(cx.root, cx.env, &cx.manager.dir)? {
        println!("Installed {}", file.display());
    }
    cx.manager.reload().map_err(fail)
}

fn follow_log(logs: &Path, name: &str, stdout: bool) -> Result<(), String> {
    let path = log_path(logs, name, stdout);
    if !path.is_file() {
        return Err(format!("Log file not found: {}", path.display()));
    }
    Err(Command::new("tail").arg("-f").arg(path).exec().to_string())
}

fn debug() -> Result<(), String> {
    let report = fetch_debug().map_err(|e| e.to_string()).and_then(|body| indented(&body))?;
    println!("{report}");
    Ok(())
}

/// The web server's debug report.
fn fetch_debug() -> Result<String, ureq::Error> {
    let agent =
        ureq::Agent::config_builder().timeout_global(Some(std::time::Duration::from_secs(3))).build().new_agent();
    agent.get("http://127.0.0.1:9080/api/debug").call().and_then(|mut r| r.body_mut().read_to_string())
}

fn indented(body: &str) -> Result<String, String> {
    let value = recog_core::pyjson::loads(body).map_err(|e| e.to_string())?;
    Ok(recog_core::pyjson::dumps(&value, Some(2)))
}

fn status(manager: &Manager, names: &[&str]) -> Result<(), String> {
    show_status(manager, names)?;
    if manager.backend == recog_install::units::Backend::Systemd {
        println!(
            "To keep user services running after logout: loginctl enable-linger {}",
            std::env::var("USER").unwrap_or_else(|_| "$USER".into())
        );
    }
    Ok(())
}

/// `doctor` reports every check and the services; `start` and `restart` report
/// what is missing and act only on a ready installation.
fn ready_then(cx: &Context, action: &str, selection: Selection) -> Result<(), String> {
    let doctor = action == "doctor";
    let ready = report(readiness(cx, doctor), doctor);
    if doctor {
        let running = show_status(cx.manager, &selection.names)?;
        return if ready && running { Ok(()) } else { Err("Installation is not ready".into()) };
    }
    if !ready && std::env::var("RECOG_SKIP_READINESS").as_deref() != Ok("1") {
        return Err("Install is not complete; services left untouched".into());
    }
    activate(cx, action == "restart", selection)
}

fn readiness(cx: &Context, doctor: bool) -> Vec<Check> {
    let backend = cx.manager.backend;
    let mut rows = checks(cx.root, &std::env::var_os("PATH").unwrap_or_default(), backend);
    if doctor {
        rows.extend(recog_install::readiness::permission_checks(cx.root, backend, cx.config.live.zoom_app));
    }
    let checked = install::check(cx.root, cx.config, cx.env);
    rows.push(Check {
        name: "configuration".into(),
        ready: checked.code == 0,
        required: true,
        hint: format!("{}{}", checked.stdout.trim(), checked.stderr.trim()),
    });
    rows
}

/// Prints the rows that are not ready (every row for `doctor`); whether every
/// required one is.
fn report(rows: Vec<Check>, doctor: bool) -> bool {
    let mut ready = true;
    for row in rows {
        ready &= row.ready || !row.required;
        if !row.ready || doctor {
            println!("{} {} {}", mark(&row), row.name, if row.ready { "" } else { &row.hint });
        }
    }
    ready
}

fn mark(row: &Check) -> &'static str {
    match (row.ready, row.required) {
        (true, _) => "[ok]",
        (false, true) => "[missing]",
        (false, false) => "[optional]",
    }
}

/// Starts (or restarts) the selected services; without a selection, the installed ones.
fn activate(cx: &Context, restart: bool, mut selection: Selection) -> Result<(), String> {
    if !selection.selected {
        selection.names.retain(|n| cx.manager.unit(n).is_file());
    }
    if selection.names.is_empty() {
        return Err("No installed services; run recog service install".into());
    }
    make_log_dir(cx)?;
    let failures: Vec<String> = selection
        .names
        .iter()
        .filter_map(|name| cx.manager.activate(name, restart).err().map(|e| format!("{name}: {e}")))
        .collect();
    if failures.is_empty() { Ok(()) } else { Err(failures.join("\n")) }
}

fn show_status(manager: &Manager, names: &[&str]) -> Result<bool, String> {
    let mut serving = true;
    for name in names {
        let state = manager.state(name).map_err(|e| e.to_string())?;
        if matches!(*name, "live" | "frontend") && !matches!(state, State::Running(_)) {
            serving = false;
        }
        println!("{name}: {state:?}");
    }
    Ok(serving)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_report_when_printed_then_indented_and_malformed_ones_refused() {
        assert_eq!(indented(r#"{"a": [1]}"#).unwrap(), "{\n  \"a\": [\n    1\n  ]\n}");
        assert!(indented("{").is_err());
    }

    #[test]
    fn service_arguments_when_selected_then_one_named_service_and_stdout_only_for_logs() {
        let args = |list: &[&str]| list.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>();
        let logs = select("logs", &args(&["live", "--stdout"])).unwrap();
        assert_eq!(logs, Selection { names: vec!["live"], selected: true, stdout: true });
        assert_eq!(select("status", &[]).unwrap().names, NAMES.to_vec());
        for (action, bad) in [("status", &["--stdout"][..]), ("install", &["live"]), ("logs", &["live", "frontend"])] {
            assert!(select(action, &args(bad)).is_err(), "{action} {bad:?}");
        }
    }

    #[test]
    fn readiness_rows_when_reported_then_marks_follow_readiness_and_need() {
        let row = |ready, required| Check { name: "x".into(), ready, required, hint: "h".into() };
        assert_eq!(mark(&row(true, true)), "[ok]");
        assert_eq!(mark(&row(false, true)), "[missing]");
        assert_eq!(mark(&row(false, false)), "[optional]");
        assert!(report(vec![row(true, true), row(false, false)], false));
        assert!(!report(vec![row(false, true)], true));
    }
}
