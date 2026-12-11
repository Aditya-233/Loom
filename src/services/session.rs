use crate::config::Config;
use serde::{Deserialize, Serialize};
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedBufferEntry {
    pub path: PathBuf,
    pub cursor_pos: usize,
    pub scroll_line: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceSession {
    pub buffers: Vec<SavedBufferEntry>,
    pub active_index: usize,
    pub sidebar_open: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecoveryEntry {
    pub original_path: Option<PathBuf>,
    pub content: String,
    pub cursor_pos: usize,
}

fn hash_path(p: &Path) -> String {
    let mut hasher = DefaultHasher::new();
    p.to_string_lossy().hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

pub fn session_file_for(cwd: &Path) -> PathBuf {
    Config::data_dir()
        .join("sessions")
        .join(format!("{}.json", hash_path(cwd)))
}

pub fn save_session(cwd: &Path, session: &WorkspaceSession) {
    let path = session_file_for(cwd);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(json) = serde_json::to_string_pretty(session) {
        let _ = fs::write(path, json);
    }
}

pub fn load_session(cwd: &Path) -> Option<WorkspaceSession> {
    let path = session_file_for(cwd);
    let data = fs::read_to_string(path).ok()?;
    serde_json::from_str(&data).ok()
}

pub fn recovery_dir(cwd: &Path) -> PathBuf {
    Config::data_dir().join("recovery").join(hash_path(cwd))
}

pub fn write_recovery(cwd: &Path, key: &str, entry: &RecoveryEntry) {
    let dir = recovery_dir(cwd);
    let _ = fs::create_dir_all(&dir);
    let file = dir.join(format!("{}.json", hash_path(Path::new(key))));
    if let Ok(json) = serde_json::to_string(entry) {
        let _ = fs::write(file, json);
    }
}

pub fn remove_recovery(cwd: &Path, key: &str) {
    let file = recovery_dir(cwd).join(format!("{}.json", hash_path(Path::new(key))));
    let _ = fs::remove_file(file);
}

pub fn clear_all_recovery(cwd: &Path) {
    let _ = fs::remove_dir_all(recovery_dir(cwd));
}

pub fn load_all_recovery(cwd: &Path) -> Vec<RecoveryEntry> {
    let dir = recovery_dir(cwd);
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        if let Ok(text) = fs::read_to_string(entry.path()) {
            if let Ok(rec) = serde_json::from_str::<RecoveryEntry>(&text) {
                out.push(rec);
            }
        }
    }
    out
}
