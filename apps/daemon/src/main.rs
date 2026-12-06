use loveme_protocol::{Request, MAX_MESSAGE_BYTES};
use loveme_providers::claude::ClaudeCli;
use loveme_providers::openrouter::{
    CancellationToken, CloudMessage, OpenRouter, OpenRouterError, MAX_CONTEXT_BYTES,
    MAX_CONTEXT_MESSAGES,
};
use loveme_providers::ovh::Ovh;
use loveme_providers::{Cancellation, ChatProvider, ChatRequest, MockProvider};
use rusqlite::OptionalExtension;
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, watch, Notify, Semaphore};
use tokio::task::JoinSet;

mod system;

const CLOUD_PRIVACY_NOTICE: &str = "OpenRouter is enabled. Each chat request sends the current message, recent messages from the same conversation, and profile preferences to OpenRouter, including messages previously written with the mock provider.";
const CLAUDE_PRIVACY_NOTICE: &str = "Claude CLI is enabled. Each chat request runs your locally signed-in `claude` in text-only mode (no tools) and sends the current message, recent messages from the same conversation, and profile preferences to Anthropic under your own Claude account.";
const OVH_PRIVACY_NOTICE: &str = "OVHcloud is enabled. Each chat request sends the current message, recent messages from the same conversation, and profile preferences to OVHcloud, including messages previously written with the mock provider. Anonymous usage is rate-limited per IP and model.";

mod companion;
mod providers;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProviderChoice {
    Auto,
    OpenRouter,
    Ovh,
    Claude,
    Mock,
}

fn provider_choice(setting: Result<String, std::env::VarError>) -> io::Result<ProviderChoice> {
    match setting {
        Ok(name) if name == "openrouter" => Ok(ProviderChoice::OpenRouter),
        Ok(name) if name == "ovh" => Ok(ProviderChoice::Ovh),
        Ok(name) if name == "claude" => Ok(ProviderChoice::Claude),
        Ok(name) if name == "mock" => Ok(ProviderChoice::Mock),
        Err(std::env::VarError::NotPresent) => Ok(ProviderChoice::Auto),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "LOVEME_PROVIDER must be mock, openrouter, ovh, or claude",
        )),
    }
}

enum CloudProvider {
    OpenRouter(OpenRouter),
    Ovh(Ovh),
    Claude(ClaudeCli),
    #[cfg(test)]
    Fake,
    #[cfg(test)]
    FakeFailure,
    #[cfg(test)]
    FakeWaiting,
}

impl CloudProvider {
    fn name(&self) -> &'static str {
        match self {
            Self::OpenRouter(_) => "openrouter",
            Self::Ovh(_) => "ovh",
            Self::Claude(_) => "claude",
            #[cfg(test)]
            Self::Fake | Self::FakeFailure | Self::FakeWaiting => "mock",
        }
    }

    /// The model to show the user; the Claude CLI reports its own after a reply.
    fn display_model(&self) -> String {
        match self {
            Self::Claude(cli) => cli.last_model().unwrap_or_else(|| {
                cli.chosen_model()
                    .unwrap_or_else(|| "Claude default model".to_owned())
            }),
            Self::Ovh(ovh) => ovh.model().to_owned(),
            other => other.model().to_owned(),
        }
    }

    fn model(&self) -> &'static str {
        match self {
            Self::OpenRouter(_) => "openrouter/free",
            Self::Ovh(_) => "Qwen3.5-397B-A17B",
            Self::Claude(_) => "claude-cli",
            #[cfg(test)]
            Self::Fake | Self::FakeFailure | Self::FakeWaiting => "test",
        }
    }
}

struct CloudState {
    provider: CloudProvider,
    active: Mutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>,
    cancellations: Mutex<HashMap<String, CancellationToken>>,
}

struct ActiveCancellation<'a> {
    id: String,
    registry: &'a Mutex<HashMap<String, CancellationToken>>,
}
impl Drop for ActiveCancellation<'_> {
    fn drop(&mut self) {
        if let Ok(mut registry) = self.registry.lock() {
            registry.remove(&self.id);
        }
    }
}

async fn serve(
    stream: UnixStream,
    shutdown: mpsc::Sender<()>,
    storage: Arc<Mutex<rusqlite::Connection>>,
    mut stopping: watch::Receiver<bool>,
    reminders_changed: Arc<Notify>,
    cloud: impl Into<providers::ProviderHandle>,
    monitor: Arc<Mutex<loveme_system::ResourceMonitor>>,
) -> io::Result<()> {
    let handle: providers::ProviderHandle = cloud.into();
    // SAFETY: geteuid has no preconditions.
    if stream.peer_cred()?.uid() != unsafe { libc::geteuid() } {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "peer UID mismatch",
        ));
    }
    let (reader, mut writer) = stream.into_split();
    let mut reader = BufReader::new(reader);
    loop {
        let mut line = Vec::new();
        let read = tokio::select! {
            _ = stopping.changed() => return Ok(()),
            result = tokio::time::timeout(Duration::from_secs(30), async {
            use tokio::io::AsyncReadExt;
            (&mut reader)
                .take((MAX_MESSAGE_BYTES + 1) as u64)
                .read_until(b'\n', &mut line)
                .await
            }) => result.map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "request timed out"))??,
        };
        if read == 0 {
            return Ok(());
        }
        if read > MAX_MESSAGE_BYTES || !line.ends_with(b"\n") {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "message too large or incomplete",
            ));
        }
        let (cloud, selected) = handle.current();
        let request: Result<Request, _> = serde_json::from_slice(&line);
        let (response, stopping) = match request {
            Ok(request) => {
                let shutdown_requested = request.method == "daemon.shutdown";
                let reminder_created = request.method == "reminders.create";
                let response = if companion::METHODS.contains(&request.method.as_str()) {
                    tokio::task::spawn_blocking(move || {
                        companion::respond_in_data_directory(request)
                    })
                    .await
                    .map_err(io::Error::other)?
                } else if providers::METHODS.contains(&request.method.as_str()) {
                    let handle = handle.clone();
                    tokio::task::spawn_blocking(move || providers::respond(request, &handle))
                        .await
                        .map_err(io::Error::other)?
                } else if selected == "none" && request.method.starts_with("chat.") {
                    loveme_protocol::Response {
                        v: loveme_protocol::VERSION,
                        id: request.id,
                        result: None,
                        error: Some(loveme_protocol::Error {
                            code: "PROVIDER_UNAVAILABLE".into(),
                            message: "Choose a chat connection first".into(),
                        }),
                    }
                } else if let Some(cloud) =
                    cloud.as_ref().filter(|_| request.method == "chat.stream")
                {
                    let id = request.id.clone();
                    let (event_tx, mut event_rx) = mpsc::channel::<(&'static str, String)>(16);
                    let operation = chat_cloud_with_events(
                        request,
                        storage.clone(),
                        cloud,
                        stopping.clone(),
                        Some(event_tx),
                    );
                    tokio::pin!(operation);
                    let mut sequence = 0u64;
                    loop {
                        tokio::select! {
                            biased;
                            event = event_rx.recv(), if !event_rx.is_closed() || !event_rx.is_empty() => if let Some((kind, value)) = event {
                                sequence += 1;
                                let event = serde_json::json!({"v":loveme_protocol::VERSION,"id":id,"event":kind,"seq":sequence,"data":if kind == "chat.delta" { serde_json::json!({"text":value}) } else { serde_json::json!({"turn_id":value}) }});
                                let mut bytes = serde_json::to_vec(&event)?;
                                bytes.push(b'\n');
                                let write = tokio::time::timeout(Duration::from_secs(30), writer.write_all(&bytes)).await.map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "response timed out")).and_then(|result| result);
                                if let Err(error) = write {
                                    if let Ok(active) = cloud.cancellations.lock() { if let Some(token) = active.get(&id) { token.cancel(); } }
                                    event_rx.close();
                                    let _ = operation.await;
                                    return Err(error);
                                }
                                },
                            data = reader.fill_buf() => {
                                match data {
                                    Ok([]) => { event_rx.close(); let _ = operation.await; return Ok(()); },
                                    Ok(_) => { event_rx.close(); let _ = operation.await; return Err(io::Error::new(io::ErrorKind::InvalidData, "pipelining is unavailable during chat streaming")); },
                                    Err(error) => { event_rx.close(); let _ = operation.await; return Err(error); },
                                }
                            },
                            result = &mut operation => break result,
                        }
                    }
                } else if let Some(cloud) =
                    cloud.as_ref().filter(|_| request.method == "chat.cancel")
                {
                    cancel_cloud(request, cloud)
                } else if request.method == "chat.cancel" || request.method == "chat.stream" {
                    loveme_protocol::Response {
                        v: loveme_protocol::VERSION,
                        id: if request.id.len() <= 256 {
                            request.id
                        } else {
                            String::new()
                        },
                        result: None,
                        error: Some(loveme_protocol::Error {
                            code: "PROVIDER_UNAVAILABLE".into(),
                            message: "Streaming is unavailable for the current provider".into(),
                        }),
                    }
                } else if let Some(cloud) = cloud.as_ref().filter(|_| request.method == "chat.send")
                {
                    chat_cloud(request, storage.clone(), cloud, stopping.clone()).await
                } else if system::METHODS.contains(&request.method.as_str()) {
                    let monitor = monitor.clone();
                    tokio::task::spawn_blocking(move || system::respond(request, &monitor))
                        .await
                        .map_err(io::Error::other)?
                } else if matches!(
                    request.method.as_str(),
                    "chat.send"
                        | "chat.history"
                        | "tasks.create"
                        | "tasks.list"
                        | "tasks.complete"
                        | "reminders.create"
                        | "memory.create"
                        | "memory.list"
                        | "memory.update"
                        | "memory.delete"
                        | "profile.get"
                        | "profile.set"
                ) {
                    let storage = storage.clone();
                    tokio::task::spawn_blocking(move || {
                        if request.method.starts_with("memory.") {
                            memory(request, &storage)
                        } else if request.method.starts_with("profile.") {
                            profile(request, &storage)
                        } else if request.method == "reminders.create" {
                            reminders(request, &storage)
                        } else if request.method.starts_with("tasks.") {
                            tasks(request, &storage)
                        } else {
                            chat(request, &storage)
                        }
                    })
                    .await
                    .map_err(io::Error::other)?
                } else {
                    let status_requested = request.method == "status.get";
                    let hello_requested = request.method == "hello";
                    let mut response = loveme_protocol::respond(request);
                    if status_requested {
                        if let Some(result) = response
                            .result
                            .as_mut()
                            .and_then(|value| value.as_object_mut())
                        {
                            result.insert("provider".into(), serde_json::json!(selected));
                            result.insert(
                                "model".into(),
                                serde_json::json!(cloud
                                    .as_ref()
                                    .map(|cloud| cloud.provider.display_model())),
                            );
                        }
                    }
                    if hello_requested {
                        if let Some(capabilities) = response
                            .result
                            .as_mut()
                            .and_then(|result| result.get_mut("capabilities"))
                            .and_then(|value| value.as_array_mut())
                        {
                            capabilities.extend(system::METHODS.map(serde_json::Value::from));
                            capabilities.extend(providers::METHODS.map(serde_json::Value::from));
                            capabilities.extend(companion::METHODS.map(serde_json::Value::from));
                            if cloud.is_some() {
                                capabilities.push(serde_json::json!("chat.stream"));
                                capabilities.push(serde_json::json!("chat.cancel"));
                            }
                        }
                    }
                    response
                };
                if reminder_created && response.error.is_none() {
                    reminders_changed.notify_one();
                }
                let stopping = shutdown_requested && response.error.is_none();
                (response, stopping)
            }
            Err(_) => (
                loveme_protocol::Response {
                    v: loveme_protocol::VERSION,
                    id: String::new(),
                    result: None,
                    error: Some(loveme_protocol::Error {
                        code: "INVALID_ARGUMENT".into(),
                        message: "Malformed request".into(),
                    }),
                },
                false,
            ),
        };
        let mut response = serde_json::to_vec(&response)?;
        response.push(b'\n');
        tokio::time::timeout(Duration::from_secs(30), writer.write_all(&response))
            .await
            .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "response timed out"))??;
        if stopping {
            let _ = shutdown.try_send(());
            return Ok(());
        }
    }
}

