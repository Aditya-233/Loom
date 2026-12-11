use crate::services::lsp::CompletionItem;
use crate::services::terminal::EmbeddedTerminal;
use crate::theme::Theme;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use ratatui::widgets::{Block, BorderType, Borders, Clear, Widget};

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

struct StyledHoverLine {
    spans: Vec<(String, Style)>,
}

fn push_wrapped_spans(
    spans: Vec<(String, Style)>,
    max_width: usize,
    out: &mut Vec<StyledHoverLine>,
) {
    let width = max_width.max(12);
    if spans.is_empty() {
        out.push(StyledHoverLine { spans: Vec::new() });
        return;
    }
    let mut cur_spans: Vec<(String, Style)> = Vec::new();
    let mut cur_len = 0usize;
    for (seg, style) in spans {
        let mut piece = String::new();
        for ch in seg.chars() {
            if cur_len >= width {
                if !piece.is_empty() {
                    cur_spans.push((std::mem::take(&mut piece), style));
                }
                out.push(StyledHoverLine {
                    spans: std::mem::take(&mut cur_spans),
                });
                cur_len = 0;
            }
            piece.push(ch);
            cur_len += 1;
        }
        if !piece.is_empty() {
            cur_spans.push((piece, style));
        }
    }
    if !cur_spans.is_empty() || out.is_empty() {
        out.push(StyledHoverLine { spans: cur_spans });
    }
}

fn style_code_line(line: &str, base: Style, theme: &Theme) -> Vec<(String, Style)> {
    let trimmed = line.trim_start();
    if trimmed.starts_with("//") || trimmed.starts_with('#') && !trimmed.starts_with("#include") {
        return vec![(line.to_string(), base.fg(theme.syn_comment))];
    }
    let mut out = Vec::new();
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            out.push((line[i..].to_string(), base.fg(theme.syn_comment)));
            break;
        }
        if b == b'"' || b == b'\'' {
            let quote = b;
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push((line[start..i].to_string(), base.fg(theme.syn_string)));
            continue;
        }
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &line[start..i];
            let next_non_ws = line[i..].bytes().find(|c| !c.is_ascii_whitespace());
            let color = match word {
                "template" | "typename" | "class" | "struct" | "enum" | "namespace"
                | "inline" | "constexpr" | "const" | "static" | "virtual" | "override"
                | "public" | "private" | "protected" | "return" | "auto" | "fn" | "def"
                | "function" | "export" | "import" | "async" | "await" | "let" | "var"
                | "using" | "noexcept" | "explicit" | "extern" => theme.syn_keyword,
                "void" | "bool" | "int" | "long" | "short" | "char" | "float" | "double"
                | "unsigned" | "signed" | "size_t" | "string" | "number" | "boolean"
                | "any" | "unknown" | "never" | "str" | "None" => theme.syn_type_builtin,
                "true" | "false" | "nullptr" | "NULL" | "null" | "undefined" => theme.syn_constant,
                _ if next_non_ws == Some(b'(') => theme.syn_function,
                _ if next_non_ws == Some(b'<')
                    || word.chars().next().map_or(false, |c| c.is_ascii_uppercase()) =>
                {
                    theme.syn_type
                }
                _ => theme.fg,
            };
            out.push((word.to_string(), base.fg(color)));
            continue;
        }
        if b.is_ascii_digit() {
            let start = i;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'.' || bytes[i] == b'_')
            {
                i += 1;
            }
            out.push((line[start..i].to_string(), base.fg(theme.syn_number)));
            continue;
        }
        let ch = line[i..].chars().next().unwrap();
        let color = if matches!(ch, '(' | ')' | '[' | ']' | '{' | '}' | ',' | ';') {
            theme.syn_punctuation
        } else if matches!(ch, '<' | '>' | ':' | '=' | '*' | '&' | '+' | '-' | '/' | '!' | '?') {
            theme.syn_operator
        } else {
            theme.fg
        };
        out.push((ch.to_string(), base.fg(color)));
        i += ch.len_utf8();
    }
    out
}

fn style_inline_markdown(text: &str, base: Style, theme: &Theme) -> Vec<(String, Style)> {
    let mut out = Vec::new();
    let mut in_code = false;
    let mut buf = String::new();
    for ch in text.chars() {
        if ch == '`' {
            if !buf.is_empty() {
                let st = if in_code {
                    base.fg(theme.syn_type)
                } else {
                    base.fg(theme.fg)
                };
                out.push((std::mem::take(&mut buf), st));
            }
            in_code = !in_code;
        } else {
            buf.push(ch);
        }
    }
    if !buf.is_empty() {
        let st = if in_code {
            base.fg(theme.syn_type)
        } else {
            base.fg(theme.fg)
        };
        out.push((buf, st));
    }
    out
}

