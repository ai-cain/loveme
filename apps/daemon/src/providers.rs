//! Detect which chat connections work and switch between them at runtime.

use super::companion::{valid_model, Settings};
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
    /// Stable key the interface translates; `detail` is the English fallback.
    pub code: &'static str,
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
    let cli = |status: Result<bool, &'static str>,
               installed_hint: &'static str,
               signed_in: (&'static str, &'static str)| match status {
        Ok(true) => (true, signed_in.0, signed_in.1.to_owned()),
        Ok(false) => (false, "not_signed_in", "Not signed in".to_owned()),
        Err(reason) if reason.contains("not installed") => {
            (false, "not_installed", reason.to_owned())
        }
        Err(reason) => (false, "unreadable", format!("{installed_hint}: {reason}")),
    };
    let claude = cli(
        claude_signed_in(),
        "Claude CLI",
        ("signed_in", "Signed in · uses your subscription"),
    );
    // Codex is detected, but there is no chat adapter for it yet.
    let (_, codex_code, codex_detail) = cli(
        codex_signed_in(),
        "Codex CLI",
        (
            "chat_unsupported",
            "Signed in · chat support is not available yet",
        ),
    );
    let codex = (false, codex_code, codex_detail);
    vec![
        Detected {
            id: "claude",
            code: claude.1,
            name: "Claude CLI",
            available: claude.0,
            verified: true,
            detail: claude.2,
        },
        Detected {
            id: "codex",
            code: codex.1,
            name: "Codex CLI",
            available: codex.0,
            verified: true,
            detail: codex.2,
        },
        Detected {
            id: "ovh",
            code: "anonymous",
            name: "OVHcloud",
            available: true,
            verified: false,
            detail: "Anonymous and rate-limited · connection not verified".into(),
        },
        Detected {
            id: "openrouter",
            code: if has_openrouter_key {
                "key_found"
            } else {
                "needs_key"
            },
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
            code: "simulated",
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

/// Used when the user has not chosen a model for a provider. Claude defaults
/// to its smallest model; every default can be replaced from the settings.
pub fn default_model(provider: &str) -> Option<&'static str> {
    match provider {
        "claude" => Some("haiku"),
        _ => None,
    }
}

fn settings_directory() -> Option<std::path::PathBuf> {
    loveme_storage::data_directory().ok()
}

fn chosen_model(provider: &str) -> Option<String> {
    let settings = settings_directory().map(|directory| Settings::load(&directory))?;
    settings
        .model_for(provider)
        .map(str::to_owned)
        .or_else(|| default_model(provider).map(str::to_owned))
}

fn new_claude() -> ClaudeCli {
    let cli = ClaudeCli::new();
    if let Some(model) = chosen_model("claude") {
        cli.set_model(Some(&model));
    }
    cli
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
            Ok(true) => (CloudProvider::Claude(new_claude()), "claude"),
            Ok(false) => return Err(unavailable("Claude CLI is not signed in")),
            Err(reason) => return Err(unavailable(reason)),
        },
        "ovh" => (
            CloudProvider::Ovh({
                let ovh = Ovh::new().map_err(|_| unavailable("Invalid OVHcloud configuration"))?;
                match chosen_model("ovh") {
                    Some(model) => ovh.with_model(&model),
                    None => ovh,
                }
            }),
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
                        "detail_code": provider.code,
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
            let model = match object.get("model").ok_or_else(invalid)? {
                Value::Null => None,
                Value::String(model) if valid_model(model) => Some(model.as_str()),
                _ => return Err(invalid()),
            };
            let (cloud, active) = handle.current();
            if !matches!(active, "claude" | "ovh") {
                return Err((
                    "PROVIDER_UNAVAILABLE",
                    "The active connection does not support choosing a model".to_owned(),
                ));
            }
            let directory =
                settings_directory().ok_or(("INTERNAL", "Settings are unavailable".to_owned()))?;
            let mut settings = Settings::load(&directory);
            let mut models = settings.models.clone();
            match model {
                Some(model) => models.insert(active.to_owned(), model.to_owned()),
                None => models.remove(active),
            };
            settings
                .apply(&json!({"models": models}))
                .map_err(|message| ("INVALID_ARGUMENT", message.to_owned()))?;
            settings
                .save(&directory)
                .map_err(|_| ("INTERNAL", "Settings could not be saved".to_owned()))?;
            // The Claude CLI takes the new model on its next message; others are rebuilt.
            match cloud.as_deref().map(|cloud| &cloud.provider) {
                Some(CloudProvider::Claude(cli)) => {
                    let effective = model
                        .map(str::to_owned)
                        .or_else(|| default_model("claude").map(str::to_owned));
                    cli.set_model(effective.as_deref());
                }
                _ => handle.replace(build(active, handle.openrouter_key.as_deref())?),
            }
            Ok(json!({"model_choice": model}))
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
    fn model_choice_needs_a_connection_that_supports_it_and_a_well_formed_id() {
        let handle = ProviderHandle::new(Selection::none(), None);
        let code = |handle: &ProviderHandle, params: Value| {
            respond(request("provider.model.set", params), handle)
                .error
                .map(|error| error.code)
        };
        assert_eq!(
            code(&handle, json!({"model": "anything-1"})).as_deref(),
            Some("PROVIDER_UNAVAILABLE")
        );
        let claude = ProviderHandle::from(Some(Arc::new(CloudState {
            provider: CloudProvider::Claude(ClaudeCli::new()),
            active: Mutex::new(HashMap::new()),
            cancellations: Mutex::new(HashMap::new()),
        })));
        for bad in [json!({"model": "--flag"}), json!({"model": 3}), json!({})] {
            assert_eq!(code(&claude, bad).as_deref(), Some("INVALID_ARGUMENT"));
        }
    }

    #[test]
    fn claude_defaults_to_its_smallest_model_and_others_have_no_default() {
        assert_eq!(default_model("claude"), Some("haiku"));
        assert_eq!(default_model("ovh"), None);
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
