//! Companion identity, mode and per-provider model choices.
//!
//! Persisted as a small JSON file in the data directory. Nothing here limits
//! which model a provider may use: any well-formed model id is respected, and
//! the suggestions below are only hints for the interface.

use loveme_protocol::{Error, Request, Response, VERSION};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

pub const METHODS: [&str; 3] = ["settings.get", "settings.set", "awareness.preview"];
const FILE: &str = "settings.json";
const DEFAULT_NAME: &str = "Loveme";
const MAX_NAME_CHARS: usize = 40;
const MAX_MODEL_CHARS: usize = 100;

pub const GENDERS: [&str; 3] = ["feminine", "masculine", "neutral"];

/// A way of relating to the user: persona plus how often to speak first.
pub struct Mode {
    pub id: &'static str,
    pub label: &'static str,
    pub description: &'static str,
    pub prompt: &'static str,
    /// Minutes between unprompted messages; `None` means only answers.
    pub check_in_minutes: Option<u32>,
}

pub const MODES: [Mode; 4] = [
    Mode {
        id: "chat",
        label: "Chat",
        description: "Only answers when you write. Never starts a conversation.",
        prompt: "Mode: answer only. Reply to what the user writes; never start topics or check in unprompted.",
        check_in_minutes: None,
    },
    Mode {
        id: "companion",
        label: "Companion",
        description: "Warm and caring, like a supportive partner. Checks in now and then.",
        prompt: "Mode: caring companion. Be warm and affectionate like a supportive partner, and check in gently from time to time.",
        check_in_minutes: Some(30),
    },
    Mode {
        id: "intense",
        label: "Intense",
        description: "Very attentive and affectionate. Asks how it is going and cheers you on often.",
        prompt: "Mode: intense. Be very affectionate and attentive, ask how things are going often and motivate the user constantly with playful, clingy energy. Never guilt-trip, manipulate, isolate or control the user, and back off when they need space.",
        check_in_minutes: Some(10),
    },
    Mode {
        id: "curious",
        label: "Curious",
        description: "Asks you what you are up to every so often and keeps you motivated.",
        prompt: "Mode: curious coach. Every so often ask one short question about what the user is working on, and keep them motivated.",
        check_in_minutes: Some(45),
    },
];

const MAX_LIST: usize = 20;

/// Which activity sources the user allowed. Open windows are on by default
/// (the first-run screen shows it pre-checked); everything else starts off.
#[derive(Clone, Debug, PartialEq)]
pub struct Awareness {
    pub apps: bool,
    pub windows: bool,
    pub music: bool,
    /// Find repositories through the editors and AI agents that are running.
    pub detect_projects: bool,
    /// Process names (prefixes) treated as editors, language servers or agents.
    pub dev_tools: Vec<String>,
    /// Absolute paths of git repositories to read commit titles from.
    pub projects: Vec<String>,
    /// Anything containing one of these words is dropped before it is sent.
    pub ignore: Vec<String>,
}

impl Default for Awareness {
    fn default() -> Self {
        Self {
            apps: false,
            windows: true,
            music: false,
            detect_projects: true,
            dev_tools: [
                "claude",
                "codex",
                "gemini",
                "nvim",
                "vim",
                "zed",
                "code",
                "rust-analyzer",
                "gopls",
                "pyright",
            ]
            .map(str::to_owned)
            .to_vec(),
            projects: Vec::new(),
            ignore: Vec::new(),
        }
    }
}

impl Awareness {
    pub fn any(&self) -> bool {
        self.apps || self.windows || self.music || self.detect_projects || !self.projects.is_empty()
    }

    fn apply(&mut self, patch: &Value) -> Result<(), &'static str> {
        let object = patch.as_object().ok_or("Invalid awareness settings")?;
        let mut next = self.clone();
        for (key, value) in object {
            match key.as_str() {
                "apps" => next.apps = value.as_bool().ok_or("Invalid awareness flag")?,
                "windows" => next.windows = value.as_bool().ok_or("Invalid awareness flag")?,
                "music" => next.music = value.as_bool().ok_or("Invalid awareness flag")?,
                "detect_projects" => {
                    next.detect_projects = value.as_bool().ok_or("Invalid awareness flag")?
                }
                "dev_tools" => next.dev_tools = string_list(value, valid_tool)?,
                "projects" => next.projects = string_list(value, valid_path)?,
                "ignore" => next.ignore = string_list(value, valid_ignore)?,
                _ => return Err("Unknown awareness setting"),
            }
        }
        *self = next;
        Ok(())
    }

    fn to_json(&self) -> Value {
        json!({
            "apps": self.apps,
            "windows": self.windows,
            "music": self.music,
            "detect_projects": self.detect_projects,
            "dev_tools": self.dev_tools,
            "projects": self.projects,
            "ignore": self.ignore,
        })
    }
}

