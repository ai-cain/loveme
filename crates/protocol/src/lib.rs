//! Local IPC messages and runtime directory validation.
use serde::{Deserialize, Serialize};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::PathBuf;

pub const VERSION: u8 = 1;
pub const MAX_MESSAGE_BYTES: usize = 256 * 1024;
pub const MAX_REQUEST_ID_BYTES: usize = 256;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub v: u8,
    pub id: String,
    pub method: String,
    #[serde(default)]
    pub params: serde_json::Value,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Response {
    pub v: u8,
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<Error>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Error {
    pub code: String,
    pub message: String,
}

pub fn respond(request: Request) -> Response {
    let valid_id = !request.id.is_empty() && request.id.len() <= MAX_REQUEST_ID_BYTES;
    let valid_params = request.params.is_null()
        || request
            .params
            .as_object()
            .is_some_and(|params| params.is_empty());
    let result = match (request.v, request.method.as_str(), valid_params && valid_id) {
        (VERSION, "hello", true) => Some(
            serde_json::json!({"version": VERSION, "capabilities": ["hello", "status.get", "daemon.shutdown", "chat.send", "chat.history", "tasks.create", "tasks.list", "tasks.complete", "reminders.create", "memory.create", "memory.list", "memory.update", "memory.delete"]}),
        ),
        (VERSION, "status.get", true) => Some(serde_json::json!({"status": "running"})),
        (VERSION, "daemon.shutdown", true) => Some(serde_json::json!({"status": "stopping"})),
        _ => None,
    };
    let error = result.is_none().then(|| Error {
        code: "INVALID_ARGUMENT".into(),
        message: "Invalid request, protocol version, method, or parameters".into(),
    });
    Response {
        v: VERSION,
        id: if valid_id { request.id } else { String::new() },
        result,
        error,
    }
}

/// Returns the socket directory only when XDG_RUNTIME_DIR is private and owned by this user.
pub fn runtime_directory() -> std::io::Result<PathBuf> {
    use std::io::{Error, ErrorKind};
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .ok_or_else(|| Error::new(ErrorKind::NotFound, "XDG_RUNTIME_DIR is required"))?;
    let metadata = std::fs::symlink_metadata(&runtime)?;
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() };
    if !runtime.is_absolute()
        || !metadata.is_dir()
        || metadata.uid() != uid
        || metadata.permissions().mode() & 0o077 != 0
    {
        return Err(Error::new(
            ErrorKind::PermissionDenied,
            "XDG_RUNTIME_DIR must be an absolute private directory owned by the current user",
        ));
    }
    Ok(runtime.join("loveme"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn version_and_methods_are_checked() {
        let request = Request {
            v: VERSION,
            id: "1".into(),
            method: "status.get".into(),
            params: serde_json::Value::Null,
        };
        assert_eq!(respond(request).result.unwrap()["status"], "running");
        let request = Request {
            v: 2,
            id: "2".into(),
            method: "status.get".into(),
            params: serde_json::Value::Null,
        };
        assert_eq!(respond(request).error.unwrap().code, "INVALID_ARGUMENT");
    }

    #[test]
    fn general_methods_reject_oversized_ids_without_echoing_them() {
        for method in ["hello", "status.get", "daemon.shutdown"] {
            let request = Request {
                v: VERSION,
                id: "x".repeat(MAX_REQUEST_ID_BYTES + 1),
                method: method.into(),
                params: serde_json::Value::Null,
            };
            let response = respond(request);
            assert_eq!(response.error.unwrap().code, "INVALID_ARGUMENT");
            assert!(response.id.is_empty());
            let valid = Request {
                v: VERSION,
                id: "x".repeat(MAX_REQUEST_ID_BYTES),
                method: method.into(),
                params: serde_json::Value::Null,
            };
            assert!(respond(valid).result.is_some());
        }
    }

    #[test]
    fn hello_advertises_reminder_creation() {
        let response = respond(Request {
            v: VERSION,
            id: "hello".into(),
            method: "hello".into(),
            params: serde_json::Value::Null,
        });
        assert!(response.result.unwrap()["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|capability| capability == "reminders.create"));
    }
}
