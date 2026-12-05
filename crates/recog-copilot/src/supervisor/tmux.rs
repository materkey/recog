//! The Copilot session in a detached tmux on its own socket (`TmuxRunner`).
//!
//! `tmux -L recog-copilot` keeps it apart from the user's tmux. The session's name is
//! its kind: `copilot-manual` for a webapp spawn, `copilot` for every meeting-driven
//! one, so a fresh supervisor reads the kind back instead of guessing. On Linux the
//! `tmux new-session` runs in a transient `systemd --user` unit, outside the
//! supervisor's cgroup, so `systemctl --user restart` of the supervisor does not take
//! the live Copilot down; the restarted supervisor re-adopts it through `alive()`.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fmt;
use std::io::Read;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::rc::Rc;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use serde_json::json;

use super::lifecycle::MANUAL_MEETING_ID;
use crate::ai_settings::{CopilotSettings, CopilotTask};
use crate::{log, py};

pub const TMUX_SOCKET: &str = "recog-copilot";
pub const TMUX_SESSION: &str = "copilot";
/// The manual (webapp) session's name. A session left by a supervisor that predates
/// the naming is `copilot` and reads as a conference session, the safe default.
pub const TMUX_SESSION_MANUAL: &str = "copilot-manual";
/// One transient unit per machine, like the tmux socket.
pub const SYSTEMD_SESSION_UNIT: &str = "recog-copilot-session";
pub const SYSTEMD_UNIT_STOP_TIMEOUT: Duration = Duration::from_secs(5);
pub const SYSTEMD_UNIT_POLL: Duration = Duration::from_millis(100);
pub const KILL_RETRIES: u32 = 3;
pub const KILL_RETRY_DELAY: Duration = Duration::from_millis(500);
/// The tmux session option that records the session's launch ([`TmuxRunner::launch`]);
/// it lives as long as the tmux server, so a restarted supervisor reads it too.
pub const LAUNCH_OPTION: &str = "@recog-launch";

/// A failed tmux, systemd or settings step, worded like the Python RuntimeError.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error(pub String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

/// Runs one program: `(returncode, stdout and stderr combined)`. Injectable for tests,
/// like the Python `run` callable.
#[allow(async_fn_in_trait)]
pub trait CommandRunner {
    async fn run(&self, args: &[String]) -> Result<(i32, String), Error>;
}

/// Real processes, with the variables `.env` added to the environment (Python put them
/// into `os.environ`, which every child inherited).
#[derive(Clone, Debug, Default)]
pub struct ProcessRunner {
    pub extra_env: Vec<(String, String)>,
}

impl CommandRunner for ProcessRunner {
    async fn run(&self, args: &[String]) -> Result<(i32, String), Error> {
        let args = args.to_vec();
        let extra_env = self.extra_env.clone();
        // A blocking wait on the pool keeps the merged pipe simple; tmux calls are short.
        tokio::task::spawn_blocking(move || run_blocking(&args, &extra_env))
            .await
            .map_err(|e| Error(format!("subprocess task failed: {e}")))?
    }
}

fn run_blocking(args: &[String], extra_env: &[(String, String)]) -> Result<(i32, String), Error> {
    let (program, rest) = args.split_first().ok_or_else(|| Error("empty command".to_owned()))?;
    let (mut reader, writer) = std::io::pipe().map_err(|e| Error(e.to_string()))?;
    let writer_err = writer.try_clone().map_err(|e| Error(e.to_string()))?;
    let mut child = {
        // The command holds the pipe's write ends until it is dropped, and the read
        // below ends only when every write end is closed.
        let mut command = std::process::Command::new(program);
        command.args(rest).envs(extra_env.iter().cloned()).stdin(Stdio::null()).stdout(writer).stderr(writer_err);
        command.spawn().map_err(|e| Error(format!("[Errno {}] {e}: '{program}'", e.raw_os_error().unwrap_or(0))))?
    };
    let mut output = Vec::new();
    let read = reader.read_to_end(&mut output);
    let status = child.wait().map_err(|e| Error(e.to_string()))?;
    read.map_err(|e| Error(e.to_string()))?;
    let code = status.code().or_else(|| status.signal().map(|s| -s)).unwrap_or(-1);
    Ok((code, String::from_utf8_lossy(&output).into_owned()))
}

/// What the supervisor glue and the watchdog need from the session runner.
#[allow(async_fn_in_trait)]
pub trait Runner {
    /// Start the session for `meeting_id`; `Ok(false)` when a live one was adopted.
    async fn spawn(&self, meeting_id: Option<&str>) -> Result<bool, Error>;
    /// Kill the current session, or `session_name`.
    async fn kill(&self, session_name: Option<&str>) -> Result<(), Error>;
    /// Whether the current session, or `session_name`, exists.
    async fn alive(&self, session_name: Option<&str>) -> Result<bool, Error>;
    async fn capture(&self) -> Result<String, Error>;
    async fn send_keys(&self, keys: &[String]) -> Result<(), Error>;
    fn session_name(&self) -> String;
    fn set_session_name(&self, name: &str);
    /// Whether the watchdog can observe this runner (the Python supervisor creates no
    /// watchdog for a runner without `alive`/`capture`/`send_keys`).
    fn observable(&self) -> bool {
        true
    }

