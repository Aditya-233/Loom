use crate::syntax::{LanguageId, SyntaxEngine};
use crate::theme::Theme;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::widgets::{Block, Borders, Widget};
use std::path::Path;

struct MdLine {
    spans: Vec<(String, Style)>,
}

pub struct MdPreviewResult {
    pub max_scroll: usize,
    pub match_lines: Vec<usize>,
}

fn lang_from_fence(tag: &str) -> Option<LanguageId> {
    match tag.trim().to_ascii_lowercase().as_str() {
        "c" => Some(LanguageId::C),
        "cpp" | "c++" | "cc" | "cxx" => Some(LanguageId::Cpp),
        "py" | "python" => Some(LanguageId::Python),
        "js" | "javascript" | "jsx" => Some(LanguageId::JavaScript),
        "ts" | "typescript" => Some(LanguageId::TypeScript),
        "tsx" => Some(LanguageId::Tsx),
        "json" | "jsonc" => Some(LanguageId::Json),
        "html" | "htm" => Some(LanguageId::Html),
        "css" => Some(LanguageId::Css),
        _ => None,
    }
}

fn spans_char_len(spans: &[(String, Style)]) -> usize {
    spans.iter().map(|(s, _)| s.chars().count()).sum()
}

fn truncate_spans(spans: Vec<(String, Style)>, max_chars: usize) -> Vec<(String, Style)> {
    let mut out = Vec::new();
    let mut used = 0usize;
    for (text, style) in spans {
        if used >= max_chars {
            break;
        }
        let rem = max_chars - used;
        let cnt = text.chars().count();
        if cnt <= rem {
            used += cnt;
            out.push((text, style));
        } else {
            let cut: String = text.chars().take(rem).collect();
            out.push((cut, style));
            break;
        }
    }
    out
}

fn push_wrapped(spans: Vec<(String, Style)>, max_w: usize, out: &mut Vec<MdLine>) {
    let w = max_w.max(16);
    if spans.is_empty() {
        out.push(MdLine { spans: Vec::new() });
        return;
    }
    let mut cur: Vec<(String, Style)> = Vec::new();
    let mut len = 0usize;
    for (text, style) in spans {
        let mut piece = String::new();
        for ch in text.chars() {
            if len >= w {
                if !piece.is_empty() {
                    cur.push((std::mem::take(&mut piece), style));
                }
                out.push(MdLine {
                    spans: std::mem::take(&mut cur),
                });
                len = 0;
            }
            piece.push(ch);
            len += 1;
        }
        if !piece.is_empty() {
            cur.push((piece, style));
        }
    }
    if !cur.is_empty() {
        out.push(MdLine { spans: cur });
    }
}

fn parse_inline_md(text: &str, base: Style, theme: &Theme) -> Vec<(String, Style)> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut buf = String::new();
    let mut i = 0;
    let mut bold = false;
    let mut italic = false;
    let mut code = false;

    let current_style = |b: bool, it: bool, c: bool| -> Style {
        if c {
            base.fg(theme.syn_type).bg(theme.current_line_bg)
        } else {
            let mut st = base;
            if b {
                st = st.add_modifier(Modifier::BOLD);
            }
            if it {
                st = st.add_modifier(Modifier::ITALIC);
            }
            st
        }
    };

    while i < chars.len() {
        if chars[i] == '`' {
            if !buf.is_empty() {
                out.push((std::mem::take(&mut buf), current_style(bold, italic, code)));
            }
            code = !code;
            i += 1;
            continue;
        }
        if !code && i + 1 < chars.len() && chars[i] == '*' && chars[i + 1] == '*' {
            if !buf.is_empty() {
                out.push((std::mem::take(&mut buf), current_style(bold, italic, code)));
            }
            bold = !bold;
            i += 2;
            continue;
        }
        if !code && chars[i] == '*' {
            if !buf.is_empty() {
                out.push((std::mem::take(&mut buf), current_style(bold, italic, code)));
            }
            italic = !italic;
            i += 1;
            continue;
        }
        if !code && chars[i] == '[' {
            if let Some(close_br) = chars[i + 1..].iter().position(|&c| c == ']') {
                let end_br = i + 1 + close_br;
                if end_br + 1 < chars.len() && chars[end_br + 1] == '(' {
                    if let Some(close_p) = chars[end_br + 2..].iter().position(|&c| c == ')') {
                        if !buf.is_empty() {
                            out.push((std::mem::take(&mut buf), current_style(bold, italic, code)));
                        }
                        let link_text: String = chars[i + 1..end_br].iter().collect();
                        out.push((
                            link_text,
                            base.fg(theme.syn_function)
                                .add_modifier(Modifier::UNDERLINED),
                        ));
                        i = end_br + 2 + close_p + 1;
                        continue;
                    }
                }
            }
        }
        buf.push(chars[i]);
        i += 1;
    }
    if !buf.is_empty() {
        out.push((buf, current_style(bold, italic, code)));
    }
    out
}

