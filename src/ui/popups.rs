use crate::services::lsp::CompletionItem;
use crate::services::terminal::EmbeddedTerminal;
use crate::theme::Theme;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Block, Borders, Clear, Widget};

pub struct CompletionPopup {
    pub items: Vec<CompletionItem>,
    pub selected: usize,
}

impl CompletionPopup {
    pub fn new(items: Vec<CompletionItem>) -> Self {
        Self { items, selected: 0 }
    }

    pub fn move_up(&mut self) {
        if self.selected > 0 {
            self.selected -= 1;
        }
    }

    pub fn move_down(&mut self) {
        if self.selected + 1 < self.items.len() {
            self.selected += 1;
        }
    }

    pub fn render(&self, screen: Rect, anchor_x: u16, anchor_y: u16, buf: &mut Buffer, theme: &Theme) {
        if self.items.is_empty() {
            return;
        }
        let max_item_len = self
            .items
            .iter()
            .take(12)
            .map(|it| {
                it.label.chars().count()
                    + it.detail.as_ref().map_or(0, |d| d.chars().count() + 2)
            })
            .max()
            .unwrap_or(44) as u16;
        let w = (max_item_len + 4)
            .clamp(52, 76)
            .min(screen.width.saturating_sub(2));
        let h = (self.items.len().min(10) as u16) + 2;
        let x = anchor_x.min(screen.x + screen.width.saturating_sub(w));
        let y = if anchor_y + 1 + h <= screen.y + screen.height {
            anchor_y + 1
        } else {
            anchor_y.saturating_sub(h)
        };
        let area = Rect::new(x, y, w, h);

        Clear.render(area, buf);
        let block = Block::default()
            .title(" Completions ")
            .borders(Borders::ALL)
            .border_style(Style::default().fg(theme.border_active))
            .style(Style::default().bg(theme.popup_bg).fg(theme.fg));
        let inner = block.inner(area);
        block.render(area, buf);

        let visible = inner.height as usize;
        let scroll = if self.selected >= visible && visible > 0 {
            self.selected + 1 - visible
        } else {
            0
        };
        for row in 0..visible {
            let idx = scroll + row;
            let Some(item) = self.items.get(idx) else {
                break;
            };
            let style = Style::default()
                .bg(if idx == self.selected {
                    theme.popup_selected_bg
                } else {
                    theme.popup_bg
                })
                .fg(theme.fg);
            for cx in inner.x..inner.x + inner.width {
                buf[(cx, inner.y + row as u16)].set_style(style);
            }
            let label_w = item.label.chars().count();
            buf.set_stringn(
                inner.x,
                inner.y + row as u16,
                &item.label,
                inner.width as usize,
                style,
            );
            if let Some(ref d) = item.detail {
                let rem = (inner.width as usize).saturating_sub(label_w + 2);
                if rem >= 4 {
                    let detail_style = if idx == self.selected {
                        style
                    } else {
                        style.fg(theme.tab_inactive_fg)
                    };
                    buf.set_stringn(
                        inner.x + (label_w + 2) as u16,
                        inner.y + row as u16,
                        d,
                        rem,
                        detail_style,
                    );
                }
            }
        }
    }
}

fn wrap_hover_lines(text: &str, max_width: usize) -> Vec<String> {
    let width = max_width.max(12);
    let mut out = Vec::new();
    for raw in text.lines() {
        if raw.is_empty() {
            out.push(String::new());
            continue;
        }
        let mut cur = String::new();
        let mut cur_len = 0usize;
        for ch in raw.chars() {
            if cur_len >= width {
                out.push(cur);
                cur = String::new();
                cur_len = 0;
            }
            cur.push(ch);
            cur_len += 1;
        }
        if !cur.is_empty() {
            out.push(cur);
        }
    }
    out
}

