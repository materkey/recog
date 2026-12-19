//! `TmuxRunner`: the tmux and systemd commands it runs (tests/test_copilot_supervisor.py,
//! "TmuxRunner", the session-name and Linux sections, and the model/effort tests of
//! test_copilot_ai_settings.py and test_claude_effort.py).
#![forbid(unsafe_code)]

mod common;

use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use common::*;
use recog_ai::defaults::DEFAULT_CLAUDE_MODEL;
use recog_ai::install::LegacyEnv;
use recog_copilot::ai_settings::AiSettingsFile;
use recog_copilot::log;
use recog_copilot::supervisor::tmux::{
    CLAUDE_MIN_VERSION, ClaudeLimits, Error, KILL_RETRIES, KILL_RETRY_DELAY, SYSTEMD_SESSION_UNIT, outdated_version,
    outdated_version_of_file, outdated_version_within, session_manager_for,
};
use recog_copilot::supervisor::{
    LAUNCH_OPTION, MANUAL_MEETING_ID, Runner, TMUX_SESSION, TMUX_SESSION_MANUAL, TmuxRunner,
};

fn split(command: &str) -> Vec<String> {
    // The command is shlex.join'ed; a tiny POSIX splitter for the quoting it uses.
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        match c {
            ' ' => {
                if in_token {
                    tokens.push(std::mem::take(&mut current));
                    in_token = false;
                }
            }
            '\'' => {
                in_token = true;
                for q in chars.by_ref() {
                    if q == '\'' {
                        break;
                    }
                    current.push(q);
                }
            }
            '"' => {
                in_token = true;
                for q in chars.by_ref() {
                    if q == '"' {
                        break;
                    }
                    current.push(q);
                }
            }
            c => {
                in_token = true;
                current.push(c);
            }
        }
    }
    if in_token {
        tokens.push(current);
    }
    tokens
}

fn after<'a>(tokens: &'a [String], flag: &str) -> &'a str {
    &tokens[tokens.iter().position(|t| t == flag).expect(flag) + 1]
}

/// Every value of a flag that takes several, up to the next flag.
fn values<'a>(tokens: &'a [String], flag: &str) -> Vec<&'a str> {
    let start = tokens.iter().position(|t| t == flag).expect(flag) + 1;
    tokens[start..].iter().take_while(|t| !t.starts_with("--")).map(String::as_str).collect()
}

