pub mod editor_pane;
pub mod file_tree;
pub mod markdown_preview;
pub mod palette;
pub mod popups;
pub mod splits;

use crate::app::{App, Focus};
use crate::services::lsp::DiagSeverity;
use crate::syntax::LanguageId;
use editor_pane::{render_editor_pane, PaneRenderCtx, PaneRenderInfo};
use popups::{render_hover_popup, render_terminal_pane};
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::Frame;

#[derive(Debug, Default, Clone)]
pub struct LayoutMetrics {
    pub sidebar_area: Option<Rect>,
    pub main_area: Rect,
    pub terminal_area: Option<Rect>,
    pub panes: Vec<PaneRenderInfo>,
    pub hover_area: Option<Rect>,
    pub hover_max_scroll: usize,
    pub md_preview_max_scroll: usize,
    pub md_preview_match_lines: Vec<usize>,
}

pub fn render_app(frame: &mut Frame, app: &mut App) -> LayoutMetrics {
    let screen = frame.area();
    let buf = frame.buffer_mut();
    let mut metrics = LayoutMetrics::default();

    if screen.width < 10 || screen.height < 4 {
        return metrics;
    }

    // Reserve bottom row for status bar
    let main_area = Rect::new(screen.x, screen.y, screen.width, screen.height - 1);
    metrics.main_area = main_area;
    let status_area = Rect::new(screen.x, screen.y + screen.height - 1, screen.width, 1);

    // Optional left file explorer sidebar
    let (sidebar_area, right_area) = if app.sidebar_open && main_area.width > 36 {
        let sw = app.config.sidebar_width.min(main_area.width / 2);
        (
            Some(Rect::new(main_area.x, main_area.y, sw, main_area.height)),
            Rect::new(
                main_area.x + sw,
                main_area.y,
                main_area.width - sw,
                main_area.height,
            ),
        )
    } else {
        (None, main_area)
    };
    metrics.sidebar_area = sidebar_area;

    if let Some(sa) = sidebar_area {
        app.file_tree
            .render(sa, buf, &app.theme, app.focus == Focus::Sidebar);
    }

    // Optional bottom embedded PTY terminal
    let (editor_area, term_area) = if app.terminal_open && right_area.height > 8 {
        let th = ((right_area.height as u32 * app.config.terminal_height_pct as u32) / 100)
            .clamp(5, right_area.height.saturating_sub(4) as u32) as u16;
        (
            Rect::new(
                right_area.x,
                right_area.y,
                right_area.width,
                right_area.height - th,
            ),
            Some(Rect::new(
                right_area.x,
                right_area.y + right_area.height - th,
                right_area.width,
                th,
            )),
        )
    } else {
        (right_area, None)
    };
    metrics.terminal_area = term_area;

    // Layout split panes
    let mut pane_rects = Vec::new();
    app.splits.layout(editor_area, &mut pane_rects);

    let all_buffers: Vec<(usize, String, bool)> = app
        .buffers
        .iter()
        .map(|b| (b.id, b.display_name(), b.is_dirty()))
        .collect();

    let mut active_cursor_screen = (editor_area.x + 4, editor_area.y + 2);
    let mut hardware_cursor: Option<(u16, u16)> = None;

    let active_is_md = app.markdown_preview
        && markdown_preview::is_markdown_path(
            app.buffers
                .iter()
                .find(|b| b.id == app.active_buffer_id())
                .and_then(|b| b.path.as_deref()),
        );

    if active_is_md {
        let (title_name, md_text) = {
            let b = app.active_buffer_mut();
            (b.display_name(), b.full_text())
        };
        let find_q: Option<String> = app.palette.as_ref().and_then(|p| {
            if matches!(
                p.mode,
                crate::ui::palette::OverlayMode::Find | crate::ui::palette::OverlayMode::Replace
            ) && !p.query.is_empty()
            {
                Some(p.query.clone())
            } else {
                None
            }
        });
        let res = markdown_preview::render_markdown_preview(
            &title_name,
            &md_text,
            app.md_preview_scroll,
            find_q.as_deref(),
            app.md_preview_active_match,
            editor_area,
            buf,
            &app.theme,
            &mut app.syntax,
        );
        metrics.md_preview_max_scroll = res.max_scroll;
        metrics.md_preview_match_lines = res.match_lines;
        if app.md_preview_jump_pending {
            app.md_preview_jump_pending = false;
            if let Some(m_idx) = app.md_preview_active_match {
                if let Some(&target_line) = metrics.md_preview_match_lines.get(m_idx) {
                    let target_scroll = target_line.saturating_sub(3).min(res.max_scroll);
                    if target_scroll != app.md_preview_scroll {
                        app.md_preview_scroll = target_scroll;
                        // Re-render at scrolled position so highlight is immediately visible
                        let _ = markdown_preview::render_markdown_preview(
                            &title_name,
                            &md_text,
                            app.md_preview_scroll,
                            find_q.as_deref(),
                            app.md_preview_active_match,
                            editor_area,
                            buf,
                            &app.theme,
                            &mut app.syntax,
                        );
                    }
                }
            }
        }
        if app.md_preview_scroll > res.max_scroll {
            app.md_preview_scroll = res.max_scroll;
        }
    } else {
    for (pane_id, rect) in pane_rects {
        let Some(pane) = app.splits.find_pane(pane_id) else {
            continue;
        };
        let buf_id = pane.buffer_id;
        // Refresh cached tree-sitter syntax highlights if buffer version changed
        app.ensure_syntax_cache(buf_id);

        let is_focused = app.focus == Focus::Editor && app.active_pane == pane_id && !app.resizing_terminal;
        let active_bid = app.active_buffer_id();
        let pane_mut = app.splits.find_pane_mut(pane_id).unwrap();
        let Some(buf_idx) = app.buffers.iter().position(|b| b.id == buf_id) else {
            continue;
        };

        let (syn_base, syn_spans) = app
            .syntax_cache
            .get(&buf_id)
            .map(|c| (c.base_byte, c.spans.as_slice()))
            .unwrap_or((0, &[]));
        let git_gutter = app.git_gutters.get(&buf_id);
        let diagnostics = app.buffers[buf_idx]
            .path
            .as_ref()
            .and_then(|p| app.diagnostics.get(p))
            .map(|v| v.as_slice());
        let semantic_tokens = app.buffers[buf_idx]
            .path
            .as_ref()
            .and_then(|p| app.semantic_tokens.get(p))
            .map(|v| v.as_slice());

        let search_matches = if buf_id == active_bid {
            app.search_matches.as_slice()
        } else {
            &[]
        };

        let info = render_editor_pane(
            rect,
            buf,
            PaneRenderCtx {
                pane: pane_mut,
                buffer: &mut app.buffers[buf_idx],
                all_buffers: &all_buffers,
                theme: &app.theme,
                focused: is_focused,
                tab_size: app.config.tab_size,
                soft_wrap: app.config.soft_wrap,
                show_line_numbers: app.config.show_line_numbers,
                syntax_spans: syn_spans,
                syntax_base_byte: syn_base,
                git_gutter,
                diagnostics,
                semantic_tokens,
                search_matches,
                active_match: app.active_match_idx,
            },
        );
        if is_focused {
            if let Some(pos) = info.cursor_screen_pos {
                active_cursor_screen = pos;
                hardware_cursor = Some(pos);
            }
        }
        metrics.panes.push(info);
    }
    }

    // Embedded terminal pane
    if let (Some(ta), Some(ref mut term)) = (term_area, app.terminal.as_mut()) {
        render_terminal_pane(term, ta, buf, &app.theme, app.focus == Focus::Terminal, app.resizing_terminal, app.hovering_term_border, app.config.terminal_height_pct);
    }

    // Status bar
    render_status_bar(status_area, buf, app);

    // Floating overlays (Completion, Hover, Quick Open / Live Grep / Find)
    if let Some(ref comp) = app.completion_popup {
        comp.render(
            screen,
            active_cursor_screen.0,
            active_cursor_screen.1,
            buf,
            &app.theme,
        );
    }
    if let Some(ref hover) = app.hover_text {
        let (hx, hy) = app.hover_anchor_screen.unwrap_or(active_cursor_screen);
        if let Some((rect, max_scroll)) =
            render_hover_popup(hover, screen, hx, hy, app.hover_scroll, buf, &app.theme)
        {
            metrics.hover_area = Some(rect);
            metrics.hover_max_scroll = max_scroll;
        }
    }
    if let Some(ref palette) = app.palette {
        let match_cnt = if active_is_md {
            metrics.md_preview_match_lines.len()
        } else {
            app.search_matches.len()
        };
        palette.render(screen, buf, &app.theme, &app.cwd, match_cnt);
    }

    // Position the real terminal hardware cursor so the user's terminal cursor style
    // (e.g. blinking beam) renders natively instead of a painted block.
    if app.focus == Focus::Editor && app.palette.is_none() {
        if let Some((cx, cy)) = hardware_cursor {
            frame.set_cursor_position(Position::new(cx, cy));
        }
    }

    metrics
}

