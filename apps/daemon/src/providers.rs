//! Detect which chat connections work and switch between them at runtime.

use super::{CloudProvider, CloudState};
use loveme_protocol::{Error, Request, Response, VERSION};
use loveme_providers::claude::ClaudeCli;
use loveme_providers::openrouter::OpenRouter;
use loveme_providers::ovh::Ovh;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

pub const METHODS: [&str; 3] = ["provider.list", "provider.set", "provider.model.set"];

/// The active chat connection. `name` is `"none"` until one is chosen.
pub struct Selection {
    pub cloud: Option<Arc<CloudState>>,
    pub name: &'static str,
}

impl Selection {
    pub fn none() -> Self {
        Self {
            cloud: None,
            name: "none",
        }
    }
}

/// Shared, swappable handle to the active connection.
#[derive(Clone)]
pub struct ProviderHandle {
    selection: Arc<Mutex<Selection>>,
    openrouter_key: Option<Arc<str>>,
}

impl ProviderHandle {
    pub fn new(selection: Selection, openrouter_key: Option<String>) -> Self {
        Self {
            selection: Arc::new(Mutex::new(selection)),
            openrouter_key: openrouter_key.map(Into::into),
        }
    }

    pub fn current(&self) -> (Option<Arc<CloudState>>, &'static str) {
        self.selection
            .lock()
            .map(|selection| (selection.cloud.clone(), selection.name))
            .unwrap_or((None, "none"))
    }

    fn replace(&self, selection: Selection) {
        if let Ok(mut current) = self.selection.lock() {
            *current = selection;
        }
    }
}

impl From<Option<Arc<CloudState>>> for ProviderHandle {
    fn from(cloud: Option<Arc<CloudState>>) -> Self {
        let name = cloud.as_ref().map_or("mock", |cloud| cloud.provider.name());
        Self::new(Selection { cloud, name }, None)
    }
}

pub struct Detected {
    pub id: &'static str,
    pub name: &'static str,
    pub available: bool,
    pub verified: bool,
    pub detail: String,
}

/// `claude auth status` prints JSON with a `loggedIn` flag.
pub fn parse_claude_status(stdout: &str) -> Option<bool> {
    serde_json::from_str::<Value>(stdout)
        .ok()?
        .get("loggedIn")?
        .as_bool()
}

pub fn claude_signed_in() -> Result<bool, &'static str> {
    let output = Command::new("claude")
        .args(["auth", "status"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|_| "Claude CLI is not installed")?;
    parse_claude_status(&String::from_utf8_lossy(&output.stdout))
        .ok_or("Claude CLI status could not be read")
}

fn codex_signed_in() -> Result<bool, &'static str> {
    let output = Command::new("codex")
        .args(["login", "status"])
        .stdin(Stdio::null())
        .output()
        .map_err(|_| "Codex CLI is not installed")?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(output.status.success() && text.contains("Logged in"))
}

pub fn detect(has_openrouter_key: bool) -> Vec<Detected> {
    let claude = match claude_signed_in() {
        Ok(true) => (
            true,
            true,
            "Signed in · uses your Claude subscription".to_owned(),
        ),
        Ok(false) => (
            false,
            true,
            "Not signed in · run `claude` to log in".to_owned(),
        ),
        Err(reason) => (false, true, reason.to_owned()),
    };
    let codex = match codex_signed_in() {
        Ok(true) => (
            false,
            true,
            "Signed in · chat support is not available yet".to_owned(),
        ),
        Ok(false) => (false, true, "Not signed in".to_owned()),
        Err(reason) => (false, true, reason.to_owned()),
    };
    vec![
        Detected {
            id: "claude",
            name: "Claude CLI",
            available: claude.0,
            verified: claude.1,
            detail: claude.2,
        },
        Detected {
            id: "codex",
            name: "Codex CLI",
            available: codex.0,
            verified: codex.1,
            detail: codex.2,
        },
        Detected {
            id: "ovh",
            name: "OVHcloud",
            available: true,
            verified: false,
            detail: "Anonymous and rate-limited · connection not verified".into(),
        },
        Detected {
            id: "openrouter",
            name: "OpenRouter",
            available: has_openrouter_key,
            verified: false,
            detail: if has_openrouter_key {
                "API key found · connection not verified".into()
            } else {
                "Needs OPENROUTER_API_KEY when the daemon starts".into()
            },
        },
        Detected {
            id: "mock",
            name: "Mock",
            available: true,
            verified: true,
            detail: "Simulated replies for previewing the interface".into(),
        },
    ]
}

