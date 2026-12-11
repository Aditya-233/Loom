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
        let w = 42u16.min(screen.width.saturating_sub(2));
        let h = (self.items.len().min(8) as u16) + 2;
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
            let text = match &item.detail {
                Some(d) => format!("{}  {}", item.label, d),
                None => item.label.clone(),
            };
            buf.set_stringn(inner.x, inner.y + row as u16, &text, inner.width as usize, style);
        }
    }
}

pub fn render_hover_popup(
    text: &str,
    screen: Rect,
    anchor_x: u16,
    anchor_y: u16,
    buf: &mut Buffer,
    theme: &Theme,
) {
    let lines: Vec<&str> = text.lines().take(12).collect();
    if lines.is_empty() {
        return;
    }
    let w = lines
        .iter()
        .map(|l| l.len() as u16)
        .max()
        .unwrap_or(20)
        .clamp(24, 72)
        .min(screen.width.saturating_sub(2))
        + 2;
    let h = (lines.len() as u16 + 2).min(screen.height.saturating_sub(2));
    let x = anchor_x.min(screen.x + screen.width.saturating_sub(w));
    let y = if anchor_y + 1 + h <= screen.y + screen.height {
        anchor_y + 1
    } else {
        anchor_y.saturating_sub(h)
    };
    let area = Rect::new(x, y, w, h);

    Clear.render(area, buf);
    let block = Block::default()
        .title(" Hover (Esc to close) ")
        .borders(Borders::ALL)
        .border_style(Style::default().fg(theme.border_active))
        .style(Style::default().bg(theme.popup_bg).fg(theme.fg));
    let inner = block.inner(area);
    block.render(area, buf);

    for (i, line) in lines.iter().enumerate() {
        if i as u16 >= inner.height {
            break;
        }
        buf.set_stringn(
            inner.x,
            inner.y + i as u16,
            *line,
            inner.width as usize,
            Style::default().bg(theme.popup_bg).fg(theme.fg),
        );
    }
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