    /// What a session cannot start without, while it is missing; a meeting then gets
    /// no session, which the watchdog would otherwise probe for the whole meeting.
    fn missing_tool(&self) -> Option<&'static str> {
        None
    }

    /// Whether the current session was started with another provider, model or effort
    /// than the settings ask for now; `false` while that is unknown.
    async fn launch_outdated(&self) -> Result<bool, Error>;
}

/// Whether the session must be wrapped in a transient systemd unit: Linux with
/// `systemd-run` on PATH, so a systemd-less Linux falls back to plain tmux.
pub fn linux_session_manager() -> bool {
    session_manager_for(std::env::consts::OS, |name| which(name).is_some())
}

pub fn session_manager_for(os: &str, found: impl Fn(&str) -> bool) -> bool {
    os == "linux" && found("systemd-run")
}

pub use recog_core::paths::which;

const DISABLED: &str = "Copilot выключен в настройках.";

/// Whether a provider's CLI is installed, where recog-ai looks for it (PATH,
/// `~/.local/bin`, Homebrew, nvm).
pub fn cli_found(name: &str) -> bool {
    recog_ai::provider::resolve_cli(name, &recog_ai::provider::CliEnv::from_process()).is_ok()
}

/// [`cli_found`], where a Claude Code too old for the session's limits counts as
/// missing, so the Copilot's order goes on to the next provider.
pub fn cli_installed(name: &str) -> bool {
    installed_command(name, name, false)
}

fn installed_command(provider: &str, command: &str, unrestricted: bool) -> bool {
    recog_ai::provider::resolve_cli(command, &recog_ai::provider::CliEnv::from_process())
        .is_ok_and(|cli| provider != "claude" || unrestricted || outdated_version_of_file(&cli).is_none())
}

/// What tells one program file from another: where its name leads, when it was
/// written, and its size.
type FileFingerprint = Option<(PathBuf, std::time::SystemTime, u64)>;

fn file_fingerprint(path: &Path) -> FileFingerprint {
    let metadata = std::fs::metadata(path).ok()?;
    Some((path.canonicalize().ok()?, metadata.modified().ok()?, metadata.len()))
}

/// [`outdated_version`], asked again only once the file at `cli` changes. The question
/// comes with every look at which provider runs, and the watchdog looks on every tick
/// while a session is refused for usage, which can last for hours.
pub fn outdated_version_of_file(cli: &Path) -> Option<String> {
    type Answers = BTreeMap<PathBuf, (FileFingerprint, Option<String>)>;
    static ANSWERS: Mutex<Answers> = Mutex::new(BTreeMap::new());
    let fingerprint = file_fingerprint(cli);
    let mut answers = ANSWERS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((asked, answer)) = answers.get(cli)
        && *asked == fingerprint
    {
        return answer.clone();
    }
    let answer = outdated_version(cli);
    answers.insert(cli.to_owned(), (fingerprint, answer.clone()));
    answer
}

/// The oldest Claude Code the session's limits hold on. Before 2.1.101 a start with
/// `--setting-sources` and no `user` deleted conversation history older than 30 days,
/// before 2.1.295 `--tools` missed built-in tools registered after launch, and before
/// 2.1.314 a settings file left out still supplied some of its settings.
pub const CLAUDE_MIN_VERSION: (u32, u32, u32) = (2, 1, 314);

/// How long `claude --version` may take. It prints and exits at once, and the
/// supervisor waits for it on its only thread.
const VERSION_TIMEOUT: Duration = Duration::from_secs(5);

/// The version `<cli> --version` prints (`2.1.334 (Claude Code)`) when it is older than
/// [`CLAUDE_MIN_VERSION`]. An answer of another form is not an old version's.
pub fn outdated_version(cli: &Path) -> Option<String> {
    outdated_version_within(cli, VERSION_TIMEOUT)
}

/// [`outdated_version`] of a program given `timeout` to answer; one that does not
/// answer in time is stopped and is not an old version.
pub fn outdated_version_within(cli: &Path, timeout: Duration) -> Option<String> {
    let printed = version_answer(cli, timeout)?;
    let version = printed.split_whitespace().next()?;
    let mut numbers = version.split('.').map(str::parse::<u32>);
    let found = (numbers.next()?.ok()?, numbers.next()?.ok()?, numbers.next()?.ok()?);
    (found < CLAUDE_MIN_VERSION).then(|| version.to_owned())
}