fn memory(request: Request, storage: &Mutex<rusqlite::Connection>) -> loveme_protocol::Response {
    let valid_id = !request.id.is_empty() && request.id.len() <= 256;
    let mut response = loveme_protocol::Response {
        v: loveme_protocol::VERSION,
        id: if valid_id { request.id } else { String::new() },
        result: None,
        error: None,
    };
    let invalid = || loveme_protocol::Error {
        code: "INVALID_ARGUMENT".into(),
        message: "Invalid memory parameters or consent".into(),
    };
    if request.v != loveme_protocol::VERSION || !valid_id {
        response.error = Some(invalid());
        return response;
    }
    let Some(params) = request.params.as_object() else {
        response.error = Some(invalid());
        return response;
    };
    let result = (|| -> Result<serde_json::Value, loveme_protocol::Error> {
        let mut connection = storage.lock().map_err(|_| loveme_protocol::Error {
            code: "INTERNAL".into(),
            message: "Storage unavailable".into(),
        })?;
        let db_error = |_| loveme_protocol::Error {
            code: "INTERNAL".into(),
            message: "Unable to access memories".into(),
        };
        match request.method.as_str() {
            "memory.create" | "memory.update" => {
                let category = params
                    .get("category")
                    .and_then(|v| v.as_str())
                    .ok_or_else(invalid)?;
                let content = params
                    .get("content")
                    .and_then(|v| v.as_str())
                    .ok_or_else(invalid)?;
                loveme_memory::validate_category(category).map_err(|_| invalid())?;
                loveme_memory::validate_content(content).map_err(|_| invalid())?;
                if request.method == "memory.create" {
                    if params.len() != 3
                        || params.get("consent").and_then(|v| v.as_bool()) != Some(true)
                    {
                        return Err(invalid());
                    }
                    let id = loveme_storage::create_memory(
                        &mut connection,
                        &response.id,
                        category,
                        content,
                    )
                    .map_err(db_error)?
                    .ok_or_else(|| loveme_protocol::Error {
                        code: "CONFLICT".into(),
                        message: "Request ID belongs to a changed or deleted memory".into(),
                    })?;
                    Ok(serde_json::json!({"id":id}))
                } else {
                    let id = params
                        .get("id")
                        .and_then(|v| v.as_str())
                        .ok_or_else(invalid)?;
                    if params.len() != 3 || loveme_memory::validate_id(id).is_err() {
                        return Err(invalid());
                    }
                    let updated = loveme_storage::update_memory(
                        &mut connection,
                        &response.id,
                        id,
                        category,
                        content,
                    )
                    .map_err(db_error)?
                    .ok_or_else(|| loveme_protocol::Error {
                        code: "CONFLICT".into(),
                        message: "Request ID belongs to a different or superseded memory operation"
                            .into(),
                    })?;
                    Ok(serde_json::json!({"updated":updated}))
                }
            }
            "memory.delete" => {
                let id = params
                    .get("id")
                    .and_then(|v| v.as_str())
                    .ok_or_else(invalid)?;
                if params.len() != 1 || loveme_memory::validate_id(id).is_err() {
                    return Err(invalid());
                }
                let deleted = loveme_storage::delete_memory(&mut connection, &response.id, id)
                    .map_err(db_error)?
                    .ok_or_else(|| loveme_protocol::Error {
                        code: "CONFLICT".into(),
                        message: "Request ID belongs to a different memory operation".into(),
                    })?;
                Ok(serde_json::json!({"deleted":deleted}))
            }
            "memory.list" => {
                if params.keys().any(|key| key != "after") {
                    return Err(invalid());
                }
                let after = match params.get("after") {
                    None => 0,
                    Some(v) => v.as_i64().filter(|n| *n >= 0).ok_or_else(invalid)?,
                };
                let rows = loveme_storage::list_memories(&connection, after).map_err(db_error)?;
                let mut items = Vec::new();
                let mut size = 0;
                let mut cursor = after;
                let mut more = false;
                for (rowid, item) in rows {
                    let value = serde_json::json!({"id":item.id,"category":item.category,"content":item.content,"source":item.source,"consent":item.consent});
                    let item_size = serde_json::to_vec(&value).map_err(|_| invalid())?.len() + 1;
                    if items.len() == 50 || size + item_size > 200_000 {
                        if items.is_empty() {
                            return Err(loveme_protocol::Error {
                                code: "INTERNAL".into(),
                                message: "Memory exceeds response limit".into(),
                            });
                        }
                        more = true;
                        break;
                    }
                    size += item_size;
                    cursor = rowid;
                    items.push(value);
                }
                Ok(
                    serde_json::json!({"memories":items,"next_cursor":if more {Some(cursor)} else {None}}),
                )
            }
            _ => Err(invalid()),
        }
    })();
    match result {
        Ok(value) => response.result = Some(value),
        Err(error) => response.error = Some(error),
    }
    response
}

