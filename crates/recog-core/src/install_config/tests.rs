//! The cases of tests/test_install_config.py, against the port.

use super::*;

const HOSTS: &str =
    "[conferences]\njitsi = [\"https://meet.example.org\"]\nmatrix = [\"https://element.example.org\"]\n";

fn quiet() -> impl FnMut(String) {
    |_| {}
}

fn parse(text: &str) -> Result<InstallConfig, String> {
    let table: toml::Table = toml::from_str(text).unwrap();
    parse_install_config(&Doc::from(toml::Value::Table(table)))
}

fn environ(pairs: &[(&str, &str)]) -> Environ {
    pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
}

#[test]
fn no_files_when_loading_then_only_builtin_hosts_remain() {
    // given
    let dir = tempfile::tempdir().unwrap();
    // when
    let config =
        load_install_config(&dir.path().join("config.toml"), &dir.path().join("hosts.json"), &mut quiet()).unwrap();
    // then
    assert_eq!(config, InstallConfig::default());
}

#[test]
fn config_file_when_loading_then_its_settings_are_returned() {
    // given
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(
        &path,
        format!("{HOSTS}[sources.aliases]\nold-meet = \"jitsi\"\n[sources.labels]\nimporter = \"Phone Importer\"\n"),
    )
    .unwrap();
    // when
    let config = load_install_config(&path, &dir.path().join("absent.json"), &mut quiet()).unwrap();
    // then
    assert_eq!(config.jitsi, vec!["https://meet.example.org"]);
    assert_eq!(config.matrix, vec!["https://element.example.org"]);
    assert_eq!(config.source_aliases, vec![("old-meet".to_owned(), "jitsi".to_owned())]);
    assert_eq!(config.source_labels, vec![("importer".to_owned(), "Phone Importer".to_owned())]);
    assert_eq!(config.canonical_source(Some("old-meet")), Some("jitsi"));
    assert_eq!(config.canonical_source(Some("ktalk")), Some("ktalk"));
    assert_eq!(config.canonical_source(None), None);
    assert_eq!(
        config.hosts_json(),
        r#"{"jitsi": ["https://meet.example.org"], "matrix": ["https://element.example.org"]}"#
    );
}

#[test]
fn only_legacy_hosts_file_when_loading_then_it_is_read_with_a_warning() {
    // given
    let dir = tempfile::tempdir().unwrap();
    let legacy = dir.path().join("conference-hosts.json");
    std::fs::write(&legacy, r#"{"jitsi": ["https://meet.example.org"], "source_aliases": {"old-meet": "jitsi"}}"#)
        .unwrap();
    let mut warnings = Vec::new();
    // when
    let config = load_install_config(&dir.path().join("config.toml"), &legacy, &mut |w| warnings.push(w)).unwrap();
    // then
    assert_eq!(config.jitsi, vec!["https://meet.example.org"]);
    assert_eq!(config.source_aliases, vec![("old-meet".to_owned(), "jitsi".to_owned())]);
    assert!(warnings[0].contains("config.toml") && warnings[0].contains("deprecated"));
}

#[test]
fn both_files_when_loading_then_rejected() {
    // given
    let dir = tempfile::tempdir().unwrap();
    let (path, legacy) = (dir.path().join("config.toml"), dir.path().join("conference-hosts.json"));
    std::fs::write(&path, HOSTS).unwrap();
    std::fs::write(&legacy, "{}").unwrap();
    // when
    let error = load_install_config(&path, &legacy, &mut quiet()).unwrap_err();
    // then
    assert!(error.ends_with("delete conference-hosts.json"), "{error}");
}

#[test]
fn malformed_toml_when_loading_then_rejected_with_the_path() {
    // given
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "[conferences\n").unwrap();
    // when
    let error = load_install_config(&path, &dir.path().join("absent.json"), &mut quiet()).unwrap_err();
    // then
    assert!(error.starts_with(&format!("{}: ", path.display())), "{error}");
    assert!(error.contains("(at line 1, column"), "{error}");
}

