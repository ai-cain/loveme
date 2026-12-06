//! Handle explicit, session-scoped access to aggregate Linux resources.

use super::companion::Settings;
use loveme_protocol::{Error, Request, Response, MAX_REQUEST_ID_BYTES, VERSION};
use loveme_system::{activity, apps, ResourceEvent, ResourceMonitor};
use serde_json::{json, Value};
use std::io;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const METHODS: [&str; 3] = ["system.status", "system.permissions.set", "system.sample"];

/// What the user chose to share about their desktop, as text for the prompt.
/// The same text is shown in Settings so nothing is sent without being visible.
pub fn awareness_context(settings: &Settings) -> String {
    let awareness = &settings.awareness;
    if !awareness.any() {
        return "The user has not turned on any activity source yet. If they ask what they are doing, say so briefly and tell them they can turn sources on in Settings under \"What I can see\"; never claim you can see anything.".to_owned();
    }
    let ignore = &awareness.ignore;
    let windows = if awareness.windows {
        Some(activity::windows(ignore))
    } else {
        None
    };
    let apps = if awareness.apps {
        Some(apps::running_apps(8).unwrap_or_default())
    } else {
        None
    };
    let media = if awareness.music {
        Some(activity::now_playing(ignore))
    } else {
        None
    };
    let mut projects: Vec<activity::DevProject> = if awareness.detect_projects {
        activity::dev_projects(&awareness.dev_tools, ignore)
    } else {
        Vec::new()
    };
    for path in &awareness.projects {
        if let Some(project) = activity::project(Path::new(path), ignore) {
            if !projects
                .iter()
                .any(|found| found.project.name == project.name)
            {
                projects.push(activity::DevProject {
                    project,
                    tools: Vec::new(),
                });
            }
        }
    }
    describe_awareness(
        windows.as_deref(),
        apps.as_deref(),
        media.as_deref(),
        &projects,
        !awareness.projects.is_empty(),
    )
}

pub fn describe_awareness(
    windows: Option<&[activity::Window]>,
    apps: Option<&[apps::AppUsage]>,
    media: Option<&[activity::Media]>,
    projects: &[activity::DevProject],
    projects_enabled: bool,
) -> String {
    let mut text = String::from("Activity the user chose to share, read just now. ");
    if let Some(windows) = windows {
        if windows.is_empty() {
            text.push_str("Open windows: none visible. ");
        } else {
            let list: Vec<_> = windows
                .iter()
                .map(|window| {
                    let focus = if window.focused { " [focused]" } else { "" };
                    if window.title.is_empty() {
                        format!("{}{focus}", window.class)
                    } else {
                        format!("{}: \"{}\"{focus}", window.class, window.title)
                    }
                })
                .collect();
            text.push_str(&format!("Open windows (app: title): {}. ", list.join("; ")));
        }
    }
    if let Some(apps) = apps {
        let list: Vec<_> = apps
            .iter()
            .map(|app| format!("{} ({} MB)", app.name, app.memory_mb))
            .collect();
        text.push_str(&format!(
            "Largest running apps: {}. ",
            if list.is_empty() {
                "none".to_owned()
            } else {
                list.join(", ")
            }
        ));
    }
    if let Some(media) = media {
        if media.is_empty() {
            text.push_str("Nothing is playing. ");
        } else {
            let list: Vec<_> = media
                .iter()
                .map(|item| {
                    if item.artist.is_empty() {
                        format!("\"{}\" in {}", item.title, item.player)
                    } else {
                        format!("\"{}\" by {} in {}", item.title, item.artist, item.player)
                    }
                })
                .collect();
            text.push_str(&format!("Playing now: {}. ", list.join("; ")));
        }
    }
    for dev in projects {
        let project = &dev.project;
        let commits = if project.commits.is_empty() {
            "none".to_owned()
        } else {
            project.commits.join("; ")
        };
        let files = if project.changed_files.is_empty() {
            "none".to_owned()
        } else {
            project.changed_files.join(", ")
        };
        let running = if dev.tools.is_empty() {
            String::new()
        } else {
            format!(", open in {}", dev.tools.join(", "))
        };
        text.push_str(&format!(
            "Project {} (branch {}{running}): recent commits: {commits}. Uncommitted files: {files}. ",
            project.name, project.branch
        ));
    }
    if projects_enabled && projects.is_empty() {
        text.push_str("No project could be read right now. ");
    }
    text.push_str("Deduce what the user is doing instead of only listing it: an editor or IDE window means they are coding, and its title names the project or file; that project's commits and uncommitted files show what they are working on; browser window titles show what they are reading or searching; AI agents running (claude, codex) mean they are working with agents in those projects; media shows what they are listening to. Answer confidently and naturally from this evidence, naming the project, the files and the latest commit titles. Earlier messages in this conversation may say you could not see anything; that was before these sources were on, so ignore them. Never invent activity that is not listed, and say plainly that you only see titles and names, not content.");
    text
}

pub fn new_monitor() -> io::Result<ResourceMonitor> {
    ResourceMonitor::new(Duration::from_secs(30 * 60), 90.0, 85.0)
}

