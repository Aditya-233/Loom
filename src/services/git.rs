use similar::{ChangeTag, TextDiff};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GutterChange {
    Added,
    Modified,
    Deleted,
}

/// Find the `.git` directory by walking up from `start`.
pub fn find_git_root(start: &Path) -> Option<PathBuf> {
    let mut cur = if start.is_file() {
        start.parent()?
    } else {
        start
    };
    loop {
        if cur.join(".git").exists() {
            return Some(cur.to_path_buf());
        }
        cur = cur.parent()?;
    }
}

/// Read current git branch name (or short commit hash if detached) directly from `.git/HEAD`.
pub fn current_branch(cwd: &Path) -> Option<String> {
    let root = find_git_root(cwd)?;
    let dot_git = root.join(".git");
    let head_path = if dot_git.is_file() {
        // Worktree / submodule: `gitdir: <path>`
        let content = fs::read_to_string(&dot_git).ok()?;
        let gitdir = content.trim().strip_prefix("gitdir:")?.trim();
        let resolved = if Path::new(gitdir).is_absolute() {
            PathBuf::from(gitdir)
        } else {
            root.join(gitdir)
        };
        resolved.join("HEAD")
    } else {
        dot_git.join("HEAD")
    };

    let head = fs::read_to_string(head_path).ok()?;
    let trimmed = head.trim();
    if let Some(branch) = trimmed.strip_prefix("ref: refs/heads/") {
        Some(branch.to_string())
    } else if trimmed.len() >= 7 {
        Some(trimmed[..7].to_string())
    } else {
        None
    }
}

/// Compute per-line git gutter markers (0-indexed line -> Added/Modified/Deleted) against HEAD.
pub fn compute_diff_gutter(file_path: &Path, current_text: &str) -> HashMap<usize, GutterChange> {
    let mut markers = HashMap::new();
    let Some(root) = find_git_root(file_path) else {
        return markers;
    };
    let Ok(rel) = file_path.strip_prefix(&root) else {
        return markers;
    };
    let spec = format!("HEAD:{}", rel.to_string_lossy());
    let Ok(out) = Command::new("git")
        .arg("-C")
        .arg(&root)
        .args(["show", &spec])
        .output()
    else {
        return markers;
    };
    if !out.status.success() {
        // Untracked file: skip noisy full-green gutter
        return markers;
    }
    let Ok(head_text) = String::from_utf8(out.stdout) else {
        return markers;
    };

    let diff = TextDiff::from_lines(head_text.as_str(), current_text);
    for group in diff.grouped_ops(0) {
        for op in group {
            let mut has_del = false;
            let mut has_ins = false;
            for change in diff.iter_changes(&op) {
                match change.tag() {
                    ChangeTag::Delete => has_del = true,
                    ChangeTag::Insert => has_ins = true,
                    ChangeTag::Equal => {}
                }
            }
            match (has_del, has_ins) {
                (true, true) => {
                    for line in op.new_range() {
                        markers.insert(line, GutterChange::Modified);
                    }
                }
                (false, true) => {
                    for line in op.new_range() {
                        markers.insert(line, GutterChange::Added);
                    }
                }
                (true, false) => {
                    let anchor = op.new_range().start;
                    markers.entry(anchor).or_insert(GutterChange::Deleted);
                }
                (false, false) => {}
            }
        }
    }
    markers
}