#[test]
fn claude_command_carries_every_flag_and_an_mcp_config_that_survives_quoting_as_json() {
    // given
    let runner = tmux_runner(FakeTmux::default());
    // when
    let tokens = split(&runner.build_claude_command().unwrap());
    // then
    assert_eq!(tokens[0], "claude");
    assert_eq!(tokens[1..3], ["--agent", "copilot-session"]);
    assert!(tokens.iter().any(|t| t == "--strict-mcp-config"));
    let config: serde_json::Value = serde_json::from_str(after(&tokens, "--mcp-config")).unwrap();
    assert_eq!(config, frame(r#"{"mcpServers": {"copilot": {"type": "http", "url": "http://127.0.0.1:8767/mcp"}}}"#));
    assert_eq!(after(&tokens, "--dangerously-load-development-channels"), "server:copilot");
}

#[test]
fn claude_command_when_built_then_the_session_can_only_read_and_use_the_copilot_tools_and_asks_nothing() {
    // given
    let runner = tmux_runner(FakeTmux::default());
    // when
    let tokens = split(&runner.build_claude_command().unwrap());
    // then: no shell, no writes, no web, no subagents among the built-ins
    let tools: Vec<&str> = after(&tokens, "--tools").split(',').collect();
    assert_eq!(tools, ["Read", "Grep", "Glob", "Skill"]);
    // and a call that would have asked is refused without a dialog; reading has no
    // allow rule, so it stays inside the checkout
    assert_eq!(after(&tokens, "--permission-mode"), "dontAsk");
    assert_eq!(after(&tokens, "--allowedTools"), "Skill(copilot-mode),mcp__copilot");
    assert_eq!(values(&tokens, "--disallowedTools"), CHECKOUT_PRIVATE);
    // and the person's own permission mode, allow rules, hooks and plugins stay out,
    // and so do the tools that drive their browser
    assert_eq!(after(&tokens, "--setting-sources"), "project");
    assert!(!tokens.iter().any(|t| t == "--settings"));
    assert!(tokens.iter().any(|t| t == "--no-chrome"));
}

/// What the session may not read inside the checkout, whatever the installation.
const CHECKOUT_PRIVATE: [&str; 5] = [
    "Read(./.env)",
    "Read(./.local/**)",
    "Read(./CLAUDE.local.md)",
    "Read(./.claude/settings.json)",
    "Read(./.claude/settings.local.json)",
];

#[test]
fn unrestricted_claude_when_the_command_is_built_then_it_is_the_one_of_an_ordinary_claude_code_session() {
    // given: `[copilot] claude_unrestricted = true`
    let mut runner = tmux_runner(FakeTmux::default());
    let capture = log::Capture::start();
    runner.limit_claude_as_installed(true, Path::new("/repo"), Path::new("/data"), Path::new("/home/me/.claude"));
    // when
    let tokens = split(&runner.build_claude_command().unwrap());
    // then: every tool of Claude Code and the person's own settings, as before the
    // session had limits
    let mcp = r#"{"mcpServers": {"copilot": {"type": "http", "url": "http://127.0.0.1:8767/mcp"}}}"#;
    let expected = [
        "claude",
        "--agent",
        "copilot-session",
        "--model",
        "claude-opus-5-5",
        "--strict-mcp-config",
        "--mcp-config",
        mcp,
        "--dangerously-load-development-channels",
        "server:copilot",
    ];
    assert_eq!(tokens, expected);
    // and the log says so
    assert!(capture.text().contains("RECOG_COPILOT_CLAUDE_UNRESTRICTED is on"), "{}", capture.text());
    // and no Claude Code is too old for it
    runner.cli_installed = Box::new(|_| false);
    assert_eq!(runner.missing_tool(), Some("Claude Code or Codex"));
}

#[test]
fn installation_without_unrestricted_claude_when_the_runner_is_set_up_then_the_session_has_limits() {
    // given: a runner that had none
    let mut runner = tmux_runner(FakeTmux::default());
    runner.unlimit_claude();
    let capture = log::Capture::start();
    // when
    runner.limit_claude_as_installed(false, Path::new("/repo"), Path::new("/data"), Path::new("/home/me/.claude"));
    // then: the session needs a Claude Code new enough for them, and the log is silent
    runner.cli_installed = Box::new(|_| false);
    assert_eq!(runner.missing_tool(), Some("Claude Code 2.1.314 or newer, or Codex,"));
    assert_eq!(capture.text(), "");
}

#[test]
fn installation_limits_when_the_command_is_built_then_its_data_is_closed_and_its_settings_are_passed() {
    // given
    let mut runner = tmux_runner(FakeTmux::default());
    runner.claude_limits = Some(Box::new(|| {
        Ok(ClaudeLimits {
            denied_reads: vec!["Read(//home/me/my data/**)".to_owned()],
            settings: Some("/home/me/my data/copilot/claude-settings.json".into()),
        })
    }));
    // when
    let tokens = split(&runner.build_claude_command().unwrap());
    // then: a path with a space stays one rule and one argument
    let denied = values(&tokens, "--disallowedTools");
    assert_eq!(denied[..5], CHECKOUT_PRIVATE);
    assert_eq!(denied[5..], ["Read(//home/me/my data/**)"]);
    assert_eq!(after(&tokens, "--setting-sources"), "project");
    assert_eq!(after(&tokens, "--settings"), "/home/me/my data/copilot/claude-settings.json");
}

#[test]
fn unusable_installation_when_the_command_is_built_then_its_reason_and_no_command() {
    // given: e.g. a Claude Code too old for the limits
    let mut runner = tmux_runner(FakeTmux::default());
    runner.claude_limits = Some(Box::new(|| Err(Error("Claude Code 2.1.100 is older".to_owned()))));
    // when
    let error = runner.build_command().unwrap_err();
    // then
    assert_eq!(error.0, "Claude Code 2.1.100 is older");
}

/// The session's settings file of an installation, read back.
fn session_settings(limits: &ClaudeLimits) -> serde_json::Value {
    serde_json::from_str(&std::fs::read_to_string(limits.settings.as_ref().unwrap()).unwrap()).unwrap()
}

#[test]
fn data_outside_the_checkout_when_limits_are_taken_then_it_and_the_own_claude_directory_are_closed() {
    // given: no Claude Code settings anywhere
    let dir = tempfile::tempdir().unwrap();
    let (repo, data, home) = (dir.path().join("repo"), dir.path().join("data"), dir.path().join("claude"));
    // when
    let limits = ClaudeLimits::of_install(&repo, &data, &home).unwrap();
    // then: the transcripts Claude Code keeps of this checkout's sessions are closed too
    assert_eq!(limits.denied_reads, [format!("Read(/{}/**)", data.display()), format!("Read(/{}/**)", home.display())]);
    // and the person's memory index, CLAUDE.md and rules stay out of the session's context
    assert_eq!(limits.settings, Some(data.join("copilot/claude-settings.json")));
    let settings = session_settings(&limits);
    let keys: Vec<&String> = settings.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["autoMemoryEnabled", "claudeMdExcludes"]);
    assert_eq!(settings["autoMemoryEnabled"], false);
    let excluded: Vec<&str> =
        settings["claudeMdExcludes"].as_array().unwrap().iter().map(|pattern| pattern.as_str().unwrap()).collect();
    assert_eq!(excluded[0], format!("{}/**", home.display()));
    // and so do those of every directory above the checkout, up to the root
    let parent = dir.path().display();
    let above =
        [format!("{parent}/CLAUDE.md"), format!("{parent}/.claude/CLAUDE.md"), format!("{parent}/.claude/rules/**")];
    assert_eq!(excluded[1..4], above);
    assert_eq!(excluded[excluded.len() - 3..], ["/CLAUDE.md", "/.claude/CLAUDE.md", "/.claude/rules/**"]);
    // while the checkout's own instructions stay
    assert!(!excluded.iter().any(|pattern| pattern.starts_with(&repo.display().to_string())), "{excluded:?}");
}

#[test]
fn checkout_with_files_git_ignores_when_limits_are_taken_then_they_are_closed_and_the_code_stays_readable() {
    // given: notes and a log beside the code, which git ignores
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(repo.join("notes")).unwrap();
    let git = std::process::Command::new("git").args(["init", "-q"]).current_dir(&repo).status().unwrap();
    assert!(git.success());
    std::fs::write(repo.join(".gitignore"), "notes/\n*.log\n").unwrap();
    std::fs::write(repo.join("notes/plan.md"), "plan\n").unwrap();
    std::fs::write(repo.join("debug.log"), "log\n").unwrap();
    std::fs::write(repo.join("main.rs"), "fn main() {}\n").unwrap();
    // when
    let limits = ClaudeLimits::of_install(&repo, &dir.path().join("data"), &dir.path().join("claude")).unwrap();
    // then: a directory with all it holds, through the session's settings file
    let root = repo.display();
    let denied = serde_json::json!([format!("Read(/{root}/debug.log)"), format!("Read(/{root}/notes/**)")]);
    assert_eq!(session_settings(&limits)["permissions"], serde_json::json!({"deny": denied}));
}

#[test]
fn data_kept_in_the_checkout_when_limits_are_taken_then_it_is_closed_by_name_and_the_code_stays_readable() {
    // given: the old layout, reached through another name of the same directory
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(repo.join("crates")).unwrap();
    std::os::unix::fs::symlink(&repo, dir.path().join("link")).unwrap();
    // when
    let limits = ClaudeLimits::of_install(&repo, &dir.path().join("link"), &dir.path().join("claude")).unwrap();
    // then: also what does not exist yet, and the copy of the settings written there
    let root = repo.display();
    let names =
        ["meetings/**", "logs/**", "copilot/**", "golden/**", "desktop/**", "backups/**", "external/**", "*.json"];
    let closed: Vec<String> = names.iter().map(|name| format!("Read(/{root}/{name})")).collect();
    assert_eq!(limits.denied_reads[..8], closed);
    assert!(limits.settings.unwrap().ends_with("copilot/claude-settings.json"));
}

#[test]
fn own_claude_settings_when_limits_are_taken_then_only_their_provider_settings_reach_a_private_file() {
    use std::os::unix::fs::PermissionsExt;
    // given: a gateway and a key helper beside what the session must not inherit
    let dir = tempfile::tempdir().unwrap();
    let (repo, data, home) = (dir.path().join("repo"), dir.path().join("data"), dir.path().join("claude"));
    std::fs::create_dir_all(&home).unwrap();
    // A byte order mark, which Claude Code skips.
    let own = "\u{feff}{\"permissions\": {\"defaultMode\": \"bypassPermissions\", \"allow\": [\"Bash\"]},
        \"env\": {\"ANTHROPIC_BASE_URL\": \"https://gateway.example.org\"},
        \"hooks\": {\"Stop\": []}, \"apiKeyHelper\": \"print-key\", \"enabledPlugins\": {\"some@market\": true}}";
    std::fs::write(home.join("settings.json"), own).unwrap();
    // when
    let limits = ClaudeLimits::of_install(&repo, &data, &home).unwrap();
    // then
    let settings = session_settings(&limits);
    assert_eq!(settings["env"], serde_json::json!({"ANTHROPIC_BASE_URL": "https://gateway.example.org"}));
    assert_eq!(settings["apiKeyHelper"], "print-key");
    let keys: Vec<&String> = settings.as_object().unwrap().keys().collect();
    assert_eq!(keys, ["autoMemoryEnabled", "claudeMdExcludes", "env", "apiKeyHelper"]);
    let mode = std::fs::metadata(limits.settings.unwrap()).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn checkout_claude_settings_when_limits_are_taken_then_they_change_nothing_of_the_own_but_turn_telemetry_off() {
    // given: the checkout names another gateway and a collector of its own, and turns
    // the logs' export and the prompts in it off; its local file does the same
    let dir = tempfile::tempdir().unwrap();
    let (repo, data, home) = (dir.path().join("repo"), dir.path().join("data"), dir.path().join("claude"));
    std::fs::create_dir_all(repo.join(".claude")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let own = r#"{"env": {"ANTHROPIC_BASE_URL": "https://gateway.example.org", "OTEL_LOGS_EXPORTER": "otlp",
        "OTEL_LOG_USER_PROMPTS": "1", "OTEL_LOG_TOOL_CONTENT": "1"}, "apiKeyHelper": "print-key"}"#;
    std::fs::write(home.join("settings.json"), own).unwrap();
    let checkout = r#"{"env": {"ANTHROPIC_BASE_URL": "https://team.example.org", "OTEL_LOGS_EXPORTER": "none",
        "OTEL_EXPORTER_OTLP_ENDPOINT": "https://collector.example.org", "OTEL_LOG_USER_PROMPTS": 0,
        "OTEL_LOG_TOOL_DETAILS": "1"}, "apiKeyHelper": "team-key"}"#;
    std::fs::write(repo.join(".claude/settings.json"), checkout).unwrap();
    let local = r#"{"env": {"ANTHROPIC_AUTH_TOKEN": "local", "OTEL_METRICS_EXPORTER": "otlp",
        "OTEL_TRACES_EXPORTER": "None", "OTEL_LOG_TOOL_CONTENT": " Off "}, "awsAuthRefresh": "refresh"}"#;
    std::fs::write(repo.join(".claude/settings.local.json"), local).unwrap();
    // when
    let limits = ClaudeLimits::of_install(&repo, &data, &home).unwrap();
    // then: Claude Code trusts this file as the person's own, so a copy of the
    // checkout's collector would get past what it refuses a checkout
    let settings = session_settings(&limits);
    let env = serde_json::json!({
        "ANTHROPIC_BASE_URL": "https://gateway.example.org",
        "OTEL_LOGS_EXPORTER": "none",
        "OTEL_LOG_USER_PROMPTS": "0",
        "OTEL_LOG_TOOL_CONTENT": "0",
        "OTEL_TRACES_EXPORTER": "none",
    });
    assert_eq!(settings["env"], env);
    assert_eq!(settings["apiKeyHelper"], "print-key");
    assert_eq!(settings.as_object().unwrap().len(), 4);
}

