use crate::buffer::TextBuffer;
use crate::search::SearchMatch;
use crate::services::git::GutterChange;
use crate::services::lsp::{DiagSeverity, Diagnostic, SemanticToken};
use crate::syntax::{edit_helpers::find_matching_bracket, HighlightSpan, SyntaxEngine};
use crate::theme::Theme;
use crate::ui::splits::Pane;
use crate::wrap::{byte_col_to_visual_col, wrap_line};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use std::collections::HashMap;
use unicode_width::UnicodeWidthChar;

#[derive(Debug, Clone)]
pub struct TabHitbox {
    pub buffer_id: usize,
    pub x_start: u16,
    pub x_end: u16,
    pub close_x: u16,
}

#[derive(Debug, Clone)]
pub struct PaneRenderInfo {
    pub pane_id: usize,
    pub area: Rect,
    pub text_area: Rect,
    pub tab_bar_y: u16,
    pub tab_hits: Vec<TabHitbox>,
    pub cursor_screen_pos: Option<(u16, u16)>,
}

pub struct PaneRenderCtx<'a> {
    pub pane: &'a mut Pane,
    pub buffer: &'a mut TextBuffer,
    pub all_buffers: &'a [(usize, String, bool)], // (id, name, dirty)
    pub theme: &'a Theme,
    pub focused: bool,
    pub tab_size: usize,
    pub soft_wrap: bool,
    pub show_line_numbers: bool,
    pub syntax_spans: &'a [HighlightSpan],
    pub syntax_base_byte: usize,
    pub git_gutter: Option<&'a HashMap<usize, GutterChange>>,
    pub diagnostics: Option<&'a [Diagnostic]>,
    pub semantic_tokens: Option<&'a [SemanticToken]>,
    pub search_matches: &'a [SearchMatch],
    pub active_match: Option<usize>,
}