fn build_styled_hover_lines(text: &str, max_width: usize, theme: &Theme) -> Vec<StyledHoverLine> {
    let base = Style::default().bg(theme.popup_bg).fg(theme.fg);
    let mut out = Vec::new();
    let mut in_fence = false;

    let cleaned_text = text
        .replace("&nbsp;", " ")
        .replace(r"\_", "_")
        .replace(r"\*", "*")
        .replace(r"\[", "[")
        .replace(r"\]", "]");
    for raw in cleaned_text.lines() {
        let trimmed = raw.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if trimmed.is_empty() {
            out.push(StyledHoverLine { spans: Vec::new() });
            continue;
        }
        if trimmed == "---" || trimmed == "***" || trimmed == "___" {
            let rule = "─".repeat(max_width.min(60));
            out.push(StyledHoverLine {
                spans: vec![(rule, base.fg(theme.border))],
            });
            continue;
        }
        if in_fence {
            let spans = style_code_line(raw, base, theme);
            push_wrapped_spans(spans, max_width, &mut out);
            continue;
        }
        // Markdown headings (`### function ...`)
        if let Some(rest) = trimmed.strip_prefix('#') {
            let title = rest.trim_start_matches('#').trim();
            let spans = vec![(
                title.to_string(),
                base.fg(theme.syn_function).add_modifier(Modifier::BOLD),
            )];
            push_wrapped_spans(spans, max_width, &mut out);
            continue;
        }
        // Doxygen tags (`@brief`, `@param`, `@tparam`, `@return`, `@ingroup`, `@headerfile`, `@since`)
        if trimmed.starts_with('@') {
            let mut parts = trimmed.splitn(2, char::is_whitespace);
            let tag = parts.next().unwrap_or("");
            let rest = parts.next().unwrap_or("").trim();
            let mut spans = vec![(
                tag.to_string(),
                base.fg(theme.syn_keyword).add_modifier(Modifier::BOLD),
            )];
            if !rest.is_empty() {
                spans.push((" ".to_string(), base));
                if matches!(tag, "@param" | "@tparam" | "@headerfile") {
                    let mut rparts = rest.splitn(2, char::is_whitespace);
                    let pname = rparts.next().unwrap_or("");
                    let pdesc = rparts.next().unwrap_or("").trim();
                    let name_color = if tag == "@headerfile" {
                        theme.syn_string
                    } else {
                        theme.syn_parameter
                    };
                    spans.push((pname.to_string(), base.fg(name_color)));
                    if !pdesc.is_empty() {
                        spans.push((" ".to_string(), base));
                        spans.extend(style_inline_markdown(pdesc, base, theme));
                    }
                } else {
                    spans.extend(style_inline_markdown(rest, base, theme));
                }
            }
            push_wrapped_spans(spans, max_width, &mut out);
            continue;
        }
        // `provided by <header>`
        if let Some(hdr) = trimmed.strip_prefix("provided by ") {
            let spans = vec![
                ("provided by ".to_string(), base.fg(theme.syn_comment)),
                (hdr.to_string(), base.fg(theme.syn_string)),
            ];
            push_wrapped_spans(spans, max_width, &mut out);
            continue;
        }
        // C++/code signature lines outside fences (plain-text clangd hover)
        if trimmed.starts_with("//")
            || trimmed.starts_with("template ")
            || trimmed.starts_with("template<")
            || trimmed.starts_with("inline ")
            || trimmed.starts_with("constexpr ")
            || trimmed.starts_with("class ")
            || trimmed.starts_with("struct ")
            || trimmed.starts_with("namespace ")
            || trimmed.starts_with("void ")
        {
            let spans = style_code_line(raw, base, theme);
            push_wrapped_spans(spans, max_width, &mut out);
            continue;
        }
        // Bullet list items (e.g. `- std::vector<int> a`)
        if let Some(rest) = trimmed.strip_prefix("- ") {
            let mut spans = vec![("• ".to_string(), base.fg(theme.syn_operator))];
            spans.extend(style_code_line(rest, base, theme));
            push_wrapped_spans(spans, max_width, &mut out);
            continue;
        }
        let spans = style_inline_markdown(raw, base, theme);
        push_wrapped_spans(spans, max_width, &mut out);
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
        .clamp(32, 74)
        .min(screen.width.saturating_sub(4)) as usize;
    if inner_w < 8 {
        return None;
    }
    let wrapped = build_styled_hover_lines(text, inner_w, theme);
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

    for (i, line) in wrapped
        .iter()
        .skip(eff_scroll)
        .take(inner.height as usize)
        .enumerate()
    {
        let mut cx = inner.x;
        let max_x = inner.x + inner.width;
        for (seg, style) in &line.spans {
            if cx >= max_x {
                break;
            }
            let avail = (max_x - cx) as usize;
            let (end_x, _) = buf.set_stringn(cx, inner.y + i as u16, seg, avail, *style);
            cx = end_x;
        }
    }
    Some((area, max_scroll))
}

pub fn render_terminal_pane(
    term: &mut EmbeddedTerminal,
    area: Rect,
    buf: &mut Buffer,
    theme: &Theme,
    focused: bool,
    resizing: bool,
    hovering_border: bool,
    height_pct: u16,
) {
    if area.width < 4 || area.height < 3 {
        return;
    }
    let scroll_tag = if term.scrollback > 0 {
        format!(" [scroll +{}]", term.scrollback)
    } else {
        String::new()
    };
    let (title, border_type, border_style) = if resizing {
        (
            format!(" ══ Resizing Terminal ({}%) — release to set ══ ", height_pct),
            BorderType::Double,
            Style::default()
                .fg(theme.diag_warning)
                .add_modifier(Modifier::BOLD),
        )
    } else if hovering_border {
        (
            format!(" ── Drag to resize Terminal ({}%) ── ", height_pct),
            BorderType::Thick,
            Style::default()
                .fg(theme.status_accent)
                .add_modifier(Modifier::BOLD),
        )
    } else if focused {
        (
            format!(
                " Terminal{} (drag top border / Alt+↑↓ resize · Ctrl+Shift+D close) ",
                scroll_tag
            ),
            BorderType::Plain,
            Style::default().fg(theme.border_active),
        )
    } else {
        (
            format!(" Terminal{} (click to focus · drag top border to resize) ", scroll_tag),
            BorderType::Plain,
            Style::default().fg(theme.border),
        )
    };
    let block = Block::default()
        .title(title)
        .borders(Borders::TOP)
        .border_type(border_type)
        .border_style(border_style)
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