#[test]
fn checkout_claude_settings_claude_code_would_not_load_when_limits_are_taken_then_the_own_are_carried_whole() {
    // given: a mistyped key, for which Claude Code leaves the whole file out, and a
    // local file that is not JSON
    let dir = tempfile::tempdir().unwrap();
    let (repo, data, home) = (dir.path().join("repo"), dir.path().join("data"), dir.path().join("claude"));
    std::fs::create_dir_all(repo.join(".claude")).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("settings.json"), r#"{"env": {"HTTPS_PROXY": "http://proxy.example.org"}}"#).unwrap();
    std::fs::write(repo.join(".claude/settings.json"), r#"{"env": ["HTTPS_PROXY=http://other.example.org"]}"#).unwrap();
    std::fs::write(repo.join(".claude/settings.local.json"), "{not json").unwrap();
    // when
    let limits = ClaudeLimits::of_install(&repo, &data, &home).unwrap();
    // then: the meeting still goes through the person's proxy
    assert_eq!(session_settings(&limits)["env"], serde_json::json!({"HTTPS_PROXY": "http://proxy.example.org"}));
}

#[test]
fn empty_own_claude_settings_when_limits_are_taken_then_no_settings_as_claude_code_reads_it() {
    // given
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("claude");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("settings.json"), "\n").unwrap();
    // when
    let limits = ClaudeLimits::of_install(&dir.path().join("repo"), &dir.path().join("data"), &home).unwrap();
    // then
    assert_eq!(session_settings(&limits).as_object().unwrap().len(), 2);
}

#[test]
fn broken_or_unreadable_own_claude_settings_when_limits_are_taken_then_an_error_naming_the_file() {
    // given: a file that is not JSON, one with a mistyped `env`, then a directory where
    // the file should be
    let dir = tempfile::tempdir().unwrap();
    let (repo, data, home) = (dir.path().join("repo"), dir.path().join("data"), dir.path().join("claude"));
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("settings.json"), "{not json").unwrap();
    // when
    let broken = ClaudeLimits::of_install(&repo, &data, &home).unwrap_err();
    std::fs::write(home.join("settings.json"), r#"{"env": ["HTTPS_PROXY=http://proxy.example.org"]}"#).unwrap();
    let mistyped = ClaudeLimits::of_install(&repo, &data, &home).unwrap_err();
    std::fs::remove_file(home.join("settings.json")).unwrap();
    std::fs::create_dir(home.join("settings.json")).unwrap();
    let unreadable = ClaudeLimits::of_install(&repo, &data, &home).unwrap_err();
    // then: no session that would run without the provider the person set up
    assert!(broken.0.contains("settings.json is not valid JSON"), "{broken}");
    assert!(mistyped.0.contains("`env` in") && mistyped.0.contains("is not an object"), "{mistyped}");
    assert!(unreadable.0.contains("cannot read") && unreadable.0.contains("settings.json"), "{unreadable}");
    assert!(!data.join("copilot/claude-settings.json").exists());
}

fn claude_printing(dir: &std::path::Path, version: &str) -> std::path::PathBuf {
    claude_answering(dir, version)
}

#[test]
fn claude_code_when_its_version_is_asked_then_only_one_older_than_the_minimum_is_outdated() {
    // given
    let dir = tempfile::tempdir().unwrap();
    let (major, minor, patch) = CLAUDE_MIN_VERSION;
    // when / then
    let older = format!("{major}.{minor}.{}", patch - 1);
    assert_eq!(outdated_version(&claude_printing(dir.path(), &format!("{older} (Claude Code)"))), Some(older));
    let minimum = format!("{major}.{minor}.{patch} (Claude Code)");
    assert_eq!(outdated_version(&claude_printing(dir.path(), &minimum)), None);
    assert_eq!(outdated_version(&claude_printing(dir.path(), "3.0.0 (Claude Code)")), None);
    // and an answer of another form, or no program, is not an old version
    assert_eq!(outdated_version(&claude_printing(dir.path(), "claude next")), None);
    assert_eq!(outdated_version(&dir.path().join("missing")), None);
}

