use crate::theme::Theme;
use ignore::WalkBuilder;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct TreeEntry {
    pub path: PathBuf,
    pub name: String,
    pub depth: usize,
    pub is_dir: bool,
    pub expanded: bool,
}

pub struct FileTree {
    pub root: PathBuf,
    pub expanded_dirs: HashSet<PathBuf>,
    pub entries: Vec<TreeEntry>,
    pub selected: usize,
    pub scroll: usize,
}

impl FileTree {
    pub fn new(root: PathBuf) -> Self {
        let mut expanded_dirs = HashSet::new();
        expanded_dirs.insert(root.clone());
        let mut tree = Self {
            root,
            expanded_dirs,
            entries: Vec::new(),
            selected: 0,
            scroll: 0,
        };
        tree.refresh();
        tree
    }

    pub fn refresh(&mut self) {
        self.entries.clear();
        let root = self.root.clone();
        self.populate_dir(&root, 0);
        if self.selected >= self.entries.len() {
            self.selected = self.entries.len().saturating_sub(1);
        }
    }

    fn populate_dir(&mut self, dir: &Path, depth: usize) {
        let mut children: Vec<(PathBuf, String, bool)> = Vec::new();
        let walker = WalkBuilder::new(dir)
            .max_depth(Some(1))
            .hidden(true)
            .git_ignore(true)
            .git_global(true)
            .git_exclude(true)
            .build();

        for entry in walker.flatten() {
            let path = entry.into_path();
            if path == dir {
                continue;
            }
            let is_dir = path.is_dir();
            let name = path
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            children.push((path, name, is_dir));
        }

        // Directories first, then alphabetical
        children.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase())));

        for (path, name, is_dir) in children {
            let expanded = is_dir && self.expanded_dirs.contains(&path);
            self.entries.push(TreeEntry {
                path: path.clone(),
                name,
                depth,
                is_dir,
                expanded,
            });
            if expanded {
                self.populate_dir(&path, depth + 1);
            }
        }
    }

    pub fn move_up(&mut self) {
        if self.selected > 0 {
            self.selected -= 1;
        }
    }

    pub fn move_down(&mut self) {
        if self.selected + 1 < self.entries.len() {
            self.selected += 1;
        }
    }

    /// Toggle directory or return `Some(file_path)` if a file is activated.
    pub fn activate_selected(&mut self) -> Option<PathBuf> {
        let entry = self.entries.get(self.selected)?.clone();
        if entry.is_dir {
            if self.expanded_dirs.contains(&entry.path) {
                self.expanded_dirs.remove(&entry.path);
            } else {
                self.expanded_dirs.insert(entry.path);
            }
            self.refresh();
            None
        } else {
            Some(entry.path)
        }
    }

    pub fn click_row(&mut self, rel_row: usize) -> Option<PathBuf> {
        let idx = self.scroll + rel_row;
        if idx < self.entries.len() {
            self.selected = idx;
            return self.activate_selected();
        }
        None
    }

    pub fn render(&mut self, area: Rect, buf: &mut Buffer, theme: &Theme, focused: bool) {
        if area.width < 4 || area.height < 2 {
            return;
        }
        // Fill background
        for y in area.y..area.y + area.height {
            for x in area.x..area.x + area.width {
                buf[(x, y)].set_symbol(" ").set_bg(theme.sidebar_bg).set_fg(theme.fg);
            }
        }

        // Header row
        let title = format!(
            " EXPLORER: {}",
            self.root
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| ".".into())
        );
        let header_style = Style::default()
            .bg(theme.tab_bar_bg)
            .fg(if focused { theme.border_active } else { theme.tab_inactive_fg })
            .add_modifier(Modifier::BOLD);
        for x in area.x..area.x + area.width {
            buf[(x, area.y)].set_style(header_style);
        }
        buf.set_stringn(area.x, area.y, &title, area.width as usize, header_style);

        // Right border
        let border_x = area.x + area.width - 1;
        let border_color = if focused { theme.border_active } else { theme.border };
        for y in area.y..area.y + area.height {
            buf[(border_x, y)]
                .set_symbol("│")
                .set_fg(border_color)
                .set_bg(theme.sidebar_bg);
        }

        let visible_rows = area.height.saturating_sub(1) as usize;
        if self.selected < self.scroll {
            self.scroll = self.selected;
        } else if self.selected >= self.scroll + visible_rows && visible_rows > 0 {
            self.scroll = self.selected + 1 - visible_rows;
        }

        let content_w = area.width.saturating_sub(1) as usize;
        for row in 0..visible_rows {
            let idx = self.scroll + row;
            let Some(entry) = self.entries.get(idx) else {
                break;
            };
            let y = area.y + 1 + row as u16;
            let is_sel = idx == self.selected;
            let bg = if is_sel {
                theme.sidebar_selected_bg
            } else {
                theme.sidebar_bg
            };
            let fg = if entry.is_dir {
                theme.status_accent
            } else {
                theme.fg
            };
            let style = Style::default().bg(bg).fg(fg);
            for x in area.x..border_x {
                buf[(x, y)].set_style(style);
            }
            let indent = "  ".repeat(entry.depth);
            let icon = if entry.is_dir {
                if entry.expanded { "▾ " } else { "▸ " }
            } else {
                "  "
            };
            let line = format!(" {}{}{}", indent, icon, entry.name);
            buf.set_stringn(area.x, y, &line, content_w, style);
        }
    }
}
