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
    let code_bg = theme.current_line_bg;
    let base = Style::default().bg(code_bg).fg(theme.fg);
    let border_st = Style::default().bg(theme.bg).fg(theme.border);
    let joined = code_lines.join("\n");
    let spans = lang
        .map(|l| syntax.highlight_slice(l, joined.as_bytes()))
        .unwrap_or_default();

    out.push(MdLine {
        spans: vec![("┌".to_string() + &"─".repeat(max_w.saturating_sub(2).min(78)), border_st)],
    });

    let mut byte_offset = 0usize;
    for line in code_lines {
        let mut row_spans = vec![("│ ".to_string(), border_st)];
        let line_len = line.len();
        if spans.is_empty() || line.is_empty() {
            row_spans.push((line.clone(), base));
        } else {
            let mut cur_b = 0usize;
            while cur_b < line_len {
                let abs_b = byte_offset + cur_b;
                let ch = line[cur_b..].chars().next().unwrap();
                let fg = spans
                    .iter()
                    .find(|s| abs_b >= s.start && abs_b < s.end)
                    .map(|s| SyntaxEngine::color_for_token(s.token_idx, theme))
                    .unwrap_or(theme.fg);
                let st = base.fg(fg);
                if let Some((prev_txt, prev_st)) = row_spans.last_mut() {
                    if *prev_st == st {
                        prev_txt.push(ch);
                    } else {
                        row_spans.push((ch.to_string(), st));
                    }
                } else {
                    row_spans.push((ch.to_string(), st));
                }
                cur_b += ch.len_utf8();
            }
        }
        push_wrapped(row_spans, max_w, out);
        byte_offset += line_len + 1; // +1 for '\n'
    }

    out.push(MdLine {
        spans: vec![("└".to_string() + &"─".repeat(max_w.saturating_sub(2).min(78)), border_st)],
    });
}

pub fn render_markdown_preview(
    title_name: &str,
    text: &str,
    scroll: usize,
    area: Rect,
    buf: &mut Buffer,
    theme: &Theme,
    syntax: &mut SyntaxEngine,
) -> usize {
    if area.width < 10 || area.height < 4 {
        return 0;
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

    for raw in text.lines() {
        let trimmed = raw.trim();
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
        if trimmed.is_empty() {
            lines.push(MdLine { spans: Vec::new() });
            continue;
        }
        if trimmed == "---" || trimmed == "***" || trimmed == "___" {
            lines.push(MdLine {
                spans: vec![("─".repeat(content_w.min(80)), base.fg(theme.border))],
            });
            continue;
        }
        if let Some(h) = trimmed.strip_prefix("# ") {
            lines.push(MdLine {
                spans: vec![(
                    h.to_string(),
                    base.fg(theme.syn_function).add_modifier(Modifier::BOLD),
                )],
            });
            lines.push(MdLine {
                spans: vec![(
                    "═".repeat(h.chars().count().min(content_w)),
                    base.fg(theme.border_active),
                )],
            });
            continue;
        }
        if let Some(h) = trimmed.strip_prefix("## ") {
            lines.push(MdLine {
                spans: vec![(
                    h.to_string(),
                    base.fg(theme.syn_keyword).add_modifier(Modifier::BOLD),
                )],
            });
            lines.push(MdLine {
                spans: vec![(
                    "─".repeat(h.chars().count().min(content_w)),
                    base.fg(theme.border),
                )],
            });
            continue;
        }
        if let Some(h) = trimmed.strip_prefix("### ") {
            lines.push(MdLine {
                spans: vec![(
                    h.to_string(),
                    base.fg(theme.syn_type).add_modifier(Modifier::BOLD),
                )],
            });
            continue;
        }
        if let Some(q) = trimmed.strip_prefix("> ") {
            let mut sp = vec![("▎ ".to_string(), base.fg(theme.border_active))];
            sp.extend(parse_inline_md(
                q,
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
        if trimmed.starts_with('|') && trimmed.ends_with('|') {
            // Simple Markdown table row rendering
            let is_sep = trimmed
                .chars()
                .all(|c| matches!(c, '|' | '-' | ':' | ' '));
            if is_sep {
                lines.push(MdLine {
                    spans: vec![("─".repeat(content_w.min(72)), base.fg(theme.border))],
                });
            } else {
                let cells: Vec<&str> = trimmed
                    .trim_matches('|')
                    .split('|')
                    .map(|c| c.trim())
                    .collect();
                let mut sp = Vec::new();
                for (idx, cell) in cells.iter().enumerate() {
                    if idx > 0 {
                        sp.push((" │ ".to_string(), base.fg(theme.border)));
                    }
                    sp.extend(parse_inline_md(cell, base, theme));
                }
                push_wrapped(sp, content_w, &mut lines);
            }
            continue;
        }

        let sp = parse_inline_md(raw, base, theme);
        push_wrapped(sp, content_w, &mut lines);
    }

    if in_fence && !fence_buf.is_empty() {
        render_code_block(&fence_buf, fence_lang, content_w, theme, syntax, &mut lines);
    }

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

    max_scroll
}

pub fn is_markdown_path(path: Option<&Path>) -> bool {
    path.and_then(|p| p.extension())
        .and_then(|e| e.to_str())
        .map(|e| matches!(e.to_ascii_lowercase().as_str(), "md" | "markdown" | "mdx"))
        .unwrap_or(false)
}