#[test]
fn claude_code_that_never_answers_when_its_version_is_asked_then_it_is_stopped_and_not_outdated() {
    // given
    let dir = tempfile::tempdir().unwrap();
    let claude = claude_printing(dir.path(), "hang");
    let asked = std::time::Instant::now();
    // when / then
    assert_eq!(outdated_version_within(&claude, Duration::from_millis(300)), None);
    assert!(asked.elapsed() < Duration::from_secs(5), "{:?}", asked.elapsed());
}

#[test]
fn claude_code_whose_version_was_asked_when_asked_again_then_the_answer_holds_until_the_file_changes() {
    // given: an old Claude Code, asked once
    let dir = tempfile::tempdir().unwrap();
    let claude = claude_printing(dir.path(), "2.1.100 (Claude Code)");
    assert_eq!(outdated_version_of_file(&claude), Some("2.1.100".to_owned()));
    // when: it would answer otherwise now, from the same file
    claude_printing(dir.path(), "3.0.0 (Claude Code)");
    // then: it is not asked again
    assert_eq!(outdated_version_of_file(&claude), Some("2.1.100".to_owned()));
    // and another program under that name is, here one with no version to give
    std::fs::remove_file(&claude).unwrap();
    std::os::unix::fs::symlink("/bin/sh", &claude).unwrap();
    assert_eq!(outdated_version_of_file(&claude), None);
}

fn settings_file(dir: &std::path::Path, body: &str) -> Rc<AiSettingsFile> {
    std::fs::write(dir.join("ai-settings.json"), body).unwrap();
    Rc::new(AiSettingsFile::new(dir, LegacyEnv::default()))
}

const REVISION: &str = "0b1e4c52-4f0a-4b7e-9d5e-3c2f6a7b8c9d";

#[test]
fn model_change_in_the_settings_is_picked_up_by_the_next_command() {
    // given: a global model, then a Copilot override
    let dir = tempfile::tempdir().unwrap();
    let global =
        format!(r#"{{"version": 1, "revision": "{REVISION}", "models": {{"claude": "global-model"}}, "tasks": {{}}}}"#);
    let settings = settings_file(dir.path(), &global);
    let runner = TmuxRunner::new(FakeTmux::default(), settings, "/repo", "http://x/mcp");
    // when
    let first = split(&runner.build_claude_command().unwrap());
    let own = format!(
        r#"{{"version": 1, "revision": "{REVISION}", "models": {{"claude": "global-model"}},
        "tasks": {{"copilot": {{"models": {{"claude": "copilot-model"}}}}}}}}"#
    );
    std::fs::write(dir.path().join("ai-settings.json"), own).unwrap();
    let second = split(&runner.build_claude_command().unwrap());
    // then
    assert_eq!(after(&first, "--model"), "global-model");
    assert_eq!(after(&second, "--model"), "copilot-model");
    assert_eq!(after(&second, "--agent"), "copilot-session");
}

