use std::{fs, os::unix::fs::PermissionsExt, process::Command};

use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::UnixListener,
};
use uuid::Uuid;

#[test]
fn reports_missing_daemon_socket_with_startup_hint() {
    let state = std::env::temp_dir().join(format!("roost-missing-{}", Uuid::new_v4()));
    let output = Command::new(env!("CARGO_BIN_EXE_roost"))
        .arg("--state-dir")
        .arg(&state)
        .args(["provider", "list"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains(&*state.join("roost.sock").to_string_lossy()));
    assert!(error.contains("Start roost-daemon"));
    assert!(error.contains("pass the same directory"));
}

#[cfg(feature = "m6-disposable-controller")]
#[test]
fn login_mutation_commands_stay_disabled_with_the_legacy_test_opt_in() {
    for (command, confirmation) in [
        ("enable-login", "--confirm-login"),
        ("disable-login", "--confirm-disable"),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_roost"))
            .env("ROOST_M6_TEST_LOGIN", "1")
            .args([
                "service",
                "disposable",
                command,
                "/tmp/nonexistent-test.app",
                "/tmp/nonexistent-test-state",
                confirmation,
            ])
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(
            String::from_utf8(output.stderr)
                .unwrap()
                .contains("deferred to a separately reviewed isolated native slice")
        );
    }
}

async fn fake_daemon(state: &std::path::Path, capabilities: &[&str], expect_get: bool) -> Value {
    let socket = state.join("roost.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).unwrap();
    let (stream, _) = listener.accept().await.unwrap();
    let mut stream = BufReader::new(stream);
    let mut frame = String::new();
    stream.read_line(&mut frame).await.unwrap();
    let handshake: Value = serde_json::from_str(&frame).unwrap();
    assert_eq!(handshake["method"], "daemon.hello");
    let reply = json!({
        "jsonrpc":"2.0",
        "id":handshake["id"],
        "result":{"protocol_version":1,"capabilities":capabilities},
    });
    stream
        .get_mut()
        .write_all(format!("{reply}\n").as_bytes())
        .await
        .unwrap();

    frame.clear();
    let count = stream.read_line(&mut frame).await.unwrap();
    if !expect_get {
        assert_eq!(count, 0, "older daemon must not receive event.get");
        return Value::Null;
    }
    assert_ne!(count, 0);
    let request: Value = serde_json::from_str(&frame).unwrap();
    assert_eq!(request["method"], "event.get");
    let expected_lineage = "a".repeat(32);
    assert_eq!(
        request["params"]["lineage"].as_str(),
        Some(expected_lineage.as_str())
    );
    let id = request["params"]["id"].clone();
    let response = json!({
        "jsonrpc":"2.0",
        "id":request["id"],
        "result":{
            "event":{
                "id":id,
                "sequence":"1",
                "project_id":Uuid::nil(),
                "profile_id":Uuid::nil(),
                "process_kind":"worker",
                "slot":0,
                "kind":"process_crash",
                "at":1,
                "crash_id":null
            },
            "display":{"project_name":null,"profile_name":null}
        }
    });
    stream
        .get_mut()
        .write_all(format!("{response}\n").as_bytes())
        .await
        .unwrap();
    response["result"].clone()
}

#[tokio::test]
async fn event_get_cli_uses_typed_ipc_request_and_prints_typed_projection() {
    let state = std::path::Path::new("/tmp").join(format!("rce-{}", Uuid::new_v4()));
    fs::create_dir(&state).unwrap();
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
    let event_id = Uuid::new_v4();
    let server = tokio::spawn({
        let state = state.clone();
        async move { fake_daemon(&state, &["event.get"], true).await }
    });
    let command_state = state.clone();
    let command = tokio::task::spawn_blocking(move || {
        Command::new(env!("CARGO_BIN_EXE_roost"))
            .arg("--state-dir")
            .arg(&command_state)
            .args(["event", "get"])
            .arg(event_id.to_string())
            .arg("--lineage")
            .arg("a".repeat(32))
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    let expected = server.await.unwrap();
    assert!(
        command.status.success(),
        "{}",
        String::from_utf8_lossy(&command.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&command.stdout).unwrap(),
        expected
    );
    fs::remove_dir_all(state).unwrap();
}

#[tokio::test]
async fn event_get_cli_explains_older_daemon_without_sending_method() {
    let state = std::path::Path::new("/tmp").join(format!("rco-{}", Uuid::new_v4()));
    fs::create_dir(&state).unwrap();
    fs::set_permissions(&state, fs::Permissions::from_mode(0o700)).unwrap();
    let server = tokio::spawn({
        let state = state.clone();
        async move { fake_daemon(&state, &["event.history"], false).await }
    });
    let command_state = state.clone();
    let command = tokio::task::spawn_blocking(move || {
        Command::new(env!("CARGO_BIN_EXE_roost"))
            .arg("--state-dir")
            .arg(&command_state)
            .args(["event", "get"])
            .arg(Uuid::new_v4().to_string())
            .arg("--lineage")
            .arg("a".repeat(32))
            .output()
            .unwrap()
    })
    .await
    .unwrap();
    server.await.unwrap();
    assert!(!command.status.success());
    assert!(String::from_utf8_lossy(&command.stderr).contains("daemon does not support event.get"));
    fs::remove_dir_all(state).unwrap();
}
