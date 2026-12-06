//! Read-only views of what the user is doing, one function per source.
//!
//! Each source is opt-in at a higher level; nothing here is called unless the
//! user enabled it. Window titles and media titles can be personal, so every
//! source takes an `ignore` list and drops anything that matches it.

use serde_json::Value;
use std::path::Path;
use std::process::{Command, Stdio};

const MAX_ITEMS: usize = 12;
const MAX_TEXT: usize = 120;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Window {
    pub class: String,
    pub title: String,
    pub focused: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Media {
    pub player: String,
    pub artist: String,
    pub title: String,
}

/// A repository found through the editors and agents the user has running.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DevProject {
    pub project: Project,
    /// The tools (agents, editors, language servers) running in it.
    pub tools: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Project {
    pub name: String,
    pub branch: String,
    pub commits: Vec<String>,
    pub changed_files: Vec<String>,
}

fn clip(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .take(MAX_TEXT)
        .collect::<String>()
        .trim()
        .to_owned()
}

/// True when any ignore entry appears (case-insensitively) in any of the fields.
pub fn is_ignored(ignore: &[String], fields: &[&str]) -> bool {
    ignore.iter().any(|entry| {
        let entry = entry.trim().to_lowercase();
        !entry.is_empty()
            && fields
                .iter()
                .any(|field| field.to_lowercase().contains(&entry))
    })
}

fn run(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    String::from_utf8(output.stdout).ok()
}

pub fn parse_windows(
    clients: &str,
    focused_address: Option<&str>,
    ignore: &[String],
) -> Vec<Window> {
    let Ok(Value::Array(clients)) = serde_json::from_str::<Value>(clients) else {
        return Vec::new();
    };
    clients
        .iter()
        .filter(|client| client["mapped"].as_bool().unwrap_or(true))
        .filter_map(|client| {
            let class = clip(client["class"].as_str()?);
            let title = clip(client["title"].as_str().unwrap_or_default());
            if class.is_empty() || is_ignored(ignore, &[&class, &title]) {
                return None;
            }
            let focused =
                focused_address.is_some_and(|address| client["address"].as_str() == Some(address));
            Some(Window {
                class,
                title,
                focused,
            })
        })
        .take(MAX_ITEMS)
        .collect()
}

/// Open windows with their titles (browser tab titles, editor projects…).
pub fn windows(ignore: &[String]) -> Vec<Window> {
    let Some(clients) = run("hyprctl", &["clients", "-j"]) else {
        return Vec::new();
    };
    let focused = run("hyprctl", &["activewindow", "-j"])
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|window| window["address"].as_str().map(str::to_owned));
    let mut windows = parse_windows(&clients, focused.as_deref(), ignore);
    windows.sort_by_key(|window| !window.focused);
    windows
}

fn property(player: &str, name: &str) -> Option<Value> {
    let text = run(
        "busctl",
        &[
            "--user",
            "--json=short",
            "get-property",
            player,
            "/org/mpris/MediaPlayer2",
            "org.mpris.MediaPlayer2.Player",
            name,
        ],
    )?;
    serde_json::from_str::<Value>(&text)
        .ok()?
        .get("data")
        .cloned()
}

pub fn parse_media(
    player: &str,
    status: &Value,
    metadata: &Value,
    ignore: &[String],
) -> Option<Media> {
    if status.as_str() != Some("Playing") {
        return None;
    }
    let text = |key: &str| clip(metadata[key]["data"].as_str().unwrap_or_default());
    let artist = metadata["xesam:artist"]["data"]
        .as_array()
        .map(|artists| {
            artists
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        })
        .map(|artist| clip(&artist))
        .unwrap_or_default();
    let title = text("xesam:title");
    let player = player.trim_start_matches("org.mpris.MediaPlayer2.");
    let player = player
        .split(".instance")
        .next()
        .unwrap_or(player)
        .to_owned();
    if title.is_empty() || is_ignored(ignore, &[&player, &title, &artist]) {
        return None;
    }
    Some(Media {
        player,
        artist,
        title,
    })
}

/// What is playing right now, through the MPRIS interface players expose.
pub fn now_playing(ignore: &[String]) -> Vec<Media> {
    let Some(names) = run("busctl", &["--user", "--json=short", "list"]) else {
        return Vec::new();
    };
    let Ok(Value::Array(entries)) = serde_json::from_str::<Value>(&names) else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|entry| entry["name"].as_str())
        .filter(|name| name.starts_with("org.mpris.MediaPlayer2."))
        .take(MAX_ITEMS)
        .filter_map(|player| {
            let status = property(player, "PlaybackStatus")?;
            let metadata = property(player, "Metadata")?;
            parse_media(player, &status, &metadata, ignore)
        })
        .collect()
}

