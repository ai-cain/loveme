//! Opt-in, read-only view of what the user is running.
//!
//! Only application names and their resident memory are reported, never
//! command lines, arguments, environments or window titles.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::{Command, Stdio};

const PAGE_BYTES: u64 = 4096;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppUsage {
    pub name: String,
    pub memory_mb: u64,
}

/// The largest applications owned by the current user, aggregated by name.
pub fn running_apps(limit: usize) -> io::Result<Vec<AppUsage>> {
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() };
    running_apps_in(Path::new("/proc"), uid, limit)
}

fn running_apps_in(proc: &Path, uid: u32, limit: usize) -> io::Result<Vec<AppUsage>> {
    let mut totals: HashMap<String, u64> = HashMap::new();
    for entry in fs::read_dir(proc)? {
        let Ok(entry) = entry else { continue };
        let file_name = entry.file_name();
        let Some(pid) = file_name
            .to_str()
            .filter(|n| n.bytes().all(|b| b.is_ascii_digit()))
        else {
            continue;
        };
        let directory = proc.join(pid);
        if fs::metadata(&directory).map_or(true, |meta| meta.uid() != uid) {
            continue;
        }
        let Ok(name) = fs::read_to_string(directory.join("comm")) else {
            continue;
        };
        let name = name.trim();
        let pages = fs::read_to_string(directory.join("statm"))
            .ok()
            .and_then(|statm| statm.split_whitespace().nth(1)?.parse::<u64>().ok())
            .unwrap_or(0);
        if name.is_empty() || pages == 0 {
            continue;
        }
        *totals.entry(name.to_owned()).or_default() += pages * PAGE_BYTES;
    }
    let mut apps: Vec<_> = totals
        .into_iter()
        .map(|(name, bytes)| AppUsage {
            name,
            memory_mb: bytes / (1024 * 1024),
        })
        .collect();
    apps.sort_by(|a, b| b.memory_mb.cmp(&a.memory_mb).then(a.name.cmp(&b.name)));
    apps.truncate(limit);
    Ok(apps)
}

/// The application class of the focused Hyprland window, if available.
/// Window titles are deliberately not read.
pub fn active_window_app() -> Option<String> {
    let output = Command::new("hyprctl")
        .args(["activewindow", "-j"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    let window: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    window["class"]
        .as_str()
        .map(str::trim)
        .filter(|class| !class.is_empty() && class.len() <= 64)
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(proc: &Path, pid: &str, name: &str, pages: u64) {
        let directory = proc.join(pid);
        fs::create_dir_all(&directory).unwrap();
        fs::write(directory.join("comm"), format!("{name}\n")).unwrap();
        fs::write(directory.join("statm"), format!("100 {pages} 10 0 0 0 0\n")).unwrap();
    }

    #[test]
    fn aggregates_by_name_sorts_by_memory_and_skips_noise() {
        let proc = std::env::temp_dir().join(format!("loveme-apps-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&proc);
        let mb = (1024 * 1024) / PAGE_BYTES;
        process(&proc, "10", "firefox", 300 * mb);
        process(&proc, "11", "firefox", 200 * mb);
        process(&proc, "12", "alacritty", 50 * mb);
        process(&proc, "13", "kthreadd", 0);
        fs::create_dir_all(proc.join("self")).unwrap();
        fs::write(proc.join("uptime"), "1 1").unwrap();
        // SAFETY: geteuid has no preconditions.
        let uid = unsafe { libc::geteuid() };
        let apps = running_apps_in(&proc, uid, 5).unwrap();
        assert_eq!(
            apps,
            vec![
                AppUsage {
                    name: "firefox".into(),
                    memory_mb: 500
                },
                AppUsage {
                    name: "alacritty".into(),
                    memory_mb: 50
                },
            ]
        );
        assert_eq!(running_apps_in(&proc, uid, 1).unwrap().len(), 1);
        assert!(running_apps_in(&proc, uid.wrapping_add(1), 5)
            .unwrap()
            .is_empty());
        let _ = fs::remove_dir_all(&proc);
    }
}