#[test]
fn default_location_when_resolving_then_xdg_config_home_is_used() {
    // given
    let repo = Path::new("/repo");
    // when / then
    assert_eq!(
        config_path(repo, &environ(&[("XDG_CONFIG_HOME", "/xdg"), ("HOME", "/home/u")])),
        PathBuf::from("/xdg/recog/config.toml")
    );
    assert_eq!(config_path(repo, &environ(&[("HOME", "/home/u")])), PathBuf::from("/home/u/.config/recog/config.toml"));
    assert_eq!(
        config_path(repo, &environ(&[("XDG_CONFIG_HOME", ""), ("HOME", "/home/u")])),
        PathBuf::from("/home/u/.config/recog/config.toml")
    );
}

#[test]
fn explicit_location_when_resolving_then_it_wins() {
    // given
    let repo = Path::new("/repo");
    // when / then
    assert_eq!(
        config_path(repo, &environ(&[("RECOG_CONFIG_FILE", "~/elsewhere.toml"), ("HOME", "/home/u")])),
        PathBuf::from("/home/u/elsewhere.toml")
    );
    assert_eq!(
        config_path(repo, &environ(&[("RECOG_CONFIG_FILE", "relative.toml")])),
        PathBuf::from("/repo/relative.toml")
    );
    assert_eq!(legacy_hosts_path(repo, &environ(&[])), PathBuf::from("/repo/.local/conference-hosts.json"));
}

#[test]
fn settings_when_parsing_then_sections_hold_typed_values() {
    // given / when
    let config = parse(
        "[asr]\nbackend = \"remote\"\nremote_timeout_s = 20\ncircuit_fails = 4\n[live]\ndedup_max_gap_s = 2.5\nzoom_app = true\n\
         [copilot]\nautospawn = false\n[web]\nexternal_meetings_paths = [\"/a/meetings:a\", \"/b/meetings\"]\n",
    )
    .unwrap();
    // then
    assert_eq!(config.asr.backend, "remote");
    assert!((config.asr.remote_timeout_s - 20.0).abs() < f64::EPSILON);
    assert_eq!(config.asr.circuit_fails, 4);
    assert_eq!(config.asr.remote_model, "gigaam");
    assert!((config.live.dedup_max_gap_s - 2.5).abs() < f64::EPSILON);
    assert!(config.live.zoom_app);
    assert!(!config.copilot.autospawn);
    assert_eq!(config.web.external_meetings_paths, vec!["/a/meetings:a", "/b/meetings"]);
}

#[test]
fn setting_keys_when_naming_a_variable_then_its_table_and_key_are_given() {
    // given / when / then
    assert_eq!(setting_key("RECOG_COPILOT_AUTOSPAWN").as_deref(), Some("[copilot] autospawn"));
    assert_eq!(setting_key("ASR_PENDING_BUFFER_CAP_S").as_deref(), Some("[asr] pending_buffer_cap_s"));
    assert_eq!(setting_key("NOT_A_SETTING"), None);
    assert_eq!(setting_key("RECOG_INSTALL_RUNTIME").as_deref(), Some("[install] runtime"));
    assert_eq!(setting_key("CODEX_MODEL").as_deref(), Some("[ai] codex_model"));
    let unrestricted = setting_key("RECOG_COPILOT_CLAUDE_UNRESTRICTED");
    assert_eq!(unrestricted.as_deref(), Some("[copilot] claude_unrestricted"));
    assert_eq!(setting_key("RECOG_COPILOT_CLAUDE_COMMAND").as_deref(), Some("[copilot] claude_command"));
    assert_eq!(all_settings().count(), 32);
}