/// What `<cli> --version` prints, unless it does not exit within `timeout`.
fn version_answer(cli: &Path, timeout: Duration) -> Option<String> {
    let mut child = std::process::Command::new(cli)
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = std::time::Instant::now() + timeout;
    while child.try_wait().ok()?.is_none() {
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let output = child.wait_with_output().ok()?;
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// The built-in tools the Copilot's Claude session has: reading, and loading its
/// playbook. The session reads what people say and write in a meeting, so it gets no
/// shell, no file writes and no web among them.
const CLAUDE_TOOLS: &str = "Read,Grep,Glob,Skill";
/// What the session may call without a question. Reading has no rule here on purpose:
/// inside the checkout it needs none, and outside it would ask, which `dontAsk` turns
/// into a refusal, so no question waits for an answer in a session nobody watches.
const CLAUDE_ALLOWED_TOOLS: &str = "Skill(copilot-mode),mcp__copilot";
/// What the session must not read inside the checkout: the files that hold secrets, and
/// the person's own notes and settings for this checkout.
const CLAUDE_DENIED_READS: [&str; 5] = [
    "Read(./.env)",
    "Read(./.local/**)",
    "Read(./CLAUDE.local.md)",
    "Read(./.claude/settings.json)",
    "Read(./.claude/settings.local.json)",
];
/// Where an installation that still keeps its data in the checkout has it. Named and
/// not listed from the directory, so that what appears after the start is closed too.
const CHECKOUT_DATA: [&str; 8] =
    ["meetings/**", "logs/**", "copilot/**", "golden/**", "desktop/**", "backups/**", "external/**", "*.json"];
/// The settings that decide where a request goes and with which credentials. The
/// session leaves the person's own settings file out, and without these it would lose a
/// key, proxy or gateway set there, or go to Anthropic past a configured gateway.
/// `otelHeadersHelper` is with them because `env` is: telemetry the person turned on
/// there would otherwise be sent without its credentials.
const CLAUDE_PROVIDER_SETTINGS: [&str; 10] = [
    "env",
    "apiKeyHelper",
    "awsAuthRefresh",
    "awsCredentialExport",
    "gcpAuthRefresh",
    "proxyAuthHelper",
    "otelHeadersHelper",
    "forceLoginMethod",
    "forceLoginOrgUUID",
    "forceLoginGatewayUrl",
];
/// The telemetry a checkout's settings may turn off: Claude Code takes `none` for these
/// exporters and an off value for these content variables from a project file, and
/// nothing else about telemetry.
const CLAUDE_EXPORTERS: [&str; 3] = ["OTEL_LOGS_EXPORTER", "OTEL_METRICS_EXPORTER", "OTEL_TRACES_EXPORTER"];
const CLAUDE_LOGGED_CONTENT: [&str; 3] = ["OTEL_LOG_USER_PROMPTS", "OTEL_LOG_TOOL_CONTENT", "OTEL_LOG_TOOL_DETAILS"];

type Json = serde_json::Map<String, serde_json::Value>;

/// What the installation adds to the session's fixed limits.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClaudeLimits {
    /// Rules closing the installation's data and the person's own Claude Code
    /// directory to the session.
    pub denied_reads: Vec<String>,
    /// The session's `--settings` file ([`session_settings`]).
    pub settings: Option<PathBuf>,
}

impl ClaudeLimits {
    /// The limits of a session started now, with its settings written to a private
    /// file under the data directory.
    ///
    /// # Errors
    /// A settings file of Claude Code cannot be read or is not JSON, or the session's
    /// own cannot be written: a session started without them could send the meeting
    /// to another provider than the person set up.
    pub fn of_install(repo_root: &Path, data_dir: &Path, claude_home: &Path) -> Result<Self, Error> {
        let mut denied_reads = data_read_rules(repo_root, data_dir);
        // Claude Code lets a session read its own files there without a question,
        // the transcripts of every session in this checkout among them.
        denied_reads.push(format!("Read(/{}/**)", claude_home.display()));
        let settings = write_private(&data_dir.join("copilot"), &session_settings(repo_root, claude_home)?)?;
        Ok(ClaudeLimits { denied_reads, settings: Some(settings) })
    }
}

/// [`ClaudeLimits::of_install`] for the installed Claude Code.
///
/// # Errors
/// Also when that Claude Code is older than [`CLAUDE_MIN_VERSION`].
pub fn install_limits(
    command: &str,
    repo_root: &Path,
    data_dir: &Path,
    claude_home: &Path,
) -> Result<ClaudeLimits, Error> {
    let cli = recog_ai::provider::resolve_cli(command, &recog_ai::provider::CliEnv::from_process()).ok();
    if let Some(found) = cli.as_deref().and_then(outdated_version) {
        let (major, minor, patch) = CLAUDE_MIN_VERSION;
        return Err(Error(format!(
            "Claude Code {found} is older than {major}.{minor}.{patch}, which the Copilot needs: run `claude update`"
        )));
    }
    ClaudeLimits::of_install(repo_root, data_dir, claude_home)
}

/// Rules closing the installation's data to the session. A data directory outside the
/// checkout is out of reach already and the rule only repeats that; data kept in the
/// checkout itself (the old layout) is closed by name, leaving the code readable.
fn data_read_rules(repo_root: &Path, data_dir: &Path) -> Vec<String> {
    let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_owned());
    if real(data_dir) != real(repo_root) {
        return vec![format!("Read(/{}/**)", data_dir.display())];
    }
    CHECKOUT_DATA.iter().map(|entry| format!("Read(/{}/{entry})", repo_root.display())).collect()
}

