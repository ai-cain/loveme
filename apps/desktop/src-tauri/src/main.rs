use loveme_protocol::{Request, Response, MAX_MESSAGE_BYTES, VERSION};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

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

fn main() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![daemon_request])
        .run(tauri::generate_context!())
        .expect("error starting loveme desktop");
}