pub fn render_editor_pane(area: Rect, out: &mut Buffer, ctx: PaneRenderCtx<'_>) -> PaneRenderInfo {
    let mut tab_hits = Vec::new();
    let pane_id = ctx.pane.id;

    if area.width < 6 || area.height < 2 {
        return PaneRenderInfo {
            pane_id,
            area,
            text_area: Rect::default(),
            tab_bar_y: area.y,
            tab_hits,
            cursor_screen_pos: None,
        };
    }

    // 1. Tab bar (top row)
    let tab_bar_y = area.y;
    for x in area.x..area.x + area.width {
        out[(x, tab_bar_y)]
            .set_symbol(" ")
            .set_bg(ctx.theme.tab_bar_bg)
            .set_fg(ctx.theme.tab_inactive_fg);
    }
    let mut tx = area.x;
    for (bid, name, dirty) in ctx.all_buffers {
        let is_active = *bid == ctx.buffer.id;
        let dirty_mark = if *dirty { "● " } else { "" };
        let label = format!(" {}{} × ", dirty_mark, name);
        let w = label.chars().count() as u16;
        if tx + w > area.x + area.width {
            break;
        }
        let style = if is_active {
            Style::default()
                .bg(ctx.theme.tab_active_bg)
                .fg(if ctx.focused {
                    ctx.theme.tab_active_fg
                } else {
                    ctx.theme.tab_inactive_fg
                })
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
                .bg(ctx.theme.tab_bar_bg)
                .fg(ctx.theme.tab_inactive_fg)
        };
        out.set_stringn(tx, tab_bar_y, &label, w as usize, style);
        tab_hits.push(TabHitbox {
            buffer_id: *bid,
            x_start: tx,
            x_end: tx + w,
            close_x: tx + w.saturating_sub(2),
        });
        tx += w;
    }

    // 2. Content region
    let body = Rect::new(
        area.x,
        area.y + 1,
        area.width,
        area.height.saturating_sub(1),
    );
    let total_lines = ctx.buffer.line_count().max(1);
    let num_digits = total_lines.to_string().len().max(3) as u16;
    let gutter_w: u16 = if ctx.show_line_numbers {
        num_digits + 4 // [git 1][diag 1][digits][space 2]
    } else {
        2
    };
    let text_area = Rect::new(
        body.x + gutter_w.min(body.width),
        body.y,
        body.width.saturating_sub(gutter_w),
        body.height,
    );

    // Fill editor background
    for y in body.y..body.y + body.height {
        for x in body.x..body.x + body.width {
            let bg = if x < text_area.x {
                ctx.theme.gutter_bg
            } else {
                ctx.theme.bg
            };
            out[(x, y)].set_symbol(" ").set_bg(bg).set_fg(ctx.theme.fg);
        }
    }

    // Keep primary cursor visible in scroll viewport (only when editor pane is focused,
    // so opening/resizing the terminal never shifts the file upward)
    let primary_pos = ctx.buffer.cursors.primary().pos;
    let (primary_line, primary_byte_col) = ctx.buffer.byte_to_line_col(primary_pos);
    let vis_rows = text_area.height as usize;
    if ctx.focused && ctx.pane.follow_cursor {
        if vis_rows > 0 {
            if primary_line < ctx.pane.scroll_line {
                ctx.pane.scroll_line = primary_line;
            } else if primary_line >= ctx.pane.scroll_line + vis_rows {
                ctx.pane.scroll_line = primary_line + 1 - vis_rows;
            }
        }
        if !ctx.soft_wrap && text_area.width > 0 {
            if let Some((_, _, line_str)) = ctx.buffer.line_at_index(primary_line) {
                let vcol = byte_col_to_visual_col(&line_str, primary_byte_col, ctx.tab_size);
                let w = text_area.width as usize;
                if vcol < ctx.pane.scroll_col {
                    ctx.pane.scroll_col = vcol;
                } else if vcol >= ctx.pane.scroll_col + w {
                    ctx.pane.scroll_col = vcol + 1 - w;
                }
            }
        } else if ctx.soft_wrap {
            ctx.pane.scroll_col = 0;
        }
    }

    // Bracket match for primary cursor
    let bracket_pair = find_matching_bracket(ctx.buffer, primary_pos);

    // Index diagnostics by line (keeping all diagnostics on each line for underlines + inline badges)
    let mut sem_by_line: HashMap<usize, Vec<&SemanticToken>> = HashMap::new();
    if let Some(toks) = ctx.semantic_tokens {
        for t in toks {
            sem_by_line.entry(t.line).or_default().push(t);
        }
    }
    let mut diags_by_line: HashMap<usize, Vec<&Diagnostic>> = HashMap::new();
    if let Some(diags) = ctx.diagnostics {
        for d in diags {
            diags_by_line.entry(d.line).or_default().push(d);
        }
    }

    let cursors = ctx.buffer.cursors.cursors.clone();
    let primary_idx = ctx.buffer.cursors.primary;
    let mut cursor_screen_pos = None;

    let mut screen_row = 0usize;
    let mut logical_line = ctx.pane.scroll_line;

    while screen_row < vis_rows {
        let Some((line_byte_start, _line_byte_end, line_text)) =
            ctx.buffer.line_at_index(logical_line)
        else {
            break;
        };

        let is_current_line = logical_line == primary_line;
        let segments = if ctx.soft_wrap && text_area.width > 0 {
            wrap_line(&line_text, text_area.width as usize, ctx.tab_size)
        } else {
            vec![crate::wrap::WrappedSegment {
                byte_start: 0,
                byte_end: line_text.len(),
                _text: line_text.clone(),
            }]
        };

        for (seg_idx, seg) in segments.iter().enumerate() {
            if screen_row >= vis_rows {
                break;
            }
            let y = text_area.y + screen_row as u16;

            // Current line subtle highlight
            if is_current_line && ctx.focused {
                for x in text_area.x..text_area.x + text_area.width {
                    out[(x, y)].set_bg(ctx.theme.current_line_bg);
                }
            }

            // Gutter (only on first wrapped segment of a logical line)
            if seg_idx == 0 {
                // Git marker
                if let Some(git_map) = ctx.git_gutter {
                    if let Some(change) = git_map.get(&logical_line) {
                        let (sym, color) = match change {
                            GutterChange::Added => ("▎", ctx.theme.git_added),
                            GutterChange::Modified => ("▎", ctx.theme.git_modified),
                            GutterChange::Deleted => ("▁", ctx.theme.git_deleted),
                        };
                        out[(body.x, y)]
                            .set_symbol(sym)
                            .set_fg(color)
                            .set_bg(ctx.theme.gutter_bg);
                    }
                }
                // Diagnostic dot (highest severity on this line)
                if let Some(line_diags) = diags_by_line.get(&logical_line) {
                    if let Some(top) = top_diagnostic(line_diags) {
                        let color = diag_fg(top.severity, ctx.theme);
                        if body.x + 1 < text_area.x {
                            out[(body.x + 1, y)]
                                .set_symbol("●")
                                .set_fg(color)
                                .set_bg(ctx.theme.gutter_bg);
                        }
                    }
                }
                // Line number
                if ctx.show_line_numbers {
                    let num_str = format!("{:>width$} ", logical_line + 1, width = num_digits as usize);
                    let fg = if is_current_line {
                        ctx.theme.gutter_active_fg
                    } else {
                        ctx.theme.gutter_fg
                    };
                    out.set_stringn(
                        body.x + 2,
                        y,
                        &num_str,
                        (num_digits + 1) as usize,
                        Style::default().fg(fg).bg(ctx.theme.gutter_bg),
                    );
                }
            }

            // Render text cells for this segment
            let seg_slice = &line_text[seg.byte_start..seg.byte_end];
            let mut vcol = 0usize;
            for (rel_b, ch) in seg_slice.char_indices() {
                let abs_byte = line_byte_start + seg.byte_start + rel_b;
                let w = if ch == '\t' {
                    ctx.tab_size - (vcol % ctx.tab_size.max(1))
                } else {
                    ch.width().unwrap_or(1)
                };

                let draw_col = if ctx.soft_wrap {
                    Some(vcol)
                } else if vcol >= ctx.pane.scroll_col && vcol < ctx.pane.scroll_col + text_area.width as usize {
                    Some(vcol - ctx.pane.scroll_col)
                } else {
                    None
                };

                if let Some(dc) = draw_col {
                    if dc < text_area.width as usize {
                        let x = text_area.x + dc as u16;
                        let mut fg = syntax_color_at(
                            abs_byte,
                            ctx.syntax_base_byte,
                            ctx.syntax_spans,
                            ctx.theme,
                        );
                        let line_byte_col = seg.byte_start + rel_b;
                        if let Some(stoks) = sem_by_line.get(&logical_line) {
                            for st in stoks {
                                if line_byte_col >= st.col && line_byte_col < st.col + st.len {
                                    if let Some(sem_fg) = semantic_color_for(&st.token_type, ctx.theme) {
                                        fg = sem_fg;
                                    }
                                    break;
                                }
                            }
                        }
                        let mut bg = if is_current_line && ctx.focused {
                            ctx.theme.current_line_bg
                        } else {
                            ctx.theme.bg
                        };

                        // Search highlights
                        for (mi, m) in ctx.search_matches.iter().enumerate() {
                            if abs_byte >= m.start && abs_byte < m.end {
                                bg = if ctx.active_match == Some(mi) {
                                    ctx.theme.search_active_bg
                                } else {
                                    ctx.theme.search_match_bg
                                };
                                break;
                            }
                        }

                        // Bracket match highlight
                        if let Some((b1, b2)) = bracket_pair {
                            if abs_byte == b1 || abs_byte == b2 {
                                bg = ctx.theme.bracket_match_bg;
                            }
                        }

                        // Selection highlight
                        for c in &cursors {
                            if let Some((ss, se)) = c.selection() {
                                if abs_byte >= ss && abs_byte < se {
                                    bg = ctx.theme.selection_bg;
                                    break;
                                }
                            }
                        }

                        // Multi-cursor highlight
                        for (ci, c) in cursors.iter().enumerate() {
                            if c.pos == abs_byte {
                                if ci == primary_idx {
                                    cursor_screen_pos = Some((x, y));
                                } else if ctx.focused {
                                    bg = ctx.theme.secondary_cursor_bg;
                                    fg = ctx.theme.cursor_fg;
                                }
                            }
                        }

                        // Diagnostic underline if this character lies inside a diagnostic range
                        let diag_underline = diags_by_line
                            .get(&logical_line)
                            .and_then(|ds| {
                                ds.iter()
                                    .filter(|d| {
                                        let end_c = if d.end_line == logical_line {
                                            d.end_col.max(d.col + 1)
                                        } else {
                                            line_text.len().max(d.col + 1)
                                        };
                                        line_byte_col >= d.col && line_byte_col < end_c
                                    })
                                    .min_by_key(|d| severity_rank(d.severity))
                                    .map(|d| diag_fg(d.severity, ctx.theme))
                            });

                        if ch == '\t' {
                            for k in 0..w {
                                if dc + k < text_area.width as usize {
                                    out[(text_area.x + (dc + k) as u16, y)]
                                        .set_symbol(" ")
                                        .set_fg(fg)
                                        .set_bg(bg);
                                }
                            }
                        } else {
                            let mut sym_buf = [0u8; 4];
                            let s = ch.encode_utf8(&mut sym_buf);
                            let mut style = Style::default().fg(fg).bg(bg);
                            if let Some(ucol) = diag_underline {
                                style = style
                                    .add_modifier(Modifier::UNDERLINED)
                                    .underline_color(ucol);
                            }
                            out[(x, y)].set_symbol(s).set_style(style);
                        }
                    }
                }
                vcol += w;
            }

            // Handle cursor sitting at end-of-line (or empty line)
            let seg_abs_end = line_byte_start + seg.byte_end;
            let is_last_seg = seg_idx + 1 == segments.len();
            if is_last_seg {
                for (ci, c) in cursors.iter().enumerate() {
                    if c.pos == seg_abs_end {
                        let dc = if ctx.soft_wrap {
                            vcol
                        } else {
                            vcol.saturating_sub(ctx.pane.scroll_col)
                        };
                        if dc < text_area.width as usize {
                            let x = text_area.x + dc as u16;
                            if ci == primary_idx {
                                cursor_screen_pos = Some((x, y));
                            } else if ctx.focused {
                                out[(x, y)]
                                    .set_symbol(" ")
                                    .set_bg(ctx.theme.secondary_cursor_bg)
                                    .set_fg(ctx.theme.cursor_fg);
                            }
                        }
                    }
                }
            }

            // Zed-style inline diagnostic badge to the right of the line
            if is_last_seg {
                if let Some(line_diags) = diags_by_line.get(&logical_line) {
                    if let Some(top) = top_diagnostic(line_diags) {
                        let first_line = top
                            .message
                            .lines()
                            .find(|l| !l.trim().is_empty())
                            .unwrap_or("")
                            .trim();
                        if !first_line.is_empty() {
                            let end_dc = if ctx.soft_wrap {
                                vcol
                            } else {
                                vcol.saturating_sub(ctx.pane.scroll_col)
                            };
                            let badge_start_col = end_dc + 4;
                            let avail = (text_area.width as usize).saturating_sub(badge_start_col);
                            if avail >= 8 {
                                let max_msg = avail.saturating_sub(2);
                                let msg_trimmed: String = if first_line.chars().count() > max_msg {
                                    let mut t: String = first_line
                                        .chars()
                                        .take(max_msg.saturating_sub(1))
                                        .collect();
                                    t.push('…');
                                    t
                                } else {
                                    first_line.to_string()
                                };
                                let badge = format!(" {} ", msg_trimmed);
                                let badge_w = badge.chars().count().min(avail);
                                let badge_style = Style::default()
                                    .fg(diag_fg(top.severity, ctx.theme))
                                    .bg(diag_bg(top.severity, ctx.theme));
                                let bx = text_area.x + badge_start_col as u16;
                                out.set_stringn(bx, y, &badge, badge_w, badge_style);
                            }
                        }
                    }
                }
            }

            screen_row += 1;
        }
        logical_line += 1;
    }

    PaneRenderInfo {
        pane_id,
        area,
        text_area,
        tab_bar_y,
        tab_hits,
        cursor_screen_pos,
    }
}