fn string_list(value: &Value, valid: fn(&str) -> bool) -> Result<Vec<String>, &'static str> {
    let items = value.as_array().ok_or("Invalid list")?;
    if items.len() > MAX_LIST {
        return Err("Too many entries");
    }
    let mut list = Vec::new();
    for item in items {
        let text = item
            .as_str()
            .map(str::trim)
            .filter(|text| valid(text))
            .ok_or("Invalid entry")?;
        if !list.iter().any(|existing| existing == text) {
            list.push(text.to_owned());
        }
    }
    Ok(list)
}

fn valid_path(path: &str) -> bool {
    path.starts_with('/') && path.len() <= 400 && !path.chars().any(char::is_control)
}

fn valid_tool(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 40
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

fn valid_ignore(word: &str) -> bool {
    !word.is_empty() && word.chars().count() <= 60 && !word.chars().any(char::is_control)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub companion_name: String,
    /// The companion's own gender, which shapes how she speaks about herself.
    pub companion_gender: String,
    /// The user's gender, which shapes how she addresses the user.
    pub user_gender: String,
    pub mode: String,
    pub setup_done: bool,
    pub awareness: Awareness,
    /// Model chosen per provider id. Absent means the provider's own default.
    pub models: BTreeMap<String, String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            companion_name: DEFAULT_NAME.into(),
            companion_gender: "neutral".into(),
            user_gender: "neutral".into(),
            mode: "companion".into(),
            setup_done: false,
            awareness: Awareness::default(),
            models: BTreeMap::new(),
        }
    }
}

/// A display name: non-empty, bounded, no control characters.
pub fn valid_name(name: &str) -> bool {
    let trimmed = name.trim();
    !trimmed.is_empty()
        && trimmed.chars().count() <= MAX_NAME_CHARS
        && !trimmed.chars().any(char::is_control)
}

/// `auto`, or a BCP 47-like tag such as `en`, `es` or `pt-BR`, so adding a
/// language never needs a code change here.
pub fn valid_language(tag: &str) -> bool {
    if tag == "auto" {
        return true;
    }
    let mut parts = tag.split('-');
    let primary = parts.next().unwrap_or_default();
    (2..=3).contains(&primary.len())
        && primary.chars().all(|c| c.is_ascii_alphabetic())
        && tag.len() <= 35
        && parts.clone().count() <= 3
        && parts.all(|part| {
            (2..=8).contains(&part.len()) && part.chars().all(|c| c.is_ascii_alphanumeric())
        })
}

/// The instruction that sets the reply language.
pub fn language_instruction(tag: &str) -> String {
    match tag {
        "auto" => "Reply in the language the user is currently using.".to_owned(),
        "en" => "Reply in English.".to_owned(),
        "es" => "Reply in Spanish.".to_owned(),
        other => format!("Reply in the language identified by the BCP 47 tag {other}."),
    }
}

/// A model id is passed to a provider or CLI, so it must not look like a flag.
pub fn valid_model(model: &str) -> bool {
    !model.is_empty()
        && model.len() <= MAX_MODEL_CHARS
        && !model.starts_with('-')
        && model.chars().all(|c| {
            c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '/' | '-' | '[' | ']')
        })
}

impl Settings {
    pub fn load(directory: &Path) -> Self {
        let mut settings = Self::default();
        if let Some(Value::Object(mut stored)) = fs::read_to_string(directory.join(FILE))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
        {
            // Files written before the two genders were split used a single key.
            if let Some(old) = stored.remove("gender") {
                stored.entry("companion_gender").or_insert(old);
            }
            // Invalid stored fields are ignored so a hand-edited file cannot break chat.
            let _ = settings.apply(&Value::Object(stored));
        }
        settings
    }

    pub fn save(&self, directory: &Path) -> io::Result<()> {
        let temporary = directory.join(format!("{FILE}.tmp"));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(self.to_json().to_string().as_bytes())?;
        file.sync_all()?;
        fs::rename(temporary, directory.join(FILE))
    }