#[test]
fn claude_command_when_parsing_then_one_literal_executable_name_is_preserved() {
    assert_eq!(parse("").unwrap().copilot.claude_command, "claude");
    assert_eq!(
        parse("[copilot]\nclaude_command = '/my commands/claude'").unwrap().copilot.claude_command,
        "/my commands/claude"
    );
    assert!(parse("[copilot]\nclaude_command = ' '").is_err());
    assert!(parse("[copilot]\nclaude_command = ['claude', '--model']").is_err());
}

#[test]
fn configured_launcher_when_overridden_by_the_environment_then_the_whole_path_is_used() {
    let file = parse("[copilot]\nclaude_command = 'claude'").unwrap();
    let key = "RECOG_COPILOT_CLAUDE_COMMAND";
    let (resolved, overridden) = with_environment(&file, &environ(&[(key, "/my commands/astra")])).unwrap();
    assert_eq!(resolved.copilot.claude_command, "/my commands/astra");
    assert_eq!(overridden, vec![key]);
}

#[test]
fn local_model_when_parsing_and_overlaying_then_only_supported_versions_are_accepted() {
    let key = "RECOG_ASR_MODEL";
    let file = parse("[asr]\nmodel = 'gigaam-v4'").unwrap();
    let (resolved, overridden) = with_environment(&file, &environ(&[(key, "gigaam-v3")])).unwrap();
    assert_eq!(parse("").unwrap().asr.model, AsrModel::V3);
    assert_eq!(file.asr.model, AsrModel::V4);
    assert_eq!(resolved.asr.model, AsrModel::V3);
    assert_eq!(overridden, vec![key]);
    assert!(parse("[asr]\nmodel = 'typo'").unwrap_err().contains("asr.model"));
    assert!(with_environment(&file, &environ(&[(key, "typo")])).unwrap_err().contains(key));
}

#[test]
fn ai_models_when_parsing_and_overlaying_then_file_default_and_variable_apply() {
    // given
    let config = parse("[ai]\nclaude_model = \"file-claude\"\ncodex_model = \"file-codex\"\n").unwrap();
    // when
    let (resolved, overridden) =
        with_environment(&config, &environ(&[("CLAUDE_MODEL", "env-claude"), ("CODEX_MODEL", "")])).unwrap();
    // then
    assert_eq!(InstallConfig::default().ai, AiSettings { claude_model: String::new(), codex_model: String::new() });
    assert_eq!((resolved.ai.claude_model.as_str(), resolved.ai.codex_model.as_str()), ("env-claude", "file-codex"));
    assert_eq!(overridden, vec!["CLAUDE_MODEL"]);
    assert!(parse("[ai]\nclaude_model = 5\n").unwrap_err().contains("ai.claude_model has the wrong type"));
}

#[test]
fn install_runtime_when_parsing_and_overlaying_then_file_default_and_variable_apply() {
    // given
    let config = parse("[install]\nruntime = \"rust\"\n").unwrap();
    // when
    let (resolved, overridden) = with_environment(&config, &environ(&[("RECOG_INSTALL_RUNTIME", "python")])).unwrap();
    // then
    assert_eq!(InstallConfig::default().install.runtime, "rust");
    assert_eq!(config.install.runtime, "rust");
    assert_eq!(resolved.install.runtime, "python");
    assert_eq!(overridden, vec!["RECOG_INSTALL_RUNTIME"]);
    assert!(parse("[install]\nruntime = \"rust\"\nvenv = false\n").unwrap_err().contains("[install]"));
}