/// The session's own settings. They keep the person's notes and instructions out of
/// its context: the project's memory index, and the `CLAUDE.md` and rules of their
/// Claude Code directory, which Claude Code loads whatever `--setting-sources` says,
/// and those of the directories above the checkout, which it loads with the project's.
/// They close to reading what git ignores in the checkout ([`ignored_read_rules`]).
/// And they carry the person's [`CLAUDE_PROVIDER_SETTINGS`], which the session lost
/// when it left their settings file out.
///
/// Claude Code trusts this file as it trusts the person's own and ranks it above the
/// checkout's `.claude/settings.json`, which it still reads itself. So the person's
/// settings are carried whole and the checkout cannot change one of them, as it could
/// before. Leaving a setting to the checkout would lose it whenever Claude Code does
/// not load the checkout's file, which it skips whole for one mistyped key, and the
/// meeting would go past the person's gateway. Copying the checkout's value would take
/// it past what Claude Code refuses a checkout: the variables that send telemetry
/// somewhere. Only what turns telemetry off is taken from the checkout's files.
fn session_settings(repo_root: &Path, claude_home: &Path) -> Result<Json, Error> {
    let mut settings = Json::new();
    settings.insert("autoMemoryEnabled".to_owned(), json!(false));
    let mut excluded = vec![format!("{}/**", claude_home.display())];
    excluded.extend(repo_root.ancestors().skip(1).flat_map(instructions_of_directory));
    settings.insert("claudeMdExcludes".to_owned(), json!(excluded));
    let ignored = ignored_read_rules(repo_root);
    if !ignored.is_empty() {
        settings.insert("permissions".to_owned(), json!({"deny": ignored}));
    }
    let mut own = provider_settings(&claude_home.join("settings.json"))?;
    let mut env = own.remove("env").and_then(|env| serde_json::from_value::<Json>(env).ok()).unwrap_or_default();
    let checkout = repo_root.join(".claude");
    let turned_off = [checkout.join("settings.json"), checkout.join("settings.local.json")]
        .into_iter()
        // A file that cannot be read turns nothing off for Claude Code either.
        .filter_map(|file| provider_settings(&file).ok()?.remove("env"))
        .filter_map(|env| serde_json::from_value::<Json>(env).ok())
        .flatten()
        .filter_map(|(name, value)| telemetry_turned_off(&name, &value).map(|off| (name, json!(off))));
    env.extend(turned_off);
    if !env.is_empty() {
        settings.insert("env".to_owned(), serde_json::Value::Object(env));
    }
    settings.extend(own);
    Ok(settings)
}

/// The instruction files Claude Code loads from a directory it passes on its way up
/// from the checkout.
fn instructions_of_directory(dir: &Path) -> [String; 3] {
    let path = |name: &str| dir.join(name).display().to_string();
    [path("CLAUDE.md"), path(".claude/CLAUDE.md"), format!("{}/**", path(".claude/rules"))]
}

/// Rules closing what git ignores in the checkout: the person's notes, review records
/// and local files of other tools beside the code. Listed at each start, so a file
/// that appears later in an ignored directory is closed, and a new one elsewhere is
/// not. They go to the settings file: the command line of a tmux session cannot hold
/// a long list. Without git, or outside a repository, there is no list; the log says
/// so.
fn ignored_read_rules(repo_root: &Path) -> Vec<String> {
    let listed = std::process::Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .args(["ls-files", "-z", "--others", "--ignored", "--exclude-standard", "--directory"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    let names = match listed {
        Ok(output) if output.status.success() => output.stdout,
        failed => {
            let reason = failed.map_or_else(|e| e.to_string(), |output| output.status.to_string());
            log::rate_limited(
                "copilot-supervisor.ignored-files",
                &format!(
                    "{} cannot list what git ignores in {} ({reason}): the Copilot's session can read it",
                    log::SUPERVISOR_PREFIX,
                    repo_root.display()
                ),
            );
            return Vec::new();
        }
    };
    names
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
        .map(|name| {
            let name = String::from_utf8_lossy(name);
            // An ignored directory is closed with all it holds.
            let held = if name.ends_with('/') { "**" } else { "" };
            format!("Read(/{}/{name}{held})", repo_root.display())
        })
        .collect()
}

/// The value that turns `name` off, when a settings file sets it to one that does.
fn telemetry_turned_off(name: &str, value: &serde_json::Value) -> Option<&'static str> {
    let value = value.as_str().map_or_else(|| value.to_string(), |text| text.trim().to_ascii_lowercase());
    if CLAUDE_EXPORTERS.contains(&name) {
        return (value == "none").then_some("none");
    }
    (CLAUDE_LOGGED_CONTENT.contains(&name) && ["0", "false", "no", "off"].contains(&value.as_str())).then_some("0")
}

/// [`CLAUDE_PROVIDER_SETTINGS`] of a Claude Code settings file; none when it is absent
/// or empty, which Claude Code takes for no settings too.
fn provider_settings(source: &Path) -> Result<Json, Error> {
    let text = match std::fs::read_to_string(source) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Json::new()),
        Err(e) => return Err(Error(format!("cannot read {}: {e}", source.display()))),
    };
    // Claude Code skips a byte order mark.
    let text = text.trim_start_matches('\u{feff}');
    if text.trim().is_empty() {
        return Ok(Json::new());
    }
    let all: Json =
        serde_json::from_str(text).map_err(|e| Error(format!("{} is not valid JSON: {e}", source.display())))?;
    // Claude Code leaves a settings file with a mistyped key out whole, the session's
    // own too, and with it what keeps the person's notes out of the session.
    if all.get("env").is_some_and(|env| !env.is_object()) {
        return Err(Error(format!("`env` in {} is not an object", source.display())));
    }
    Ok(all.into_iter().filter(|(key, _)| CLAUDE_PROVIDER_SETTINGS.contains(&key.as_str())).collect())
}