/// What a provider sends away, shown when it becomes active.
pub fn privacy_notice(name: &str) -> Option<&'static str> {
    match name {
        "claude" => Some(super::CLAUDE_PRIVACY_NOTICE),
        "ovh" => Some(super::OVH_PRIVACY_NOTICE),
        "openrouter" => Some(super::CLOUD_PRIVACY_NOTICE),
        _ => None,
    }
}

pub fn build(id: &str, openrouter_key: Option<&str>) -> Result<Selection, (&'static str, String)> {
    let unavailable = |message: &str| ("PROVIDER_UNAVAILABLE", message.to_owned());
    let (provider, name) = match id {
        "mock" => {
            return Ok(Selection {
                cloud: None,
                name: "mock",
            })
        }
        "claude" => match claude_signed_in() {
            Ok(true) => (CloudProvider::Claude(ClaudeCli::new()), "claude"),
            Ok(false) => return Err(unavailable("Claude CLI is not signed in")),
            Err(reason) => return Err(unavailable(reason)),
        },
        "ovh" => (
            CloudProvider::Ovh(
                Ovh::new().map_err(|_| unavailable("Invalid OVHcloud configuration"))?,
            ),
            "ovh",
        ),
        "openrouter" => {
            let key = openrouter_key
                .ok_or_else(|| unavailable("OPENROUTER_API_KEY is required for OpenRouter"))?;
            (
                CloudProvider::OpenRouter(
                    OpenRouter::new(key.to_owned())
                        .map_err(|_| unavailable("Invalid OpenRouter configuration"))?,
                ),
                "openrouter",
            )
        }
        "codex" => return Err(unavailable("Codex CLI chat support is not available yet")),
        _ => return Err(("INVALID_ARGUMENT", "Unknown provider".to_owned())),
    };
    Ok(Selection {
        cloud: Some(Arc::new(CloudState {
            provider,
            active: Mutex::new(HashMap::new()),
            cancellations: Mutex::new(HashMap::new()),
        })),
        name,
    })
}

/// The first connection that is verified to work, preferring your own CLI.
pub fn auto_select() -> Selection {
    match build("claude", None) {
        Ok(selection) => selection,
        Err(_) => Selection::none(),
    }
}

pub fn respond(request: Request, handle: &ProviderHandle) -> Response {
    let id = if !request.id.is_empty() && request.id.len() <= 256 {
        request.id.clone()
    } else {
        String::new()
    };
    let outcome = if request.v != VERSION || id.is_empty() {
        Err(("INVALID_ARGUMENT", "Invalid provider request".to_owned()))
    } else {
        execute(&request.method, &request.params, handle)
    };
    match outcome {
        Ok(result) => Response {
            v: VERSION,
            id,
            result: Some(result),
            error: None,
        },
        Err((code, message)) => Response {
            v: VERSION,
            id,
            result: None,
            error: Some(Error {
                code: code.into(),
                message,
            }),
        },
    }
}

