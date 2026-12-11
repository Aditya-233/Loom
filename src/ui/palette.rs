use crate::search::{fuzzy_score, GrepResult};
use crate::theme::Theme;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::widgets::{Block, Borders, Clear, Widget};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub enum PaletteItem {
    File(PathBuf),
    Buffer { id: usize, label: String },
    Command { id: &'static str, label: &'static str, shortcut: &'static str },
    Grep(GrepResult),
    GotoLine(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayMode {
    QuickOpen,
    LiveGrep,
    Find,
    Replace,
}

pub struct PaletteState {
    pub mode: OverlayMode,
    pub query: String,
    pub replace_query: String,
    pub focus_replace: bool,
    pub use_regex: bool,
    pub items: Vec<PaletteItem>,
    pub selected: usize,
}

pub const COMMANDS: &[(&str, &str, &str)] = &[
    ("save", "File: Save", "Ctrl+S"),
    ("new_file", "File: New Untitled Buffer", "Ctrl+N"),
    ("close_tab", "File: Close Tab", "Ctrl+W"),
    ("toggle_sidebar", "View: Toggle File Explorer", "Ctrl+B"),
    ("toggle_terminal", "View: Toggle Embedded Terminal", "Ctrl+`"),
    ("toggle_wrap", "View: Toggle Soft Word Wrap", "Alt+Z"),
    ("toggle_md_preview", "View: Toggle Markdown Preview", "Ctrl+Shift+V"),
    ("split_h", "View: Split Horizontally", "Ctrl+\\"),
    ("split_v", "View: Split Vertically", "Ctrl+Shift+\\"),
    ("close_split", "View: Close Active Split", "Ctrl+K W"),
    ("next_theme", "Preferences: Cycle Color Theme", "Alt+T"),
    ("find", "Edit: Find in File", "Ctrl+F"),
    ("replace", "Edit: Find and Replace", "Ctrl+H"),
    ("live_grep", "Search: Live Grep in Project", "Ctrl+Shift+F"),
    ("toggle_comment", "Edit: Toggle Line Comment", "Ctrl+/"),
    ("select_next", "Selection: Select Next Occurrence", "Ctrl+D"),
    ("lsp_hover", "LSP: Show Hover Docs", "Ctrl+K"),
    ("lsp_def", "LSP: Go to Definition", "F12"),
    ("lsp_complete", "LSP: Trigger Completion", "Ctrl+Space"),
    ("lsp_format", "LSP: Format Document", "Alt+Shift+F"),
    ("quit", "Loom: Quit", "Ctrl+Q"),
];

impl PaletteState {
    pub fn quick_open(initial: &str) -> Self {
        Self {
            mode: OverlayMode::QuickOpen,
            query: initial.to_string(),
            replace_query: String::new(),
            focus_replace: false,
            use_regex: false,
            items: Vec::new(),
            selected: 0,
        }
    }

    pub fn live_grep() -> Self {
        Self {
            mode: OverlayMode::LiveGrep,
            query: String::new(),
            replace_query: String::new(),
            focus_replace: false,
            use_regex: false,
            items: Vec::new(),
            selected: 0,
        }
    }

    pub fn find(replace: bool) -> Self {
        Self {
            mode: if replace {
                OverlayMode::Replace
            } else {
                OverlayMode::Find
            },
            query: String::new(),
            replace_query: String::new(),
            focus_replace: false,
            use_regex: false,
            items: Vec::new(),
            selected: 0,
        }
    }

    pub fn update_quick_open(
        &mut self,
        root: &Path,
        project_files: &[PathBuf],
        buffers: &[(usize, String)],
    ) {
        self.items.clear();
        let q = self.query.trim();

        if let Some(cmd_q) = q.strip_prefix('>') {
            let cmd_q = cmd_q.trim();
            let mut scored: Vec<(i32, PaletteItem)> = COMMANDS
                .iter()
                .filter_map(|&(id, label, shortcut)| {
                    fuzzy_score(cmd_q, label).map(|s| {
                        (
                            s,
                            PaletteItem::Command {
                                id,
                                label,
                                shortcut,
                            },
                        )
                    })
                })
                .collect();
            scored.sort_by(|a, b| b.0.cmp(&a.0));
            self.items = scored.into_iter().map(|(_, it)| it).collect();
        } else if let Some(buf_q) = q.strip_prefix('#') {
            let buf_q = buf_q.trim();
            let mut scored: Vec<(i32, PaletteItem)> = buffers
                .iter()
                .filter_map(|(id, label)| {
                    fuzzy_score(buf_q, label).map(|s| {
                        (
                            s,
                            PaletteItem::Buffer {
                                id: *id,
                                label: label.clone(),
                            },
                        )
                    })
                })
                .collect();
            scored.sort_by(|a, b| b.0.cmp(&a.0));
            self.items = scored.into_iter().map(|(_, it)| it).collect();
        } else if let Some(line_q) = q.strip_prefix(':') {
            if let Ok(line_num) = line_q.trim().parse::<usize>() {
                self.items.push(PaletteItem::GotoLine(line_num.saturating_sub(1)));
            }
        } else {
            let mut scored: Vec<(i32, PaletteItem)> = project_files
                .iter()
                .filter_map(|p| {
                    let rel = p.strip_prefix(root).unwrap_or(p).to_string_lossy();
                    fuzzy_score(q, &rel).map(|s| (s, PaletteItem::File(p.clone())))
                })
                .collect();
            scored.sort_by(|a, b| b.0.cmp(&a.0));
            self.items = scored.into_iter().take(40).map(|(_, it)| it).collect();
        }

        if self.selected >= self.items.len() {
            self.selected = 0;
        }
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

    pub fn render(&self, screen: Rect, buf: &mut Buffer, theme: &Theme, root: &Path, match_count: usize) {
        match self.mode {
            OverlayMode::Find | OverlayMode::Replace => {
                self.render_find_bar(screen, buf, theme, match_count);
            }
            OverlayMode::QuickOpen | OverlayMode::LiveGrep => {
                self.render_modal(screen, buf, theme, root);
            }
        }
    }

    fn render_find_bar(&self, screen: Rect, buf: &mut Buffer, theme: &Theme, match_count: usize) {
        let w = 54u16.min(screen.width.saturating_sub(2));
        let h = if self.mode == OverlayMode::Replace { 4 } else { 3 };
        let x = screen.x + screen.width.saturating_sub(w + 1);
        let y = screen.y + 1;
        let area = Rect::new(x, y, w, h);

        Clear.render(area, buf);
        let regex_tag = if self.use_regex { "[.* ON]" } else { "[.* off]" };
        let title = format!(" Find ({}) {} Alt+R ", match_count, regex_tag);
        let block = Block::default()
            .title(title)
            .borders(Borders::ALL)
            .border_style(Style::default().fg(theme.border_active))
            .style(Style::default().bg(theme.popup_bg).fg(theme.fg));
        let inner = block.inner(area);
        block.render(area, buf);

        if inner.height >= 1 {
            let prefix = if !self.focus_replace { "> Find: " } else { "  Find: " };
            let line = format!("{}{}", prefix, self.query);
            buf.set_stringn(
                inner.x,
                inner.y,
                &line,
                inner.width as usize,
                Style::default().bg(theme.popup_bg).fg(theme.fg),
            );
        }
        if self.mode == OverlayMode::Replace && inner.height >= 2 {
            let prefix = if self.focus_replace { "> Repl: " } else { "  Repl: " };
            let line = format!("{}{}", prefix, self.replace_query);
            buf.set_stringn(
                inner.x,
                inner.y + 1,
                &line,
                inner.width as usize,
                Style::default().bg(theme.popup_bg).fg(theme.fg),
            );
        }
    }

    fn render_modal(&self, screen: Rect, buf: &mut Buffer, theme: &Theme, root: &Path) {
        let w = (screen.width * 70 / 100).clamp(40, 96).min(screen.width.saturating_sub(2));
        let h = (screen.height * 60 / 100).clamp(8, 22).min(screen.height.saturating_sub(2));
        let x = screen.x + (screen.width.saturating_sub(w)) / 2;
        let y = screen.y + 2.min(screen.height.saturating_sub(h));
        let area = Rect::new(x, y, w, h);

        Clear.render(area, buf);
        let title = match self.mode {
            OverlayMode::QuickOpen => {
                let q = self.query.trim_start();
                if q.starts_with('>') {
                    " Command Palette "
                } else if q.starts_with('#') {
                    " Open Buffers "
                } else if q.starts_with(':') {
                    " Go to Line "
                } else {
                    " Quick Open — Files (type >cmd, #buf, :line) "
                }
            }
            OverlayMode::LiveGrep => " Live Grep (project search) ",
            _ => "",
        };
        let block = Block::default()
            .title(title)
            .borders(Borders::ALL)
            .border_style(Style::default().fg(theme.border_active))
            .style(Style::default().bg(theme.popup_bg).fg(theme.fg));
        let inner = block.inner(area);
        block.render(area, buf);

        if inner.height < 2 {
            return;
        }
        let prompt_line = format!(" {}▏", self.query);
        buf.set_stringn(
            inner.x,
            inner.y,
            &prompt_line,
            inner.width as usize,
            Style::default()
                .bg(theme.popup_bg)
                .fg(theme.status_accent)
                .add_modifier(Modifier::BOLD),
        );

        let list_rows = inner.height.saturating_sub(2) as usize;
        let scroll = if self.selected >= list_rows && list_rows > 0 {
            self.selected + 1 - list_rows
        } else {
            0
        };

        for row in 0..list_rows {
            let idx = scroll + row;
            let Some(item) = self.items.get(idx) else {
                break;
            };
            let y_row = inner.y + 2 + row as u16;
            let is_sel = idx == self.selected;
            let style = Style::default()
                .bg(if is_sel { theme.popup_selected_bg } else { theme.popup_bg })
                .fg(theme.fg);
            for cx in inner.x..inner.x + inner.width {
                buf[(cx, y_row)].set_style(style);
            }
            let text = match item {
                PaletteItem::File(p) => p.strip_prefix(root).unwrap_or(p).to_string_lossy().to_string(),
                PaletteItem::Buffer { label, .. } => format!("# {}", label),
                PaletteItem::Command { label, shortcut, .. } => {
                    if shortcut.is_empty() {
                        label.to_string()
                    } else {
                        format!("{:<38} [{}]", label, shortcut)
                    }
                }
                PaletteItem::Grep(g) => {
                    let rel = g.path.strip_prefix(root).unwrap_or(&g.path).to_string_lossy();
                    format!("{}:{}: {}", rel, g.line + 1, g.text)
                }
                PaletteItem::GotoLine(l) => format!("Jump to line {}", l + 1),
            };
            buf.set_stringn(inner.x, y_row, &text, inner.width as usize, style);
        }
    }
}