fn git(directory: &Path, args: &[&str]) -> Option<String> {
    let mut command = Command::new("git");
    // Never let a repository's own config run anything while we only read.
    command
        .args(["-c", "core.fsmonitor=false", "--no-optional-locks", "-C"])
        .arg(directory)
        .args(args);
    let output = command
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    String::from_utf8(output.stdout).ok()
}

/// Branch, recent commit titles and changed file names; never diffs.
pub fn project(directory: &Path, ignore: &[String]) -> Option<Project> {
    if !directory.is_absolute() || !directory.is_dir() {
        return None;
    }
    let name = clip(directory.file_name()?.to_str()?);
    let branch = clip(git(directory, &["rev-parse", "--abbrev-ref", "HEAD"])?.trim());
    if is_ignored(ignore, &[&name, &branch]) {
        return None;
    }
    let commits = git(directory, &["log", "-5", "--format=%s"])
        .unwrap_or_default()
        .lines()
        .map(clip)
        .filter(|title| !title.is_empty() && !is_ignored(ignore, &[title]))
        .collect();
    let changed_files = git(directory, &["status", "--porcelain"])
        .unwrap_or_default()
        .lines()
        .filter_map(|line| line.get(3..))
        .map(clip)
        .filter(|file| !file.is_empty() && !is_ignored(ignore, &[file]))
        .take(MAX_ITEMS)
        .collect();
    Some(Project {
        name,
        branch,
        commits,
        changed_files,
    })
}

fn tool_matches(tools: &[String], name: &str) -> Option<String> {
    let name = name.to_lowercase();
    tools
        .iter()
        .map(|tool| tool.trim().to_lowercase())
        .find(|tool| !tool.is_empty() && name.starts_with(tool.as_str()))
}

/// Repositories that the user's running editors, language servers and AI
/// agents are working in, found from each process's working directory.
pub fn dev_projects(tools: &[String], ignore: &[String]) -> Vec<DevProject> {
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() };
    dev_projects_in(Path::new("/proc"), uid, tools, ignore)
}

