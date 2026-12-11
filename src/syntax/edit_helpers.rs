use super::LanguageId;
use crate::buffer::TextBuffer;

/// Compute the newline + indentation string when pressing Enter at `cursor_pos`.
pub fn auto_indent_newline(
    buf: &mut TextBuffer,
    cursor_pos: usize,
    tab_size: usize,
    insert_spaces: bool,
) -> String {
    let line_start = buf.line_start_at(cursor_pos);
    let prefix = buf.slice_string(line_start, cursor_pos);
    let base_indent: String = prefix
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .collect();

    let trimmed = prefix.trim_end();
    let should_indent = trimmed.ends_with('{')
        || trimmed.ends_with('(')
        || trimmed.ends_with('[')
        || trimmed.ends_with(':');

    if should_indent {
        let extra = if insert_spaces {
            " ".repeat(tab_size)
        } else {
            "\t".to_string()
        };
        format!("\n{}{}", base_indent, extra)
    } else {
        format!("\n{}", base_indent)
    }
}

/// Find the byte offset of the matching bracket for `()`, `[]`, `{}` at or immediately before `pos`.
pub fn find_matching_bracket(buf: &mut TextBuffer, pos: usize) -> Option<(usize, usize)> {
    let len = buf.byte_len();
    if len == 0 {
        return None;
    }

    let probe_positions = [pos, pos.saturating_sub(1)];
    for &p in &probe_positions {
        if p >= len {
            continue;
        }
        let b = buf.slice_bytes(p, p + 1);
        let Some(&ch) = b.first() else { continue };
        let (target, forward) = match ch {
            b'(' => (b')', true),
            b'[' => (b']', true),
            b'{' => (b'}', true),
            b')' => (b'(', false),
            b']' => (b'[', false),
            b'}' => (b'{', false),
            _ => continue,
        };

        const MAX_SCAN: usize = 64 * 1024;
        if forward {
            let end = (p + MAX_SCAN).min(len);
            let slice = buf.slice_bytes(p + 1, end);
            let mut depth = 1usize;
            for (i, &byte) in slice.iter().enumerate() {
                if byte == ch {
                    depth += 1;
                } else if byte == target {
                    depth -= 1;
                    if depth == 0 {
                        return Some((p, p + 1 + i));
                    }
                }
            }
        } else {
            let start = p.saturating_sub(MAX_SCAN);
            let slice = buf.slice_bytes(start, p);
            let mut depth = 1usize;
            for (i, &byte) in slice.iter().enumerate().rev() {
                if byte == ch {
                    depth += 1;
                } else if byte == target {
                    depth -= 1;
                    if depth == 0 {
                        return Some((p, start + i));
                    }
                }
            }
        }
    }
    None
}

/// Toggle line comments (`Ctrl+/`) on all lines touched by current cursors/selections.
pub fn toggle_line_comments(buf: &mut TextBuffer, lang: Option<LanguageId>) {
    let prefix = lang.map_or("//", |l| l.comment_prefix());
    let suffix = lang.map_or("", |l| l.comment_suffix());
    let prefix_with_space = format!("{} ", prefix);

    let mut line_indices = Vec::new();
    let cursors = buf.cursors.cursors.clone();
    for c in cursors {
        let (s, e) = c.selection().unwrap_or((c.pos, c.pos));
        let (l_start, _) = buf.byte_to_line_col(s);
        let (l_end, _) = buf.byte_to_line_col(e);
        for line in l_start..=l_end {
            if !line_indices.contains(&line) {
                line_indices.push(line);
            }
        }
    }
    line_indices.sort_unstable();

    let mut lines_info = Vec::new();
    let mut all_commented = true;
    for line_idx in line_indices {
        if let Some((start, end, text)) = buf.line_at_index(line_idx) {
            let trimmed = text.trim_start();
            if !trimmed.is_empty() && !trimmed.starts_with(prefix) {
                all_commented = false;
            }
            lines_info.push((start, end, text));
        }
    }

    let mut edits = Vec::new();
    for (start, end, text) in lines_info {
        let indent_len = text.len() - text.trim_start().len();
        if all_commented {
            let rest = &text[indent_len..];
            if let Some(after) = rest
                .strip_prefix(&prefix_with_space)
                .or_else(|| rest.strip_prefix(prefix))
            {
                let mut uncommented = after.to_string();
                if !suffix.is_empty() && uncommented.ends_with(suffix) {
                    let new_len = uncommented.len() - suffix.len();
                    uncommented.truncate(new_len);
                }
                edits.push((start + indent_len, end, uncommented));
            }
        } else if !text.trim().is_empty() {
            let rest = &text[indent_len..];
            let commented = format!("{}{}{}", prefix_with_space, rest, suffix);
            edits.push((start + indent_len, end, commented));
        }
    }

    buf.apply_edits(edits);
}
