use serde::Deserialize;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Deserialize)]
pub struct TaskConfig {
    pub label: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub reveal: Option<String>,
    #[serde(default)]
    pub keybinding: Option<String>,
}

/// Strip `//` comments, `/* ... */` comments, and trailing commas before `]` / `}`
/// while respecting JSON string literals (so Zed's JSONC `tasks.json` parses cleanly).
pub fn sanitize_jsonc(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut no_comments = String::with_capacity(input.len());
    let mut i = 0;
    let mut in_str = false;
    while i < bytes.len() {
        if in_str {
            let ch = input[i..].chars().next().unwrap();
            no_comments.push(ch);
            if ch == '\\' && i + 1 < bytes.len() {
                let next = input[i + 1..].chars().next().unwrap();
                no_comments.push(next);
                i += 1 + next.len_utf8();
                continue;
            }
            if ch == '"' {
                in_str = false;
            }
            i += ch.len_utf8();
            continue;
        }
        if bytes[i] == b'"' {
            in_str = true;
            no_comments.push('"');
            i += 1;
            continue;
        }
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes[i] == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        let ch = input[i..].chars().next().unwrap();
        no_comments.push(ch);
        i += ch.len_utf8();
    }

    // Second pass: remove trailing commas before `]` or `}` outside strings
    let nb = no_comments.as_bytes();
    let mut out = String::with_capacity(no_comments.len());
    let mut j = 0;
    in_str = false;
    while j < nb.len() {
        if in_str {
            let ch = no_comments[j..].chars().next().unwrap();
            out.push(ch);
            if ch == '\\' && j + 1 < nb.len() {
                let next = no_comments[j + 1..].chars().next().unwrap();
                out.push(next);
                j += 1 + next.len_utf8();
                continue;
            }
            if ch == '"' {
                in_str = false;
            }
            j += ch.len_utf8();
            continue;
        }
        if nb[j] == b'"' {
            in_str = true;
            out.push('"');
            j += 1;
            continue;
        }
        if nb[j] == b',' {
            let mut k = j + 1;
            while k < nb.len() && nb[k].is_ascii_whitespace() {
                k += 1;
            }
            if k < nb.len() && (nb[k] == b']' || nb[k] == b'}') {
                j += 1;
                continue;
            }
        }
        let ch = no_comments[j..].chars().next().unwrap();
        out.push(ch);
        j += ch.len_utf8();
    }
    out
}

pub fn default_tasks() -> Vec<TaskConfig> {
    vec![TaskConfig {
        label: "Code Runner".into(),
        command: r#"file="$ZED_FILENAME"; base="${file%.*}"; ext="${file##*.}"; case "$ext" in cpp) clear && g++ -Wall -Wextra -Wshadow -O2 "$file" -o "$base" && time "./$base" ;; c) clear && gcc -Wall -Wextra -O2 "$file" -o "$base" && time "./$base" ;; py) clear && python3 -u "$file" ;; js) clear && node "$file" ;; *) echo "Unsupported file type: $ext" ;; esac"#.into(),
        args: Vec::new(),
        cwd: Some("$ZED_DIRNAME".into()),
        reveal: Some("always".into()),
        keybinding: Some("ctrl+shift+f12".into()),
    }]
}

fn config_base_dir() -> PathBuf {
    if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
        if !xdg.is_empty() {
            return PathBuf::from(xdg);
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    PathBuf::from(home).join(".config")
}

/// Load tasks from `~/.config/loom/tasks.json`, falling back to `~/.config/zed/tasks.json`,
/// and finally the built-in default Code Runner task.
pub fn load_tasks() -> Vec<TaskConfig> {
    let base = config_base_dir();
    let candidates = [
        base.join("loom").join("tasks.json"),
        base.join("zed").join("tasks.json"),
    ];
    for path in &candidates {
        if let Ok(raw) = fs::read_to_string(path) {
            let clean = sanitize_jsonc(&raw);
            if let Ok(tasks) = serde_json::from_str::<Vec<TaskConfig>>(&clean) {
                if !tasks.is_empty() {
                    return tasks;
                }
            }
        }
    }
    default_tasks()
}

fn shell_escape(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Build a shell command line exporting Zed/Loom task variables (`$ZED_FILENAME`, `$ZED_DIRNAME`,
/// `$ZED_FILE`, `$ZED_STEM`, `$ZED_WORKTREE_ROOT`), `cd`ing to `cwd`, and executing the task.
pub fn build_task_shell_line(
    task: &TaskConfig,
    active_file: Option<&Path>,
    workspace_root: &Path,
) -> String {
    let file_abs = active_file
        .map(|p| fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()))
        .unwrap_or_default();
    let filename = file_abs
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let stem = file_abs
        .file_stem()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let dirname = file_abs
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| workspace_root.to_string_lossy().to_string());
    let file_str = file_abs.to_string_lossy().to_string();
    let root_str = workspace_root.to_string_lossy().to_string();

    let mut cmd = format!(
        "export ZED_FILE={f} ZED_FILENAME={n} ZED_DIRNAME={d} ZED_STEM={s} ZED_WORKTREE_ROOT={r} LOOM_FILE={f} LOOM_FILENAME={n} LOOM_DIRNAME={d}; ",
        f = shell_escape(&file_str),
        n = shell_escape(&filename),
        d = shell_escape(&dirname),
        s = shell_escape(&stem),
        r = shell_escape(&root_str),
    );

    if let Some(ref cwd_expr) = task.cwd {
        let expanded = cwd_expr
            .replace("$ZED_DIRNAME", &dirname)
            .replace("$LOOM_DIRNAME", &dirname)
            .replace("$ZED_WORKTREE_ROOT", &root_str)
            .replace("$LOOM_WORKTREE_ROOT", &root_str);
        if !expanded.is_empty() {
            cmd.push_str(&format!("cd {} && ", shell_escape(&expanded)));
        }
    }

    cmd.push_str(&task.command);
    for arg in &task.args {
        cmd.push(' ');
        cmd.push_str(&shell_escape(arg));
    }
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_zed_tasks_json_with_trailing_commas() {
        let raw = r#"[
            {
                "label": "Code Runner",
                "command": "file=\"$ZED_FILENAME\"; echo \"$file\"",
                "cwd": "$ZED_DIRNAME",
                "use_new_terminal": false,
                "allow_concurrent_runs": false,
                "reveal": "always",
                "shell": "system",
                "show_summary": true,
            },
        ]"#;
        let clean = sanitize_jsonc(raw);
        let tasks: Vec<TaskConfig> = serde_json::from_str(&clean).expect("valid tasks.json");
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].label, "Code Runner");
        let line = build_task_shell_line(
            &tasks[0],
            Some(Path::new("/tmp/cp/sol.cpp")),
            Path::new("/tmp/cp"),
        );
        assert!(line.contains("ZED_FILENAME='sol.cpp'"));
        assert!(line.contains("cd '/tmp/cp'"));
    }
}
