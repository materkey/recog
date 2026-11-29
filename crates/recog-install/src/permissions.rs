//! Inspect or request macOS capture permission using the same responsible application
//! as the live service. No microphone or screen stream is opened by the probe.
use std::fs;
use std::io;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

#[derive(Debug)]
pub struct Grants {
    pub microphone: String,
    pub system_audio: String,
}

fn escaped(path: &Path) -> String {
    path.to_string_lossy().replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

pub fn probe(root: &Path, request: Option<&str>) -> io::Result<Grants> {
    let launcher = root.join("Recog.app/Contents/MacOS/recog_launcher");
    let helper = root.join("bin/recog-permission-probe");
    if !launcher.is_file() || !helper.is_file() {
        return Err(io::Error::other("Run recog setup to install Recog.app and its permission probe"));
    }
    let flag = flag(request)?;
    let temp = tempfile::Builder::new().prefix("recog-permissions-").tempdir()?;
    let label = temp.path().file_name().unwrap().to_string_lossy().to_string();
    let job = Job { label: &label, dir: temp.path() };
    let domain = gui_domain()?;
    bootstrap(&domain, &job, &job.plist(&launcher, &helper, flag))?;
    let wait = Duration::from_secs(if request.is_some() { 120 } else { 8 });
    let result = wait_for_grants(&job.stdout(), Instant::now() + wait);
    let _ = Command::new("/bin/launchctl").args(["bootout", &format!("{domain}/{label}")]).output();
    result
}

/// The probe's argument: report the grants, or ask for one of them.
fn flag(request: Option<&str>) -> io::Result<&'static str> {
    match request {
        None => Ok("--permission-status"),
        Some("microphone") => Ok("--request-microphone"),
        Some("system-audio") => Ok("--request-system-audio"),
        Some(_) => Err(io::Error::other("Unknown capture permission")),
    }
}

/// The launchd job that runs the probe as Recog.app's child, and its files.
struct Job<'a> {
    label: &'a str,
    dir: &'a Path,
}

impl Job<'_> {
    fn stdout(&self) -> std::path::PathBuf {
        self.dir.join("out")
    }

    fn plist(&self, launcher: &Path, helper: &Path, flag: &str) -> String {
        format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>Label</key><string>{}</string>
<key>ProgramArguments</key><array><string>{}</string><string>{}</string><string>{flag}</string></array>
<key>RunAtLoad</key><true/><key>StandardOutPath</key><string>{}</string>
<key>StandardErrorPath</key><string>{}</string></dict></plist>"#,
            self.label,
            escaped(launcher),
            escaped(helper),
            escaped(&self.stdout()),
            escaped(&self.dir.join("err"))
        )
    }
}

/// The launchd domain of the GUI login, where the job gets the user's grants.
fn gui_domain() -> io::Result<String> {
    let user = Command::new("/usr/bin/id").arg("-u").output()?;
    if !user.status.success() {
        return Err(io::Error::other("Cannot determine the GUI login"));
    }
    Ok(format!("gui/{}", String::from_utf8_lossy(&user.stdout).trim()))
}

fn bootstrap(domain: &str, job: &Job, plist: &str) -> io::Result<()> {
    let path = job.dir.join("probe.plist");
    fs::write(&path, plist)?;
    let out = Command::new("/bin/launchctl").args(["bootstrap", domain]).arg(&path).output()?;
    if !out.status.success() {
        return Err(io::Error::other(String::from_utf8_lossy(&out.stderr).trim().to_string()));
    }
    Ok(())
}

/// Polls the probe's output until it holds both grants or the deadline passes.
fn wait_for_grants(stdout: &Path, deadline: Instant) -> io::Result<Grants> {
    loop {
        if let Some(grants) = fs::read_to_string(stdout).ok().as_deref().and_then(grants) {
            return Ok(grants);
        }
        if Instant::now() >= deadline {
            return Err(io::Error::other(
                "Recog permission probe timed out; finish the macOS dialog and run recog setup again",
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// The two lines the probe prints, once it has printed both.
fn grants(text: &str) -> Option<Grants> {
    let mut lines = text.lines();
    let microphone = lines.next()?.strip_prefix("microphone=")?.to_string();
    let system_audio = lines.next()?.strip_prefix("system-audio=")?.to_string();
    Some(Grants { microphone, system_audio })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_output_when_both_lines_are_printed_then_both_grants_are_read() {
        let read = grants("microphone=granted\nsystem-audio=denied\n").unwrap();
        assert_eq!((read.microphone.as_str(), read.system_audio.as_str()), ("granted", "denied"));
        assert!(grants("microphone=granted\n").is_none());
        assert!(grants("system-audio=denied\nmicrophone=granted\n").is_none());
    }

    #[test]
    fn requests_when_choosing_the_probe_argument_then_unknown_ones_are_refused() {
        assert_eq!(flag(None).unwrap(), "--permission-status");
        assert_eq!(flag(Some("microphone")).unwrap(), "--request-microphone");
        assert_eq!(flag(Some("system-audio")).unwrap(), "--request-system-audio");
        assert!(flag(Some("camera")).is_err());
    }

    #[test]
    fn probe_job_when_rendered_then_its_paths_are_escaped_for_the_plist() {
        let job = Job { label: "recog-permissions-x", dir: Path::new("/tmp/a&b") };
        let plist = job.plist(Path::new("/Apps/R<1>"), Path::new("/bin/p"), "--permission-status");
        assert!(plist.contains("<string>recog-permissions-x</string>"));
        assert!(
            plist.contains(
                "<string>/Apps/R&lt;1&gt;</string><string>/bin/p</string><string>--permission-status</string>"
            )
        );
        assert!(plist.contains("<string>/tmp/a&amp;b/out</string>"));
        assert!(plist.contains("<string>/tmp/a&amp;b/err</string>"));
    }

    #[test]
    fn probe_output_when_present_or_late_then_grants_or_a_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("out");
        assert!(wait_for_grants(&out, Instant::now()).unwrap_err().to_string().contains("timed out"));
        fs::write(&out, "microphone=granted\nsystem-audio=granted\n").unwrap();
        assert_eq!(wait_for_grants(&out, Instant::now()).unwrap().system_audio, "granted");
    }

    #[test]
    fn missing_launcher_when_probing_then_setup_is_asked_for() {
        let dir = tempfile::tempdir().unwrap();
        assert!(probe(dir.path(), None).unwrap_err().to_string().contains("recog setup"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn installed_probe_without_launchd_when_probing_then_the_failed_start_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        for program in ["Recog.app/Contents/MacOS/recog_launcher", "bin/recog-permission-probe"] {
            fs::create_dir_all(dir.path().join(program).parent().unwrap()).unwrap();
            fs::write(dir.path().join(program), "").unwrap();
        }
        assert!(probe(dir.path(), Some("camera")).is_err());
        assert_eq!(probe(dir.path(), None).unwrap_err().kind(), io::ErrorKind::NotFound);
        assert!(gui_domain().unwrap().starts_with("gui/"));
    }
}