fn render_code_block(
    code_lines: &[String],
    lang: Option<LanguageId>,
    max_w: usize,
    theme: &Theme,
    syntax: &mut SyntaxEngine,
    out: &mut Vec<MdLine>,
) {
    let code_bg = theme.popup_bg;
    let base = Style::default().bg(code_bg).fg(theme.fg);
    let border_style = Style::default().bg(code_bg).fg(theme.border);
    let box_w = max_w.min(88).max(20);
    let inner_w = box_w.saturating_sub(4); // "│ " + content + " │"

    out.push(MdLine {
        spans: vec![(
            format!("┌{}┐", "─".repeat(box_w.saturating_sub(2))),
            border_style,
        )],
    });

    let joined = code_lines.join("\n");
    let syn_spans = lang
        .map(|l| syntax.highlight_slice(l, joined.as_bytes()))
        .unwrap_or_default();

    let mut byte_off = 0usize;
    for line in code_lines {
        let line_start = byte_off;
        let line_end = line_start + line.len();
        let mut raw_spans: Vec<(String, Style)> = Vec::new();
        if syn_spans.is_empty() {
            raw_spans.push((line.clone(), base));
        } else {
            let mut cur = line_start;
            for sp in &syn_spans {
                if sp.end <= line_start {
                    continue;
                }
                if sp.start >= line_end {
                    break;
                }
                let s = sp.start.max(line_start);
                let e = sp.end.min(line_end);
                if s > cur {
                    if let Some(seg) = joined.get(cur..s) {
                        raw_spans.push((seg.to_string(), base));
                    }
                }
                if let Some(seg) = joined.get(s..e) {
                    raw_spans.push((seg.to_string(), base.fg(SyntaxEngine::color_for_token(sp.token_idx, theme))));
                }
                cur = cur.max(e);
            }
            if cur < line_end {
                if let Some(seg) = joined.get(cur..line_end) {
                    raw_spans.push((seg.to_string(), base));
                }
            }
        }

        let trimmed_spans = truncate_spans(raw_spans, inner_w);
        let used = spans_char_len(&trimmed_spans);
        let pad = inner_w.saturating_sub(used);

        let mut spans = vec![("│ ".to_string(), border_style)];
        spans.extend(trimmed_spans);
        if pad > 0 {
            spans.push((" ".repeat(pad), base));
        }
        spans.push((" │".to_string(), border_style));
        out.push(MdLine { spans });

        byte_off = line_end + 1;
    }

    out.push(MdLine {
        spans: vec![(
            format!("└{}┘", "─".repeat(box_w.saturating_sub(2))),
            border_style,
        )],
    });
}

fn is_table_separator(cells: &[String]) -> bool {
    !cells.is_empty()
        && cells.iter().all(|c| {
            let t = c.trim();
            !t.is_empty() && t.chars().all(|ch| matches!(ch, '-' | ':' | ' '))
        })
}

fn split_table_row(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    let inner = trimmed
        .strip_prefix('|')
        .unwrap_or(trimmed)
        .strip_suffix('|')
        .unwrap_or(trimmed);
    inner.split('|').map(|c| c.trim().to_string()).collect()
}