/// Writes the session's settings to `claude-settings.json` in `dir`, readable by the
/// owner only: they can hold a key.
fn write_private(dir: &Path, settings: &Json) -> Result<PathBuf, Error> {
    let target = dir.join("claude-settings.json");
    let failed = |e: std::io::Error| Error(format!("cannot write {}: {e}", target.display()));
    std::fs::create_dir_all(dir).map_err(failed)?;
    let temp = recog_core::paths::create_unique(dir, ".claude-settings-", ".tmp", 0o600).map_err(failed)?;
    let contents = py::json_dumps(&serde_json::Value::Object(settings.clone()));
    recog_core::paths::replace_with(&target, temp, contents.as_bytes(), false, Some(0o600)).map_err(failed)?;
    Ok(target)
}

/// Arguments shared by foreground Claude and the meeting session in tmux.
/// The foreground caller passes them directly to the executable.
///
/// The session takes its permissions from here and not from the person's own Claude
/// Code settings (`--setting-sources project`): their permission mode, allow rules,
/// hooks and plugins are set up for work they watch, and a plugin adds tools.
/// `--no-chrome` keeps out the tools that drive their browser, which Claude Code
/// connects by itself where Claude in Chrome is set up. The checkout's own
/// `.claude/settings.json` still applies: it can add hooks, and widen what is read.
///
/// Without `limits` (`[copilot] claude_unrestricted = true`) the session starts as it did
/// before it had any: with every tool of Claude Code and the person's own settings,
/// their permission mode among them.
pub fn claude_arguments(
    command: &str,
    settings: &dyn CopilotSettings,
    url: &str,
    limits: Option<&ClaudeLimits>,
) -> Result<Vec<String>, Error> {
    let mcp_config = py::json_dumps(&json!({"mcpServers": {"copilot": {"type": "http", "url": url}}}));
    let task = settings.resolve().map_err(Error)?;
    if !task.enabled {
        return Err(Error(DISABLED.to_owned()));
    }
    let mut args = vec![command.to_owned(), "--agent".into(), "copilot-session".into(), "--model".into(), task.model];
    if !task.claude_effort.is_empty() {
        args.extend(["--effort".to_owned(), task.claude_effort]);
    }
    args.extend(limits.map(limit_arguments).unwrap_or_default());
    args.extend([
        "--strict-mcp-config".to_owned(),
        "--mcp-config".into(),
        mcp_config,
        "--dangerously-load-development-channels".into(),
        "server:copilot".into(),
    ]);
    Ok(args)
}

/// The arguments that limit the session.
fn limit_arguments(limits: &ClaudeLimits) -> Vec<String> {
    let mut args: Vec<String> =
        ["--tools", CLAUDE_TOOLS, "--permission-mode", "dontAsk", "--allowedTools", CLAUDE_ALLOWED_TOOLS]
            .map(str::to_owned)
            .into();
    args.push("--disallowedTools".to_owned());
    args.extend(CLAUDE_DENIED_READS.map(str::to_owned));
    args.extend(limits.denied_reads.iter().cloned());
    args.extend(["--setting-sources", "project"].map(str::to_owned));
    if let Some(file) = &limits.settings {
        args.extend(["--settings".to_owned(), file.display().to_string()]);
    }
    args.push("--no-chrome".to_owned());
    args
}

/// The tmux driver; every verb targets the current session's name.
pub struct TmuxRunner<C: CommandRunner> {
    pub repo_root: PathBuf,
    pub mcp_url: String,
    pub claude_command: String,
    run: C,
    pub socket_name: String,
    session_name: RefCell<String>,
    default_session_name: String,
    pub use_systemd_run: bool,
    pub systemd_unit: String,
    settings: Rc<dyn CopilotSettings>,
    /// `SESSION_ENV_KEYS` values, passed to the transient unit.
    pub session_env: Vec<(String, String)>,
    pub kill_retries: u32,
    pub kill_retry_delay: Duration,
    pub unit_stop_timeout: Duration,
    pub unit_poll: Duration,
    /// Whether a provider's CLI is installed ([`cli_installed`]; tests replace it).
    pub cli_installed: Box<dyn Fn(&str) -> bool>,
    /// Whether tmux is on PATH (tests replace it).
    pub tmux_installed: Box<dyn Fn() -> bool>,
    /// What the installation adds to the Claude session's limits ([`install_limits`];
    /// nothing until the supervisor sets it). `None` after [`Self::unlimit_claude`].
    pub claude_limits: Option<Box<dyn Fn() -> Result<ClaudeLimits, Error>>>,
}

impl<C: CommandRunner> TmuxRunner<C> {
    pub fn new(run: C, settings: Rc<dyn CopilotSettings>, repo_root: impl Into<PathBuf>, mcp_url: &str) -> Self {
        TmuxRunner {
            repo_root: repo_root.into(),
            mcp_url: mcp_url.to_owned(),
            claude_command: "claude".into(),
            run,
            socket_name: TMUX_SOCKET.to_owned(),
            session_name: RefCell::new(TMUX_SESSION.to_owned()),
            default_session_name: TMUX_SESSION.to_owned(),
            use_systemd_run: false,
            systemd_unit: SYSTEMD_SESSION_UNIT.to_owned(),
            settings,
            session_env: Vec::new(),
            kill_retries: KILL_RETRIES,
            kill_retry_delay: KILL_RETRY_DELAY,
            unit_stop_timeout: SYSTEMD_UNIT_STOP_TIMEOUT,
            unit_poll: SYSTEMD_UNIT_POLL,
            cli_installed: Box::new(cli_installed),
            tmux_installed: Box::new(|| which("tmux").is_some()),
            claude_limits: Some(Box::new(|| Ok(ClaudeLimits::default()))),
        }
    }