fn syntax_color_at(
    abs_byte: usize,
    base_byte: usize,
    spans: &[HighlightSpan],
    theme: &Theme,
) -> ratatui::style::Color {
    if abs_byte < base_byte || spans.is_empty() {
        return theme.fg;
    }
    let rel = abs_byte - base_byte;
    // Binary search for span containing `rel`
    let idx = spans.partition_point(|s| s.end <= rel);
    if let Some(span) = spans.get(idx) {
        if rel >= span.start && rel < span.end {
            return SyntaxEngine::color_for_token(span.token_idx, theme);
        }
    }
    theme.fg
}

fn severity_rank(s: DiagSeverity) -> u8 {
    match s {
        DiagSeverity::Error => 0,
        DiagSeverity::Warning => 1,
        DiagSeverity::Info => 2,
    }
}

fn top_diagnostic<'a>(diags: &[&'a Diagnostic]) -> Option<&'a Diagnostic> {
    diags.iter().copied().min_by_key(|d| severity_rank(d.severity))
}

fn diag_fg(s: DiagSeverity, theme: &Theme) -> ratatui::style::Color {
    match s {
        DiagSeverity::Error => theme.diag_error,
        DiagSeverity::Warning => theme.diag_warning,
        DiagSeverity::Info => theme.diag_info,
    }
}

fn diag_bg(s: DiagSeverity, theme: &Theme) -> ratatui::style::Color {
    match s {
        DiagSeverity::Error => theme.diag_error_bg,
        DiagSeverity::Warning => theme.diag_warning_bg,
        DiagSeverity::Info => theme.diag_info_bg,
    }
}

fn semantic_color_for(token_type: &str, theme: &Theme) -> Option<ratatui::style::Color> {
    match token_type {
        "namespace" | "type" | "class" | "enum" | "interface" | "struct" | "typeParameter" => {
            Some(theme.syn_type)
        }
        "parameter" => Some(theme.syn_parameter),
        "variable" => Some(theme.fg),
        "property" => Some(theme.syn_property),
        "enumMember" | "macro" => Some(theme.syn_constant),
        "function" | "method" => Some(theme.syn_function),
        "keyword" | "modifier" => Some(theme.syn_keyword),
        "comment" => Some(theme.syn_comment),
        "string" => Some(theme.syn_string),
        "number" => Some(theme.syn_number),
        "regexp" => Some(theme.syn_variable_special),
        "operator" => Some(theme.syn_operator),
        "decorator" => Some(theme.syn_attribute),
        _ => None,
    }
}