fn render_status_bar(area: Rect, buf: &mut ratatui::buffer::Buffer, app: &mut App) {
    let style = Style::default()
        .bg(app.theme.status_bg)
        .fg(app.theme.status_fg);
    for x in area.x..area.x + area.width {
        buf[(x, area.y)].set_symbol(" ").set_style(style);
    }

    let (fname, dirty, is_large, line, col, cursors_n, lang_name, err_cnt, warn_cnt) = {
        let b = app.active_buffer_mut();
        let p = b.cursors.primary().pos;
        let (l, c) = b.byte_to_line_col(p);
        let lang = b
            .path
            .as_ref()
            .and_then(|p| LanguageId::from_path(p))
            .map_or("Plain", |id| id.display_name());
        let path_opt = b.path.clone();
        let name = b.display_name();
        let dirty = b.is_dirty();
        let large = b.is_large_file;
        let cn = b.cursors.cursors.len();
        let (ec, wc) = path_opt
            .as_ref()
            .and_then(|p| app.diagnostics.get(p))
            .map(|ds| {
                let e = ds
                    .iter()
                    .filter(|d| d.severity == DiagSeverity::Error)
                    .count();
                let w = ds
                    .iter()
                    .filter(|d| d.severity == DiagSeverity::Warning)
                    .count();
                (e, w)
            })
            .unwrap_or((0, 0));
        (name, dirty, large, l, c, cn, lang, ec, wc)
    };

    let branch = app
        .git_branch
        .as_deref()
        .map(|b| format!(" ⎇ {} ", b))
        .unwrap_or_default();
    let dirty_s = if dirty { "● " } else { "" };
    let large_s = if is_large { " [LARGE]" } else { "" };
    let multi_s = if cursors_n > 1 {
        format!(" [{} cursors]", cursors_n)
    } else {
        String::new()
    };
    let diag_s = if err_cnt > 0 || warn_cnt > 0 {
        format!("  E:{} W:{}", err_cnt, warn_cnt)
    } else {
        String::new()
    };
    let msg = app
        .status_message
        .as_deref()
        .map(|m| format!("  |  {}", m))
        .unwrap_or_default();

    let left = format!(
        " LOOM {} {}{}{}{}{}{}",
        branch, dirty_s, fname, large_s, multi_s, diag_s, msg
    );
    let wrap_s = if app.config.soft_wrap { "WRAP " } else { "" };
    let right = format!(
        "{}{}  Ln {}, Col {}  {} ",
        wrap_s,
        lang_name,
        line + 1,
        col + 1,
        app.theme.name
    );

    buf.set_stringn(
        area.x,
        area.y,
        &left,
        area.width as usize,
        style.add_modifier(Modifier::BOLD),
    );
    let rw = right.chars().count() as u16;
    if area.width > rw + 2 {
        buf.set_stringn(
            area.x + area.width - rw,
            area.y,
            &right,
            rw as usize,
            Style::default()
                .bg(app.theme.status_bg)
                .fg(app.theme.status_accent),
        );
    }
}