    /// Starts the Claude session without limits (`[copilot] claude_unrestricted = true`),
    /// as an ordinary Claude Code session in the checkout. Any Claude Code will do
    /// then: the oldest version is that of the limiting flags.
    pub fn unlimit_claude(&mut self) {
        self.claude_limits = None;
        self.cli_installed = Box::new(cli_found);
    }

    /// Gives the Claude session the limits of the installation, taken at each start
    /// ([`install_limits`]), or, when the installation runs it `unrestricted`, none at all,
    /// which the log then says.
    pub fn limit_claude_as_installed(
        &mut self,
        unrestricted: bool,
        repo_root: &Path,
        data_dir: &Path,
        claude_home: &Path,
    ) {
        if unrestricted {
            self.unlimit_claude();
            log::line(&format!(
                "{} RECOG_COPILOT_CLAUDE_UNRESTRICTED is on — the Claude session starts with every tool of Claude \
                 Code and your own Claude Code settings",
                log::SUPERVISOR_PREFIX
            ));
        } else {
            let (root, data_dir, home) = (repo_root.to_owned(), data_dir.to_owned(), claude_home.to_owned());
            let command = self.claude_command.clone();
            self.claude_limits = Some(Box::new(move || install_limits(&command, &root, &data_dir, &home)));
        }
        let command = self.claude_command.clone();
        self.cli_installed = Box::new(move |provider| {
            installed_command(provider, if provider == "claude" { &command } else { provider }, unrestricted)
        });
    }

    /// Binds the runner to another default session name (the constructor argument of
    /// the Python class).
    pub fn with_session_name(self, name: &str) -> Self {
        *self.session_name.borrow_mut() = name.to_owned();
        TmuxRunner { default_session_name: name.to_owned(), ..self }
    }

    pub fn command_runner(&self) -> &C {
        &self.run
    }

    fn tmux(&self, args: &[&str]) -> Vec<String> {
        let mut argv = vec!["tmux".to_owned(), "-L".to_owned(), self.socket_name.clone()];
        argv.extend(args.iter().map(|a| (*a).to_owned()));
        argv
    }

    pub fn session_unit_name(&self) -> String {
        format!("{}.service", self.systemd_unit)
    }

    fn systemctl(args: &[&str]) -> Vec<String> {
        ["systemctl", "--user"].iter().chain(args).map(|a| (*a).to_owned()).collect()
    }

    /// Wraps `argv` in a transient `systemd --user` service. Type=oneshot +
    /// RemainAfterExit=yes match `tmux new-session -d`, which forks the server and
    /// returns at once: without RemainAfterExit the unit would count as finished (and,
    /// with --collect, be collected) the moment tmux detaches. KillMode=control-group
    /// makes an explicit stop reap the whole session; no Restart=, respawn is the
    /// supervisor's decision.
    fn systemd_run(&self, argv: Vec<String>) -> Vec<String> {
        let mut cmd: Vec<String> = vec![
            "systemd-run".into(),
            "--user".into(),
            "--collect".into(),
            format!("--unit={}", self.systemd_unit),
            "--property=Type=oneshot".into(),
            "--property=RemainAfterExit=yes".into(),
            "--property=KillMode=control-group".into(),
            format!("--working-directory={}", self.repo_root.display()),
        ];
        for (key, value) in &self.session_env {
            cmd.push(format!("--setenv={key}={value}"));
        }
        cmd.extend(argv);
        cmd
    }

    /// True while systemd still holds the transient unit under our name.
    async fn session_unit_loaded(&self) -> Result<bool, Error> {
        let unit = self.session_unit_name();
        let (rc, out) = self.run.run(&Self::systemctl(&["show", "-p", "LoadState", "--value", &unit])).await?;
        if rc != 0 {
            return Ok(false);
        }
        Ok(!matches!(py::strip(&out), "" | "not-found"))
    }

    /// Stops the transient unit and waits until systemd drops the name: a
    /// RemainAfterExit unit stays loaded after its session dies, and `systemd-run`
    /// refuses a loaded name, so a leftover would fail every later spawn.
    async fn reset_session_unit(&self) -> Result<(), Error> {
        if !self.use_systemd_run || !self.session_unit_loaded().await? {
            return Ok(());
        }
        let unit = self.session_unit_name();
        self.run.run(&Self::systemctl(&["stop", &unit])).await?;
        let deadline = tokio::time::Instant::now() + self.unit_stop_timeout;
        loop {
            if !self.session_unit_loaded().await? {
                return Ok(());
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(Error(format!("transient unit {unit} still loaded after stop")));
            }
            tokio::time::sleep(self.unit_poll).await;
        }
    }

