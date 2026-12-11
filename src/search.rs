use crate::buffer::TextBuffer;
use ignore::WalkBuilder;
use regex::RegexBuilder;
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchMatch {
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone)]
pub struct GrepResult {
    pub path: PathBuf,
    pub line: usize,
    pub col: usize,
    pub text: String,
}

/// Find all matches in a buffer (literal or regex, case-insensitive by default unless uppercase present).
pub fn find_in_buffer(buf: &mut TextBuffer, query: &str, use_regex: bool) -> Vec<SearchMatch> {
    if query.is_empty() {
        return Vec::new();
    }
    // Bound full-buffer search on multi-GB files to 8 MiB around cursor for responsiveness
    let total = buf.byte_len();
    let (base, text) = if total > 8 * 1024 * 1024 {
        let c = buf.cursors.primary().pos;
        let s = c.saturating_sub(4 * 1024 * 1024);
        let e = (c + 4 * 1024 * 1024).min(total);
        (s, buf.slice_string(s, e))
    } else {
        (0, buf.full_text())
    };

    let smart_case_insensitive = !query.chars().any(|c| c.is_uppercase());
    let pattern = if use_regex {
        query.to_string()
    } else {
        regex::escape(query)
    };
    let Ok(re) = RegexBuilder::new(&pattern)
        .case_insensitive(smart_case_insensitive)
        .build()
    else {
        return Vec::new();
    };

    re.find_iter(&text)
        .take(5000)
        .map(|m| SearchMatch {
            start: base + m.start(),
            end: base + m.end(),
        })
        .collect()
}

/// Fast `.gitignore`-aware project-wide live grep.
pub fn grep_project(root: &Path, query: &str, max_results: usize) -> Vec<GrepResult> {
    if query.is_empty() {
        return Vec::new();
    }
    let smart_case_insensitive = !query.chars().any(|c| c.is_uppercase());
    let Ok(re) = RegexBuilder::new(query)
        .case_insensitive(smart_case_insensitive)
        .build()
        .or_else(|_| {
            RegexBuilder::new(&regex::escape(query))
                .case_insensitive(smart_case_insensitive)
                .build()
        })
    else {
        return Vec::new();
    };

    let mut results = Vec::new();
    let walker = WalkBuilder::new(root)
        .hidden(true)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .max_filesize(Some(2 * 1024 * 1024))
        .build();

    for entry in walker.flatten() {
        if !entry.file_type().map_or(false, |ft| ft.is_file()) {
            continue;
        }
        let path = entry.path();
        let Ok(file) = File::open(path) else {
            continue;
        };
        let reader = BufReader::new(file);
        for (line_idx, line_res) in reader.lines().enumerate() {
            let Ok(line) = line_res else {
                break; // Skip binary / non-UTF8 files
            };
            if let Some(m) = re.find(&line) {
                results.push(GrepResult {
                    path: path.to_path_buf(),
                    line: line_idx,
                    col: m.start(),
                    text: line.trim().chars().take(120).collect(),
                });
                if results.len() >= max_results {
                    return results;
                }
            }
        }
    }
    results
}

/// Enumerate all non-ignored project files for `Ctrl+P` Quick Open.
pub fn list_project_files(root: &Path, max_files: usize) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let walker = WalkBuilder::new(root)
        .hidden(true)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .build();

    for entry in walker.flatten() {
        if entry.file_type().map_or(false, |ft| ft.is_file()) {
            files.push(entry.into_path());
            if files.len() >= max_files {
                break;
            }
        }
    }
    files
}

/// Lightweight fzf-style subsequence fuzzy scorer (higher is better; `None` = no match).
pub fn fuzzy_score(needle: &str, haystack: &str) -> Option<i32> {
    if needle.is_empty() {
        return Some(0);
    }
    let needle_lower: Vec<char> = needle.to_lowercase().chars().collect();
    let hay_chars: Vec<char> = haystack.chars().collect();
    let hay_lower: Vec<char> = haystack.to_lowercase().chars().collect();

    let mut n_idx = 0usize;
    let mut score = 0i32;
    let mut consecutive = 0i32;

    for (h_idx, &hc) in hay_lower.iter().enumerate() {
        if hc == needle_lower[n_idx] {
            score += 10 + consecutive * 6;
            if h_idx == 0
                || matches!(
                    hay_chars[h_idx - 1],
                    '/' | '_' | '-' | '.' | ' '
                )
            {
                score += 12; // Word / path boundary bonus
            }
            consecutive += 1;
            n_idx += 1;
            if n_idx == needle_lower.len() {
                // Slight preference for shorter paths
                return Some(score - (hay_chars.len() as i32 / 4));
            }
        } else {
            consecutive = 0;
        }
    }
    None
}