pub fn respond(request: Request, monitor: &Mutex<ResourceMonitor>) -> Response {
    let valid_id = !request.id.is_empty() && request.id.len() <= MAX_REQUEST_ID_BYTES;
    let result = if request.v == VERSION && valid_id {
        execute(&request.method, &request.params, monitor)
    } else {
        Err(invalid())
    };
    let (result, error) = match result {
        Ok(value) => (Some(value), None),
        Err(error) => (None, Some(error)),
    };
    Response {
        v: VERSION,
        id: if valid_id { request.id } else { String::new() },
        result,
        error,
    }
}

fn execute(method: &str, params: &Value, monitor: &Mutex<ResourceMonitor>) -> Result<Value, Error> {
    let no_params = params.is_null() || params.as_object().is_some_and(|value| value.is_empty());
    let mut monitor = monitor.lock().map_err(|_| internal())?;
    match method {
        "system.status" if no_params => Ok(json!({"enabled": monitor.is_enabled()})),
        "system.permissions.set" => {
            let params = params
                .as_object()
                .filter(|value| value.len() == 1)
                .ok_or_else(invalid)?;
            let enabled = params
                .get("enabled")
                .and_then(Value::as_bool)
                .ok_or_else(invalid)?;
            monitor.set_enabled(enabled);
            Ok(json!({"enabled": enabled}))
        }
        "system.sample" if no_params => {
            let sample = monitor
                .sample()
                .map_err(|_| internal())?
                .ok_or_else(|| Error {
                    code: "PERMISSION_DENIED".into(),
                    message: "System monitoring is disabled".into(),
                })?;
            let event = monitor
                .event(sample, Instant::now())
                .map(|event| match event {
                    ResourceEvent::CpuHigh(percent) => {
                        json!({"kind": "cpu.high", "percent": percent})
                    }
                    ResourceEvent::MemoryHigh(percent) => {
                        json!({"kind": "memory.high", "percent": percent})
                    }
                });
            Ok(json!({
                "cpu_percent": sample.cpu_percent,
                "memory_percent": sample.memory_percent,
                "event": event,
            }))
        }
        _ => Err(invalid()),
    }
}

fn invalid() -> Error {
    Error {
        code: "INVALID_ARGUMENT".into(),
        message: "Invalid system monitoring request".into(),
    }
}

fn internal() -> Error {
    Error {
        code: "INTERNAL".into(),
        message: "System monitoring is unavailable".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monitoring_requires_explicit_permission_and_can_be_revoked() {
        let monitor = Mutex::new(new_monitor().unwrap());
        let request = |method: &str, params| {
            respond(
                Request {
                    v: VERSION,
                    id: "test".into(),
                    method: method.into(),
                    params,
                },
                &monitor,
            )
        };
        assert_eq!(
            request("system.status", Value::Null).result,
            Some(json!({"enabled": false}))
        );
        assert_eq!(
            request("system.sample", Value::Null).error.unwrap().code,
            "PERMISSION_DENIED"
        );
        assert_eq!(
            request("system.permissions.set", json!({"enabled": "true"}))
                .error
                .unwrap()
                .code,
            "INVALID_ARGUMENT"
        );
        assert_eq!(
            request("system.permissions.set", json!({"enabled": true})).result,
            Some(json!({"enabled": true}))
        );
        assert_eq!(
            request("system.permissions.set", json!({"enabled": false})).result,
            Some(json!({"enabled": false}))
        );
        assert_eq!(
            request("system.sample", Value::Null).error.unwrap().code,
            "PERMISSION_DENIED"
        );
    }

    #[test]
    fn awareness_text_lists_only_what_was_enabled_and_never_claims_more() {
        let mut settings = Settings::default();
        settings.awareness.windows = false;
        settings.awareness.detect_projects = false;
        let off = awareness_context(&settings);
        assert!(off.contains("has not turned on any activity source"));
        assert!(off.contains("never claim you can see anything"));
        settings.awareness.music = true;
        let on = awareness_context(&settings);
        assert!(on.starts_with("Activity the user chose to share"));
        assert!(!on.contains("Open windows"));
        assert!(on.contains("only see titles and names"));
        assert!(on.contains("Deduce what the user is doing"));
        let text = describe_awareness(
            Some(&[activity::Window {
                class: "zen".into(),
                title: "Rust docs".into(),
                focused: true,
            }]),
            Some(&[apps::AppUsage {
                name: "firefox".into(),
                memory_mb: 900,
            }]),
            Some(&[activity::Media {
                player: "spotify".into(),
                artist: "Band".into(),
                title: "Song".into(),
            }]),
            &[activity::DevProject {
                project: activity::Project {
                    name: "loveme".into(),
                    branch: "main".into(),
                    commits: vec!["feat: x".into()],
                    changed_files: vec!["a.rs".into()],
                },
                tools: vec!["claude".into(), "zed".into()],
            }],
            true,
        );
        for expected in [
            "zen: \"Rust docs\" [focused]",
            "firefox (900 MB)",
            "\"Song\" by Band in spotify",
            "Project loveme (branch main, open in claude, zed): recent commits: feat: x",
            "Uncommitted files: a.rs",
        ] {
            assert!(text.contains(expected), "{expected}");
        }
    }
}