fn render_table_block(
    rows: &[String],
    max_w: usize,
    base: Style,
    theme: &Theme,
    out: &mut Vec<MdLine>,
) {
    let mut parsed_rows: Vec<(bool, Vec<String>)> = Vec::new();
    let mut saw_sep = false;
    for raw in rows {
        let cells = split_table_row(raw);
        if is_table_separator(&cells) {
            saw_sep = true;
            continue;
        }
        let is_header = !saw_sep && parsed_rows.is_empty();
        parsed_rows.push((is_header, cells));
    }
    if parsed_rows.is_empty() {
        return;
    }

    let num_cols = parsed_rows.iter().map(|(_, r)| r.len()).max().unwrap_or(0);
    if num_cols == 0 {
        return;
    }

    let border_st = base.fg(theme.border);
    let header_base = base.fg(theme.syn_function).add_modifier(Modifier::BOLD);

    // Pre-parse styled spans for each cell to measure exact visible display widths
    let mut styled_rows: Vec<(bool, Vec<Vec<(String, Style)>>)> = Vec::new();
    let mut col_widths = vec![3usize; num_cols];

    for (is_header, cells) in &parsed_rows {
        let cell_base = if *is_header { header_base } else { base };
        let mut row_spans = Vec::with_capacity(num_cols);
        for c in 0..num_cols {
            let text = cells.get(c).map(|s| s.as_str()).unwrap_or("");
            let sp = parse_inline_md(text, cell_base, theme);
            let w = spans_char_len(&sp);
            if w > col_widths[c] {
                col_widths[c] = w;
            }
            row_spans.push(sp);
        }
        styled_rows.push((*is_header, row_spans));
    }

    // Shrink widest columns proportionally if table exceeds available width
    // Total width = sum(col_widths) + 3 * num_cols + 1
    let overhead = 3 * num_cols + 1;
    let budget = max_w.saturating_sub(overhead).max(num_cols * 3);
    while col_widths.iter().sum::<usize>() > budget {
        if let Some((idx, _)) = col_widths
            .iter()
            .enumerate()
            .filter(|&(_, &w)| w > 4)
            .max_by_key(|&(_, &w)| w)
        {
            col_widths[idx] -= 1;
        } else {
            break;
        }
    }

    let make_border = |left: &str, mid: &str, right: &str| -> MdLine {
        let mut s = String::from(left);
        for (i, &w) in col_widths.iter().enumerate() {
            if i > 0 {
                s.push_str(mid);
            }
            s.push_str(&"─".repeat(w + 2));
        }
        s.push_str(right);
        MdLine {
            spans: vec![(s, border_st)],
        }
    };

    out.push(make_border("┌", "┬", "┐"));
    for (row_idx, (is_header, row_spans)) in styled_rows.into_iter().enumerate() {
        let mut line_spans: Vec<(String, Style)> = vec![("│ ".to_string(), border_st)];
        for (c, cell_sp) in row_spans.into_iter().enumerate() {
            if c > 0 {
                line_spans.push((" │ ".to_string(), border_st));
            }
            let target_w = col_widths[c];
            let trimmed = truncate_spans(cell_sp, target_w);
            let used = spans_char_len(&trimmed);
            let pad = target_w.saturating_sub(used);
            line_spans.extend(trimmed);
            if pad > 0 {
                line_spans.push((" ".repeat(pad), base));
            }
        }
        line_spans.push((" │".to_string(), border_st));
        out.push(MdLine { spans: line_spans });

        if is_header && row_idx == 0 {
            out.push(make_border("├", "┼", "┤"));
        }
    }
    out.push(make_border("└", "┴", "┘"));
}

fn highlight_query_in_lines(
    lines: &mut [MdLine],
    query: &str,
    active_match: Option<usize>,
    theme: &Theme,
) -> Vec<usize> {
    let q_lower = query.to_ascii_lowercase();
    let q_chars: Vec<char> = q_lower.chars().collect();
    if q_chars.is_empty() {
        return Vec::new();
    }
    let q_len = q_chars.len();
    let mut match_lines = Vec::new();

    for (line_idx, line) in lines.iter_mut().enumerate() {
        // Flatten chars with their original style
        let mut flat: Vec<(char, Style)> = Vec::new();
        for (seg, st) in &line.spans {
            for ch in seg.chars() {
                flat.push((ch, *st));
            }
        }
        if flat.len() < q_len {
            continue;
        }
        let lower: Vec<char> = flat.iter().map(|(c, _)| c.to_ascii_lowercase()).collect();
        let mut i = 0;
        let mut changed = false;
        while i + q_len <= lower.len() {
            if lower[i..i + q_len] == q_chars[..] {
                let m_idx = match_lines.len();
                match_lines.push(line_idx);
                let bg = if active_match == Some(m_idx) {
                    theme.search_active_bg
                } else {
                    theme.search_match_bg
                };
                for cell in &mut flat[i..i + q_len] {
                    cell.1 = cell.1.bg(bg);
                }
                changed = true;
                i += q_len;
            } else {
                i += 1;
            }
        }
        if changed {
            let mut rebuilt: Vec<(String, Style)> = Vec::new();
            for (ch, st) in flat {
                if let Some((last_s, last_st)) = rebuilt.last_mut() {
                    if *last_st == st {
                        last_s.push(ch);
                        continue;
                    }
                }
                rebuilt.push((ch.to_string(), st));
            }
            line.spans = rebuilt;
        }
    }

    match_lines
}

