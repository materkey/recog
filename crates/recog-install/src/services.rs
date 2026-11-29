//! Operate on the installed user units. All service-manager calls use argv.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::thread;
use std::time::Duration;

use crate::units::Backend;

pub const NAMES: [&str; 4] = ["live", "frontend", "copilot-channel", "copilot-supervisor"];
/// User units of the Linux packages (`deploy/linux/packages`), outside [`NAMES`].
pub const UPGRADE_WATCH: &str = "recog-upgrade.path";
pub const UPGRADE_SERVICE: &str = "recog-upgrade.service";

pub struct Manager {
    pub backend: Backend,
    pub dir: PathBuf,
}

fn invoke(program: &str, args: &[&OsStr]) -> io::Result<Output> {
    Command::new(program).args(args).output()
}

fn checked(output: Output) -> io::Result<()> {
    if output.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("{}: {}", output.status, String::from_utf8_lossy(&output.stderr).trim())))
    }
}

impl Manager {
    fn label(&self, name: &str) -> String {
        match self.backend {
            Backend::Launchd => format!("com.recog.{name}"),
            Backend::Systemd => format!("recog-{name}.service"),
        }
    }
    pub fn unit(&self, name: &str) -> PathBuf {
        let label = self.label(name);
        self.dir.join(if self.backend == Backend::Launchd { format!("{label}.plist") } else { label })
    }
    fn systemctl(&self, args: &[&str]) -> io::Result<Output> {
        Command::new("systemctl").arg("--user").args(args).output()
    }
    fn launch(&self, verb: &str, name: &str) -> io::Result<()> {
        checked(invoke("launchctl", &[verb.as_ref(), self.unit(name).as_os_str()])?)
    }
    pub fn reload(&self) -> io::Result<()> {
        if self.backend == Backend::Systemd {
            checked(self.systemctl(&["daemon-reload"])?)?;
        }
        Ok(())
    }
    pub fn state(&self, name: &str) -> io::Result<State> {
        if !self.unit(name).is_file() {
            return Ok(State::Missing);
        }
        let label = self.label(name);
        match self.backend {
            Backend::Launchd => {
                let out = invoke("launchctl", &["list".as_ref()])?;
                let text = String::from_utf8_lossy(&out.stdout).into_owned();
                checked(out)?;
                Ok(launchd_state(&text, &label))
            }
            Backend::Systemd => self.systemd_state(&label),
        }
    }
    fn systemd_state(&self, label: &str) -> io::Result<State> {
        let out = self.systemctl(&["show", "-p", "MainPID", "--value", label])?;
        let pid = String::from_utf8_lossy(&out.stdout).trim().parse::<u32>().ok().filter(|p| *p != 0);
        if let Some(pid) = pid.filter(|_| out.status.success()) {
            return Ok(State::Running(pid));
        }
        let loaded = self.systemctl(&["is-enabled", "--quiet", label])?.status.success()
            || self.systemctl(&["is-active", "--quiet", label])?.status.success();
        Ok(if loaded { State::Loaded } else { State::Stopped })
    }
    pub fn activate(&self, name: &str, restart: bool) -> io::Result<()> {
        let unit = self.unit(name);
        if !unit.is_file() {
            return Err(io::Error::other(format!("{} missing; run recog service install", unit.display())));
        }
        if self.backend == Backend::Systemd {
            let label = self.label(name);
            let verb: &[&str] = if restart { &["restart"] } else { &["enable", "--now"] };
            return checked(self.systemctl(&[verb, &[label.as_str()]].concat())?);
        }
        self.load(name, restart)
    }
    /// launchd: a loaded job is unloaded first, so that a restart runs the new unit;
    /// a running one is left alone unless restarted.
    fn load(&self, name: &str, restart: bool) -> io::Result<()> {
        let state = if restart { State::Loaded } else { self.state(name)? };
        if matches!(state, State::Running(_)) {
            return Ok(());
        }
        if state == State::Loaded {
            let _ = self.launch("unload", name);
            thread::sleep(Duration::from_secs(1));
        }
        self.launch("load", name)
    }
    pub fn stop(&self, name: &str, uninstall: bool) -> io::Result<()> {
        if self.unit(name).is_file() {
            match self.backend {
                Backend::Launchd => {
                    let _ = self.launch("unload", name);
                }
                Backend::Systemd => {
                    let label = self.label(name);
                    if uninstall {
                        self.systemctl(&["disable", "--now", &label])?;
                    } else {
                        self.systemctl(&["stop", &label])?;
                    }
                }
            }
            if uninstall {
                fs::remove_file(self.unit(name))?;
            }
        }
        Ok(())
    }
    /// The Linux packages ship `recog-upgrade.path`, which `recog setup`
    /// enables; it refreshes the services it would otherwise bring back.
    /// Best effort, as `launchctl unload` in `stop`: an archive has no such unit.
    pub fn forget_upgrades(&self) {
        if self.backend == Backend::Systemd {
            let _ = self.systemctl(&["disable", "--now", UPGRADE_WATCH, UPGRADE_SERVICE]);
        }
    }
    pub fn reap_copilot(&self) -> io::Result<()> {
        if self.backend == Backend::Systemd {
            self.systemctl(&["stop", "recog-copilot-session.service"])?;
        }
        for target in ["=copilot", "=copilot-manual"] {
            if !kill_tmux_session(target)? {
                break;
            }
        }
        Ok(())
    }
}