fn dev_projects_in(proc: &Path, uid: u32, tools: &[String], ignore: &[String]) -> Vec<DevProject> {
    use std::collections::BTreeMap;
    use std::os::unix::fs::MetadataExt;
    let Ok(entries) = std::fs::read_dir(proc) else {
        return Vec::new();
    };
    let mut found: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for entry in entries.flatten() {
        let file_name = entry.file_name();
        let Some(pid) = file_name
            .to_str()
            .filter(|name| name.bytes().all(|b| b.is_ascii_digit()))
        else {
            continue;
        };
        let directory = proc.join(pid);
        if std::fs::metadata(&directory).map_or(true, |meta| meta.uid() != uid) {
            continue;
        }
        let Some(comm) = std::fs::read_to_string(directory.join("comm")).ok() else {
            continue;
        };
        let Some(tool) = tool_matches(tools, comm.trim()) else {
            continue;
        };
        let Ok(cwd) = std::fs::read_link(directory.join("cwd")) else {
            continue;
        };
        let Some(root) =
            git(&cwd, &["rev-parse", "--show-toplevel"]).map(|out| out.trim().to_owned())
        else {
            continue;
        };
        let tools_here = found.entry(root).or_default();
        if !tools_here.contains(&tool) {
            tools_here.push(tool);
        }
    }
    found
        .into_iter()
        .take(MAX_ITEMS)
        .filter_map(|(root, mut tools)| {
            tools.sort();
            Some(DevProject {
                project: project(Path::new(&root), ignore)?,
                tools,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn windows_keep_titles_mark_focus_and_drop_ignored_ones() {
        let clients = json!([
            {"class": "zen", "title": "Rust docs — Zen Browser", "address": "0x1", "mapped": true},
            {"class": "dev.zed.Zed", "title": "loveme — main.rs", "address": "0x2", "mapped": true},
            {"class": "zen", "title": "My Bank — Zen Browser", "address": "0x3", "mapped": true},
            {"class": "hidden", "title": "x", "address": "0x4", "mapped": false}
        ])
        .to_string();
        let found = parse_windows(&clients, Some("0x2"), &["bank".to_owned()]);
        assert_eq!(
            found,
            vec![
                Window {
                    class: "zen".into(),
                    title: "Rust docs — Zen Browser".into(),
                    focused: false
                },
                Window {
                    class: "dev.zed.Zed".into(),
                    title: "loveme — main.rs".into(),
                    focused: true
                },
            ]
        );
        assert!(parse_windows("not json", None, &[]).is_empty());
    }

    #[test]
    fn media_is_reported_only_while_playing_and_when_not_ignored() {
        let metadata = json!({
            "xesam:title": {"type": "s", "data": "Some Song"},
            "xesam:artist": {"type": "as", "data": ["Band A", "Band B"]}
        });
        let playing = json!("Playing");
        let media =
            parse_media("org.mpris.MediaPlayer2.spotify", &playing, &metadata, &[]).unwrap();
        assert_eq!(
            media,
            Media {
                player: "spotify".into(),
                artist: "Band A, Band B".into(),
                title: "Some Song".into()
            }
        );
        assert!(parse_media(
            "org.mpris.MediaPlayer2.spotify",
            &json!("Paused"),
            &metadata,
            &[]
        )
        .is_none());
        assert!(parse_media(
            "org.mpris.MediaPlayer2.spotify",
            &playing,
            &metadata,
            &["band a".to_owned()]
        )
        .is_none());
        let firefox = parse_media(
            "org.mpris.MediaPlayer2.firefox.instance_1_49",
            &playing,
            &metadata,
            &[],
        )
        .unwrap();
        assert_eq!(firefox.player, "firefox");
    }

    #[test]
    fn ignore_matches_any_field_case_insensitively_and_skips_blank_entries() {
        assert!(is_ignored(&["WhatsApp".into()], &["zen", "(2) whatsapp"]));
        assert!(!is_ignored(&["  ".into(), "".into()], &["anything"]));
        assert!(!is_ignored(&[], &["anything"]));
    }

    #[test]
    fn projects_are_discovered_from_the_working_directory_of_running_dev_tools() {
        use std::os::unix::fs::symlink;
        let base = std::env::temp_dir().join(format!("loveme-devtools-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let repo = base.join("work/app");
        std::fs::create_dir_all(repo.join("src")).unwrap();
        let sh = |args: &[&str]| {
            assert!(Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(args)
                .output()
                .unwrap()
                .status
                .success());
        };
        sh(&["init", "-q", "-b", "main"]);
        sh(&["config", "user.email", "t@example.com"]);
        sh(&["config", "user.name", "t"]);
        std::fs::write(repo.join("a.txt"), "x").unwrap();
        sh(&["add", "."]);
        sh(&["commit", "-q", "-m", "fix: the thing"]);
        let proc = base.join("proc");
        let fake = |pid: &str, comm: &str, cwd: &Path| {
            std::fs::create_dir_all(proc.join(pid)).unwrap();
            std::fs::write(proc.join(pid).join("comm"), format!("{comm}\n")).unwrap();
            symlink(cwd, proc.join(pid).join("cwd")).unwrap();
        };
        fake("10", "claude", &repo);
        fake("11", "rust-analyzer-2", &repo.join("src"));
        fake("12", "bash", &repo);
        fake("13", "codex", &base);
        // SAFETY: geteuid has no preconditions.
        let uid = unsafe { libc::geteuid() };
        let tools = vec![
            "claude".to_owned(),
            "codex".to_owned(),
            "rust-analyzer".to_owned(),
        ];
        let found = dev_projects_in(&proc, uid, &tools, &[]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].project.name, "app");
        assert_eq!(found[0].project.commits, vec!["fix: the thing".to_owned()]);
        assert_eq!(
            found[0].tools,
            vec!["claude".to_owned(), "rust-analyzer".to_owned()]
        );
        assert!(dev_projects_in(&proc, uid, &tools, &["app".to_owned()]).is_empty());
        assert!(dev_projects_in(&proc, uid.wrapping_add(1), &tools, &[]).is_empty());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn project_reads_titles_and_file_names_but_not_diffs() {
        let directory =
            std::env::temp_dir().join(format!("loveme-activity-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let sh = |args: &[&str]| {
            assert!(Command::new("git")
                .arg("-C")
                .arg(&directory)
                .args(args)
                .output()
                .unwrap()
                .status
                .success());
        };
        sh(&["init", "-q", "-b", "main"]);
        sh(&["config", "user.email", "t@example.com"]);
        sh(&["config", "user.name", "t"]);
        std::fs::write(directory.join("a.txt"), "secret content").unwrap();
        sh(&["add", "."]);
        sh(&["commit", "-q", "-m", "feat: first thing"]);
        std::fs::write(directory.join("b.txt"), "more secret").unwrap();
        let found = project(&directory, &[]).unwrap();
        assert_eq!(found.branch, "main");
        assert_eq!(found.commits, vec!["feat: first thing".to_owned()]);
        assert_eq!(found.changed_files, vec!["b.txt".to_owned()]);
        assert!(!format!("{found:?}").contains("secret"));
        assert!(project(&directory, &["first".into()])
            .unwrap()
            .commits
            .is_empty());
        assert!(project(Path::new("relative/dir"), &[]).is_none());
        let _ = std::fs::remove_dir_all(&directory);
    }
}