#[test]
fn environment_when_overlaid_then_it_wins_and_conflicts_with_the_file_are_named() {
    // given
    let config = parse("[asr]\nbackend = \"remote\"\nremote_url = \"https://a\"\nremote_timeout_s = 20\n").unwrap();
    let environ = environ(&[
        ("RECOG_ASR_BACKEND", "local"),
        ("RECOG_ASR_REMOTE_URL", " https://a "),
        ("RECOG_ASR_REMOTE_MODEL", "big"),
        ("RECOG_ZOOM_APP", "yes"),
        ("RECOG_EXTRA_WS_ORIGINS", " https://a.test , ,https://b.test"),
        ("RECOG_TORCH_THREADS", ""),
    ]);
    // when
    let (resolved, overridden) = with_environment(&config, &environ).unwrap();
    // then
    assert_eq!(resolved.asr.backend, "local");
    assert_eq!(resolved.asr.remote_url, "https://a");
    assert_eq!(resolved.asr.remote_model, "big");
    assert!((resolved.asr.remote_timeout_s - 20.0).abs() < f64::EPSILON);
    assert_eq!(resolved.asr.torch_threads, None);
    assert!(resolved.live.zoom_app);
    assert_eq!(resolved.web.extra_ws_origins, vec!["https://a.test", "https://b.test"]);
    // The same value as the file is no conflict; a variable the file left unset neither.
    assert_eq!(overridden, vec!["RECOG_ASR_BACKEND"]);
    assert_eq!(config.asr.backend, "remote");
}

#[test]
fn malformed_environment_value_when_overlaid_then_rejected_by_name() {
    for (variable, raw, message) in [
        (
            "RECOG_ZOOM_APP",
            "maybe",
            "RECOG_ZOOM_APP: RECOG_ZOOM_APP='maybe' is not one of 1/0, true/false, yes/no, on/off",
        ),
        ("RECOG_TORCH_THREADS", "many", "RECOG_TORCH_THREADS: invalid literal for int() with base 10: 'many'"),
        ("RECOG_TORCH_THREADS", "0", "RECOG_TORCH_THREADS: RECOG_TORCH_THREADS must be a positive integer"),
        ("RECOG_ASR_REMOTE_TIMEOUT_S", "soon", "RECOG_ASR_REMOTE_TIMEOUT_S: could not convert string to float: 'soon'"),
    ] {
        // given / when
        let error = with_environment(&InstallConfig::default(), &environ(&[(variable, raw)])).unwrap_err();
        // then
        assert_eq!(error, message);
    }
}

#[test]
fn invalid_config_when_parsing_then_rejected() {
    for text in [
        "[other]\n",
        "[conferences]\nother = []\n",
        "[conferences]\njitsi = \"https://meet.example.org\"\n",
        "[conferences]\njitsi = [false]\n",
        "[conferences]\njitsi = [\"http://meet.example.org\"]\n",
        "[conferences]\nmatrix = [\"https://element.example.org:443\"]\n",
        "[conferences]\nmatrix = [\"https://MEET.example.org\"]\n",
        "[conferences]\nmatrix = [\"https://127.1\"]\n",
        "[conferences]\njitsi = [\"https://app.zoom.us\"]\n",
        "[conferences]\njitsi = [\"https://same.example.org\"]\nmatrix = [\"https://same.example.org\"]\n",
        "[sources.aliases]\nktalk = \"matrix\"\n",
        "[sources.labels]\nimporter = \"\"\n",
        "[asr]\nremote_timeout_s = true\n",
        "[asr]\ncircuit_fails = 3.5\n",
        "[asr]\ntorch_threads = 0\n",
        "[live]\nzoom_app = \"1\"\n",
        "[web]\nextra_ws_origins = [1]\n",
    ] {
        assert!(parse(text).is_err(), "{text}");
    }
}

#[test]
fn canonical_hostnames_and_ipv4_when_parsing_then_accepted_as_written() {
    // given / when
    let config = parse(
        "[conferences]\njitsi = [\"https://evilzoom.us\", \"https://evilktalk.ru\", \"https://meet-1.xn--e1afmkfd.xn--p1ai\", \"https://127.0.0.1\"]\n",
    )
    .unwrap();
    // then
    assert_eq!(config.jitsi.len(), 4);
    assert_eq!(config.jitsi[3], "https://127.0.0.1");
}