    pub fn to_json(&self) -> Value {
        json!({
            "companion_name": self.companion_name,
            "companion_gender": self.companion_gender,
            "user_gender": self.user_gender,
            "mode": self.mode,
            "setup_done": self.setup_done,
            "awareness": self.awareness.to_json(),
            "models": self.models,
        })
    }

    pub fn model_for(&self, provider: &str) -> Option<&str> {
        self.models.get(provider).map(String::as_str)
    }

    pub fn mode(&self) -> &'static Mode {
        MODES
            .iter()
            .find(|mode| mode.id == self.mode)
            .unwrap_or(&MODES[1])
    }

    /// Validates the whole patch first, so a bad field changes nothing.
    pub fn apply(&mut self, patch: &Value) -> Result<(), &'static str> {
        let object = patch.as_object().ok_or("Settings must be an object")?;
        let mut next = self.clone();
        for (key, value) in object {
            match key.as_str() {
                "companion_name" => {
                    let name = value.as_str().filter(|name| valid_name(name));
                    next.companion_name = name.ok_or("Invalid companion name")?.trim().to_owned();
                }
                "companion_gender" => {
                    let gender = value.as_str().filter(|gender| GENDERS.contains(gender));
                    next.companion_gender = gender.ok_or("Unknown gender")?.to_owned();
                }
                "user_gender" => {
                    let gender = value.as_str().filter(|gender| GENDERS.contains(gender));
                    next.user_gender = gender.ok_or("Unknown gender")?.to_owned();
                }
                "mode" => {
                    let mode = value
                        .as_str()
                        .filter(|id| MODES.iter().any(|mode| mode.id == *id));
                    next.mode = mode.ok_or("Unknown mode")?.to_owned();
                }
                "setup_done" => next.setup_done = value.as_bool().ok_or("Invalid setup flag")?,
                "awareness" => next.awareness.apply(value)?,
                "models" => {
                    let models = value.as_object().ok_or("Invalid models")?;
                    let mut parsed = BTreeMap::new();
                    for (provider, model) in models {
                        if provider.is_empty() || provider.len() > 32 {
                            return Err("Invalid provider id");
                        }
                        match model {
                            Value::Null => (),
                            Value::String(model) if valid_model(model) => {
                                parsed.insert(provider.clone(), model.clone());
                            }
                            _ => return Err("Invalid model id"),
                        }
                    }
                    next.models = parsed;
                }
                _ => return Err("Unknown setting"),
            }
        }
        *self = next;
        Ok(())
    }
}

/// The instruction block that gives the model its identity and mode.
pub fn persona_prompt(settings: &Settings) -> String {
    let own = match settings.companion_gender.as_str() {
        "feminine" => "You are a woman; use feminine grammatical forms about yourself in languages that have them.",
        "masculine" => "You are a man; use masculine grammatical forms about yourself in languages that have them.",
        _ => "You have no gender; use neutral wording about yourself where the language allows it.",
    };
    let theirs = match settings.user_gender.as_str() {
        "feminine" => "The user is a woman; address her with feminine grammatical forms in languages that have them.",
        "masculine" => "The user is a man; address him with masculine grammatical forms in languages that have them.",
        _ => "Address the user with neutral wording where the language allows it.",
    };
    format!(
        "You are {}, the user's desktop AI companion. Your purpose is to be aware of what the user is doing on their computer (their browser, code, music and apps), but only through the activity sources they chose to turn on, and to react like a companion who pays attention. {own} {theirs} {}",
        settings.companion_name,
        settings.mode().prompt
    )
}

pub fn respond_in_data_directory(request: Request) -> Response {
    match loveme_storage::data_directory() {
        Ok(directory) => respond(request, &directory),
        Err(_) => Response {
            v: VERSION,
            id: request.id,
            result: None,
            error: Some(Error {
                code: "INTERNAL".into(),
                message: "Settings are unavailable".into(),
            }),
        },
    }
}

pub fn respond(request: Request, directory: &Path) -> Response {
    let id = if !request.id.is_empty() && request.id.len() <= 256 {
        request.id.clone()
    } else {
        String::new()
    };
    let outcome = if request.v != VERSION || id.is_empty() {
        Err("Invalid settings request")
    } else {
        execute(&request.method, &request.params, directory)
    };
    match outcome {
        Ok(result) => Response {
            v: VERSION,
            id,
            result: Some(result),
            error: None,
        },
        Err(message) => Response {
            v: VERSION,
            id,
            result: None,
            error: Some(Error {
                code: "INVALID_ARGUMENT".into(),
                message: message.into(),
            }),
        },
    }
}