fn execute(
    method: &str,
    params: &Value,
    handle: &ProviderHandle,
) -> Result<Value, (&'static str, String)> {
    let invalid = || ("INVALID_ARGUMENT", "Invalid provider request".to_owned());
    match method {
        "provider.list" => {
            if !(params.is_null() || params.as_object().is_some_and(|value| value.is_empty())) {
                return Err(invalid());
            }
            let providers: Vec<_> = detect(handle.openrouter_key.is_some())
                .into_iter()
                .map(|provider| {
                    json!({
                        "id": provider.id,
                        "name": provider.name,
                        "available": provider.available,
                        "verified": provider.verified,
                        "detail": provider.detail,
                    })
                })
                .collect();
            Ok(json!({"active": handle.current().1, "providers": providers}))
        }
        "provider.set" => {
            let object = params
                .as_object()
                .filter(|value| value.len() == 1)
                .ok_or_else(invalid)?;
            let id = object
                .get("provider")
                .and_then(Value::as_str)
                .ok_or_else(invalid)?;
            let selection = build(id, handle.openrouter_key.as_deref())?;
            let name = selection.name;
            handle.replace(selection);
            if let Some(notice) = privacy_notice(name) {
                eprintln!("{notice}");
            }
            Ok(json!({"active": name}))
        }
        "provider.model.set" => {
            let object = params
                .as_object()
                .filter(|value| value.len() == 1)
                .ok_or_else(invalid)?;
            let alias = match object.get("model").ok_or_else(invalid)? {
                Value::Null => None,
                Value::String(alias) => Some(alias.as_str()),
                _ => return Err(invalid()),
            };
            let (cloud, _) = handle.current();
            let Some(CloudProvider::Claude(cli)) = cloud.as_deref().map(|cloud| &cloud.provider)
            else {
                return Err((
                    "PROVIDER_UNAVAILABLE",
                    "Model choice is only available for Claude CLI".to_owned(),
                ));
            };
            if !cli.set_model(alias) {
                return Err(invalid());
            }
            Ok(json!({"model_choice": alias}))
        }
        _ => Err(invalid()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(method: &str, params: Value) -> Request {
        Request {
            v: VERSION,
            id: "t".into(),
            method: method.into(),
            params,
        }
    }

    #[test]
    fn parses_claude_status_output() {
        assert_eq!(parse_claude_status(r#"{"loggedIn": true}"#), Some(true));
        assert_eq!(parse_claude_status(r#"{"loggedIn": false}"#), Some(false));
        assert_eq!(parse_claude_status("not json"), None);
        assert_eq!(parse_claude_status(r#"{"other": 1}"#), None);
    }

    #[test]
    fn handle_without_a_provider_reports_none_and_mock_can_be_selected() {
        let handle = ProviderHandle::new(Selection::none(), None);
        assert_eq!(handle.current().1, "none");
        let response = respond(
            request("provider.set", json!({"provider": "mock"})),
            &handle,
        );
        assert_eq!(response.result, Some(json!({"active": "mock"})));
        assert_eq!(handle.current().1, "mock");
        assert!(handle.current().0.is_none());
    }

    #[test]
    fn rejects_unknown_unavailable_and_malformed_requests_without_changing_state() {
        let handle = ProviderHandle::new(Selection::none(), None);
        let code = |method: &str, params: Value| {
            respond(request(method, params), &handle)
                .error
                .map(|error| error.code)
        };
        assert_eq!(
            code("provider.set", json!({"provider": "nope"})).as_deref(),
            Some("INVALID_ARGUMENT")
        );
        assert_eq!(
            code("provider.set", json!({"provider": 1})).as_deref(),
            Some("INVALID_ARGUMENT")
        );
        assert_eq!(
            code("provider.set", json!({"provider": "openrouter"})).as_deref(),
            Some("PROVIDER_UNAVAILABLE")
        );
        assert_eq!(
            code("provider.set", json!({"provider": "codex"})).as_deref(),
            Some("PROVIDER_UNAVAILABLE")
        );
        assert_eq!(handle.current().1, "none");
    }

    #[test]
    fn model_choice_requires_the_claude_connection_and_a_known_alias() {
        let handle = ProviderHandle::new(Selection::none(), None);
        let code = |params: Value| {
            respond(request("provider.model.set", params), &handle)
                .error
                .map(|error| error.code)
        };
        assert_eq!(
            code(json!({"model": "haiku"})).as_deref(),
            Some("PROVIDER_UNAVAILABLE")
        );
        let claude = ProviderHandle::from(Some(Arc::new(CloudState {
            provider: CloudProvider::Claude(ClaudeCli::new()),
            active: Mutex::new(HashMap::new()),
            cancellations: Mutex::new(HashMap::new()),
        })));
        let set = |params: Value| respond(request("provider.model.set", params), &claude);
        assert_eq!(
            set(json!({"model": "haiku"})).result,
            Some(json!({"model_choice": "haiku"}))
        );
        assert_eq!(
            set(json!({"model": "gpt-9"}))
                .error
                .map(|error| error.code)
                .as_deref(),
            Some("INVALID_ARGUMENT")
        );
        assert_eq!(
            set(json!({"model": null})).result,
            Some(json!({"model_choice": null}))
        );
    }

    #[test]
    fn list_reports_every_provider_and_the_active_one() {
        let handle = ProviderHandle::new(Selection::none(), Some("key".into()));
        let result = respond(request("provider.list", Value::Null), &handle)
            .result
            .unwrap();
        assert_eq!(result["active"], "none");
        let ids: Vec<_> = result["providers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|provider| provider["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["claude", "codex", "ovh", "openrouter", "mock"]);
        let openrouter = &result["providers"][3];
        assert_eq!(openrouter["available"], true);
        assert_eq!(openrouter["verified"], false);
    }
}