#[test]
fn shipped_example_when_every_setting_is_uncommented_then_it_parses_and_covers_all() {
    // given
    let example =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../deploy/config.example.toml"))
            .unwrap();
    let uncommented: Vec<&str> =
        example
            .lines()
            .map(|line| {
                if line.starts_with("# ") && line.contains(" = ") && !line.contains("RECOG") {
                    &line[2..]
                } else {
                    line
                }
            })
            .collect();
    // when
    let config = parse(&uncommented.join("\n")).unwrap();
    // then
    let all: BTreeSet<String> = all_settings().map(|s| s.env.to_owned()).collect();
    assert_eq!(config.from_file, all);
    assert!(!config.jitsi.is_empty() && !config.matrix.is_empty());
    assert!(!config.source_aliases.is_empty() && !config.source_labels.is_empty());
}

#[test]
fn env_file_when_loaded_then_unset_variables_are_filled_without_overriding() {
    // given
    let dir = tempfile::tempdir().unwrap();
    let env_file = dir.path().join(".env");
    std::fs::write(
        &env_file,
        "# comment\n\nRECOG_TEST_PLAIN=one\nRECOG_TEST_QUOTED=\"two words\"\nRECOG_TEST_SINGLE='three'\n\
         RECOG_TEST_KEPT=from-file\nnot a setting\n=orphan\n",
    )
    .unwrap();
    let mut environ = environ(&[("RECOG_TEST_KEPT", "from-process")]);
    // when
    load_dotenv(&env_file, &mut environ);
    load_dotenv(&dir.path().join("absent.env"), &mut environ);
    // then
    assert_eq!(
        environ,
        self::environ(&[
            ("RECOG_TEST_KEPT", "from-process"),
            ("RECOG_TEST_PLAIN", "one"),
            ("RECOG_TEST_QUOTED", "two words"),
            ("RECOG_TEST_SINGLE", "three"),
        ])
    );
}

#[test]
fn a_file_value_the_environment_changes_when_loading_then_a_notice_names_both() {
    // given
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.toml");
    std::fs::write(&path, "[live]\ndedup_max_gap_s = 3.5\n[asr]\nremote_model = \"big\"\n").unwrap();
    let mut environ = environ(&[
        ("RECOG_CONFIG_FILE", path.to_str().unwrap()),
        ("RECOG_CONFERENCE_HOSTS_FILE", "/nonexistent/conference-hosts.json"),
        ("RECOG_ASR_REMOTE_MODEL", "small"),
    ]);
    let mut warnings = Vec::new();
    // when
    let config = load(dir.path(), &mut environ, &mut |w| warnings.push(w)).unwrap();
    // then
    assert!((config.live.dedup_max_gap_s - 3.5).abs() < f64::EPSILON);
    assert_eq!(config.asr.remote_model, "small");
    assert_eq!(
        warnings,
        vec![
            "recog: RECOG_ASR_REMOTE_MODEL from the environment or .env overrides [asr] remote_model of config.toml; keep only one of them"
        ]
    );
}

#[test]
fn a_setting_the_env_file_does_not_set_when_loading_then_its_line_there_is_ignored_and_named() {
    // given: a value that would stop startup anywhere else
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(".env"), "RECOG_COPILOT_CLAUDE_UNRESTRICTED=yes please\nRECOG_COPILOT_GRACE_S=7\n")
        .unwrap();
    let files = [
        ("RECOG_CONFIG_FILE", "/nonexistent/recog/config.toml"),
        ("RECOG_CONFERENCE_HOSTS_FILE", "/nonexistent/conference-hosts.json"),
    ];
    let mut from_file = environ(&files);
    let mut own = environ(&files);
    own.insert("RECOG_COPILOT_CLAUDE_UNRESTRICTED".to_owned(), "1".to_owned());
    let (mut ignored, mut kept) = (Vec::new(), Vec::new());
    // when
    let through_env_file = load(dir.path(), &mut from_file, &mut |w| ignored.push(w)).unwrap();
    let through_own_environment = load(dir.path(), &mut own, &mut |w| kept.push(w)).unwrap();
    // then: the line is dropped with a notice, the rest of the file applies
    assert!(!through_env_file.copilot.claude_unrestricted);
    assert!((through_env_file.copilot.grace_s - 7.0).abs() < f64::EPSILON);
    assert!(!from_file.contains_key("RECOG_COPILOT_CLAUDE_UNRESTRICTED"));
    assert_eq!(
        ignored,
        vec![
            "recog: RECOG_COPILOT_CLAUDE_UNRESTRICTED in .env is ignored; set [copilot] claude_unrestricted in \
             config.toml or in the service's environment"
        ]
    );
    // and the process's own value stands, with nothing to say
    assert!(through_own_environment.copilot.claude_unrestricted);
    assert_eq!(kept, Vec::<String>::new());
}

