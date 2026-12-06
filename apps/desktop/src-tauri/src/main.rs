use loveme_protocol::{Request, Response, MAX_MESSAGE_BYTES, VERSION};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;
use tauri::Emitter;

#[tauri::command]
async fn daemon_request(
    method: String,
    params: serde_json::Value,
    id: String,
) -> Result<serde_json::Value, String> {
    const METHODS: &[&str] = &[
        "status.get",
        "chat.send",
        "chat.history",
        "tasks.list",
        "tasks.create",
        "tasks.complete",
        "memory.list",
        "memory.create",
        "memory.update",
        "memory.delete",
        "profile.get",
        "profile.set",
        "system.awareness",
        "system.awareness.set",
        "provider.list",
        "provider.set",
        "provider.model.set",
        "settings.get",
        "settings.set",
    ];
    if !METHODS.contains(&method.as_str()) || id.is_empty() || id.len() > 256 {
        return Err("Invalid request".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let socket = loveme_protocol::runtime_directory()
            .map_err(|e| e.to_string())?
            .join("daemon.sock");
        let mut stream = UnixStream::connect(socket)
            .map_err(|_| "Daemon unavailable. Start lovemed and retry.".to_string())?;
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .map_err(|e| e.to_string())?;
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .map_err(|e| e.to_string())?;
        let request = Request {
            v: VERSION,
            id: id.clone(),
            method,
            params,
        };
        let mut encoded = serde_json::to_vec(&request).map_err(|_| "Unable to encode request")?;
        encoded.push(b'\n');
        if encoded.len() > MAX_MESSAGE_BYTES {
            return Err("Request too large".into());
        }
        stream
            .write_all(&encoded)
            .map_err(|_| "Unable to send request")?;
        let mut bytes = Vec::new();
        BufReader::new(stream)
            .take((MAX_MESSAGE_BYTES + 1) as u64)
            .read_until(b'\n', &mut bytes)
            .map_err(|_| "Unable to read response")?;
        if bytes.len() > MAX_MESSAGE_BYTES || !bytes.ends_with(b"\n") {
            return Err("Invalid response size".into());
        }
        let response: Response = serde_json::from_slice(&bytes).map_err(|_| "Invalid response")?;
        if response.v != VERSION || response.id != id {
            return Err("Invalid response identity".into());
        }
        if let Some(error) = response.error {
            return Err(format!("{}: {}", error.code, error.message));
        }
        response.result.ok_or_else(|| "Missing result".into())
    })
    .await
    .map_err(|_| "Request task failed".to_string())?
}

/// Streams one chat turn: every `chat.delta` is emitted to the window as a
/// `chat-delta` event, and the command resolves when the daemon finishes.
#[tauri::command]
async fn daemon_chat_stream(
    app: tauri::AppHandle,
    id: String,
    text: String,
    conversation_id: String,
    expected_provider: String,
) -> Result<(), String> {
    if id.is_empty() || id.len() > 256 || conversation_id.is_empty() || conversation_id.len() > 256
    {
        return Err("Invalid request".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let socket = loveme_protocol::runtime_directory()
            .map_err(|e| e.to_string())?
            .join("daemon.sock");
        let mut stream = UnixStream::connect(socket)
            .map_err(|_| "Daemon unavailable. Start lovemed and retry.".to_string())?;
        stream
            .set_read_timeout(Some(Duration::from_secs(130)))
            .map_err(|e| e.to_string())?;
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .map_err(|e| e.to_string())?;
        let request = Request {
            v: VERSION,
            id: id.clone(),
            method: "chat.stream".into(),
            params: serde_json::json!({
                "conversation_id": conversation_id,
                "text": text,
                "expected_provider": expected_provider,
            }),
        };
        let mut encoded = serde_json::to_vec(&request).map_err(|_| "Unable to encode request")?;
        encoded.push(b'\n');
        if encoded.len() > MAX_MESSAGE_BYTES {
            return Err("Request too large".into());
        }
        stream
            .write_all(&encoded)
            .map_err(|_| "Unable to send request")?;
        let mut reader = BufReader::new(stream);
        loop {
            let mut line = Vec::new();
            (&mut reader)
                .take((MAX_MESSAGE_BYTES + 1) as u64)
                .read_until(b'\n', &mut line)
                .map_err(|_| "Unable to read response")?;
            if line.len() > MAX_MESSAGE_BYTES || !line.ends_with(b"\n") {
                return Err("Stream ended without a valid response".into());
            }
            let value: serde_json::Value =
                serde_json::from_slice(&line).map_err(|_| "Invalid stream response")?;
            if value["v"].as_u64() != Some(VERSION as u64) || value["id"].as_str() != Some(&id) {
                return Err("Invalid response identity".into());
            }
            match value["event"].as_str() {
                Some("chat.delta") => {
                    if let Some(delta) = value["data"]["text"].as_str() {
                        let _ =
                            app.emit("chat-delta", serde_json::json!({ "id": id, "text": delta }));
                    }
                }
                Some(_) => {}
                None => {
                    let response: Response =
                        serde_json::from_value(value).map_err(|_| "Invalid response")?;
                    return match response.error {
                        Some(error) => Err(format!("{}: {}", error.code, error.message)),
                        None => Ok(()),
                    };
                }
            }
        }
    })
    .await
    .map_err(|_| "Request task failed".to_string())?
}

fn main() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![daemon_request, daemon_chat_stream])
        .run(tauri::generate_context!())
        .expect("error starting loveme desktop");
}