/// Kills one session of the Copilot's tmux server, trying three times; false when
/// tmux is not installed, so there is no session of any name.
fn kill_tmux_session(target: &str) -> io::Result<bool> {
    for _ in 0..3 {
        if !kill_attempt(target)? {
            return Ok(false);
        }
        if !copilot_tmux(target, "has-session")?.status.success() {
            return Ok(true);
        }
    }
    Err(io::Error::other(format!("Could not stop tmux session {target}")))
}

/// One `kill-session`; false when tmux is not installed.
fn kill_attempt(target: &str) -> io::Result<bool> {
    match copilot_tmux(target, "kill-session") {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        other => other.map(|_| true),
    }
}

fn copilot_tmux(target: &str, verb: &str) -> io::Result<Output> {
    Command::new("tmux").args(["-L", "recog-copilot", verb, "-t", target]).output()
}

/// The state `launchctl list` reports for `label`: its PID column, `-` or 0 when
/// the job is loaded and not running.
fn launchd_state(list: &str, label: &str) -> State {
    list.lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>())
        .find(|fields| fields.get(2) == Some(&label))
        .map_or(State::Stopped, |fields| {
            fields[0].parse::<u32>().ok().filter(|p| *p != 0).map_or(State::Loaded, State::Running)
        })
}

#[derive(Debug, PartialEq)]
pub enum State {
    Missing,
    Stopped,
    Loaded,
    Running(u32),
}

pub fn log_path(logs: &Path, name: &str, stdout: bool) -> PathBuf {
    logs.join(format!("{name}.{}.log", if stdout { "stdout" } else { "stderr" }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str =
        "PID\tStatus\tLabel\n412\t0\tcom.recog.live\n-\t0\tcom.recog.frontend\n0\t78\tcom.recog.copilot-channel\n";

    #[test]
    fn launchctl_list_when_a_job_has_a_pid_then_it_is_running() {
        assert_eq!(launchd_state(LIST, "com.recog.live"), State::Running(412));
    }

    #[test]
    fn launchctl_list_when_a_job_has_no_pid_then_it_is_loaded() {
        assert_eq!(launchd_state(LIST, "com.recog.frontend"), State::Loaded);
        assert_eq!(launchd_state(LIST, "com.recog.copilot-channel"), State::Loaded);
    }

    #[test]
    fn launchctl_list_when_the_job_is_absent_then_it_is_stopped() {
        assert_eq!(launchd_state(LIST, "com.recog.copilot-supervisor"), State::Stopped);
        assert_eq!(launchd_state("", "com.recog.live"), State::Stopped);
    }
}