#[test]
fn a_positive_integer_in_the_environment_when_overlaid_then_it_replaces_the_default() {
    // given
    let environ = environ(&[("RECOG_TORCH_THREADS", " 4 "), ("RECOG_ASR_CIRCUIT_FAILS", "+7")]);
    // when
    let (config, overridden) = with_environment(&InstallConfig::default(), &environ).unwrap();
    // then
    assert_eq!(config.get("asr", "torch_threads"), SettingValue::Integer(Some(4)));
    assert_eq!(config.get("asr", "circuit_fails"), SettingValue::Integer(Some(7)));
    assert!(overridden.is_empty());
}

#[test]
fn a_config_file_that_cannot_be_read_or_decoded_when_loading_then_the_os_error_or_the_path_and_reason() {
    // given
    let dir = tempfile::tempdir().unwrap();
    let (path, legacy) = (dir.path().join("config.toml"), dir.path().join("hosts.json"));
    std::fs::create_dir(&path).unwrap();
    // when / then: a directory is the OSError Python lets escape, without the path in front
    let error = load_install_config(&path, &legacy, &mut quiet()).unwrap_err();
    assert_eq!(error, format!("[Errno 21] Is a directory: '{}'", path.display()));
    std::fs::remove_dir(&path).unwrap();
    std::fs::write(&path, b"\xff").unwrap();
    assert_eq!(
        load_install_config(&path, &legacy, &mut quiet()).unwrap_err(),
        format!("{}: 'utf-8' codec can't decode byte 0xff in position 0: invalid start byte", path.display())
    );
    std::fs::remove_file(&path).unwrap();
    std::fs::write(&legacy, b"\xfe").unwrap();
    assert_eq!(
        load_install_config(&path, &legacy, &mut quiet()).unwrap_err(),
        format!("{}: 'utf-8' codec can't decode byte 0xfe in position 0: invalid start byte", legacy.display())
    );
    std::fs::write(&legacy, "[").unwrap();
    assert_eq!(
        load_install_config(&path, &legacy, &mut quiet()).unwrap_err(),
        format!("{}: Expecting value: line 1 column 2 (char 1)", legacy.display())
    );
    std::fs::write(&legacy, r#"{"other": 1}"#).unwrap();
    assert_eq!(
        load_install_config(&path, &legacy, &mut quiet()).unwrap_err(),
        format!("{}: Conference hosts must be a table with only jitsi, matrix, source_aliases", legacy.display())
    );
}

#[test]
fn a_legacy_json_document_when_converted_then_each_json_type_has_its_toml_counterpart() {
    // given
    let json = pyjson::loads(r#"[null, true, 7, 1.5, "s", {"k": []}]"#).unwrap();
    // when / then
    assert_eq!(
        Doc::from(json),
        Doc::Array(vec![
            Doc::Null,
            Doc::Bool(true),
            Doc::Int(7),
            Doc::Float(1.5),
            Doc::Str("s".into()),
            Doc::Table(vec![("k".into(), Doc::Array(Vec::new()))]),
        ])
    );
}