fn reminders(request: Request, storage: &Mutex<rusqlite::Connection>) -> loveme_protocol::Response {
    let valid_id = !request.id.is_empty() && request.id.len() <= 256;
    let mut response = loveme_protocol::Response {
        v: loveme_protocol::VERSION,
        id: if valid_id { request.id } else { String::new() },
        result: None,
        error: None,
    };
    let params = request.params.as_object();
    let title = params
        .and_then(|p| p.get("title"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty() && s.len() <= 1024);
    let due = params
        .and_then(|p| p.get("due_epoch"))
        .and_then(|v| v.as_i64())
        .filter(|n| (0..=253_402_300_799).contains(n));
    if request.v != loveme_protocol::VERSION
        || !valid_id
        || params.is_none_or(|p| p.len() != 2)
        || title.is_none()
        || due.is_none()
    {
        response.error = Some(loveme_protocol::Error {
            code: "INVALID_ARGUMENT".into(),
            message: "Expected title and UTC due_epoch in seconds".into(),
        });
        return response;
    }
    let result = storage.lock().map_err(|_| ()).and_then(|mut connection| {
        loveme_storage::schedule_reminder(
            &mut connection,
            &response.id,
            title.unwrap(),
            due.unwrap(),
        )
        .map_err(|_| ())
    });
    match result {
        Ok(Some(id)) => {
            response.result = Some(serde_json::json!({"id": id, "due_epoch": due.unwrap()}))
        }
        Ok(None) => {
            response.error = Some(loveme_protocol::Error {
                code: "CONFLICT".into(),
                message: "Request ID already used with different reminder input".into(),
            })
        }
        Err(()) => {
            response.error = Some(loveme_protocol::Error {
                code: "INTERNAL".into(),
                message: "Unable to schedule reminder".into(),
            })
        }
    }
    response
}

fn process_reminders(
    storage: &Mutex<rusqlite::Connection>,
    mut notify: impl FnMut(&str) -> bool,
) -> io::Result<Duration> {
    use std::time::{SystemTime, UNIX_EPOCH};
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_secs() as i64;
    let (pending, next) = {
        let mut connection = storage
            .lock()
            .map_err(|_| io::Error::other("storage unavailable"))?;
        loveme_storage::enqueue_due_reminders(&mut connection, now).map_err(io::Error::other)?;
        (
            loveme_storage::pending_reminder_notifications(&connection, now)
                .map_err(io::Error::other)?,
            [
                loveme_storage::next_reminder_epoch(&connection).map_err(io::Error::other)?,
                loveme_storage::next_reminder_retry_epoch(&connection).map_err(io::Error::other)?,
            ]
            .into_iter()
            .flatten()
            .min(),
        )
    };
    if let Some((id, title)) = pending.into_iter().next() {
        let delivered = notify(&title);
        let mut connection = storage
            .lock()
            .map_err(|_| io::Error::other("storage unavailable"))?;
        if delivered {
            loveme_storage::mark_reminder_delivered(&mut connection, &id)
                .map_err(io::Error::other)?;
        } else {
            loveme_storage::record_reminder_attempt(&connection, &id, now)
                .map_err(io::Error::other)?;
        }
        return Ok(Duration::ZERO);
    }
    let seconds = next.map_or(60, |due| due.saturating_sub(now).clamp(1, 60) as u64);
    Ok(Duration::from_secs(seconds))
}

async fn run_reminders(
    storage: Arc<Mutex<rusqlite::Connection>>,
    changed: Arc<Notify>,
    mut stopping: watch::Receiver<bool>,
) {
    loop {
        if *stopping.borrow() {
            return;
        }
        let storage = storage.clone();
        let stopping_for_delivery = stopping.clone();
        let delay = match tokio::task::spawn_blocking(move || {
            process_reminders(&storage, |title| {
                (|| -> io::Result<bool> {
                    let mut child = std::process::Command::new("notify-send")
                        .args(["--", "loveme ♡", title])
                        .spawn()?;
                    let deadline = std::time::Instant::now() + Duration::from_secs(5);
                    loop {
                        if let Some(status) = child.try_wait()? {
                            return Ok(status.success());
                        }
                        if *stopping_for_delivery.borrow() || std::time::Instant::now() >= deadline
                        {
                            let _ = child.kill();
                            let _ = child.wait();
                            return Ok(false);
                        }
                        std::thread::sleep(Duration::from_millis(50));
                    }
                })()
                .unwrap_or(false)
            })
        })
        .await
        {
            Ok(Ok(delay)) => delay,
            _ => Duration::from_secs(60),
        };
        if *stopping.borrow() {
            return;
        }
        tokio::select! {
            _ = stopping.changed() => return,
            _ = changed.notified() => {},
            _ = tokio::time::sleep(delay) => {},
        }
    }
}

fn profile(request: Request, storage: &Mutex<rusqlite::Connection>) -> loveme_protocol::Response {
    let valid_id = !request.id.is_empty() && request.id.len() <= 256;
    let mut response = loveme_protocol::Response {
        v: loveme_protocol::VERSION,
        id: if valid_id { request.id } else { String::new() },
        result: None,
        error: None,
    };
    let invalid = || loveme_protocol::Error {
        code: "INVALID_ARGUMENT".into(),
        message: "Invalid profile preferences".into(),
    };
    if request.v != loveme_protocol::VERSION || !valid_id {
        response.error = Some(invalid());
        return response;
    }
    let Some(params) = request.params.as_object() else {
        response.error = Some(invalid());
        return response;
    };
    let result = (|| -> Result<serde_json::Value, loveme_protocol::Error> {
        let connection = storage.lock().map_err(|_| loveme_protocol::Error {
            code: "INTERNAL".into(),
            message: "Profile storage unavailable".into(),
        })?;
        match request.method.as_str() {
            "profile.get" if params.is_empty() => {
                let profile = loveme_storage::get_profile(&connection).map_err(|_| {
                    loveme_protocol::Error {
                        code: "INTERNAL".into(),
                        message: "Unable to read profile".into(),
                    }
                })?;
                Ok(serde_json::json!({
                    "preferred_name": profile.preferred_name,
                    "language": profile.language,
                    "tone": profile.tone,
                }))
            }
            "profile.set" if params.len() == 3 => {
                let name = match params.get("preferred_name") {
                    Some(serde_json::Value::Null) => None,
                    Some(serde_json::Value::String(name)) => {
                        let name = name.trim();
                        if name.is_empty() || name.len() > 80 || name.chars().any(char::is_control)
                        {
                            return Err(invalid());
                        }
                        Some(name)
                    }
                    _ => return Err(invalid()),
                };
                let language = params
                    .get("language")
                    .and_then(serde_json::Value::as_str)
                    .filter(|language| matches!(*language, "auto" | "en" | "es"))
                    .ok_or_else(invalid)?;
                let tone = params
                    .get("tone")
                    .and_then(serde_json::Value::as_str)
                    .filter(|tone| matches!(*tone, "warm" | "playful" | "direct"))
                    .ok_or_else(invalid)?;
                if params
                    .keys()
                    .any(|key| !matches!(key.as_str(), "preferred_name" | "language" | "tone"))
                {
                    return Err(invalid());
                }
                loveme_storage::set_profile(&connection, name, language, tone).map_err(|_| {
                    loveme_protocol::Error {
                        code: "INTERNAL".into(),
                        message: "Unable to save profile".into(),
                    }
                })?;
                Ok(serde_json::json!({
                    "preferred_name": name,
                    "language": language,
                    "tone": tone,
                }))
            }
            _ => Err(invalid()),
        }
    })();
    match result {
        Ok(value) => response.result = Some(value),
        Err(error) => response.error = Some(error),
    }
    response
}

fn tasks(request: Request, storage: &Mutex<rusqlite::Connection>) -> loveme_protocol::Response {
    use loveme_tasks::{Task, TaskStatus};
    let mut response = loveme_protocol::Response {
        v: loveme_protocol::VERSION,
        id: request.id,
        result: None,
        error: None,
    };
    let invalid = || loveme_protocol::Error {
        code: "INVALID_ARGUMENT".into(),
        message: "Invalid task parameters".into(),
    };
    if response.id.len() > 256 {
        response.id.clear();
        response.error = Some(invalid());
        return response;
    }
    let Some(params) = request.params.as_object() else {
        response.error = Some(invalid());
        return response;
    };
    if request.v != loveme_protocol::VERSION || response.id.is_empty() || response.id.len() > 256 {
        response.error = Some(invalid());
        return response;
    }
    let result = (|| -> Result<serde_json::Value, loveme_protocol::Error> {
        let mut connection = storage.lock().map_err(|_| loveme_protocol::Error {
            code: "INTERNAL".into(),
            message: "Storage unavailable".into(),
        })?;
        let db_error = |_| loveme_protocol::Error {
            code: "INTERNAL".into(),
            message: "Unable to access tasks".into(),
        };
        match request.method.as_str() {
            "tasks.create" => {
                if params.keys().any(|key| key != "title" && key != "notes") {
                    return Err(invalid());
                }
                let title = params
                    .get("title")
                    .and_then(|value| value.as_str())
                    .ok_or_else(invalid)?;
                let notes = match params.get("notes") {
                    None | Some(serde_json::Value::Null) => None,
                    Some(value) => Some(value.as_str().ok_or_else(invalid)?),
                };
                Task::new("validation", title, notes).map_err(|_| invalid())?;
                let id = loveme_storage::create_task(&mut connection, &response.id, title, notes)
                    .map_err(db_error)?
                    .ok_or_else(|| loveme_protocol::Error {
                        code: "CONFLICT".into(),
                        message: "Request ID already used with different task input".into(),
                    })?;
                Ok(serde_json::json!({"id": id, "status": "pending"}))
            }
            "tasks.list" => {
                if params
                    .keys()
                    .any(|key| key != "status" && key != "limit" && key != "after")
                {
                    return Err(invalid());
                }
                let status = match params.get("status") {
                    None | Some(serde_json::Value::Null) => None,
                    Some(value) => match value.as_str() {
                        Some("pending") => Some(TaskStatus::Pending),
                        Some("completed") => Some(TaskStatus::Completed),
                        _ => return Err(invalid()),
                    },
                };
                let limit = match params.get("limit") {
                    None => 100,
                    Some(value) => {
                        value.as_u64().filter(|n| *n <= 1000).ok_or_else(invalid)? as u32
                    }
                };
                let after = match params.get("after") {
                    None => 0,
                    Some(value) => value.as_i64().filter(|n| *n >= 0).ok_or_else(invalid)?,
                };
                if limit == 0 {
                    return Ok(serde_json::json!({"tasks": [], "next_cursor": null}));
                }
                let page_limit = limit.min(50);
                let rows = loveme_storage::list_tasks(&connection, status, page_limit + 1, after)
                    .map_err(db_error)?;
                let mut items = Vec::new();
                let mut size = 0;
                let mut cursor = after;
                let mut more = false;
                for (rowid, task) in rows {
                    let item = serde_json::json!({"id": task.id, "title": task.title, "notes": task.notes, "status": match task.status { TaskStatus::Pending => "pending", TaskStatus::Completed => "completed" }});
                    let item_size = serde_json::to_vec(&item)
                        .map_err(|_| loveme_protocol::Error {
                            code: "INTERNAL".into(),
                            message: "Unable to encode task".into(),
                        })?
                        .len()
                        + 1;
                    if items.len() == page_limit as usize || size + item_size > 200_000 {
                        if items.is_empty() {
                            return Err(loveme_protocol::Error {
                                code: "INTERNAL".into(),
                                message: "Task exceeds list response limit".into(),
                            });
                        }
                        more = true;
                        break;
                    }
                    size += item_size;
                    cursor = rowid;
                    items.push(item);
                }
                Ok(
                    serde_json::json!({"tasks": items, "next_cursor": if more { Some(cursor) } else { None }}),
                )
            }
            "tasks.complete" => {
                if params.len() != 1 {
                    return Err(invalid());
                }
                let id = params
                    .get("id")
                    .and_then(|value| value.as_str())
                    .filter(|id| !id.trim().is_empty() && id.len() <= 256)
                    .ok_or_else(invalid)?;
                if !loveme_storage::complete_task(&connection, id).map_err(db_error)? {
                    return Err(invalid());
                }
                Ok(serde_json::json!({"id": id, "status": "completed"}))
            }
            _ => Err(invalid()),
        }
    })();
    match result {
        Ok(value) => response.result = Some(value),
        Err(error) => response.error = Some(error),
    }
    response
}

enum ChatReservation {
    Ready,
    Cached(String),
    Conflict,
}

fn cloud_context(
    connection: &rusqlite::Connection,
    conversation: &str,
    current_request: &str,
    settings: &companion::Settings,
) -> rusqlite::Result<Vec<CloudMessage>> {
    let profile = loveme_storage::get_profile(connection)?;
    let name_instruction = profile.preferred_name.as_deref().map_or_else(
        || "No preferred name is set; do not invent or assume one.".to_owned(),
        |name| format!("The user's preferred name is {name}; use it naturally and sparingly."),
    );
    let language_instruction = match profile.language.as_str() {
        "en" => "Reply in English.",
        "es" => "Reply in Spanish.",
        _ => "Reply in the language the user is currently using.",
    };
    let tone_instruction = match profile.tone.as_str() {
        "playful" => "Use a playful tone while staying helpful.",
        "direct" => "Use a concise, direct tone.",
        _ => "Use a warm, natural tone.",
    };
    let mut system = format!(
        "{} {name_instruction} {language_instruction} {tone_instruction}",
        companion::persona_prompt(settings)
    );
    if let Some(awareness) = system::awareness_context() {
        system.push(' ');
        system.push_str(&awareness);
    }
    let mut messages = vec![CloudMessage {
        role: "system".into(),
        content: system,
    }];
    let history_limit = MAX_CONTEXT_MESSAGES.saturating_sub(messages.len());
    let mut bytes = messages[0].content.len();
    let mut history = Vec::new();
    let mut statement = connection.prepare("SELECT m.role, m.content FROM messages m LEFT JOIN turn_messages tm ON tm.message_id = m.id LEFT JOIN turns t ON t.id = tm.turn_id WHERE m.conversation_id = ?1 AND m.status = 'completed' AND m.role IN ('user', 'assistant') AND ((t.status = 'completed') OR (t.request_id = ?3 AND m.role = 'user') OR (tm.message_id IS NULL AND NOT EXISTS (SELECT 1 FROM turns prior WHERE prior.conversation_id = m.conversation_id AND prior.status != 'completed' AND prior.request_id != ?3))) ORDER BY m.rowid DESC LIMIT ?2")?;
    let rows = statement.query_map(
        rusqlite::params![conversation, history_limit as i64, current_request],
        |row| {
            Ok(CloudMessage {
                role: row.get(0)?,
                content: row.get(1)?,
            })
        },
    )?;
    for row in rows {
        let message = row?;
        if message.content.trim().is_empty()
            || bytes.saturating_add(message.content.len()) > MAX_CONTEXT_BYTES
        {
            break;
        }
        bytes += message.content.len();
        history.push(message);
    }
    history.reverse();
    messages.extend(history);
    if bytes > MAX_CONTEXT_BYTES {
        return Err(rusqlite::Error::InvalidQuery);
    }
    Ok(messages)
}

fn reserve_cloud_chat(
    connection: &mut rusqlite::Connection,
    id: &str,
    conversation: &str,
    input: &str,
    model: &str,
) -> rusqlite::Result<ChatReservation> {
    let transaction = connection.transaction()?;
    let existing: Option<(String, String, String)> = transaction
        .query_row(
            "SELECT conversation_id, input, output FROM chat_requests WHERE request_id = ?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    if let Some((old_conversation, old_input, output)) = existing {
        return Ok(if old_conversation == conversation && old_input == input {
            ChatReservation::Cached(output)
        } else {
            ChatReservation::Conflict
        });
    }
    let reserved: bool = transaction.query_row(
        "SELECT EXISTS(SELECT 1 FROM turns WHERE request_id = ?1)",
        [id],
        |row| row.get(0),
    )?;
    if reserved {
        return Ok(ChatReservation::Conflict);
    }
    transaction.execute(
        "INSERT OR IGNORE INTO companions VALUES ('default', 1, '{}', datetime('now'))",
        [],
    )?;
    transaction.execute("INSERT OR IGNORE INTO conversations VALUES (?1, 'default', '', datetime('now'), datetime('now'))", [conversation])?;
    let turn_id: String = transaction.query_row("INSERT INTO turns(id, conversation_id, status, request_id, model) VALUES (lower(hex(randomblob(16))), ?1, 'requesting', ?2, ?3) RETURNING id", rusqlite::params![conversation, id, model], |row| row.get(0))?;
    let message_id: String = transaction.query_row("INSERT INTO messages VALUES (lower(hex(randomblob(16))), ?1, 'user', ?2, 'completed', datetime('now')) RETURNING id", rusqlite::params![conversation, input], |row| row.get(0))?;
    transaction.execute(
        "INSERT INTO turn_messages VALUES (?1, ?2)",
        rusqlite::params![message_id, turn_id],
    )?;
    transaction.commit()?;
    Ok(ChatReservation::Ready)
}

async fn chat_cloud(
    request: Request,
    storage: Arc<Mutex<rusqlite::Connection>>,
    cloud: &CloudState,
    stopping: watch::Receiver<bool>,
) -> loveme_protocol::Response {
    chat_cloud_with_events(request, storage, cloud, stopping, None).await
}

fn cancel_cloud(request: Request, cloud: &CloudState) -> loveme_protocol::Response {
    let valid_id = !request.id.is_empty() && request.id.len() <= 256;
    let target = request
        .params
        .as_object()
        .filter(|params| params.len() == 1)
        .and_then(|params| params.get("turn_id"))
        .and_then(|value| value.as_str())
        .filter(|id| !id.is_empty() && id.len() <= 256);
    let mut response = loveme_protocol::Response {
        v: loveme_protocol::VERSION,
        id: if valid_id { request.id } else { String::new() },
        result: None,
        error: None,
    };
    if request.v != loveme_protocol::VERSION || !valid_id || target.is_none() {
        response.error = Some(loveme_protocol::Error {
            code: "INVALID_ARGUMENT".into(),
            message: "Expected a valid turn_id".into(),
        });
    } else if let Ok(active) = cloud.cancellations.lock() {
        let token = target.and_then(|id| active.get(id));
        if let Some(token) = token {
            token.cancel();
        }
        response.result = Some(serde_json::json!({"requested": token.is_some()}));
    } else {
        response.error = Some(loveme_protocol::Error {
            code: "INTERNAL".into(),
            message: "Chat coordination unavailable".into(),
        });
    }
    response
}

async fn chat_cloud_with_events(
    request: Request,
    storage: Arc<Mutex<rusqlite::Connection>>,
    cloud: &CloudState,
    mut stopping: watch::Receiver<bool>,
    events: Option<mpsc::Sender<(&'static str, String)>>,
) -> loveme_protocol::Response {
    let valid_id = !request.id.is_empty() && request.id.len() <= 256;
    let mut response = loveme_protocol::Response {
        v: loveme_protocol::VERSION,
        id: if valid_id { request.id } else { String::new() },
        result: None,
        error: None,
    };
    let params = request.params.as_object();
    let conversation = params
        .and_then(|p| p.get("conversation_id"))
        .and_then(|v| v.as_str())
        .filter(|v| !v.trim().is_empty() && v.len() <= 256);
    let input = params
        .and_then(|p| p.get("text"))
        .and_then(|v| v.as_str())
        .filter(|v| !v.trim().is_empty() && v.len() <= 32 * 1024);
    let expected_provider = params
        .and_then(|p| p.get("expected_provider"))
        .and_then(|value| value.as_str());
    if request.v != loveme_protocol::VERSION
        || !valid_id
        || params.is_none_or(|p| p.len() != 3)
        || conversation.is_none()
        || input.is_none()
        || expected_provider.is_none()
    {
        response.error = Some(loveme_protocol::Error {
            code: "INVALID_ARGUMENT".into(),
            message: "Invalid chat parameters".into(),
        });
        return response;
    }
    if expected_provider != Some(cloud.provider.name()) {
        response.error = Some(loveme_protocol::Error {
            code: "CONFLICT".into(),
            message: "Active provider changed; check status before sending".into(),
        });
        return response;
    }
    let conversation = conversation.unwrap().to_owned();
    let input = input.unwrap().to_owned();
    let conversation_lock = {
        let Ok(mut active) = cloud.active.lock() else {
            response.error = Some(loveme_protocol::Error {
                code: "INTERNAL".into(),
                message: "Chat coordination unavailable".into(),
            });
            return response;
        };
        active.retain(|_, value| value.strong_count() > 0);
        if let Some(lock) = active.get(&conversation).and_then(Weak::upgrade) {
            lock
        } else {
            let lock = Arc::new(tokio::sync::Mutex::new(()));
            active.insert(conversation.clone(), Arc::downgrade(&lock));
            lock
        }
    };
    let _active = tokio::select! {
        _ = stopping.changed() => {
            response.error = Some(loveme_protocol::Error { code: "CANCELLED".into(), message: "Daemon is stopping".into() });
            return response;
        },
        _ = async { match &events { Some(sender) => sender.closed().await, None => std::future::pending().await } } => {
            response.error = Some(loveme_protocol::Error { code: "CANCELLED".into(), message: "Chat client disconnected".into() });
            return response;
        },
        lock = conversation_lock.lock() => lock,
    };
    let reservation = {
        let storage = storage.clone();
        let id = response.id.clone();
        let conversation = conversation.clone();
        let input = input.clone();
        let model = cloud.provider.model();
        tokio::task::spawn_blocking(move || {
            storage.lock().map_err(|_| ()).and_then(|mut db| {
                reserve_cloud_chat(&mut db, &id, &conversation, &input, model).map_err(|_| ())
            })
        })
        .await
    };
    match reservation {
        Ok(Ok(ChatReservation::Cached(text))) => {
            response.result =
                Some(serde_json::json!({"conversation_id": conversation, "text": text}));
            return response;
        }
        Ok(Ok(ChatReservation::Conflict)) => {
            response.error = Some(loveme_protocol::Error {
                code: "CONFLICT".into(),
                message: "Request ID was already used or has an uncertain result".into(),
            });
            return response;
        }
        Ok(Ok(ChatReservation::Ready)) => (),
        _ => {
            response.error = Some(loveme_protocol::Error {
                code: "INTERNAL".into(),
                message: "Unable to reserve chat request".into(),
            });
            return response;
        }
    }
    let cancel = CancellationToken::new();
    {
        let Ok(mut active) = cloud.cancellations.lock() else {
            response.error = Some(loveme_protocol::Error {
                code: "INTERNAL".into(),
                message: "Chat coordination unavailable".into(),
            });
            return response;
        };
        active.insert(response.id.clone(), cancel.clone());
    }
    let _registration = ActiveCancellation {
        id: response.id.clone(),
        registry: &cloud.cancellations,
    };
    if let Some(events) = &events {
        if events
            .send(("chat.started", response.id.clone()))
            .await
            .is_err()
        {
            cancel.cancel();
        }
    }
    let context = {
        let storage = storage.clone();
        let conversation = conversation.clone();
        let request_id = response.id.clone();
        tokio::task::spawn_blocking(move || {
            storage.lock().map_err(|_| ()).and_then(|db| {
                let settings = loveme_storage::data_directory()
                    .map(|directory| companion::Settings::load(&directory))
                    .unwrap_or_default();
                cloud_context(&db, &conversation, &request_id, &settings).map_err(|_| ())
            })
        })
        .await
    };
    let context = context.ok().and_then(Result::ok);
    let output = if context.is_none() {
        Err(OpenRouterError::InvalidResponse)
    } else if *stopping.borrow() {
        Err(OpenRouterError::Cancelled)
    } else {
        tokio::select! {
            _ = stopping.changed() => { cancel.cancel(); Err(OpenRouterError::Cancelled) },
            _ = cancel.cancelled() => Err(OpenRouterError::Cancelled),
            _ = async { match &events { Some(sender) => sender.closed().await, None => std::future::pending().await } } => { cancel.cancel(); Err(OpenRouterError::Cancelled) },
            output = async { match &cloud.provider {
            CloudProvider::OpenRouter(_) | CloudProvider::Ovh(_) | CloudProvider::Claude(_) => {
                async {
                    let mut stream = match &cloud.provider {
                        CloudProvider::OpenRouter(provider) => provider.chat_messages(context.as_deref().unwrap_or_default(), cancel.clone()).await?,
                        CloudProvider::Ovh(provider) => provider.chat_messages(context.as_deref().unwrap_or_default(), cancel.clone()).await?,
                        CloudProvider::Claude(provider) => provider.chat_messages(context.as_deref().unwrap_or_default(), cancel.clone()).await?,
                        #[cfg(test)]
                        _ => unreachable!(),
                    };
                    let mut output = String::new();
                    while let Some(chunk) = stream.recv().await {
                        let chunk = chunk?;
                        if output.len().saturating_add(chunk.len()) > 100_000 {
                            return Err(OpenRouterError::InvalidResponse);
                        }
                        if serde_json::to_vec(&chunk).map_err(|_| OpenRouterError::InvalidResponse)?.len() > 200_000 {
                            return Err(OpenRouterError::InvalidResponse);
                        }
                        if let Some(events) = &events {
                            if events.send(("chat.delta", chunk.clone())).await.is_err() { return Err(OpenRouterError::Cancelled); }
                        }
                        output.push_str(&chunk);
                    }
                    if serde_json::to_vec(&output)
                        .map_err(|_| OpenRouterError::InvalidResponse)?
                        .len()
                        > 200_000
                    {
                        return Err(OpenRouterError::InvalidResponse);
                    }
                    Ok(output)
                }
                .await
            }
            #[cfg(test)]
            CloudProvider::Fake => {
                if let Some(events) = &events { if events.send(("chat.delta", "test cloud response".into())).await.is_err() { return Err(OpenRouterError::Cancelled); } }
                Ok("test cloud response".into())
            },
            #[cfg(test)]
            CloudProvider::FakeFailure => Err(OpenRouterError::RateLimited),
            #[cfg(test)]
            CloudProvider::FakeWaiting => std::future::pending().await,
            }} => output,
        }
    };
    match output {
        Ok(output) => {
            let db_storage = storage.clone();
            let id = response.id.clone();
            let db_conversation = conversation.clone();
            let result = tokio::task::spawn_blocking(move || -> Result<(), ()> {
                let mut db = db_storage.lock().map_err(|_| ())?;
                let transaction = db.transaction().map_err(|_| ())?;
                let message_id: String = transaction.query_row("INSERT INTO messages VALUES (lower(hex(randomblob(16))), ?1, 'assistant', ?2, 'completed', datetime('now')) RETURNING id", rusqlite::params![db_conversation, output], |row| row.get(0)).map_err(|_| ())?;
                transaction.execute("INSERT INTO turn_messages SELECT ?1, id FROM turns WHERE request_id = ?2", rusqlite::params![message_id, id]).map_err(|_| ())?;
                transaction.execute("INSERT INTO chat_requests VALUES (?1, ?2, ?3, ?4)", rusqlite::params![id, db_conversation, input, output]).map_err(|_| ())?;
                transaction.execute(
                    "UPDATE turns SET status = 'completed' WHERE request_id = ?1",
                    [&id],
                )
                .map_err(|_| ())?;
                transaction.commit().map_err(|_| ())?;
                Ok(())
            })
            .await;
            if result.is_ok_and(|r| r.is_ok()) {
                let db = storage.clone();
                let id = response.id.clone();
                let cached = tokio::task::spawn_blocking(move || {
                    db.lock().map_err(|_| ()).and_then(|db| {
                        db.query_row(
                            "SELECT output FROM chat_requests WHERE request_id = ?1",
                            [id],
                            |row| row.get::<_, String>(0),
                        )
                        .map_err(|_| ())
                    })
                })
                .await;
                if let Ok(Ok(text)) = cached {
                    response.result =
                        Some(serde_json::json!({"conversation_id":conversation,"text":text}));
                }
            }
            if response.result.is_none() {
                response.error = Some(loveme_protocol::Error {
                    code: "INTERNAL".into(),
                    message: "Unable to persist chat response".into(),
                });
            }
        }
        Err(error) => {
            let (code, message) = match error {
                OpenRouterError::Unauthorized => {
                    ("PROVIDER_UNAVAILABLE", "Check the provider API key")
                }
                OpenRouterError::RateLimited => ("QUOTA_EXCEEDED", "Provider rate limit reached"),
                OpenRouterError::InsufficientCredits => (
                    "PROVIDER_UNAVAILABLE",
                    "Provider account has insufficient credits",
                ),
                OpenRouterError::PricingUnavailable => (
                    "PROVIDER_UNAVAILABLE",
                    "Provider free pricing could not be verified",
                ),
                OpenRouterError::Cancelled => ("CANCELLED", "Chat request cancelled"),
                _ => ("PROVIDER_UNAVAILABLE", "Provider request failed"),
            };
            let db = storage.clone();
            let request_id = response.id.clone();
            let error_code = code.to_owned();
            let persisted = tokio::task::spawn_blocking(move || {
                db.lock().map_err(|_| ())?.execute("UPDATE turns SET status = 'failed', error_code = ?2 WHERE request_id = ?1 AND status = 'requesting'", rusqlite::params![request_id, error_code]).map_err(|_| ())
            }).await;
            if !matches!(persisted, Ok(Ok(1))) {
                response.error = Some(loveme_protocol::Error {
                    code: "INTERNAL".into(),
                    message: "Unable to persist failed chat status; outcome is uncertain".into(),
                });
                return response;
            }
            response.error = Some(loveme_protocol::Error {
                code: code.into(),
                message: message.into(),
            });
        }
    }
    response
}

fn chat(request: Request, storage: &Mutex<rusqlite::Connection>) -> loveme_protocol::Response {
    let mut response = loveme_protocol::Response {
        v: loveme_protocol::VERSION,
        id: request.id,
        result: None,
        error: None,
    };
    if response.id.len() > 256 {
        response.id.clear();
        response.error = Some(loveme_protocol::Error {
            code: "INVALID_ARGUMENT".into(),
            message: "Invalid chat parameters".into(),
        });
        return response;
    }
    let params = request.params.as_object();
    let conversation = params
        .and_then(|p| p.get("conversation_id"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty() && s.len() <= 256);
    let input = params
        .and_then(|p| p.get("text"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty() && s.len() <= 32 * 1024);
    let valid = request.v == loveme_protocol::VERSION
        && !response.id.is_empty()
        && response.id.len() <= 256
        && conversation.is_some()
        && match request.method.as_str() {
            "chat.send" => {
                input.is_some()
                    && params.is_some_and(|p| {
                        p.keys().all(|key| {
                            matches!(
                                key.as_str(),
                                "conversation_id" | "text" | "expected_provider"
                            )
                        }) && p
                            .get("expected_provider")
                            .is_none_or(|value| value.is_string())
                    })
            }
            "chat.history" => params.is_some_and(|p| {
                p.keys()
                    .all(|key| key == "conversation_id" || key == "after")
                    && p.get("after")
                        .is_none_or(|v| v.as_i64().is_some_and(|n| n >= 0))
            }),
            _ => false,
        };
    if !valid {
        response.error = Some(loveme_protocol::Error {
            code: "INVALID_ARGUMENT".into(),
            message: "Invalid chat parameters".into(),
        });
        return response;
    }
    if request.method == "chat.send"
        && params
            .and_then(|p| p.get("expected_provider"))
            .is_some_and(|value| value.as_str() != Some("mock"))
    {
        response.error = Some(loveme_protocol::Error {
            code: "CONFLICT".into(),
            message: "Active provider changed; check status before sending".into(),
        });
        return response;
    }
    let conversation = conversation.unwrap();
    let result = (|| -> Result<Option<serde_json::Value>, Box<dyn std::error::Error>> {
        let mut connection = storage
            .lock()
            .map_err(|_| io::Error::other("storage unavailable"))?;
        if request.method == "chat.history" {
            let after = params
                .and_then(|p| p.get("after"))
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            let rows = loveme_storage::history(&connection, conversation, after)?;
            let mut messages = Vec::new();
            let mut size = 0;
            let mut cursor = after;
            let mut more = false;
            for (id, role, content) in rows {
                let message = serde_json::json!({"role": role, "content": content});
                let item_size = serde_json::to_vec(&message)?.len() + 1;
                if messages.len() == 50 || size + item_size > 200_000 {
                    if messages.is_empty() {
                        return Err(io::Error::other("message exceeds history limit").into());
                    }
                    more = true;
                    break;
                }
                size += item_size;
                cursor = id;
                messages.push(message);
            }
            return Ok(Some(
                serde_json::json!({"messages": messages, "next_cursor": if more { Some(cursor) } else { None }}),
            ));
        }
        let input = input.unwrap();
        let provider = MockProvider::new(["I'm here. ♡"]);
        let stream = provider
            .chat(
                ChatRequest {
                    text: input.to_owned(),
                },
                Cancellation::default(),
            )
            .map_err(|_| io::Error::other("mock provider rejected request"))?;
        let mut output = String::new();
        for chunk in stream {
            output.push_str(&chunk.map_err(|_| io::Error::other("mock provider failed"))?);
        }
        let output = loveme_storage::append_exchange(
            &mut connection,
            &response.id,
            conversation,
            input,
            &output,
        )?;
        Ok(output.map(|text| serde_json::json!({"conversation_id": conversation, "text": text})))
    })();
    match result {
        Ok(Some(result)) => response.result = Some(result),
        Ok(None) => {
            response.error = Some(loveme_protocol::Error {
                code: "CONFLICT".into(),
                message: "Request ID already used with different chat input".into(),
            })
        }
        Err(_) => {
            response.error = Some(loveme_protocol::Error {
                code: "INTERNAL".into(),
                message: "Unable to complete chat request".into(),
            })
        }
    }
    response
}

fn main() -> io::Result<()> {
    let api_key = std::env::var("OPENROUTER_API_KEY");
    std::env::remove_var("OPENROUTER_API_KEY");
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(run(api_key))
}

async fn run(api_key: Result<String, std::env::VarError>) -> io::Result<()> {
    let key = api_key.ok();
    let explicit = match provider_choice(std::env::var("LOVEME_PROVIDER"))? {
        ProviderChoice::Auto => None,
        ProviderChoice::OpenRouter => Some("openrouter"),
        ProviderChoice::Ovh => Some("ovh"),
        ProviderChoice::Claude => Some("claude"),
        ProviderChoice::Mock => Some("mock"),
    };
    let selection = match explicit {
        Some(id) => providers::build(id, key.as_deref())
            .map_err(|(_, message)| io::Error::new(io::ErrorKind::InvalidInput, message))?,
        None => providers::auto_select(),
    };
    if let Some(notice) = providers::privacy_notice(selection.name) {
        eprintln!("{notice}");
    }
    let cloud = providers::ProviderHandle::new(selection, key);
    let directory = loveme_protocol::runtime_directory()?;
    match fs::create_dir(&directory) {
        Ok(()) => fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))?,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
        Err(error) => return Err(error),
    }
    let metadata = fs::symlink_metadata(&directory)?;
    // SAFETY: geteuid has no preconditions.
    if !metadata.is_dir()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.permissions().mode() & 0o077 != 0
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "loveme runtime directory is not private",
        ));
    }
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(directory.join("daemon.lock"))?;
    // SAFETY: lock owns a valid file descriptor for the life of the daemon.
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err(io::Error::new(
            io::ErrorKind::AddrInUse,
            "daemon already running",
        ));
    }
    let data_directory = loveme_storage::data_directory().map_err(io::Error::other)?;
    let storage = Arc::new(Mutex::new(loveme_storage::open(&data_directory).map_err(
        |error| io::Error::other(format!("storage initialization failed: {error}")),
    )?));
    storage.lock().map_err(|_| io::Error::other("storage unavailable"))?.execute("UPDATE turns SET status = 'failed', error_code = 'INTERRUPTED' WHERE status = 'requesting'", []).map_err(io::Error::other)?;
    let socket = directory.join("daemon.sock");
    if socket.exists() {
        fs::remove_file(&socket)?;
    }
    let listener = UnixListener::bind(&socket)?;
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;
    let monitor = Arc::new(Mutex::new(system::new_monitor()?));
    let clients = Arc::new(Semaphore::new(32));
    let (shutdown_tx, mut shutdown_rx) = mpsc::channel(1);
    let (stopping_tx, stopping_rx) = watch::channel(false);
    let reminders_changed = Arc::new(Notify::new());
    let reminder_task = tokio::spawn(run_reminders(
        storage.clone(),
        reminders_changed.clone(),
        stopping_rx.clone(),
    ));
    let mut client_tasks = JoinSet::new();
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    loop {
        tokio::select! {
            _ = client_tasks.join_next(), if !client_tasks.is_empty() => {},
            _ = terminate.recv() => break,
            _ = shutdown_rx.recv() => break,
            result = listener.accept() => {
                let (stream, _) = result?;
                if let Ok(permit) = clients.clone().try_acquire_owned() {
                    let shutdown = shutdown_tx.clone();
                    let storage = storage.clone();
                    let stopping = stopping_rx.clone();
                    let reminders_changed = reminders_changed.clone();
                    let cloud = cloud.clone();
                    let monitor = monitor.clone();
                    client_tasks.spawn(async move { let _permit = permit; let _ = serve(stream, shutdown, storage, stopping, reminders_changed, cloud, monitor).await; });
                }
            }
            result = tokio::signal::ctrl_c() => { result?; break; }
        }
    }
    let _ = stopping_tx.send(true);
    let _ = reminder_task.await;
    while client_tasks.join_next().await.is_some() {}
    fs::remove_file(socket)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_configuration_auto_selects_by_default_and_respects_explicit_choices() {
        assert_eq!(
            provider_choice(Err(std::env::VarError::NotPresent)).unwrap(),
            ProviderChoice::Auto
        );
        assert_eq!(
            provider_choice(Ok("mock".into())).unwrap(),
            ProviderChoice::Mock
        );
        assert_eq!(
            provider_choice(Ok("claude".into())).unwrap(),
            ProviderChoice::Claude
        );
        assert!(provider_choice(Ok("unknown".into())).is_err());
    }

    #[tokio::test]
    async fn chat_is_refused_until_a_connection_is_chosen() {
        let directory =
            std::env::temp_dir().join(format!("loveme-none-test-{}", std::process::id()));
        let storage = Arc::new(Mutex::new(loveme_storage::open(&directory).unwrap()));
        let (shutdown, _shutdown_rx) = mpsc::channel(1);
        let (_stop, stopping) = watch::channel(false);
        let (server, mut client) = UnixStream::pair().unwrap();
        let handle = providers::ProviderHandle::new(providers::Selection::none(), None);
        let handler = tokio::spawn(serve(
            server,
            shutdown,
            storage,
            stopping,
            Arc::new(Notify::new()),
            handle.clone(),
            Arc::new(Mutex::new(system::new_monitor().unwrap())),
        ));
        client
            .write_all(b"{\"v\":1,\"id\":\"a\",\"method\":\"status.get\",\"params\":{}}\n{\"v\":1,\"id\":\"b\",\"method\":\"chat.send\",\"params\":{\"conversation_id\":\"c\",\"text\":\"hi\",\"expected_provider\":\"none\"}}\n{\"v\":1,\"id\":\"c\",\"method\":\"provider.set\",\"params\":{\"provider\":\"mock\"}}\n{\"v\":1,\"id\":\"d\",\"method\":\"status.get\",\"params\":{}}\n")
            .await
            .unwrap();
        let mut reader = BufReader::new(client);
        let mut lines = Vec::new();
        for _ in 0..4 {
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            lines.push(serde_json::from_str::<serde_json::Value>(&line).unwrap());
        }
        assert_eq!(lines[0]["result"]["provider"], "none");
        assert_eq!(lines[1]["error"]["code"], "PROVIDER_UNAVAILABLE");
        assert_eq!(lines[2]["result"]["active"], "mock");
        assert_eq!(lines[3]["result"]["provider"], "mock");
        drop(reader);
        handler.abort();
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn profile_ipc_persists_preferred_name_and_personalizes_cloud_context() {
        let directory =
            std::env::temp_dir().join(format!("loveme-profile-ipc-{}", std::process::id()));
        let storage = Mutex::new(loveme_storage::open(&directory).unwrap());
        let request = |method: &str, params| Request {
            v: loveme_protocol::VERSION,
            id: "profile-test".into(),
            method: method.into(),
            params,
        };
        let empty = profile(request("profile.get", serde_json::json!({})), &storage);
        let empty = empty.result.unwrap();
        assert_eq!(empty["preferred_name"], serde_json::Value::Null);
        assert_eq!(empty["language"], "auto");
        assert_eq!(empty["tone"], "warm");
        let saved = profile(
            request(
                "profile.set",
                serde_json::json!({"preferred_name":" Luna ","language":"es","tone":"playful"}),
            ),
            &storage,
        );
        let saved = saved.result.unwrap();
        assert_eq!(saved["preferred_name"], "Luna");
        assert_eq!(saved["language"], "es");
        assert_eq!(saved["tone"], "playful");
        let invalid = profile(
            request(
                "profile.set",
                serde_json::json!({"preferred_name":"","language":"fr","tone":"playful"}),
            ),
            &storage,
        );
        assert_eq!(invalid.error.unwrap().code, "INVALID_ARGUMENT");
        let db = storage.lock().unwrap();
        let context =
            cloud_context(&db, "one", "current", &companion::Settings::default()).unwrap();
        assert_eq!(context[0].role, "system");
        assert!(context[0].content.contains("Luna"));
        assert!(context[0].content.contains("naturally and sparingly"));
        assert!(context[0].content.contains("Reply in Spanish"));
        assert!(context[0].content.contains("playful tone"));
        drop(db);
        drop(storage);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[tokio::test]
    async fn disconnected_stream_cancels_idle_provider() {
        let directory =
            std::env::temp_dir().join(format!("loveme-stream-disconnect-{}", std::process::id()));
        let storage = Arc::new(Mutex::new(loveme_storage::open(&directory).unwrap()));
        let cloud = Arc::new(CloudState {
            provider: CloudProvider::FakeWaiting,
            active: Mutex::new(HashMap::new()),
            cancellations: Mutex::new(HashMap::new()),
        });
        let (shutdown, _shutdown_rx) = mpsc::channel(1);
        let (_stop, stopping) = watch::channel(false);
        let (server, mut client) = UnixStream::pair().unwrap();
        let handler = tokio::spawn(serve(
            server,
            shutdown,
            storage.clone(),
            stopping,
            Arc::new(Notify::new()),
            Some(cloud),
            Arc::new(Mutex::new(system::new_monitor().unwrap())),
        ));
        client.write_all(b"{\"v\":1,\"id\":\"disconnect\",\"method\":\"chat.stream\",\"params\":{\"conversation_id\":\"one\",\"text\":\"hello\",\"expected_provider\":\"mock\"}}\n").await.unwrap();
        let mut reader = BufReader::new(client);
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&line).unwrap()["event"],
            "chat.started"
        );
        drop(reader);
        tokio::time::timeout(Duration::from_secs(1), handler)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let status: String = storage
            .lock()
            .unwrap()
            .query_row(
                "SELECT status FROM turns WHERE request_id = 'disconnect'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(status, "failed");
        drop(storage);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[tokio::test]
    async fn ovh_status_and_capabilities_are_exposed_without_network() {
        let directory =
            std::env::temp_dir().join(format!("loveme-ovh-status-test-{}", std::process::id()));
        let storage = Arc::new(Mutex::new(loveme_storage::open(&directory).unwrap()));
        let cloud = Arc::new(CloudState {
            provider: CloudProvider::Ovh(Ovh::new().unwrap()),
            active: Mutex::new(HashMap::new()),
            cancellations: Mutex::new(HashMap::new()),
        });
        let (shutdown, _shutdown_rx) = mpsc::channel(1);
        let (stop, stopping) = watch::channel(false);
        let (server, mut client) = UnixStream::pair().unwrap();
        let handler = tokio::spawn(serve(
            server,
            shutdown,
            storage.clone(),
            stopping,
            Arc::new(Notify::new()),
            Some(cloud),
            Arc::new(Mutex::new(system::new_monitor().unwrap())),
        ));
        client
            .write_all(b"{\"v\":1,\"id\":\"status\",\"method\":\"status.get\"}\n")
            .await
            .unwrap();
        let mut reader = BufReader::new(client);
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&line).unwrap()["result"]["provider"],
            "ovh"
        );
        reader
            .get_mut()
            .write_all(b"{\"v\":1,\"id\":\"hello\",\"method\":\"hello\"}\n")
            .await
            .unwrap();
        line.clear();
        reader.read_line(&mut line).await.unwrap();
        let hello: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert!(hello["result"]["capabilities"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("chat.stream")));
        assert!(OVH_PRIVACY_NOTICE.contains("recent messages from the same conversation"));
        stop.send(true).unwrap();
        handler.await.unwrap().unwrap();
        drop(storage);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[tokio::test]
    async fn stream_ipc_sends_ordered_events_and_allows_cancellation() {
        let directory =
            std::env::temp_dir().join(format!("loveme-stream-ipc-test-{}", std::process::id()));
        let storage = Arc::new(Mutex::new(loveme_storage::open(&directory).unwrap()));
        let cloud = Arc::new(CloudState {
            provider: CloudProvider::FakeWaiting,
            active: Mutex::new(HashMap::new()),
            cancellations: Mutex::new(HashMap::new()),
        });
        let (shutdown, _shutdown_rx) = mpsc::channel(1);
        let (stop, stopping) = watch::channel(false);
        let reminders_changed = Arc::new(Notify::new());
        let (server, mut client) = UnixStream::pair().unwrap();
        let handler = tokio::spawn(serve(
            server,
            shutdown.clone(),
            storage.clone(),
            stopping.clone(),
            reminders_changed.clone(),
            Some(cloud.clone()),
            Arc::new(Mutex::new(system::new_monitor().unwrap())),
        ));
        client.write_all(b"{\"v\":1,\"id\":\"stream\",\"method\":\"chat.stream\",\"params\":{\"conversation_id\":\"one\",\"text\":\"hello\",\"expected_provider\":\"mock\"}}\n").await.unwrap();
        let mut reader = BufReader::new(client);
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        let event: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(event["event"], "chat.started");
        assert_eq!(event["seq"], 1);
        assert_eq!(event["data"]["turn_id"], "stream");
        let (server, mut cancelling) = UnixStream::pair().unwrap();
        let cancel_handler = tokio::spawn(serve(
            server,
            shutdown,
            storage.clone(),
            stopping,
            reminders_changed,
            Some(cloud),
            Arc::new(Mutex::new(system::new_monitor().unwrap())),
        ));
        cancelling.write_all(b"{\"v\":1,\"id\":\"cancel\",\"method\":\"chat.cancel\",\"params\":{\"turn_id\":\"stream\"}}\n").await.unwrap();
        let mut cancellation = String::new();
        BufReader::new(cancelling)
            .read_line(&mut cancellation)
            .await
            .unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&cancellation).unwrap()["result"]
                ["requested"],
            true
        );
        line.clear();
        reader.read_line(&mut line).await.unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&line).unwrap()["error"]["code"],
            "CANCELLED"
        );
        stop.send(true).unwrap();
        handler.await.unwrap().unwrap();
        cancel_handler.await.unwrap().unwrap();
        drop(storage);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[tokio::test]
    async fn cloud_stream_emits_deltas_and_cancel_persists_status() {
        let directory =
            std::env::temp_dir().join(format!("loveme-stream-test-{}", std::process::id()));
        let storage = Arc::new(Mutex::new(loveme_storage::open(&directory).unwrap()));
        let (stop, stopping) = watch::channel(false);
        let request = |id: &str| Request {
            v: 1,
            id: id.into(),
            method: "chat.stream".into(),
            params: serde_json::json!({"conversation_id":"one", "text":"hello", "expected_provider":"mock"}),
        };
        let cloud = CloudState {
            provider: CloudProvider::Fake,
            active: Mutex::new(HashMap::new()),
            cancellations: Mutex::new(HashMap::new()),
        };
        let (events, mut receiver) = mpsc::channel(16);
        let response = chat_cloud_with_events(
            request("stream"),
            storage.clone(),
            &cloud,
            stopping.clone(),
            Some(events),
        )
        .await;
        assert_eq!(response.result.unwrap()["text"], "test cloud response");
        assert_eq!(
            receiver.recv().await,
            Some(("chat.started", "stream".into()))
        );
        assert_eq!(
            receiver.recv().await,
            Some(("chat.delta", "test cloud response".into()))
        );
        let waiting = CloudState {
            provider: CloudProvider::FakeWaiting,
            active: Mutex::new(HashMap::new()),
            cancellations: Mutex::new(HashMap::new()),
        };
        let (events, mut receiver) = mpsc::channel(16);
        let operation = chat_cloud_with_events(
            request("cancel-me"),
            storage.clone(),
            &waiting,
            stopping,
            Some(events),
        );
        let cancellation = async {
            assert_eq!(
                receiver.recv().await,
                Some(("chat.started", "cancel-me".into()))
            );
            cancel_cloud(
                Request {
                    v: 1,
                    id: "cancel".into(),
                    method: "chat.cancel".into(),
                    params: serde_json::json!({"turn_id":"cancel-me"}),
                },
                &waiting,
            )
        };
        let (result, cancelled) = tokio::join!(operation, cancellation);
        assert_eq!(cancelled.result.unwrap()["requested"], true);
        assert_eq!(result.error.unwrap().code, "CANCELLED");
        let status: String = storage
            .lock()
            .unwrap()
            .query_row(
                "SELECT status FROM turns WHERE request_id = 'cancel-me'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(status, "failed");
        drop(stop);
        drop(storage);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn cloud_notice_explains_historical_data_sent() {
        assert!(CLOUD_PRIVACY_NOTICE.contains("recent messages from the same conversation"));
        assert!(CLOUD_PRIVACY_NOTICE.contains("previously written with the mock provider"));
    }

    #[test]
    fn cloud_context_is_recent_bounded_and_conversation_scoped() {
        let directory =
            std::env::temp_dir().join(format!("loveme-context-test-{}", std::process::id()));
        let mut db = loveme_storage::open(&directory).unwrap();
        loveme_storage::append_exchange(&mut db, "other", "other", "private other", "hidden")
            .unwrap();
        for index in 0..12 {
            loveme_storage::append_exchange(
                &mut db,
                &format!("context-{index}"),
                "one",
                &format!("user-{index}"),
                &format!("assistant-{index}"),
            )
            .unwrap();
        }
        reserve_cloud_chat(&mut db, "current", "one", "current question", "test").unwrap();
        let context =
            cloud_context(&db, "one", "current", &companion::Settings::default()).unwrap();
        assert_eq!(context.len(), MAX_CONTEXT_MESSAGES);
        assert_eq!(context.last().unwrap().content, "current question");
        assert!(context.iter().all(|item| item.content != "private other"));
        assert!(context.iter().map(|item| item.content.len()).sum::<usize>() <= MAX_CONTEXT_BYTES);
        assert!(context[0].content.starts_with("You are Loveme"));
        assert_eq!(context[1].content, "user-5");
        db.execute(
            "UPDATE turns SET status = 'failed' WHERE request_id = 'current'",
            [],
        )
        .unwrap();
        reserve_cloud_chat(&mut db, "cancelled", "one", "cancelled content", "test").unwrap();
        db.execute(
            "UPDATE turns SET status = 'cancelled' WHERE request_id = 'cancelled'",
            [],
        )
        .unwrap();
        reserve_cloud_chat(&mut db, "uncertain", "one", "uncertain content", "test").unwrap();
        loveme_storage::append_exchange(
            &mut db,
            "large",
            "one",
            &"u".repeat(32768),
            &"a".repeat(32768),
        )
        .unwrap();
        reserve_cloud_chat(&mut db, "large-current", "one", "latest", "test").unwrap();
        let bounded =
            cloud_context(&db, "one", "large-current", &companion::Settings::default()).unwrap();
        assert!(bounded.iter().map(|item| item.content.len()).sum::<usize>() <= MAX_CONTEXT_BYTES);
        assert_eq!(bounded.last().unwrap().content, "latest");
        assert!(bounded
            .iter()
            .all(|message| message.content != "current question"));
        assert!(bounded
            .iter()
            .all(|message| message.content != "cancelled content"
                && message.content != "uncertain content"));
        assert!(bounded.len() < MAX_CONTEXT_MESSAGES);
        drop(db);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[tokio::test]
    async fn cloud_shutdown_cancels_active_turns_and_other_conversations_can_run() {
        let directory =
            std::env::temp_dir().join(format!("loveme-cloud-cancel-test-{}", std::process::id()));
        let storage = Arc::new(Mutex::new(loveme_storage::open(&directory).unwrap()));
        let cloud = Arc::new(CloudState {
            provider: CloudProvider::FakeWaiting,
            active: Mutex::new(HashMap::new()),
            cancellations: Mutex::new(HashMap::new()),
        });
        let (stop, stopping) = watch::channel(false);
        let mut tasks = JoinSet::new();
        for (id, conversation) in [("a", "one"), ("b", "one"), ("c", "two")] {
            let storage = storage.clone();
            let cloud = cloud.clone();
            let stopping = stopping.clone();
            tasks.spawn(async move {
                chat_cloud(
                    Request {
                        v: 1,
                        id: id.into(),
                        method: "chat.send".into(),
                        params: serde_json::json!({"conversation_id":conversation,"text":"hello", "expected_provider":"mock"}),
                    },
                    storage,
                    &cloud,
                    stopping,
                )
                .await
            });
        }
        let mut count = 0;
        for _ in 0..100 {
            count = storage
                .lock()
                .unwrap()
                .query_row(
                    "SELECT count(*) FROM turns WHERE status = 'requesting'",
                    [],
                    |row| row.get::<_, i64>(0),
                )
                .unwrap();
            if count == 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(count, 2);
        stop.send(true).unwrap();
        while let Some(result) = tasks.join_next().await {
            assert_eq!(result.unwrap().error.unwrap().code, "CANCELLED");
        }
        let failed: i64 = storage
            .lock()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM turns WHERE status = 'failed' AND error_code = 'CANCELLED'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(failed, 2);
        drop(storage);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[tokio::test]
    async fn cloud_chat_persists_and_deduplicates_without_network() {
        let directory =
            std::env::temp_dir().join(format!("loveme-cloud-test-{}", std::process::id()));
        let storage = Arc::new(Mutex::new(loveme_storage::open(&directory).unwrap()));
        let cloud = CloudState {
            provider: CloudProvider::Fake,
            active: Mutex::new(HashMap::new()),
            cancellations: Mutex::new(HashMap::new()),
        };
        let (_stopping_tx, stopping) = watch::channel(false);
        let request = |id: &str, text: &str| Request {
            v: 1,
            id: id.into(),
            method: "chat.send".into(),
            params: serde_json::json!({"conversation_id":"c", "text":text, "expected_provider":"mock"}),
        };
        let mismatch = Request {
            v: 1,
            id: "wrong-provider".into(),
            method: "chat.send".into(),
            params: serde_json::json!({"conversation_id":"c", "text":"private", "expected_provider":"ovh"}),
        };
        assert_eq!(
            chat_cloud(mismatch, storage.clone(), &cloud, stopping.clone())
                .await
                .error
                .unwrap()
                .code,
            "CONFLICT"
        );
        let missing = Request {
            v: 1,
            id: "missing-provider".into(),
            method: "chat.send".into(),
            params: serde_json::json!({"conversation_id":"c", "text":"private"}),
        };
        assert_eq!(
            chat_cloud(missing, storage.clone(), &cloud, stopping.clone())
                .await
                .error
                .unwrap()
                .code,
            "INVALID_ARGUMENT"
        );
        let rows: i64 = storage
            .lock()
            .unwrap()
            .query_row("SELECT count(*) FROM messages", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, 0);
        let (first, retry) = tokio::join!(
            chat_cloud(
                request("one", "hello"),
                storage.clone(),
                &cloud,
                stopping.clone()
            ),
            chat_cloud(
                request("one", "hello"),
                storage.clone(),
                &cloud,
                stopping.clone()
            )
        );
        assert_eq!(first.result.unwrap()["text"], "test cloud response");
        assert_eq!(retry.result.unwrap()["text"], "test cloud response");
        assert_eq!(
            chat_cloud(
                request("one", "other"),
                storage.clone(),
                &cloud,
                stopping.clone()
            )
            .await
            .error
            .unwrap()
            .code,
            "CONFLICT"
        );
        let count: i64 = storage
            .lock()
            .unwrap()
            .query_row("SELECT count(*) FROM messages", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 2);
        let status: String = storage
            .lock()
            .unwrap()
            .query_row(
                "SELECT status FROM turns WHERE request_id = 'one'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(status, "completed");
        let failing = CloudState {
            provider: CloudProvider::FakeFailure,
            active: Mutex::new(HashMap::new()),
            cancellations: Mutex::new(HashMap::new()),
        };
        let failed = chat_cloud(
            request("fail", "private input"),
            storage.clone(),
            &failing,
            stopping.clone(),
        )
        .await;
        assert_eq!(failed.error.unwrap().code, "QUOTA_EXCEEDED");
        let failure: (String, String) = storage
            .lock()
            .unwrap()
            .query_row(
                "SELECT status, error_code FROM turns WHERE request_id = 'fail'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(failure, ("failed".into(), "QUOTA_EXCEEDED".into()));
        storage.lock().unwrap().execute_batch("CREATE TRIGGER fail_turn_update BEFORE UPDATE ON turns WHEN NEW.request_id = 'db-fail' BEGIN SELECT RAISE(FAIL, 'test failure'); END;").unwrap();
        let failed_persistence = chat_cloud(
            request("db-fail", "hello"),
            storage.clone(),
            &failing,
            stopping.clone(),
        )
        .await;
        assert_eq!(failed_persistence.error.unwrap().code, "INTERNAL");
        let stored: i64 = storage
            .lock()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM messages WHERE role = 'user' AND content = 'private input'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(stored, 1);
        assert!(matches!(
            reserve_cloud_chat(
                &mut storage.lock().unwrap(),
                "uncertain",
                "c",
                "hello",
                "test"
            )
            .unwrap(),
            ChatReservation::Ready
        ));
        assert_eq!(
            chat_cloud(
                request("uncertain", "hello"),
                storage.clone(),
                &cloud,
                stopping.clone()
            )
            .await
            .error
            .unwrap()
            .code,
            "CONFLICT"
        );
        drop(storage);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn reminder_failure_does_not_block_later_notifications_or_large_batches() {
        let directory =
            std::env::temp_dir().join(format!("loveme-reminder-drain-test-{}", std::process::id()));
        let storage = Mutex::new(loveme_storage::open(&directory).unwrap());
        {
            let mut connection = storage.lock().unwrap();
            for index in 0..102 {
                loveme_storage::schedule_reminder(
                    &mut connection,
                    &format!("drain-{index}"),
                    &format!("reminder-{index}"),
                    1,
                )
                .unwrap();
            }
        }
        let mut deliveries = Vec::new();
        for _ in 0..102 {
            let delay = process_reminders(&storage, |title| {
                deliveries.push(title.to_owned());
                title != "reminder-0"
            })
            .unwrap();
            assert_eq!(delay, Duration::ZERO);
        }
        assert_eq!(deliveries.len(), 102);
        assert_eq!(deliveries[0], "reminder-0");
        let delay = process_reminders(&storage, |_| {
            panic!("failed notification must wait before retry")
        })
        .unwrap();
        assert!(delay > Duration::ZERO);
        let connection = storage.lock().unwrap();
        let (pending, delivered): (i64, i64) = connection
            .query_row(
                "SELECT sum(status = 'pending'), sum(status = 'delivered') FROM outbox",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!((pending, delivered), (1, 101));
        drop(connection);
        drop(storage);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn explicit_memories_require_consent_and_support_edit_and_delete() {
        let directory =
            std::env::temp_dir().join(format!("loveme-memory-test-{}", std::process::id()));
        let storage = Mutex::new(loveme_storage::open(&directory).unwrap());
        let request = |id: &str, method: &str, params| Request {
            v: 1,
            id: id.into(),
            method: method.into(),
            params,
        };
        let denied = memory(
            request(
                "denied",
                "memory.create",
                serde_json::json!({"category":"preference","content":"tea","consent":false}),
            ),
            &storage,
        );
        assert_eq!(denied.error.unwrap().code, "INVALID_ARGUMENT");
        let created = memory(
            request(
                "create",
                "memory.create",
                serde_json::json!({"category":"preference","content":"tea","consent":true}),
            ),
            &storage,
        );
        let id = created.result.unwrap()["id"].as_str().unwrap().to_owned();
        let retry = memory(
            request(
                "create",
                "memory.create",
                serde_json::json!({"category":"preference","content":"tea","consent":true}),
            ),
            &storage,
        );
        assert_eq!(retry.result.unwrap()["id"], id);
        let edited = memory(
            request(
                "edit",
                "memory.update",
                serde_json::json!({"id":id,"category":"habit","content":"walk"}),
            ),
            &storage,
        );
        assert_eq!(edited.result.unwrap()["updated"], true);
        let replay = memory(
            request(
                "edit",
                "memory.update",
                serde_json::json!({"id":id,"category":"habit","content":"walk"}),
            ),
            &storage,
        );
        assert_eq!(replay.result.unwrap()["updated"], true);
        let other_edit = memory(
            request(
                "edit2",
                "memory.update",
                serde_json::json!({"id":id,"category":"habit","content":"run"}),
            ),
            &storage,
        );
        assert_eq!(other_edit.result.unwrap()["updated"], true);
        let stale_retry = memory(
            request(
                "edit",
                "memory.update",
                serde_json::json!({"id":id,"category":"habit","content":"walk"}),
            ),
            &storage,
        );
        assert_eq!(stale_retry.error.unwrap().code, "CONFLICT");
        let listed = memory(
            request("list", "memory.list", serde_json::json!({})),
            &storage,
        );
        assert_eq!(listed.result.unwrap()["memories"][0]["content"], "run");
        let deleted = memory(
            request("delete", "memory.delete", serde_json::json!({"id":id})),
            &storage,
        );
        assert_eq!(deleted.result.unwrap()["deleted"], true);
        let retry_delete = memory(
            request("delete", "memory.delete", serde_json::json!({"id":id})),
            &storage,
        );
        assert_eq!(retry_delete.result.unwrap()["deleted"], true);
        let reused = memory(
            request(
                "delete",
                "memory.delete",
                serde_json::json!({"id":"different"}),
            ),
            &storage,
        );
        assert_eq!(reused.error.unwrap().code, "CONFLICT");
        let retry = memory(
            request(
                "create",
                "memory.create",
                serde_json::json!({"category":"preference","content":"tea","consent":true}),
            ),
            &storage,
        );
        assert_eq!(retry.error.unwrap().code, "CONFLICT");
        let listed = memory(
            request("list2", "memory.list", serde_json::json!({})),
            &storage,
        );
        assert!(listed.result.unwrap()["memories"]
            .as_array()
            .unwrap()
            .is_empty());
        let connection = storage.lock().unwrap();
        let retained: i64 = connection.query_row("SELECT count(*) FROM memory_mutations WHERE memory_id = ?1 AND (category IS NOT NULL OR content IS NOT NULL)", [&id], |row| row.get(0)).unwrap();
        assert_eq!(retained, 0);
        let matches: i64 = connection
            .query_row(
                "SELECT count(*) FROM memories_fts WHERE memories_fts MATCH 'walk'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(matches, 0);
        drop(connection);
        drop(storage);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn reminders_validate_and_deduplicate_requests() {
        let directory =
            std::env::temp_dir().join(format!("loveme-reminder-test-{}", std::process::id()));
        let storage = Mutex::new(loveme_storage::open(&directory).unwrap());
        let request = |id: &str, title: &str, due_epoch: i64| Request {
            v: 1,
            id: id.into(),
            method: "reminders.create".into(),
            params: serde_json::json!({"title":title,"due_epoch":due_epoch}),
        };
        let first = reminders(request("r1", "Rest", 100), &storage)
            .result
            .unwrap();
        assert_eq!(
            reminders(request("r1", "Rest", 100), &storage)
                .result
                .unwrap(),
            first
        );
        assert_eq!(
            reminders(request("r1", "Other", 100), &storage)
                .error
                .unwrap()
                .code,
            "CONFLICT"
        );
        assert_eq!(
            reminders(request("r2", "", 100), &storage)
                .error
                .unwrap()
                .code,
            "INVALID_ARGUMENT"
        );
        assert_eq!(
            reminders(request("r3", "Rest", -1), &storage)
                .error
                .unwrap()
                .code,
            "INVALID_ARGUMENT"
        );
        for method in ["chat.send", "tasks.list"] {
            let request = Request {
                v: 1,
                id: "x".repeat(257),
                method: method.into(),
                params: serde_json::json!({}),
            };
            let response = if method.starts_with("chat.") {
                chat(request, &storage)
            } else {
                tasks(request, &storage)
            };
            assert_eq!(response.error.unwrap().code, "INVALID_ARGUMENT");
            assert!(response.id.is_empty());
        }
        drop(storage);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn tasks_are_persisted_and_validate_input() {
        let directory =
            std::env::temp_dir().join(format!("loveme-task-test-{}", std::process::id()));
        let storage = Mutex::new(loveme_storage::open(&directory).unwrap());
        let request = |method: &str, params| Request {
            v: 1,
            id: "test".into(),
            method: method.into(),
            params,
        };
        let invalid = tasks(
            request("tasks.create", serde_json::json!({"title":" "})),
            &storage,
        );
        assert_eq!(invalid.error.unwrap().code, "INVALID_ARGUMENT");
        let created = tasks(
            request(
                "tasks.create",
                serde_json::json!({"title":"Read", "notes":"Soon"}),
            ),
            &storage,
        );
        let id = created.result.unwrap()["id"].as_str().unwrap().to_owned();
        let retried = tasks(
            request(
                "tasks.create",
                serde_json::json!({"title":"Read", "notes":"Soon"}),
            ),
            &storage,
        );
        assert_eq!(retried.result.unwrap()["id"], id);
        let conflict = tasks(
            request("tasks.create", serde_json::json!({"title":"Different"})),
            &storage,
        );
        assert_eq!(conflict.error.unwrap().code, "CONFLICT");
        drop(storage);
        let storage = Mutex::new(loveme_storage::open(&directory).unwrap());
        let retried_after_restart = tasks(
            request(
                "tasks.create",
                serde_json::json!({"title":"Read", "notes":"Soon"}),
            ),
            &storage,
        );
        assert_eq!(retried_after_restart.result.unwrap()["id"], id);
        let listed = tasks(
            request(
                "tasks.list",
                serde_json::json!({"status":"pending", "limit":10}),
            ),
            &storage,
        );
        assert_eq!(listed.result.unwrap()["tasks"][0]["title"], "Read");
        let completed = tasks(
            request("tasks.complete", serde_json::json!({"id": id})),
            &storage,
        );
        assert_eq!(completed.result.unwrap()["status"], "completed");
        let missing = tasks(
            request("tasks.complete", serde_json::json!({"id":"missing"})),
            &storage,
        );
        assert_eq!(missing.error.unwrap().code, "INVALID_ARGUMENT");
        let listed = tasks(
            request("tasks.list", serde_json::json!({"status":"completed"})),
            &storage,
        );
        assert_eq!(listed.result.unwrap()["tasks"].as_array().unwrap().len(), 1);
        for index in 0..15 {
            let request = Request {
                v: 1,
                id: format!("large-task-{index}"),
                method: "tasks.create".into(),
                params: serde_json::json!({"title":"Large", "notes": "x".repeat(16384)}),
            };
            assert!(tasks(request, &storage).error.is_none());
        }
        let first = tasks(
            request("tasks.list", serde_json::json!({"status":"pending"})),
            &storage,
        )
        .result
        .unwrap();
        assert!(serde_json::to_vec(&first).unwrap().len() < 200_256);
        let count = first["tasks"].as_array().unwrap().len();
        let after = first["next_cursor"].as_i64().unwrap();
        let second = tasks(
            request(
                "tasks.list",
                serde_json::json!({"status":"pending", "after":after}),
            ),
            &storage,
        )
        .result
        .unwrap();
        assert_eq!(count + second["tasks"].as_array().unwrap().len(), 15);
        let oversized_id = Request {
            v: 1,
            id: "x".repeat(257),
            method: "tasks.list".into(),
            params: serde_json::json!({}),
        };
        assert_eq!(
            tasks(oversized_id, &storage).error.unwrap().code,
            "INVALID_ARGUMENT"
        );
        drop(storage);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn chat_exchange_is_persisted_and_validated() {
        let directory =
            std::env::temp_dir().join(format!("loveme-chat-test-{}", std::process::id()));
        let storage = Mutex::new(loveme_storage::open(&directory).unwrap());
        let request = |method: &str, params| Request {
            v: 1,
            id: "test".into(),
            method: method.into(),
            params,
        };
        let mismatch = chat(
            request(
                "chat.send",
                serde_json::json!({"conversation_id":"c1", "text":"private", "expected_provider":"ovh"}),
            ),
            &storage,
        );
        assert_eq!(mismatch.error.unwrap().code, "CONFLICT");
        let sent = chat(
            request(
                "chat.send",
                serde_json::json!({"conversation_id":"c1", "text":"hello"}),
            ),
            &storage,
        );
        assert_eq!(sent.result.unwrap()["text"], "I'm here. ♡");
        let retry = chat(
            request(
                "chat.send",
                serde_json::json!({"conversation_id":"c1", "text":"hello"}),
            ),
            &storage,
        );
        assert_eq!(retry.result.unwrap()["text"], "I'm here. ♡");
        let conflict = chat(
            request(
                "chat.send",
                serde_json::json!({"conversation_id":"c1", "text":"different"}),
            ),
            &storage,
        );
        assert_eq!(conflict.error.unwrap().code, "CONFLICT");
        let history = chat(
            request("chat.history", serde_json::json!({"conversation_id":"c1"})),
            &storage,
        );
        assert_eq!(
            history.result.unwrap()["messages"],
            serde_json::json!([{"role":"user", "content":"hello"}, {"role":"assistant", "content":"I'm here. ♡"}])
        );
        let invalid = chat(
            request(
                "chat.send",
                serde_json::json!({"conversation_id":"c1", "text":"", "extra":true}),
            ),
            &storage,
        );
        assert_eq!(invalid.error.unwrap().code, "INVALID_ARGUMENT");
        for index in 0..26 {
            let request = Request {
                v: 1,
                id: format!("another-{index}"),
                method: "chat.send".into(),
                params: serde_json::json!({"conversation_id":"c1", "text":"hi"}),
            };
            assert!(chat(request, &storage).error.is_none());
        }
        let page = chat(
            request("chat.history", serde_json::json!({"conversation_id":"c1"})),
            &storage,
        )
        .result
        .unwrap();
        assert_eq!(page["messages"].as_array().unwrap().len(), 50);
        let after = page["next_cursor"].as_i64().unwrap();
        let page = chat(
            request(
                "chat.history",
                serde_json::json!({"conversation_id":"c1", "after":after}),
            ),
            &storage,
        )
        .result
        .unwrap();
        assert_eq!(page["messages"].as_array().unwrap().len(), 4);
        assert!(page["next_cursor"].is_null());
        drop(storage);
        std::fs::remove_dir_all(directory).unwrap();
    }
}
