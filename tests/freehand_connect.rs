use freedive::connect::{ConnectOutcome, HostKind::Freehand, connect, disconnect};
use serde_json::{Value, json};
use std::{env, fs, io, path::Path, process::Command};

const BIN: &str = env!("CARGO_BIN_EXE_freedive");

fn cli(home: &Path, verb: &str, profile: Option<&Path>) -> Command {
    let mut cmd = Command::new(BIN);
    cmd.current_dir(home)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env_remove("FREEHAND_HOME")
        .args([verb, "freehand", "--json"]);
    if let Some(dir) = profile {
        cmd.env("FREEHAND_HOME", dir);
    }
    cmd
}

fn expect(cmd: &mut Command, outcome: &str) {
    let out = cmd.output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let result: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(result, outcome);
}

fn read(path: &Path) -> Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

#[test]
fn custom_profile_registers_stdio_and_preserves_other_settings() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("Профиль Freehand");
    let file = profile.join("config.json");
    fs::create_dir(&profile).unwrap();
    let original = json!({
        "active_connection": "local",
        "connections": {"local": {"model": "example"}},
        "mcp_servers": {"another": {"url": "https://example.invalid/mcp"}},
        "mcpServers": {"freedive": {"command": "unrelated"}}
    });
    fs::write(&file, original.to_string()).unwrap();
    let run = |verb, outcome| expect(&mut cli(dir.path(), verb, Some(&profile)), outcome);
    run("connect", "added");
    let mut expected = original.clone();
    let command = read(&file)["mcp_servers"]["freedive"]["command"].clone();
    let path = Path::new(command.as_str().unwrap());
    assert!(path.is_absolute());
    assert_eq!(path.canonicalize().unwrap(), fs::canonicalize(BIN).unwrap());
    expected["mcp_servers"]["freedive"] =
        json!({"command": command, "args": ["mcp", "--resident"]});
    assert_eq!(read(&file), expected);
    let saved = fs::read(&file).unwrap();
    run("connect", "already_connected");
    assert_eq!(fs::read(&file).unwrap(), saved);
    run("disconnect", "removed");
    assert_eq!(read(&file), original);
    run("disconnect", "already_disconnected");
    assert_eq!(read(&file), original);
    assert!(!dir.path().join(".freehand").exists());
}

#[test]
fn blank_or_missing_profile_uses_the_private_default_config() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join(".freehand");
    let file = profile.join("config.json");
    expect(
        &mut cli(dir.path(), "disconnect", None),
        "already_disconnected",
    );
    assert!(!profile.exists());
    expect(
        &mut cli(dir.path(), "connect", Some(Path::new("  "))),
        "added",
    );
    assert_eq!(
        read(&file)["mcp_servers"]["freedive"]["args"],
        json!(["mcp", "--resident"])
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&profile), 0o700);
        assert_eq!(mode(&file), 0o600);
    }
    expect(&mut cli(dir.path(), "disconnect", None), "removed");
    assert_eq!(read(&file), json!({}));
}

#[test]
fn host_config_wins_and_relative_profile_matches_freehand() {
    let dir = tempfile::tempdir().unwrap();
    let relative = Path::new("profiles/local");
    let profile = dir.path().join(relative);
    let explicit = dir.path().join("custom.json");
    let run = |verb| cli(dir.path(), verb, Some(relative));
    expect(run("connect").arg("--host-config").arg(&explicit), "added");
    assert!(explicit.is_file());
    assert!(!profile.exists());
    expect(
        run("disconnect").arg("--host-config").arg(&explicit),
        "removed",
    );
    expect(&mut run("connect"), "added");
    assert!(profile.join("config.json").is_file());
    assert!(!dir.path().join(".freehand").exists());
}

#[test]
fn conflicting_server_is_neither_overwritten_nor_removed() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.json");
    let exe = env::current_exe().unwrap();
    let wrapper = dir.path().join(exe.file_name().unwrap());
    let similar = format!("{}{}", exe.display(), std::path::MAIN_SEPARATOR);
    for custom in [
        json!({"url": "https://example.invalid/mcp"}),
        json!({"command": wrapper, "args": ["mcp", "--resident"]}),
        json!({"command": similar, "args": ["mcp", "--resident"]}),
        json!({"command": exe, "args": ["mcp"]}),
        json!({"command": "freedive", "args": ["mcp"]}),
        json!({"command": exe, "args": ["mcp", "--headless"]}),
        json!({"command": exe, "args": ["mcp", "--resident"], "env": {"CUSTOM": "1"}}),
    ] {
        let raw = json!({"mcp_servers": {"freedive": custom}}).to_string();
        fs::write(&file, &raw).unwrap();
        let err = connect(Freehand, &exe, Some(&file)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(
            disconnect(Freehand, Some(&file)).unwrap(),
            ConnectOutcome::AlreadyDisconnected
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), raw);
    }
}

#[test]
fn malformed_freehand_settings_are_never_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.json");
    for raw in ["{", "[]", r#"{"mcp_servers":[]}"#, "\u{feff}{}"] {
        fs::write(&file, raw).unwrap();
        assert!(connect(Freehand, &env::current_exe().unwrap(), Some(&file)).is_err());
        assert!(disconnect(Freehand, Some(&file)).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), raw);
    }
}

#[cfg(unix)]
#[test]
fn symbolic_link_and_its_target_are_left_intact() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("config.json");
    let target = dir.path().join("custom.json");
    fs::write(&target, "{}").unwrap();
    std::os::unix::fs::symlink(&target, &file).unwrap();
    assert!(connect(Freehand, &env::current_exe().unwrap(), Some(&file)).is_err());
    assert!(file.is_symlink());
    assert_eq!(fs::read_to_string(&target).unwrap(), "{}");
}

#[test]
fn check_does_not_create_or_modify_a_profile() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(".freehand/config.json");
    let check = || {
        let out = cli(dir.path(), "connect", None)
            .arg("--check")
            .output()
            .unwrap();
        assert!(out.status.success());
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    assert_eq!(check(), json!({"registered":false}));
    assert!(!path.exists());
    expect(&mut cli(dir.path(), "connect", None), "added");
    let registered = fs::read(&path).unwrap();
    assert_eq!(check(), json!({"registered":true}));
    assert_eq!(fs::read(&path).unwrap(), registered);
}

#[test]
#[cfg(unix)]
fn resident_discovery_is_offline_and_never_starts_an_owner() {
    use std::io::Write;
    use std::process::Stdio;
    let home = tempfile::tempdir().unwrap();
    let mut child = Command::new(BIN)
        .env("HOME", home.path())
        .env("USERPROFILE", home.path())
        .args(["mcp", "--resident"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for msg in [
        json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"session_status","arguments":{}}}),
    ] {
        writeln!(stdin, "{msg}").unwrap();
    }
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let replies = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .collect::<Vec<_>>();
    assert!(
        replies[0]["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "desktop_observe")
    );
    assert!(
        replies[1]["error"]["message"]
            .as_str()
            .unwrap()
            .contains("freedive daemon start")
    );
    assert!(
        !home
            .path()
            .join(".config/freedive/run/freedive.sock")
            .exists()
    );
}