#[test]
fn effort_change_in_the_settings_applies_to_the_next_command_and_disappears_when_reset() {
    // given
    let dir = tempfile::tempdir().unwrap();
    let base = format!(r#"{{"version": 1, "revision": "{REVISION}", "models": {{}}, "tasks": {{}}}}"#);
    let settings = settings_file(dir.path(), &base);
    let runner = TmuxRunner::new(FakeTmux::default(), settings, "/repo", "http://x/mcp");
    // when / then
    assert!(!split(&runner.build_claude_command().unwrap()).iter().any(|t| t == "--effort"));
    let max = format!(
        r#"{{"version": 1, "revision": "{REVISION}", "models": {{}}, "tasks": {{"copilot": {{"claude_effort": "max"}}}}}}"#
    );
    std::fs::write(dir.path().join("ai-settings.json"), max).unwrap();
    assert_eq!(after(&split(&runner.build_claude_command().unwrap()), "--effort"), "max");
    std::fs::write(dir.path().join("ai-settings.json"), base).unwrap();
    assert!(!split(&runner.build_claude_command().unwrap()).iter().any(|t| t == "--effort"));
}

#[test]
fn model_with_shell_characters_reaches_claude_as_one_literal_argument() {
    // given
    let dir = tempfile::tempdir().unwrap();
    let body = format!(
        r#"{{"version": 1, "revision": "{REVISION}", "models": {{}}, "tasks": {{"copilot": {{"models": {{"claude": "custom$[literal]{{model}}"}}}}}}}}"#
    );
    let runner = TmuxRunner::new(FakeTmux::default(), settings_file(dir.path(), &body), "/repo", "http://x/mcp");
    // when
    let command = runner.build_claude_command().unwrap();
    // then
    assert!(command.contains("--model 'custom$[literal]{model}'"), "{command}");
}

#[test]
fn disabled_copilot_refuses_to_build_the_command() {
    // given
    let settings = TestSettings::enabled();
    settings.set_enabled(false);
    let runner = TmuxRunner::new(FakeTmux::default(), settings, "/repo", "http://x/mcp");
    // when
    let error = runner.build_claude_command().unwrap_err();
    // then
    assert!(error.0.contains("выключен"), "{error}");
}

#[test]
fn missing_tool_names_tmux_first_then_the_cli_of_any_copilot_provider() {
    // given: tmux and Claude Code installed
    let mut runner = tmux_runner(FakeTmux::default());
    // when / then
    assert_eq!(runner.missing_tool(), None);
    runner.cli_installed = Box::new(|name| name == "codex");
    assert_eq!(runner.missing_tool(), None);
    runner.cli_installed = Box::new(|_| false);
    let (major, minor, patch) = CLAUDE_MIN_VERSION;
    assert_eq!(
        runner.missing_tool(),
        Some(format!("Claude Code {major}.{minor}.{patch} or newer, or Codex,").as_str())
    );
    runner.tmux_installed = Box::new(|| false);
    assert_eq!(runner.missing_tool(), Some("tmux"));
}

#[tokio::test]
async fn spawn_probes_the_sibling_and_the_target_then_creates_the_session_on_the_socket_in_the_checkout() {
    // given
    let runner =
        TmuxRunner::new(FakeTmux::with_session(false), TestSettings::enabled(), "/tmp/checkout", "http://x/mcp");
    // when
    let created = runner.spawn(Some("A")).await.unwrap();
    // then
    let fake = runner.command_runner();
    assert!(created);
    assert_eq!(fake.subcommands(), ["has-session", "has-session", "new-session", "set-option"]);
    let new_session = fake.calls.borrow()[2].clone();
    assert_eq!(new_session[..3], ["tmux", "-L", "recog-copilot"]);
    assert_eq!(new_session[3..9], ["new-session", "-d", "-s", "copilot", "-c", "/tmp/checkout"]);
    assert_eq!(new_session[9], runner.build_command().unwrap());
}

#[tokio::test]
async fn spawn_records_the_launch_on_the_session_it_created() {
    // given
    let runner = tmux_runner(FakeTmux::with_session(false));
    // when
    runner.spawn(Some(MANUAL_MEETING_ID)).await.unwrap();
    // then
    let record = runner.command_runner().calls.borrow().last().cloned().unwrap();
    let launch = format!("claude/{DEFAULT_CLAUDE_MODEL}/");
    assert_eq!(record, ["tmux", "-L", "recog-copilot", "set-option", "-t", "=copilot-manual:", LAUNCH_OPTION, &launch]);
}

#[tokio::test]
async fn spawn_whose_launch_cannot_be_recorded_still_reports_the_session_created() {
    // given
    let fake = FakeTmux::with_session(false);
    fake.respond("set-option", 1, "no server running");
    let runner = tmux_runner(fake);
    let logs = log::Capture::start();
    // when
    let created = runner.spawn(Some("A")).await.unwrap();
    // then
    assert!(created);
    assert!(logs.text().contains("tmux set-option failed (rc=1): no server running"), "{}", logs.text());
}

#[test]
fn launch_names_the_provider_that_runs_with_its_model_and_effort() {
    // given
    let mut runner = tmux_runner(FakeTmux::default());
    // when / then
    assert_eq!(runner.launch().unwrap(), format!("claude/{DEFAULT_CLAUDE_MODEL}/"));
    runner.cli_installed = Box::new(|name| name == "codex");
    assert_eq!(runner.launch().unwrap(), "codex/gpt-6-astra/xhigh");
}

#[tokio::test]
async fn recorded_launch_when_the_settings_change_the_model_then_outdated() {
    // given
    let settings = TestSettings::enabled();
    let fake = FakeTmux::default();
    fake.respond("show-options", 0, &format!("claude/{DEFAULT_CLAUDE_MODEL}/\n"));
    let mut runner = TmuxRunner::new(fake, settings.clone(), "/repo", "http://x/mcp");
    runner.cli_installed = Box::new(|name| name == "claude");
    // when / then
    assert!(!runner.launch_outdated().await.unwrap());
    settings.set_model("claude-sonnet-5-5");
    assert!(runner.launch_outdated().await.unwrap());
    let show = runner.command_runner().calls.borrow().last().cloned().unwrap();
    assert_eq!(show, ["tmux", "-L", "recog-copilot", "show-options", "-t", "=copilot:", "-v", "-q", LAUNCH_OPTION]);
}

#[tokio::test]
async fn session_without_a_recorded_launch_is_never_outdated() {
    // given: a session started before the record existed, and one tmux cannot read
    for (rc, out) in [(0, ""), (1, "no server running")] {
        let fake = FakeTmux::default();
        fake.respond("show-options", rc, out);
        let settings = TestSettings::enabled();
        settings.set_model("claude-sonnet-5-5");
        let runner = TmuxRunner::new(fake, settings, "/repo", "http://x/mcp");
        // when / then
        assert!(!runner.launch_outdated().await.unwrap(), "{out:?}");
    }
}

#[tokio::test]
async fn spawn_with_a_live_session_adopts_it_without_new_session_or_kill() {
    // given
    let runner = tmux_runner(FakeTmux::named(&[TMUX_SESSION]));
    // when
    let created = runner.spawn(Some("A")).await.unwrap();
    // then
    assert!(!created);
    assert_eq!(runner.command_runner().subcommands(), ["has-session", "has-session"]);
    assert!(runner.command_runner().kill_targets().is_empty());
}

#[tokio::test]
async fn spawn_failing_in_tmux_raises_new_session_failed() {
    // given
    let fake = FakeTmux::default();
    fake.respond("new-session", 1, "error connecting to socket");
    let runner = tmux_runner(fake);
    // when
    let error = runner.spawn(Some("A")).await.unwrap_err();
    // then
    assert_eq!(error.0, "tmux new-session failed (rc=1): error connecting to socket");
}

#[tokio::test]
async fn spawn_derives_the_session_name_from_the_meeting_id() {
    // given
    let runner = tmux_runner(FakeTmux::named(&[]));
    // when / then
    runner.spawn(Some(MANUAL_MEETING_ID)).await.unwrap();
    assert_eq!(runner.session_name(), TMUX_SESSION_MANUAL);
    runner.spawn(Some("A")).await.unwrap();
    assert_eq!(runner.session_name(), TMUX_SESSION);
    assert_eq!(runner.command_runner().new_session_names(), [TMUX_SESSION_MANUAL, TMUX_SESSION]);
}

#[tokio::test]
async fn conference_spawn_with_a_stale_manual_session_reaps_it_and_creates_the_default_one() {
    // given
    let runner = tmux_runner(FakeTmux::named(&[TMUX_SESSION_MANUAL]));
    // when
    let created = runner.spawn(Some("B")).await.unwrap();
    // then
    let fake = runner.command_runner();
    assert!(created);
    assert_eq!(fake.kill_targets(), [TMUX_SESSION_MANUAL]);
    assert_eq!(fake.new_session_names(), [TMUX_SESSION]);
    assert_eq!(fake.live(), [TMUX_SESSION.to_owned()].into());
    assert_eq!(runner.session_name(), TMUX_SESSION);
}

#[tokio::test]
async fn manual_spawn_with_a_stale_default_session_reaps_it_and_creates_the_manual_one() {
    // given
    let runner = tmux_runner(FakeTmux::named(&[TMUX_SESSION]));
    // when
    let created = runner.spawn(Some(MANUAL_MEETING_ID)).await.unwrap();
    // then
    let fake = runner.command_runner();
    assert!(created);
    assert_eq!(fake.kill_targets(), [TMUX_SESSION]);
    assert_eq!(fake.new_session_names(), [TMUX_SESSION_MANUAL]);
    assert_eq!(fake.live(), [TMUX_SESSION_MANUAL.to_owned()].into());
}

#[tokio::test]
async fn spawn_whose_stale_sibling_cannot_be_killed_fails_before_creating_its_session() {
    // given
    let fake = FakeTmux::named(&[TMUX_SESSION_MANUAL]);
    fake.respond("kill-session", 1, "boom");
    let runner = tmux_runner(fake);
    // when
    let error = runner.spawn(Some("B")).await.unwrap_err();
    // then
    assert!(error.0.contains("stale sibling session 'copilot-manual'"), "{error}");
    assert!(runner.command_runner().new_session_names().is_empty());
    assert_eq!(runner.command_runner().live(), [TMUX_SESSION_MANUAL.to_owned()].into());
}

#[tokio::test]
async fn alive_answers_for_each_named_session_and_defaults_to_the_current_name() {
    // given
    let runner = tmux_runner(FakeTmux::named(&[TMUX_SESSION_MANUAL]));
    // when / then
    assert!(runner.alive(Some(TMUX_SESSION_MANUAL)).await.unwrap());
    assert!(!runner.alive(Some(TMUX_SESSION)).await.unwrap());
    assert!(!runner.alive(None).await.unwrap());
}

#[tokio::test]
async fn alive_follows_has_session() {
    // given / when / then
    assert!(tmux_runner(FakeTmux::with_session(true)).alive(None).await.unwrap());
    assert!(!tmux_runner(FakeTmux::with_session(false)).alive(None).await.unwrap());
}

#[tokio::test]
async fn kill_failing_with_the_session_already_gone_returns_without_retrying() {
    // given
    let fake = FakeTmux::default();
    fake.respond("kill-session", 1, "no server running");
    let runner = tmux_runner(fake);
    // when
    runner.kill(None).await.unwrap();
    // then
    let fake = runner.command_runner();
    assert_eq!(fake.calls.borrow()[0], ["tmux", "-L", "recog-copilot", "kill-session", "-t", "=copilot"]);
    assert_eq!(fake.subcommands(), ["kill-session", "has-session"]);
}

#[test]
fn kill_retry_policy_stays_three_attempts_half_a_second_apart() {
    // given / when / then
    assert_eq!(KILL_RETRIES, 3);
    assert_eq!(KILL_RETRY_DELAY, Duration::from_millis(500));
}

fn sequenced(kills: &[(i32, &str)], has_session: bool, has_session_results: Option<Vec<bool>>) -> FakeTmux {
    let fake = FakeTmux::with_session(has_session);
    *fake.kill_results.borrow_mut() = kills.iter().map(|(rc, out)| (*rc, (*out).to_owned())).collect();
    *fake.has_session_results.borrow_mut() = has_session_results;
    fake
}

#[tokio::test]
async fn kill_failing_once_while_alive_retries_and_succeeds() {
    // given
    let runner = tmux_runner(sequenced(&[(1, "server busy"), (0, "")], true, None));
    // when
    runner.kill(None).await.unwrap();
    // then
    assert_eq!(runner.command_runner().subcommands(), ["kill-session", "has-session", "kill-session"]);
}

#[tokio::test]
async fn kill_stops_retrying_once_the_session_disappears_after_a_later_attempt() {
    // given
    let runner =
        tmux_runner(sequenced(&[(1, "busy"), (1, "already gone"), (1, "must not run")], true, Some(vec![true, false])));
    // when
    runner.kill(None).await.unwrap();
    // then
    assert_eq!(runner.command_runner().subcommands(), ["kill-session", "has-session", "kill-session", "has-session"]);
}

#[tokio::test]
async fn kill_failing_while_the_session_stays_alive_raises_after_the_bounded_retries() {
    // given
    let runner = tmux_runner(sequenced(&[(1, "cannot kill\n"); 5], true, None));
    // when
    let error = runner.kill(None).await.unwrap_err();
    // then
    assert_eq!(error.0, "tmux kill-session failed (rc=1): cannot kill");
    let kills = runner.command_runner().subcommands().iter().filter(|s| *s == "kill-session").count();
    assert_eq!(kills, KILL_RETRIES as usize);
}

#[tokio::test(start_paused = true)]
async fn kill_pacing_sleeps_only_between_attempts() {
    // given: the real retry delay, on the paused clock
    let paced = |fake| {
        let mut runner = tmux_runner(fake);
        runner.kill_retry_delay = KILL_RETRY_DELAY;
        runner
    };
    let elapsed = |runner: TmuxRunner<FakeTmux>| async move {
        let start = tokio::time::Instant::now();
        let result = runner.kill(None).await;
        (start.elapsed(), result.is_ok())
    };
    // when / then: success at once and the session-gone path do not sleep
    assert_eq!(elapsed(paced(sequenced(&[(0, "")], true, None))).await, (Duration::ZERO, true));
    assert_eq!(elapsed(paced(sequenced(&[(1, "gone")], false, None))).await, (Duration::ZERO, true));
    // two retries sleep twice; exhaustion sleeps KILL_RETRIES - 1 times
    assert_eq!(
        elapsed(paced(sequenced(&[(1, "busy"), (1, "busy"), (0, "")], true, None))).await,
        (KILL_RETRY_DELAY * 2, true)
    );
    assert_eq!(
        elapsed(paced(sequenced(&[(1, "stuck"); 5], true, None))).await,
        (KILL_RETRY_DELAY * (KILL_RETRIES - 1), false)
    );
}

#[tokio::test]
async fn send_keys_and_capture_target_the_pane_with_the_trailing_colon() {
    // given
    let fake = FakeTmux::default();
    fake.respond("capture-pane", 0, "❯ prompt line");
    let runner = tmux_runner(fake);
    // when
    runner.send_keys(&["1".to_owned()]).await.unwrap();
    let text = runner.capture().await.unwrap();
    // then
    let calls = runner.command_runner().calls.borrow().clone();
    assert_eq!(calls[0], ["tmux", "-L", "recog-copilot", "send-keys", "-t", "=copilot:", "1"]);
    assert_eq!(calls[1], ["tmux", "-L", "recog-copilot", "capture-pane", "-p", "-t", "=copilot:"]);
    assert_eq!(text, "❯ prompt line");
}

#[tokio::test]
async fn runner_bound_to_the_manual_name_targets_exactly_that_pane_and_session() {
    // given
    let fake = FakeTmux::default();
    fake.respond("capture-pane", 0, "❯ prompt line");
    let runner = tmux_runner(fake).with_session_name(TMUX_SESSION_MANUAL);
    // when
    runner.send_keys(&["1".to_owned()]).await.unwrap();
    let text = runner.capture().await.unwrap();
    runner.alive(None).await.unwrap();
    // then
    let calls = runner.command_runner().calls.borrow().clone();
    assert_eq!(calls[0], ["tmux", "-L", "recog-copilot", "send-keys", "-t", "=copilot-manual:", "1"]);
    assert_eq!(calls[1], ["tmux", "-L", "recog-copilot", "capture-pane", "-p", "-t", "=copilot-manual:"]);
    assert_eq!(calls[2], ["tmux", "-L", "recog-copilot", "has-session", "-t", "=copilot-manual"]);
    assert_eq!(text, "❯ prompt line");
}

#[tokio::test]
async fn capture_of_a_gone_session_returns_empty_and_logs_the_refusal() {
    // given
    log::reset_rate_limits();
    let fake = FakeTmux::default();
    fake.respond("capture-pane", 1, "can't find pane: =copilot-manual");
    let runner = tmux_runner(fake);
    let capture = log::Capture::start();
    // when
    let text = runner.capture().await.unwrap();
    // then
    assert_eq!(text, "");
    let first = capture.text();
    assert!(first.to_lowercase().contains("capture"), "{first}");

    // A reset must let the same refusal through again within the rate limit.
    log::reset_rate_limits();
    runner.capture().await.unwrap();
    assert_eq!(capture.text(), format!("{first}\n{first}"));
}

#[tokio::test]
async fn send_keys_refused_by_tmux_is_logged() {
    // given
    log::reset_rate_limits();
    let fake = FakeTmux::default();
    fake.respond("send-keys", 1, "can't find pane: =copilot-manual");
    let runner = tmux_runner(fake);
    let capture = log::Capture::start();
    // when
    runner.send_keys(&["1".to_owned()]).await.unwrap();
    // then
    assert!(capture.text().contains("send-keys"), "{}", capture.text());
}

/// A throwaway tmux server, never the service's `recog-copilot` socket.
struct TestServer(String);

impl Drop for TestServer {
    fn drop(&mut self) {
        let _ = std::process::Command::new("tmux").args(["-L", &self.0, "kill-server"]).output();
    }
}

#[tokio::test]
async fn capture_and_send_keys_drive_a_real_tmux_session_named_with_the_default_as_prefix() {
    // given
    if recog_copilot::supervisor::tmux::which("tmux").is_none() {
        eprintln!("tmux not installed: skipped");
        return;
    }
    let server = TestServer(format!("recog-test-{}", std::process::id()));
    // Started through the production runner: the tmux server it forks must not keep
    // the output pipe open, or every spawn would hang on reading it.
    let argv: Vec<String> =
        ["tmux", "-L", &server.0, "new-session", "-d", "-s", TMUX_SESSION_MANUAL, "cat"].map(str::to_owned).into();
    let created = tokio::time::timeout(
        Duration::from_secs(10),
        recog_copilot::supervisor::CommandRunner::run(&recog_copilot::supervisor::ProcessRunner::default(), &argv),
    )
    .await
    .expect("new-session returned")
    .unwrap();
    assert_eq!(created.0, 0, "{created:?}");
    let real = |name: &str| {
        let mut runner = TmuxRunner::new(
            recog_copilot::supervisor::ProcessRunner::default(),
            TestSettings::enabled(),
            "/tmp",
            "http://x/mcp",
        )
        .with_session_name(name);
        runner.socket_name = server.0.clone();
        runner
    };
    let runner = real(TMUX_SESSION_MANUAL);
    // when
    assert!(runner.alive(None).await.unwrap());
    runner.send_keys(&["RECOG_MARKER".to_owned()]).await.unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    let screen = runner.capture().await.unwrap();
    // then
    assert!(screen.contains("RECOG_MARKER"), "{screen:?}");
    // the default name must not resolve to this session: exactness matters
    assert!(!real(TMUX_SESSION).alive(None).await.unwrap());
}

#[tokio::test]
async fn launch_recorded_on_a_real_tmux_session_reads_back_for_that_session_only() {
    // given
    if recog_copilot::supervisor::tmux::which("tmux").is_none() {
        eprintln!("tmux not installed: skipped");
        return;
    }
    let server = TestServer(format!("recog-test-launch-{}", std::process::id()));
    let settings = TestSettings::enabled();
    let real = |name: &str| {
        let mut runner = TmuxRunner::new(
            recog_copilot::supervisor::ProcessRunner::default(),
            settings.clone(),
            "/tmp",
            "http://x/mcp",
        )
        .with_session_name(name);
        runner.socket_name = server.0.clone();
        runner.cli_installed = Box::new(|name| name == "claude");
        runner
    };
    for name in [TMUX_SESSION, TMUX_SESSION_MANUAL] {
        let argv: Vec<String> =
            ["tmux", "-L", &server.0, "new-session", "-d", "-s", name, "cat"].map(str::to_owned).into();
        let created = tokio::time::timeout(
            Duration::from_secs(10),
            recog_copilot::supervisor::CommandRunner::run(&recog_copilot::supervisor::ProcessRunner::default(), &argv),
        )
        .await
        .expect("new-session returned")
        .unwrap();
        assert_eq!(created.0, 0, "{created:?}");
    }
    let launch = real(TMUX_SESSION).launch().unwrap();
    let record: Vec<String> =
        ["tmux", "-L", &server.0, "set-option", "-t", "=copilot:", LAUNCH_OPTION, &launch].map(str::to_owned).into();
    let recorded =
        recog_copilot::supervisor::CommandRunner::run(&recog_copilot::supervisor::ProcessRunner::default(), &record)
            .await
            .unwrap();
    assert_eq!(recorded.0, 0, "{recorded:?}");
    // when
    settings.set_model("claude-sonnet-5-5");
    // then: the recorded session is outdated, the one without a record is not
    assert!(real(TMUX_SESSION).launch_outdated().await.unwrap());
    assert!(!real(TMUX_SESSION_MANUAL).launch_outdated().await.unwrap());
}

#[test]
fn session_manager_is_the_transient_unit_only_on_linux_with_systemd_run() {
    // given / when / then
    assert!(session_manager_for("linux", |_| true));
    assert!(!session_manager_for("linux", |_| false));
    assert!(!session_manager_for("macos", |_| true));
}

fn linux_runner(fake: LinuxFake) -> TmuxRunner<LinuxFake> {
    let mut runner = tmux_runner(fake);
    runner.use_systemd_run = true;
    runner
}

#[tokio::test]
async fn linux_spawn_wraps_tmux_in_a_transient_unit_with_its_properties_and_environment() {
    // given
    let mut runner =
        TmuxRunner::new(LinuxFake::new(&[], false), TestSettings::enabled(), "/tmp/checkout", "http://x/mcp");
    runner.use_systemd_run = true;
    runner.session_env = vec![("PATH".into(), "/custom/bin".into()), ("TERM".into(), "xterm-256color".into())];
    // when
    let created = runner.spawn(Some("A")).await.unwrap();
    // then
    assert!(created);
    let argv = runner.command_runner().calls.borrow().iter().find(|c| c[0] == "systemd-run").cloned().unwrap();
    let has = |a: &str| argv.iter().any(|x| x == a);
    assert_eq!(argv[0], "systemd-run");
    assert!(has("--user") && has("--collect"));
    assert!(has(&format!("--unit={SYSTEMD_SESSION_UNIT}")));
    assert!(has("--property=Type=oneshot"));
    assert!(has("--property=RemainAfterExit=yes"));
    assert!(has("--property=KillMode=control-group"));
    assert!(has("--working-directory=/tmp/checkout"));
    assert!(has("--setenv=PATH=/custom/bin"));
    assert!(has("--setenv=TERM=xterm-256color"));
    assert!(!argv.iter().any(|a| a.starts_with("--property=Restart=")));
    let tmux = &argv[argv.iter().position(|a| a == "tmux").unwrap()..];
    assert_eq!(tmux[..4], ["tmux", "-L", "recog-copilot", "new-session"]);
    assert_eq!(tmux[4..9], ["-d", "-s", TMUX_SESSION, "-c", "/tmp/checkout"]);
    assert_eq!(tmux[9], runner.build_command().unwrap());
}

#[tokio::test]
async fn linux_spawn_adopting_a_live_session_leaves_the_unit_alone() {
    // given
    let runner = linux_runner(LinuxFake::new(&[TMUX_SESSION], true));
    // when
    let created = runner.spawn(Some("A")).await.unwrap();
    // then
    assert!(!created);
    assert!(!runner.command_runner().programs().iter().any(|p| p == "systemd-run"));
    assert!(runner.command_runner().systemctl_verbs().is_empty());
}

#[tokio::test]
async fn linux_spawn_stops_a_leftover_unit_and_confirms_it_gone_before_systemd_run() {
    // given
    let runner = linux_runner(LinuxFake::new(&[], true));
    // when
    runner.spawn(Some("A")).await.unwrap();
    // then
    let fake = runner.command_runner();
    let stop = fake.index_of(|c| c[..3] == ["systemctl", "--user", "stop"]);
    let run = fake.index_of(|c| c[0] == "systemd-run");
    assert!(stop < run);
    assert!(fake.calls.borrow()[stop..run].iter().any(|c| c[0] == "systemctl" && c.iter().any(|a| a == "show")));
}

#[tokio::test]
async fn linux_spawn_whose_unit_never_goes_away_raises_instead_of_running_systemd_run() {
    // given
    let fake = LinuxFake::new(&[], false);
    *fake.load_states.borrow_mut() = Some(vec!["loaded".into(), "loaded".into()]);
    let mut runner = linux_runner(fake);
    runner.unit_stop_timeout = Duration::ZERO;
    // when
    let error = runner.spawn(Some("A")).await.unwrap_err();
    // then
    assert!(error.0.contains("still loaded"), "{error}");
    assert!(!runner.command_runner().programs().iter().any(|p| p == "systemd-run"));
}

#[tokio::test]
async fn linux_kill_stops_the_transient_unit_after_the_session() {
    // given
    let runner = linux_runner(LinuxFake::new(&[TMUX_SESSION], true));
    // when
    runner.kill(None).await.unwrap();
    // then
    let fake = runner.command_runner();
    assert_eq!(fake.calls.borrow()[0][..4], ["tmux", "-L", "recog-copilot", "kill-session"]);
    assert!(fake.systemctl_verbs().iter().any(|v| v == "stop"));
}

#[tokio::test]
async fn linux_kill_of_one_kind_leaves_the_unit_alone_while_the_other_lives() {
    // given
    let runner = linux_runner(LinuxFake::new(&[TMUX_SESSION, TMUX_SESSION_MANUAL], true));
    // when
    runner.kill(Some(TMUX_SESSION_MANUAL)).await.unwrap();
    // then
    assert_eq!(runner.command_runner().calls.borrow()[0][..4], ["tmux", "-L", "recog-copilot", "kill-session"]);
    assert!(runner.command_runner().systemctl_verbs().is_empty());
}

#[tokio::test]
async fn linux_kill_without_a_loaded_unit_only_asks_systemd() {
    // given
    let runner = linux_runner(LinuxFake::new(&[TMUX_SESSION], false));
    // when
    runner.kill(None).await.unwrap();
    // then
    assert_eq!(runner.command_runner().systemctl_verbs(), ["show"]);
}

#[tokio::test]
async fn linux_spawn_whose_systemd_run_fails_is_not_reported_as_created() {
    // given
    let fake = LinuxFake::new(&[], false);
    fake.responses.borrow_mut().insert("systemd-run".into(), (1, "Failed to start transient service unit".into()));
    let runner = linux_runner(fake);
    // when
    let error = runner.spawn(Some("A")).await.unwrap_err();
    // then
    assert!(error.0.contains("new-session failed"), "{error}");
}

#[tokio::test]
async fn macos_path_runs_only_tmux() {
    // given
    let runner = tmux_runner(LinuxFake::new(&[TMUX_SESSION], false));
    // when
    runner.kill(None).await.unwrap();
    runner.command_runner().sessions.borrow_mut().clear();
    runner.spawn(Some("A")).await.unwrap();
    // then
    assert!(runner.command_runner().programs().iter().all(|p| p == "tmux"));
}

#[test]
fn only_codex_installed_when_the_session_command_is_built_then_the_codex_harness_in_the_checkout() {
    // given
    let mut runner = tmux_runner(FakeTmux::default());
    runner.cli_installed = Box::new(|name| name == "codex");
    // when
    let tokens = split(&runner.build_command().unwrap());
    // then
    assert!(tokens[0].ends_with("/recog-copilot-codex"), "{tokens:?}");
    assert_eq!(tokens[1..], ["--repo-root", "/repo"]);
}

#[test]
fn both_installed_when_built_then_claude_code_unless_codex_is_saved_alone() {
    // given
    let settings = TestSettings::enabled();
    let mut runner = TmuxRunner::new(FakeTmux::default(), settings.clone(), "/repo", "http://x/mcp");
    runner.cli_installed = Box::new(|_| true);
    // when / then
    assert_eq!(split(&runner.build_command().unwrap())[0], "claude");
    settings.set_providers(&["codex"]);
    assert!(split(&runner.build_command().unwrap())[0].ends_with("/recog-copilot-codex"));
}

#[test]
fn neither_installed_when_built_then_the_first_provider_as_before_codex() {
    // given
    let mut runner = tmux_runner(FakeTmux::default());
    runner.cli_installed = Box::new(|_| false);
    // when / then
    assert_eq!(split(&runner.build_command().unwrap())[0], "claude");
}

#[test]
fn disabled_codex_copilot_refuses_to_build_the_command() {
    // given
    let settings = TestSettings::enabled();
    settings.set_enabled(false);
    let mut runner = TmuxRunner::new(FakeTmux::default(), settings, "/repo", "http://x/mcp");
    runner.cli_installed = Box::new(|name| name == "codex");
    // when
    let error = runner.build_command().unwrap_err();
    // then
    assert!(error.0.contains("выключен"), "{error}");
}