pub fn render_markdown_preview(
    title_name: &str,
    text: &str,
    scroll: usize,
    find_query: Option<&str>,
    active_match: Option<usize>,
    area: Rect,
    buf: &mut Buffer,
    theme: &Theme,
    syntax: &mut SyntaxEngine,
) -> MdPreviewResult {
    if area.width < 10 || area.height < 4 {
        return MdPreviewResult {
            max_scroll: 0,
            match_lines: Vec::new(),
        };
    }
    let block = Block::default()
        .title(format!(
            " Markdown Preview: {} (Ctrl+Shift+V / Alt+M to edit · ↑↓/scroll) ",
            title_name
        ))
        .borders(Borders::TOP)
        .border_style(Style::default().fg(theme.border_active))
        .style(Style::default().bg(theme.bg).fg(theme.fg));
    let inner = block.inner(area);
    block.render(area, buf);

    let pad_x = 2u16.min(inner.width / 8);
    let content_w = inner.width.saturating_sub(pad_x * 2) as usize;
    let base = Style::default().bg(theme.bg).fg(theme.fg);

    let mut lines: Vec<MdLine> = Vec::new();
    let mut in_fence = false;
    let mut fence_lang: Option<LanguageId> = None;
    let mut fence_buf: Vec<String> = Vec::new();
    let mut table_buf: Vec<String> = Vec::new();

    for raw in text.lines() {
        let trimmed = raw.trim();
        let is_table_line = !in_fence && trimmed.starts_with('|') && trimmed.ends_with('|');

        if !is_table_line && !table_buf.is_empty() {
            render_table_block(&table_buf, content_w, base, theme, &mut lines);
            table_buf.clear();
        }

        if let Some(rest) = trimmed.strip_prefix("```") {
            if in_fence {
                render_code_block(&fence_buf, fence_lang, content_w, theme, syntax, &mut lines);
                fence_buf.clear();
                fence_lang = None;
                in_fence = false;
            } else {
                fence_lang = lang_from_fence(rest);
                in_fence = true;
            }
            continue;
        }
        if in_fence {
            fence_buf.push(raw.to_string());
            continue;
        }
        if is_table_line {
            table_buf.push(raw.to_string());
            continue;
        }
        if trimmed.is_empty() {
            lines.push(MdLine { spans: Vec::new() });
            continue;
        }
        if trimmed == "---" || trimmed == "***" || trimmed == "___" {
            lines.push(MdLine {
                spans: vec![("─".repeat(content_w.min(72)), base.fg(theme.border))],
            });
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("### ") {
            lines.push(MdLine {
                spans: vec![(
                    rest.to_string(),
                    base.fg(theme.syn_string).add_modifier(Modifier::BOLD),
                )],
            });
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("## ") {
            lines.push(MdLine {
                spans: vec![(
                    rest.to_string(),
                    base.fg(theme.syn_keyword).add_modifier(Modifier::BOLD),
                )],
            });
            lines.push(MdLine {
                spans: vec![("─".repeat(rest.chars().count().min(content_w)), base.fg(theme.border))],
            });
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("# ") {
            lines.push(MdLine {
                spans: vec![(
                    rest.to_string(),
                    base.fg(theme.syn_function)
                        .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
                )],
            });
            lines.push(MdLine { spans: Vec::new() });
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("> ") {
            let mut sp = vec![("▎ ".to_string(), base.fg(theme.border_active))];
            sp.extend(parse_inline_md(
                rest,
                base.fg(theme.syn_comment).add_modifier(Modifier::ITALIC),
                theme,
            ));
            push_wrapped(sp, content_w, &mut lines);
            continue;
        }
        if let Some(item) = trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")) {
            let mut sp = vec![("  • ".to_string(), base.fg(theme.syn_operator))];
            sp.extend(parse_inline_md(item, base, theme));
            push_wrapped(sp, content_w, &mut lines);
            continue;
        }

        let sp = parse_inline_md(raw, base, theme);
        push_wrapped(sp, content_w, &mut lines);
    }

    if !table_buf.is_empty() {
        render_table_block(&table_buf, content_w, base, theme, &mut lines);
    }
    if in_fence && !fence_buf.is_empty() {
        render_code_block(&fence_buf, fence_lang, content_w, theme, syntax, &mut lines);
    }

    let match_lines = if let Some(q) = find_query.filter(|s| !s.is_empty()) {
        highlight_query_in_lines(&mut lines, q, active_match, theme)
    } else {
        Vec::new()
    };

    let vis_h = inner.height as usize;
    let max_scroll = lines.len().saturating_sub(vis_h);
    let eff_scroll = scroll.min(max_scroll);

    for (i, line) in lines.iter().skip(eff_scroll).take(vis_h).enumerate() {
        let y = inner.y + i as u16;
        let mut cx = inner.x + pad_x;
        let max_x = inner.x + inner.width.saturating_sub(pad_x);
        for (seg, st) in &line.spans {
            if cx >= max_x {
                break;
            }
            let avail = (max_x - cx) as usize;
            let (end_x, _) = buf.set_stringn(cx, y, seg, avail, *st);
            cx = end_x;
        }
    }

    MdPreviewResult {
        max_scroll,
        match_lines,
    }
}

pub fn is_markdown_path(path: Option<&Path>) -> bool {
    path.and_then(|p| p.extension())
        .and_then(|e| e.to_str())
        .map(|e| matches!(e.to_ascii_lowercase().as_str(), "md" | "markdown" | "mdx"))
        .unwrap_or(false)
}