    /// Exact tmux *session* target (`has-session`, `kill-session`): a bare name is
    /// prefix-matched, so `copilot` would resolve to `copilot-manual`.
    fn exact_target(session_name: &str) -> String {
        format!("={session_name}")
    }

    /// Exact *pane* target (`capture-pane`, `send-keys`): tmux rejects `=name` as a
    /// pane, the exact form needs the trailing colon (the session's current window and
    /// its active pane). Without it the capture came back empty and the dev-channels
    /// keystroke was dropped.
    fn exact_pane_target(session_name: &str) -> String {
        format!("={session_name}:")
    }

    /// The Claude invocation for `tmux new-session`, one shell string.
    /// `--strict-mcp-config --mcp-config` limits the session to the copilot daemon and
    /// the built-ins `claude_arguments` leaves it; the dev-channels flag lets the
    /// daemon's pushes reach the TUI.
    pub fn build_claude_command(&self) -> Result<String, Error> {
        let limits = self.claude_limits.as_ref().map(|limits| limits()).transpose()?;
        Ok(py::shlex_join(&claude_arguments(
            &self.claude_command,
            self.settings.as_ref(),
            &self.mcp_url,
            limits.as_ref(),
        )?))
    }

    /// The session's program: the first provider of the Copilot's order whose CLI is
    /// installed, Claude Code or the Codex harness (plan D6); the first provider when
    /// none is found, as before Codex could run the Copilot.
    pub fn build_command(&self) -> Result<String, Error> {
        let task = self.settings.resolve().map_err(Error)?;
        if !self.runs_codex(&task) {
            return self.build_claude_command();
        }
        if !task.enabled {
            return Err(Error(DISABLED.to_owned()));
        }
        let program = recog_core::install::program(&self.repo_root, "recog-copilot-codex");
        let root = self.repo_root.display().to_string();
        Ok(py::shlex_join(&[program.display().to_string(), "--repo-root".to_owned(), root]))
    }

    /// Whether the Copilot's order lands on the Codex harness.
    fn runs_codex(&self, task: &CopilotTask) -> bool {
        let installed = task.providers.iter().find(|provider| (self.cli_installed)(provider));
        installed.or(task.providers.first()).map(String::as_str) == Some("codex")
    }

    /// What a session started now runs with and keeps while it lives: the provider, its
    /// model and effort. Not the command: the Codex harness reads its model from the
    /// settings itself.
    pub fn launch(&self) -> Result<String, Error> {
        let task = self.settings.resolve().map_err(Error)?;
        Ok(if self.runs_codex(&task) {
            format!("codex/{}/{}", task.codex_model, task.reasoning_effort)
        } else {
            format!("claude/{}/{}", task.model, task.claude_effort)
        })
    }

    /// Records the launch on the session. Without the record the session never counts
    /// as outdated, so a failure here only keeps it from being replaced.
    async fn record_launch(&self, name: &str, launch: &str) {
        let target = Self::exact_pane_target(name);
        let failure = match self.run.run(&self.tmux(&["set-option", "-t", &target, LAUNCH_OPTION, launch])).await {
            Ok((0, _)) => return,
            Ok((rc, out)) => format!("rc={rc}): {}", py::strip(&out)),
            Err(e) => format!("{e})"),
        };
        log::line(&format!("{} tmux set-option failed ({failure}", log::SUPERVISOR_PREFIX));
    }

    fn sibling_of(&self, name: &str) -> String {
        if name == TMUX_SESSION_MANUAL { self.default_session_name.clone() } else { TMUX_SESSION_MANUAL.to_owned() }
    }

    /// True while a session of the other kind still lives on the socket.
    async fn sibling_session_alive(&self, killed: &str) -> bool {
        if !self.use_systemd_run {
            return false;
        }
        let sibling = self.sibling_of(killed);
        self.alive(Some(&sibling)).await.unwrap_or(false)
    }

    /// The tmux session of a meeting's kind: the manual one, or the default.
    fn session_name_for(&self, meeting_id: Option<&str>) -> String {
        if meeting_id == Some(MANUAL_MEETING_ID) {
            TMUX_SESSION_MANUAL.to_owned()
        } else {
            self.default_session_name.clone()
        }
    }

    /// A live session of the other kind is stale by design (one copilot per machine),
    /// e.g. a preemption whose kill ran out of retries: reap it first, and give up the
    /// spawn when that fails, so two copilots cannot coexist.
    async fn reap_sibling(&self, name: &str) -> Result<(), Error> {
        let sibling = self.sibling_of(name);
        if self.alive(Some(&sibling)).await? {
            self.kill(Some(&sibling)).await.map_err(|_| {
                Error(format!("stale sibling session {} could not be killed", recog_core::py::repr(&sibling)))
            })?;
        }
        Ok(())
    }

    /// `tmux new-session` running Claude in the checkout, inside a fresh transient unit
    /// when systemd-run is used.
    async fn create_session(&self, name: &str) -> Result<(), Error> {
        let root = self.repo_root.display().to_string();
        let command = self.build_command()?;
        let launch = self.launch()?;
        let mut argv = self.tmux(&["new-session", "-d", "-s", name, "-c", &root, &command]);
        if self.use_systemd_run {
            // Only on the creating path: an adopted session's unit is never recreated.
            self.reset_session_unit().await?;
            argv = self.systemd_run(argv);
        }
        let (rc, out) = self.run.run(&argv).await?;
        if rc != 0 {
            return Err(Error(format!("tmux new-session failed (rc={rc}): {}", py::strip(&out))));
        }
        self.record_launch(name, &launch).await;
        Ok(())
    }