pub fn render_hover_popup(
    text: &str,
    screen: Rect,
    anchor_x: u16,
    anchor_y: u16,
    scroll: usize,
    buf: &mut Buffer,
    theme: &Theme,
) -> Option<(Rect, usize)> {
    let raw_max = text
        .lines()
        .map(|l| l.chars().count() as u16)
        .max()
        .unwrap_or(20);
    let inner_w = raw_max
        .clamp(28, 72)
        .min(screen.width.saturating_sub(4)) as usize;
    if inner_w < 8 {
        return None;
    }
    let wrapped = wrap_hover_lines(text, inner_w);
    if wrapped.is_empty() {
        return None;
    }
    let w = (inner_w as u16 + 2).min(screen.width.saturating_sub(2));
    let max_visible = 14usize.min(screen.height.saturating_sub(4) as usize).max(1);
    let visible_rows = wrapped.len().min(max_visible);
    let h = (visible_rows as u16 + 2).min(screen.height.saturating_sub(2));
    let x = anchor_x.min(screen.x + screen.width.saturating_sub(w));
    let y = if anchor_y + 1 + h <= screen.y + screen.height {
        anchor_y + 1
    } else {
        anchor_y.saturating_sub(h)
    };
    let area = Rect::new(x, y, w, h);

    let inner_h = area.height.saturating_sub(2) as usize;
    let max_scroll = wrapped.len().saturating_sub(inner_h);
    let eff_scroll = scroll.min(max_scroll);
    let title = if max_scroll > 0 {
        format!(
            " Hover ({}-{}/{} · scroll) ",
            eff_scroll + 1,
            (eff_scroll + inner_h).min(wrapped.len()),
            wrapped.len()
        )
    } else {
        " Hover (Esc to close) ".to_string()
    };

    Clear.render(area, buf);
    let block = Block::default()
        .title(title)
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.border_active))
        .style(Style::default().bg(theme.popup_bg).fg(theme.fg));
    let inner = block.inner(area);
    block.render(area, buf);

    for (i, line) in wrapped.iter().skip(eff_scroll).take(inner.height as usize).enumerate() {
        buf.set_stringn(
            inner.x,
            inner.y + i as u16,
            line,
            inner.width as usize,
            Style::default().bg(theme.popup_bg).fg(theme.fg),
        );
    }
    Some((area, max_scroll))
}

pub fn render_terminal_pane(
    term: &mut EmbeddedTerminal,
    area: Rect,
    buf: &mut Buffer,
    theme: &Theme,
    focused: bool,
) {
    if area.width < 4 || area.height < 3 {
        return;
    }
    let block = Block::default()
        .title(if focused {
            " Terminal (focused — Ctrl+` to hide / Esc to unfocus) "
        } else {
            " Terminal (click or Ctrl+` to focus) "
        })
        .borders(Borders::TOP)
        .border_style(Style::default().fg(if focused {
            theme.border_active
        } else {
            theme.border
        }))
        .style(Style::default().bg(theme.bg).fg(theme.fg));
    let inner = block.inner(area);
    block.render(area, buf);

    term.resize(inner.height, inner.width);

    if let Ok(parser) = term.parser.lock() {
        let screen = parser.screen();
        let (cur_r, cur_c) = screen.cursor_position();
        for r in 0..inner.height {
            for c in 0..inner.width {
                let Some(cell) = screen.cell(r, c) else {
                    continue;
                };
                let mut style = Style::default()
                    .fg(vt_color(cell.fgcolor(), theme.fg))
                    .bg(vt_color(cell.bgcolor(), theme.bg));
                if cell.bold() {
                    style = style.add_modifier(Modifier::BOLD);
                }
                if cell.inverse() || (focused && r == cur_r && c == cur_c) {
                    style = style.add_modifier(Modifier::REVERSED);
                }
                let sym = cell.contents();
                let x = inner.x + c;
                let y = inner.y + r;
                if sym.is_empty() {
                    buf[(x, y)].set_symbol(" ").set_style(style);
                } else {
                    buf[(x, y)].set_symbol(sym).set_style(style);
                }
            }
        }
    }
}

fn vt_color(c: vt100::Color, default: Color) -> Color {
    match c {
        vt100::Color::Default => default,
        vt100::Color::Idx(i) => Color::Indexed(i),
        vt100::Color::Rgb(r, g, b) => Color::Rgb(r, g, b),
    }
}