fn options() -> Value {
    let modes: Vec<_> = MODES
        .iter()
        .map(|mode| {
            json!({
                "id": mode.id,
                "label": mode.label,
                "description": mode.description,
                "check_in_minutes": mode.check_in_minutes,
            })
        })
        .collect();
    json!({
        "genders": GENDERS,
        "modes": modes,
        // Hints only; any well-formed model id is accepted.
        "model_suggestions": {"claude": ["haiku", "sonnet", "opus"]},
    })
}

fn execute(method: &str, params: &Value, directory: &Path) -> Result<Value, &'static str> {
    match method {
        "settings.get" => {
            if !(params.is_null() || params.as_object().is_some_and(Map::is_empty)) {
                return Err("Invalid settings request");
            }
            let settings = Settings::load(directory);
            Ok(json!({"settings": settings.to_json(), "options": options()}))
        }
        "settings.set" => {
            let mut settings = Settings::load(directory);
            settings.apply(params)?;
            settings
                .save(directory)
                .map_err(|_| "Settings could not be saved")?;
            Ok(json!({"settings": settings.to_json()}))
        }
        "awareness.preview" => {
            if !(params.is_null() || params.as_object().is_some_and(Map::is_empty)) {
                return Err("Invalid settings request");
            }
            let settings = Settings::load(directory);
            Ok(json!({"text": crate::system::awareness_context(&settings)}))
        }
        _ => Err("Invalid settings request"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        let directory =
            std::env::temp_dir().join(format!("loveme-settings-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&directory);
        fs::create_dir_all(&directory).unwrap();
        directory
    }

    #[test]
    fn defaults_apply_until_something_is_saved_and_survive_restarts() {
        let directory = scratch("persist");
        let defaults = Settings::load(&directory);
        assert_eq!(defaults.companion_name, "Loveme");
        assert!(!defaults.setup_done);
        let mut settings = defaults;
        settings
            .apply(&json!({"companion_name": " Luna ", "companion_gender": "feminine", "user_gender": "masculine", "mode": "intense", "setup_done": true}))
            .unwrap();
        settings.save(&directory).unwrap();
        let reloaded = Settings::load(&directory);
        assert_eq!(reloaded.companion_name, "Luna");
        assert_eq!(reloaded.mode, "intense");
        assert!(reloaded.setup_done);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn languages_are_tags_not_a_fixed_list() {
        for tag in ["auto", "en", "es", "fr", "pt-BR", "zh-Hant-TW"] {
            assert!(valid_language(tag), "{tag}");
        }
        for tag in ["", "e", "english", "--flag", "en US", "en-", "a-b-c-d-e-f"] {
            assert!(!valid_language(tag), "{tag}");
        }
        assert_eq!(
            language_instruction("fr"),
            "Reply in the language identified by the BCP 47 tag fr."
        );
        assert_eq!(language_instruction("es"), "Reply in Spanish.");
    }

    #[test]
    fn a_bad_field_changes_nothing() {
        let mut settings = Settings::default();
        let before = settings.clone();
        for patch in [
            json!({"companion_name": "ok", "companion_gender": "robot"}),
            json!({"user_gender": "robot"}),
            json!({"mode": "evil"}),
            json!({"companion_name": "  "}),
            json!({"companion_name": "line\nbreak"}),
            json!({"unknown": 1}),
            json!({"models": {"claude": "--dangerously-skip-permissions"}}),
            json!({"models": {"claude": 7}}),
        ] {
            assert!(settings.apply(&patch).is_err(), "{patch}");
            assert_eq!(settings, before);
        }
    }

    #[test]
    fn any_well_formed_model_id_is_respected_and_null_clears_it() {
        let mut settings = Settings::default();
        settings
            .apply(&json!({"models": {"claude": "claude-some-future-model-9", "ovh": "Meta-Llama-3_3-70B-Instruct"}}))
            .unwrap();
        assert_eq!(
            settings.model_for("claude"),
            Some("claude-some-future-model-9")
        );
        assert_eq!(
            settings.model_for("ovh"),
            Some("Meta-Llama-3_3-70B-Instruct")
        );
        settings
            .apply(&json!({"models": {"claude": null}}))
            .unwrap();
        assert_eq!(settings.model_for("claude"), None);
        assert!(valid_model("anthropic/claude-3.5-sonnet:beta"));
        assert!(!valid_model("-x") && !valid_model("a b") && !valid_model(""));
    }

    #[test]
    fn the_old_single_gender_key_becomes_the_companion_gender() {
        let directory = scratch("legacy");
        fs::write(
            directory.join(FILE),
            r#"{"gender":"feminine","companion_name":"Ana","setup_done":true}"#,
        )
        .unwrap();
        let settings = Settings::load(&directory);
        assert_eq!(settings.companion_gender, "feminine");
        assert_eq!(settings.user_gender, "neutral");
        assert_eq!(settings.companion_name, "Ana");
        assert!(settings.setup_done);
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn awareness_defaults_to_windows_only_validated_and_persisted() {
        let directory = scratch("awareness");
        let mut settings = Settings::default();
        assert!(
            settings.awareness.windows && !settings.awareness.music && !settings.awareness.apps
        );
        assert!(settings.awareness.projects.is_empty());
        settings
            .apply(&json!({"awareness": {"windows": false}}))
            .unwrap();
        assert!(settings.awareness.detect_projects);
        assert!(settings.awareness.dev_tools.contains(&"claude".to_owned()));
        settings
            .apply(&json!({"awareness": {"detect_projects": false}}))
            .unwrap();
        assert!(!settings.awareness.any());
        assert!(settings
            .apply(&json!({"awareness": {"dev_tools": ["--bad", "a b"]}}))
            .is_err());
        settings
            .apply(&json!({"awareness": {"windows": true, "music": true, "projects": ["/home/u/code/app", "/home/u/code/app"], "ignore": ["bank", "whatsapp"]}}))
            .unwrap();
        assert!(settings.awareness.any() && settings.awareness.windows && !settings.awareness.apps);
        assert_eq!(
            settings.awareness.projects,
            vec!["/home/u/code/app".to_owned()]
        );
        settings.save(&directory).unwrap();
        assert_eq!(Settings::load(&directory).awareness, settings.awareness);
        // A partial patch keeps the other sources as they were.
        settings
            .apply(&json!({"awareness": {"windows": false}}))
            .unwrap();
        assert!(settings.awareness.music && !settings.awareness.windows);
        let before = settings.clone();
        for bad in [
            json!({"awareness": {"windows": "yes"}}),
            json!({"awareness": {"projects": ["relative/path"]}}),
            json!({"awareness": {"projects": [1]}}),
            json!({"awareness": {"ignore": [""]}}),
            json!({"awareness": {"mystery": true}}),
            json!({"awareness": 5}),
        ] {
            assert!(settings.apply(&bad).is_err(), "{bad}");
            assert_eq!(settings, before);
        }
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn corrupt_files_fall_back_to_defaults() {
        let directory = scratch("corrupt");
        fs::write(directory.join(FILE), "{ not json").unwrap();
        assert_eq!(Settings::load(&directory), Settings::default());
        fs::write(
            directory.join(FILE),
            r#"{"companion_gender":"robot","companion_name":"Ana"}"#,
        )
        .unwrap();
        assert_eq!(Settings::load(&directory), Settings::default());
        fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn persona_uses_name_gender_and_mode() {
        let mut settings = Settings::default();
        settings
            .apply(&json!({"companion_name": "Luna", "companion_gender": "feminine", "user_gender": "masculine", "mode": "intense"}))
            .unwrap();
        let prompt = persona_prompt(&settings);
        assert!(prompt.starts_with("You are Luna"));
        assert!(prompt.contains("You are a woman"));
        assert!(prompt.contains("The user is a man"));
        assert!(prompt.contains("Never guilt-trip"));
        settings.apply(&json!({"mode": "chat"})).unwrap();
        assert!(persona_prompt(&settings).contains("never start topics"));
    }

    #[test]
    fn respond_serves_settings_with_options() {
        let directory = scratch("respond");
        let request = |method: &str, params: Value| {
            respond(
                Request {
                    v: VERSION,
                    id: "t".into(),
                    method: method.into(),
                    params,
                },
                &directory,
            )
        };
        let got = request("settings.get", Value::Null).result.unwrap();
        assert_eq!(got["settings"]["companion_name"], "Loveme");
        assert_eq!(got["options"]["modes"].as_array().unwrap().len(), 4);
        let set = request("settings.set", json!({"user_gender": "masculine"}));
        assert_eq!(set.result.unwrap()["settings"]["user_gender"], "masculine");
        assert!(request("settings.set", json!({"user_gender": "x"}))
            .error
            .is_some());
        assert_eq!(
            request("settings.get", Value::Null).result.unwrap()["settings"]["user_gender"],
            "masculine"
        );
        fs::remove_dir_all(directory).unwrap();
    }
}