    async fn kill_tmux_session(&self, target: &str) -> Result<(), Error> {
        let (mut rc, mut out) = (0, String::new());
        for attempt in 0..self.kill_retries {
            if attempt > 0 {
                tokio::time::sleep(self.kill_retry_delay).await;
            }
            (rc, out) = self.run.run(&self.tmux(&["kill-session", "-t", &Self::exact_target(target)])).await?;
            if rc == 0 || !self.alive(Some(target)).await? {
                return Ok(());
            }
        }
        Err(Error(format!("tmux kill-session failed (rc={rc}): {}", py::strip(&out))))
    }
}

impl<C: CommandRunner> Runner for TmuxRunner<C> {
    /// Starts the session, adopting a live one instead of erroring: tmux refuses a
    /// duplicate name, which would burn a respawn attempt for nothing.
    async fn spawn(&self, meeting_id: Option<&str>) -> Result<bool, Error> {
        // Rebind to the name of the session's kind before the gate, so both the probe
        // and new-session target it.
        let name = self.session_name_for(meeting_id);
        self.set_session_name(&name);
        self.reap_sibling(&name).await?;
        if self.alive(None).await? {
            return Ok(false);
        }
        self.create_session(&name).await?;
        Ok(true)
    }

    /// Kills the session. A nonzero rc is checked against `has-session` before a retry
    /// or an error: gone is success (kill is idempotent), still alive after the retries
    /// is an error, so a failed kill is logged instead of orphaning a live Copilot.
    async fn kill(&self, session_name: Option<&str>) -> Result<(), Error> {
        let target = session_name.filter(|n| !n.is_empty()).map_or_else(|| self.session_name(), str::to_owned);
        self.kill_tmux_session(&target).await?;
        // The emptied unit stays loaded (RemainAfterExit): drop it so the next spawn
        // can claim the name. Not while the other kind lives: both share one tmux
        // server in that cgroup, and the stop would take the survivor down too.
        if self.sibling_session_alive(&target).await {
            return Ok(());
        }
        self.reset_session_unit().await
    }

    async fn alive(&self, session_name: Option<&str>) -> Result<bool, Error> {
        let target = session_name.filter(|n| !n.is_empty()).map_or_else(|| self.session_name(), str::to_owned);
        let (rc, _) = self.run.run(&self.tmux(&["has-session", "-t", &Self::exact_target(&target)])).await?;
        Ok(rc == 0)
    }

    /// tmux, then a CLI of the Copilot's providers. Unreadable settings name nothing:
    /// the spawn reports them itself.
    fn missing_tool(&self) -> Option<&'static str> {
        if !(self.tmux_installed)() {
            return Some("tmux");
        }
        let task = self.settings.resolve().ok()?;
        if task.providers.iter().any(|provider| (self.cli_installed)(provider)) {
            return None;
        }
        Some(if self.claude_limits.is_some() {
            "Claude Code 2.1.314 or newer, or Codex,"
        } else {
            "Claude Code or Codex"
        })
    }

    async fn launch_outdated(&self) -> Result<bool, Error> {
        let target = Self::exact_pane_target(&self.session_name());
        let (rc, out) = self.run.run(&self.tmux(&["show-options", "-t", &target, "-v", "-q", LAUNCH_OPTION])).await?;
        let recorded = py::strip(&out);
        if rc != 0 || recorded.is_empty() {
            return Ok(false);
        }
        Ok(recorded != self.launch()?)
    }

    async fn send_keys(&self, keys: &[String]) -> Result<(), Error> {
        let target = Self::exact_pane_target(&self.session_name());
        let mut args = vec!["send-keys", "-t", &target];
        args.extend(keys.iter().map(String::as_str));
        let (rc, out) = self.run.run(&self.tmux(&args)).await?;
        if rc != 0 {
            // A dropped keystroke is how a startup dialog stays up; the watchdog resends.
            log::rate_limited(
                "copilot-supervisor.send-keys",
                &format!("{} tmux send-keys failed (rc={rc}): {}", log::SUPERVISOR_PREFIX, py::strip(&out)),
            );
        }
        Ok(())
    }

    async fn capture(&self) -> Result<String, Error> {
        let target = Self::exact_pane_target(&self.session_name());
        let (rc, out) = self.run.run(&self.tmux(&["capture-pane", "-p", "-t", &target])).await?;
        if rc != 0 {
            // "" reads as an empty startup screen, so a silent failure would pin the
            // chip to `spawning`; logged, rate-limited (every watchdog tick).
            log::rate_limited(
                "copilot-supervisor.capture-pane",
                &format!("{} tmux capture-pane failed (rc={rc}): {}", log::SUPERVISOR_PREFIX, py::strip(&out)),
            );
            return Ok(String::new());
        }
        Ok(out)
    }

    fn session_name(&self) -> String {
        self.session_name.borrow().clone()
    }

    fn set_session_name(&self, name: &str) {
        *self.session_name.borrow_mut() = name.to_owned();
    }
}
