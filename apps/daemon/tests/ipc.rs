use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

struct Daemon(Child);
impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn status_and_single_instance() {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let runtime = std::env::temp_dir().join(format!("loveme-test-{}-{unique}", std::process::id()));
    fs::create_dir(&runtime).unwrap();
    fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
    let mut daemon = Daemon(
        Command::new(env!("CARGO_BIN_EXE_lovemed"))
            .env("XDG_RUNTIME_DIR", &runtime)
            .env("XDG_DATA_HOME", runtime.join("data"))
            .env("LOVEME_PROVIDER", "mock")
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let socket = runtime.join("loveme/daemon.sock");
    for _ in 0..100 {
        if socket.exists() {
            break;
        }
        if let Some(status) = daemon.0.try_wait().unwrap() {
            panic!("daemon exited: {status}");
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(runtime.join("data/loveme/loveme.sqlite3").is_file());
    let mut stream = UnixStream::connect(&socket).unwrap();
    stream
        .write_all(b"{\"v\":1,\"id\":\"test\",\"method\":\"status.get\"}\n")
        .unwrap();
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).unwrap();
    let response: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(response["id"], "test");
    assert_eq!(response["result"]["status"], "running");
    assert_eq!(response["result"]["provider"], "mock");
    let second = Command::new(env!("CARGO_BIN_EXE_lovemed"))
        .env("XDG_RUNTIME_DIR", &runtime)
        .env("XDG_DATA_HOME", runtime.join("data"))
        .env("LOVEME_PROVIDER", "mock")
        .output()
        .unwrap();
    assert!(!second.status.success());
    assert!(String::from_utf8_lossy(&second.stderr).contains("daemon already running"));
    let mut stream = UnixStream::connect(&socket).unwrap();
    stream.write_all(b"invalid json\n").unwrap();
    let mut line = String::new();
    let mut reader = BufReader::new(stream);
    reader.read_line(&mut line).unwrap();
    let response: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(response["error"]["code"], "INVALID_ARGUMENT");
    reader.get_mut().write_all(b"{\"v\":1,\"id\":\"create-task\",\"method\":\"tasks.create\",\"params\":{\"title\":\"Review dataset\",\"notes\":\"Tomorrow\"}}\n").unwrap();
    line.clear();
    reader.read_line(&mut line).unwrap();
    let response: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(response["result"]["status"], "pending");
    let task_id = response["result"]["id"].as_str().unwrap().to_owned();
    reader.get_mut().write_all(b"{\"v\":1,\"id\":\"list-pending\",\"method\":\"tasks.list\",\"params\":{\"status\":\"pending\"}}\n").unwrap();
    line.clear();
    reader.read_line(&mut line).unwrap();
    let response: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(response["result"]["tasks"].as_array().unwrap().len(), 1);
    assert_eq!(response["result"]["tasks"][0]["id"], task_id);
    assert_eq!(response["result"]["tasks"][0]["notes"], "Tomorrow");
    reader.get_mut().write_all(b"{\"v\":1,\"id\":\"send\",\"method\":\"chat.send\",\"params\":{\"conversation_id\":\"test-chat\",\"text\":\"hello\"}}\n").unwrap();
    line.clear();
    reader.read_line(&mut line).unwrap();
    let response: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(response["result"]["text"], "I'm here. ♡");
    reader.get_mut().write_all(b"{\"v\":1,\"id\":\"send\",\"method\":\"chat.send\",\"params\":{\"conversation_id\":\"test-chat\",\"text\":\"hello\"}}\n").unwrap();
    line.clear();
    reader.read_line(&mut line).unwrap();
    let response: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(response["result"]["text"], "I'm here. ♡");
    reader.get_mut().write_all(b"{\"v\":1,\"id\":\"send\",\"method\":\"chat.send\",\"params\":{\"conversation_id\":\"test-chat\",\"text\":\"different\"}}\n").unwrap();
    line.clear();
    reader.read_line(&mut line).unwrap();
    let response: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(response["error"]["code"], "CONFLICT");
    for index in 0..26 {
        let request = serde_json::json!({"v":1,"id":format!("page-{index}"),"method":"chat.send","params":{"conversation_id":"pages","text":format!("message {index}")}});
        writeln!(reader.get_mut(), "{request}").unwrap();
        line.clear();
        reader.read_line(&mut line).unwrap();
        let response: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert!(response.get("error").is_none(), "{response}");
    }
    reader.get_mut().write_all(b"{\"v\":1,\"id\":\"first-page\",\"method\":\"chat.history\",\"params\":{\"conversation_id\":\"pages\"}}\n").unwrap();
    line.clear();
    reader.read_line(&mut line).unwrap();
    let response: serde_json::Value = serde_json::from_str(&line).unwrap();
    let first_page = &response["result"];
    assert_eq!(first_page["messages"].as_array().unwrap().len(), 50);
    assert_eq!(first_page["messages"][0]["content"], "message 0");
    let cursor = first_page["next_cursor"].as_i64().unwrap();
    let request = serde_json::json!({"v":1,"id":"second-page","method":"chat.history","params":{"conversation_id":"pages","after":cursor}});
    writeln!(reader.get_mut(), "{request}").unwrap();
    line.clear();
    reader.read_line(&mut line).unwrap();
    let response: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(response["result"]["messages"].as_array().unwrap().len(), 2);
    assert_eq!(response["result"]["messages"][0]["content"], "message 25");
    assert!(response["result"]["next_cursor"].is_null());
    reader.get_mut().write_all(b"{\"v\":1,\"id\":\"bad-chat\",\"method\":\"chat.send\",\"params\":{\"conversation_id\":\"test-chat\",\"text\":\"\"}}\n").unwrap();
    line.clear();
    reader.read_line(&mut line).unwrap();
    let response: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(response["error"]["code"], "INVALID_ARGUMENT");
    let mut idle_client = UnixStream::connect(&socket).unwrap();
    idle_client
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    reader
        .get_mut()
        .write_all(
            b"{\"v\":1,\"id\":\"bad\",\"method\":\"status.get\",\"params\":{\"extra\":true}}\n",
        )
        .unwrap();
    line.clear();
    reader.read_line(&mut line).unwrap();
    let response: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(response["error"]["code"], "INVALID_ARGUMENT");
    reader
        .get_mut()
        .write_all(b"{\"v\":1,\"id\":\"stop\",\"method\":\"daemon.shutdown\"}\n")
        .unwrap();
    line.clear();
    reader.read_line(&mut line).unwrap();
    let response: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(response["result"]["status"], "stopping");
    assert!(daemon.0.wait().unwrap().success());
    let mut byte = [0u8; 1];
    match idle_client.read(&mut byte) {
        Ok(0) => (),
        Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => (),
        other => panic!("idle connection was not closed: {other:?}"),
    }
    assert!(!socket.exists());
    drop(daemon);
    let mut restarted = Daemon(
        Command::new(env!("CARGO_BIN_EXE_lovemed"))
            .env("XDG_RUNTIME_DIR", &runtime)
            .env("XDG_DATA_HOME", runtime.join("data"))
            .env("LOVEME_PROVIDER", "mock")
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    for _ in 0..100 {
        if socket.exists() {
            break;
        }
        if let Some(status) = restarted.0.try_wait().unwrap() {
            panic!("restarted daemon exited: {status}");
        }
        thread::sleep(Duration::from_millis(10));
    }
    let stream = UnixStream::connect(&socket).unwrap();
    let mut line = String::new();
    let mut reader = BufReader::new(stream);
    reader.get_mut().write_all(b"{\"v\":1,\"id\":\"send\",\"method\":\"chat.send\",\"params\":{\"conversation_id\":\"test-chat\",\"text\":\"hello\"}}\n").unwrap();
    reader.read_line(&mut line).unwrap();
    let response: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(response["result"]["text"], "I'm here. ♡");
    reader.get_mut().write_all(b"{\"v\":1,\"id\":\"send\",\"method\":\"chat.send\",\"params\":{\"conversation_id\":\"test-chat\",\"text\":\"different\"}}\n").unwrap();
    line.clear();
    reader.read_line(&mut line).unwrap();
    let response: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(response["error"]["code"], "CONFLICT");
    reader.get_mut().write_all(b"{\"v\":1,\"id\":\"history\",\"method\":\"chat.history\",\"params\":{\"conversation_id\":\"test-chat\"}}\n").unwrap();
    line.clear();
    reader.read_line(&mut line).unwrap();
    let response: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(
        response["result"]["messages"],
        serde_json::json!([{"role":"user", "content":"hello"}, {"role":"assistant", "content":"I'm here. ♡"}])
    );
    reader.get_mut().write_all(b"{\"v\":1,\"id\":\"list-after-restart\",\"method\":\"tasks.list\",\"params\":{\"status\":\"pending\"}}\n").unwrap();
    line.clear();
    reader.read_line(&mut line).unwrap();
    let response: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(response["result"]["tasks"].as_array().unwrap().len(), 1);
    assert_eq!(response["result"]["tasks"][0]["id"], task_id);
    let complete = serde_json::json!({"v":1,"id":"complete-task","method":"tasks.complete","params":{"id":task_id}});
    writeln!(reader.get_mut(), "{complete}").unwrap();
    line.clear();
    reader.read_line(&mut line).unwrap();
    let response: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(response["result"]["status"], "completed");
    reader.get_mut().write_all(b"{\"v\":1,\"id\":\"list-completed\",\"method\":\"tasks.list\",\"params\":{\"status\":\"completed\"}}\n").unwrap();
    line.clear();
    reader.read_line(&mut line).unwrap();
    let response: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(response["result"]["tasks"].as_array().unwrap().len(), 1);
    assert_eq!(response["result"]["tasks"][0]["id"], task_id);
    reader
        .get_mut()
        .write_all(b"{\"v\":1,\"id\":\"stop\",\"method\":\"daemon.shutdown\"}\n")
        .unwrap();
    line.clear();
    reader.read_line(&mut line).unwrap();
    assert!(restarted.0.wait().unwrap().success());
    drop(restarted);
    fs::remove_dir_all(runtime).unwrap();
}

#[test]
fn reminder_survives_restart_and_retries_failed_notification() {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "loveme-reminder-test-{}-{unique}",
        std::process::id()
    ));
    let runtime = root.join("runtime");
    let bin = root.join("bin");
    let attempts = root.join("attempts");
    let delivered = root.join("delivered");
    let allow = root.join("allow");
    fs::create_dir_all(&runtime).unwrap();
    fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
    fs::create_dir(&bin).unwrap();
    let notifier = bin.join("notify-send");
    fs::write(&notifier, "#!/bin/sh\nprintf 'attempt\\n' >> \"$LOVEME_TEST_ATTEMPTS\"\n[ -f \"$LOVEME_TEST_ALLOW\" ] || exit 1\nprintf '%s\\n' \"$3\" >> \"$LOVEME_TEST_DELIVERED\"\n").unwrap();
    fs::set_permissions(&notifier, fs::Permissions::from_mode(0o700)).unwrap();
    let socket = runtime.join("loveme/daemon.sock");
    let start = || {
        let mut daemon = Daemon(
            Command::new(env!("CARGO_BIN_EXE_lovemed"))
                .env("XDG_RUNTIME_DIR", &runtime)
                .env("XDG_DATA_HOME", root.join("data"))
                .env("PATH", &bin)
                .env("LOVEME_TEST_ATTEMPTS", &attempts)
                .env("LOVEME_TEST_ALLOW", &allow)
                .env("LOVEME_TEST_DELIVERED", &delivered)
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        for _ in 0..200 {
            if socket.exists() {
                return daemon;
            }
            if let Some(status) = daemon.0.try_wait().unwrap() {
                panic!("daemon exited: {status}");
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("daemon failed to create its socket");
    };
    let request = |method: &str, id: &str, params: serde_json::Value| {
        let mut stream = UnixStream::connect(&socket).unwrap();
        let value = serde_json::json!({"v": 1, "id": id, "method": method, "params": params});
        writeln!(stream, "{value}").unwrap();
        let mut response = String::new();
        BufReader::new(stream).read_line(&mut response).unwrap();
        let response: serde_json::Value = serde_json::from_str(&response).unwrap();
        assert!(response.get("error").is_none(), "{response}");
        response
    };
    let wait_for_file = |path: &std::path::Path| {
        for _ in 0..300 {
            if path.exists() {
                return;
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("timed out waiting for {}", path.display());
    };

    let mut daemon = start();
    let due = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 2;
    request(
        "reminders.create",
        "reminder",
        serde_json::json!({"title": "Take a break", "due_epoch": due}),
    );
    request("daemon.shutdown", "stop-1", serde_json::json!({}));
    assert!(daemon.0.wait().unwrap().success());
    drop(daemon);
    let remaining = due.saturating_sub(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    );
    thread::sleep(Duration::from_secs(remaining + 1));

    let mut daemon = start();
    wait_for_file(&attempts);
    let database = rusqlite::Connection::open(root.join("data/loveme/loveme.sqlite3")).unwrap();
    let mut failure_recorded = false;
    for _ in 0..300 {
        let attempts: i64 = database
            .query_row(
                "SELECT COALESCE(MAX(attempts), 0) FROM outbox WHERE status = 'pending'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        if attempts >= 1 {
            failure_recorded = true;
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(failure_recorded, "failed notification was not recorded");
    let retry: i64 = database
        .query_row(
            "SELECT unixepoch(next_attempt_at) FROM outbox WHERE status = 'pending'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    assert!(retry > now, "failed attempt must have a future retry time");
    // Advance the persisted retry deadline to exercise retry without a minute-long test.
    database
        .execute(
            "UPDATE outbox SET next_attempt_at = datetime(0, 'unixepoch') WHERE status = 'pending'",
            [],
        )
        .unwrap();
    drop(database);
    assert!(!delivered.exists());
    fs::write(&allow, b"ok").unwrap();
    let future = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 3600;
    request(
        "reminders.create",
        "wake",
        serde_json::json!({"title": "Future reminder", "due_epoch": future}),
    );
    wait_for_file(&delivered);
    assert_eq!(fs::read_to_string(&delivered).unwrap(), "Take a break\n");
    request("daemon.shutdown", "stop-2", serde_json::json!({}));
    assert!(daemon.0.wait().unwrap().success());
    drop(daemon);
    let mut daemon = start();
    thread::sleep(Duration::from_millis(200));
    assert_eq!(fs::read_to_string(&delivered).unwrap(), "Take a break\n");
    request("daemon.shutdown", "stop-3", serde_json::json!({}));
    assert!(daemon.0.wait().unwrap().success());
    drop(daemon);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn shutdown_interrupts_blocked_notification_and_keeps_it_pending() {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "loveme-blocked-notification-{}-{unique}",
        std::process::id()
    ));
    let runtime = root.join("runtime");
    let bin = root.join("bin");
    let started = root.join("started");
    fs::create_dir_all(&runtime).unwrap();
    fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
    fs::create_dir(&bin).unwrap();
    let notifier = bin.join("notify-send");
    fs::write(
        &notifier,
        "#!/bin/sh\nprintf started > \"$LOVEME_TEST_STARTED\"\nwhile :; do :; done\n",
    )
    .unwrap();
    fs::set_permissions(&notifier, fs::Permissions::from_mode(0o700)).unwrap();
    let mut daemon = Daemon(
        Command::new(env!("CARGO_BIN_EXE_lovemed"))
            .env("XDG_RUNTIME_DIR", &runtime)
            .env("XDG_DATA_HOME", root.join("data"))
            .env("PATH", &bin)
            .env("LOVEME_TEST_STARTED", &started)
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let socket = runtime.join("loveme/daemon.sock");
    for _ in 0..300 {
        if socket.exists() {
            break;
        }
        if let Some(status) = daemon.0.try_wait().unwrap() {
            panic!("daemon exited: {status}");
        }
        thread::sleep(Duration::from_millis(10));
    }
    let request = |value: serde_json::Value| {
        let mut stream = UnixStream::connect(&socket).unwrap();
        writeln!(stream, "{value}").unwrap();
        let mut response = String::new();
        BufReader::new(stream).read_line(&mut response).unwrap();
        let response: serde_json::Value = serde_json::from_str(&response).unwrap();
        assert!(response.get("error").is_none(), "{response}");
    };
    request(
        serde_json::json!({"v": 1, "id": "reminder", "method": "reminders.create", "params": {"title": "Break", "due_epoch": 1}}),
    );
    for _ in 0..300 {
        if started.exists() {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(started.exists(), "notification did not start");
    let start = std::time::Instant::now();
    request(serde_json::json!({"v": 1, "id": "stop", "method": "daemon.shutdown", "params": {}}));
    let mut exited = false;
    while start.elapsed() < Duration::from_secs(2) {
        if let Some(status) = daemon.0.try_wait().unwrap() {
            assert!(status.success());
            exited = true;
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(exited, "shutdown did not interrupt blocked notification");
    let database = rusqlite::Connection::open(root.join("data/loveme/loveme.sqlite3")).unwrap();
    let pending: i64 = database
        .query_row(
            "SELECT count(*) FROM outbox WHERE status = 'pending'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(pending, 1);
    drop(database);
    drop(daemon);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn notification_does_not_inherit_openrouter_key_in_any_provider_mode() {
    for provider in ["mock", "ovh", "openrouter"] {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("loveme-env-test-{}-{unique}", std::process::id()));
        let runtime = root.join("runtime");
        let bin = root.join("bin");
        let captured = root.join("captured");
        fs::create_dir_all(&runtime).unwrap();
        fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
        fs::create_dir(&bin).unwrap();
        let notifier = bin.join("notify-send");
        fs::write(
            &notifier,
            "#!/bin/sh\nprintf '%s' \"${OPENROUTER_API_KEY-unset}\" > \"$LOVEME_TEST_CAPTURE\"\n",
        )
        .unwrap();
        fs::set_permissions(&notifier, fs::Permissions::from_mode(0o700)).unwrap();
        let mut daemon = Daemon(
            Command::new(env!("CARGO_BIN_EXE_lovemed"))
                .env("XDG_RUNTIME_DIR", &runtime)
                .env("XDG_DATA_HOME", root.join("data"))
                .env("LOVEME_PROVIDER", provider)
                .env("OPENROUTER_API_KEY", "fake-test-credential")
                .env("LOVEME_TEST_CAPTURE", &captured)
                .env("PATH", &bin)
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let socket = runtime.join("loveme/daemon.sock");
        for _ in 0..300 {
            if socket.exists() {
                break;
            }
            if let Some(status) = daemon.0.try_wait().unwrap() {
                panic!("daemon exited: {status}");
            }
            thread::sleep(Duration::from_millis(10));
        }
        let request = |method: &str, id: &str, params: serde_json::Value| {
            let mut stream = UnixStream::connect(&socket).unwrap();
            writeln!(
                stream,
                "{}",
                serde_json::json!({"v":1,"id":id,"method":method,"params":params})
            )
            .unwrap();
            let mut line = String::new();
            BufReader::new(stream).read_line(&mut line).unwrap();
            let response: serde_json::Value = serde_json::from_str(&line).unwrap();
            assert!(response.get("error").is_none(), "{response}");
        };
        request(
            "reminders.create",
            "reminder",
            serde_json::json!({"title":"test", "due_epoch":1}),
        );
        for _ in 0..300 {
            if captured.exists() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            fs::read_to_string(&captured).unwrap(),
            "unset",
            "provider mode {provider}"
        );
        request("daemon.shutdown", "stop", serde_json::json!({}));
        assert!(daemon.0.wait().unwrap().success());
        drop(daemon);
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn provider_binding_prevents_chat_side_effects_after_provider_changes() {
    for provider in ["mock", "ovh"] {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "loveme-provider-ipc-{}-{unique}",
            std::process::id()
        ));
        let runtime = root.join("runtime");
        fs::create_dir_all(&runtime).unwrap();
        fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
        let mut daemon = Daemon(
            Command::new(env!("CARGO_BIN_EXE_lovemed"))
                .env("XDG_RUNTIME_DIR", &runtime)
                .env("XDG_DATA_HOME", root.join("data"))
                .env("LOVEME_PROVIDER", provider)
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        let socket = runtime.join("loveme/daemon.sock");
        for _ in 0..300 {
            if socket.exists() {
                break;
            }
            if let Some(status) = daemon.0.try_wait().unwrap() {
                panic!("daemon exited: {status}");
            }
            thread::sleep(Duration::from_millis(10));
        }
        let request = |method: &str, id: &str, params: serde_json::Value| {
            let mut stream = UnixStream::connect(&socket).unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            writeln!(
                stream,
                "{}",
                serde_json::json!({"v":1,"id":id,"method":method,"params":params})
            )
            .unwrap();
            let mut line = String::new();
            BufReader::new(stream).read_line(&mut line).unwrap();
            serde_json::from_str::<serde_json::Value>(&line).unwrap()
        };
        let unexpected = if provider == "mock" {
            "ovh"
        } else {
            "openrouter"
        };
        let params = serde_json::json!({"conversation_id":"c", "text":"must stay local", "expected_provider":unexpected});
        assert_eq!(
            request("chat.send", "mismatch", params.clone())["error"]["code"],
            "CONFLICT"
        );
        if provider == "ovh" {
            assert_eq!(
                request("chat.stream", "stream-mismatch", params)["error"]["code"],
                "CONFLICT"
            );
            assert_eq!(
                request(
                    "chat.cancel",
                    "cancel-unknown",
                    serde_json::json!({"turn_id":"stream-mismatch"})
                )["result"]["requested"],
                false
            );
            let missing = serde_json::json!({"conversation_id":"c", "text":"must stay local"});
            assert_eq!(
                request("chat.send", "missing", missing.clone())["error"]["code"],
                "INVALID_ARGUMENT"
            );
            assert_eq!(
                request("chat.stream", "stream-missing", missing)["error"]["code"],
                "INVALID_ARGUMENT"
            );
        }
        let database = rusqlite::Connection::open(root.join("data/loveme/loveme.sqlite3")).unwrap();
        let messages: i64 = database
            .query_row("SELECT count(*) FROM messages", [], |row| row.get(0))
            .unwrap();
        let turns: i64 = database
            .query_row("SELECT count(*) FROM turns", [], |row| row.get(0))
            .unwrap();
        assert_eq!((messages, turns), (0, 0));
        drop(database);
        if provider == "mock" {
            assert_eq!(
                request(
                    "chat.send",
                    "legacy",
                    serde_json::json!({"conversation_id":"c", "text":"hello"})
                )["result"]["text"],
                "I'm here. ♡"
            );
            assert_eq!(
                request(
                    "chat.send",
                    "explicit",
                    serde_json::json!({"conversation_id":"c", "text":"hello", "expected_provider":"mock"})
                )["result"]["text"],
                "I'm here. ♡"
            );
        }
        request("daemon.shutdown", "stop", serde_json::json!({}));
        assert!(daemon.0.wait().unwrap().success());
        drop(daemon);
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn memory_mutations_are_retried_safely_after_restart() {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root =
        std::env::temp_dir().join(format!("loveme-memory-ipc-{}-{unique}", std::process::id()));
    let runtime = root.join("runtime");
    fs::create_dir_all(&runtime).unwrap();
    fs::set_permissions(&runtime, fs::Permissions::from_mode(0o700)).unwrap();
    let socket = runtime.join("loveme/daemon.sock");
    let start = || {
        let mut daemon = Daemon(
            Command::new(env!("CARGO_BIN_EXE_lovemed"))
                .env("XDG_RUNTIME_DIR", &runtime)
                .env("XDG_DATA_HOME", root.join("data"))
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        );
        for _ in 0..300 {
            if socket.exists() {
                return daemon;
            }
            if let Some(status) = daemon.0.try_wait().unwrap() {
                panic!("daemon exited: {status}");
            }
            thread::sleep(Duration::from_millis(10));
        }
        panic!("daemon failed to start");
    };
    let request = |id: &str, method: &str, params: serde_json::Value| {
        let mut stream = UnixStream::connect(&socket).unwrap();
        writeln!(
            stream,
            "{}",
            serde_json::json!({"v":1,"id":id,"method":method,"params":params})
        )
        .unwrap();
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line).unwrap();
        serde_json::from_str::<serde_json::Value>(&line).unwrap()
    };
    let mut daemon = start();
    let denied = request(
        "denied",
        "memory.create",
        serde_json::json!({"category":"preference","content":"tea","consent":false}),
    );
    assert_eq!(denied["error"]["code"], "INVALID_ARGUMENT");
    let created = request(
        "create",
        "memory.create",
        serde_json::json!({"category":"preference","content":"tea","consent":true}),
    );
    let id = created["result"]["id"].as_str().unwrap();
    let edit = serde_json::json!({"id":id,"category":"habit","content":"walk"});
    assert_eq!(
        request("edit", "memory.update", edit.clone())["result"]["updated"],
        true
    );
    request("stop", "daemon.shutdown", serde_json::json!({}));
    assert!(daemon.0.wait().unwrap().success());
    drop(daemon);
    let mut daemon = start();
    assert_eq!(
        request("edit", "memory.update", edit.clone())["result"]["updated"],
        true
    );
    assert_eq!(
        request(
            "edit2",
            "memory.update",
            serde_json::json!({"id":id,"category":"habit","content":"run"})
        )["result"]["updated"],
        true
    );
    assert_eq!(
        request("edit", "memory.update", edit)["error"]["code"],
        "CONFLICT"
    );
    assert_eq!(
        request("list", "memory.list", serde_json::json!({}))["result"]["memories"][0]["content"],
        "run"
    );
    assert_eq!(
        request("delete", "memory.delete", serde_json::json!({"id":id}))["result"]["deleted"],
        true
    );
    assert_eq!(
        request("delete", "memory.delete", serde_json::json!({"id":id}))["result"]["deleted"],
        true
    );
    assert_eq!(
        request(
            "delete",
            "memory.delete",
            serde_json::json!({"id":"different"})
        )["error"]["code"],
        "CONFLICT"
    );
    assert!(
        request("list2", "memory.list", serde_json::json!({}))["result"]["memories"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    request("stop2", "daemon.shutdown", serde_json::json!({}));
    assert!(daemon.0.wait().unwrap().success());
    drop(daemon);
    fs::remove_dir_all(root).unwrap();
}
