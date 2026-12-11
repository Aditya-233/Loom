use super::{App, Focus};
use crate::buffer::TextBuffer;
use crate::search::{find_in_buffer, grep_project};
use crate::services::session::remove_recovery;
use crate::services::terminal::EmbeddedTerminal;
use crate::syntax::edit_helpers::{auto_indent_newline, toggle_line_comments};
use crate::syntax::LanguageId;
use crate::ui::palette::{OverlayMode, PaletteItem, PaletteState};
use crate::ui::splits::SplitDir;
use crate::wrap::{byte_col_to_visual_col, visual_col_to_byte_col};
use std::path::PathBuf;

impl App {
    pub fn open_file_path(&mut self, path: PathBuf) -> std::io::Result<usize> {
        let canonical = std::fs::canonicalize(&path).unwrap_or(path);
        if let Some(existing) = self
            .buffers
            .iter()
            .find(|b| b.path.as_ref() == Some(&canonical))
        {
            let id = existing.id;
            if let Some(p) = self.splits.find_pane_mut(self.active_pane) {
                p.buffer_id = id;
            }
            return Ok(id);
        }

        let id = self.alloc_buffer_id();
        let threshold = self.config.large_file_threshold_bytes();
        let mut buf = if canonical.exists() {
            TextBuffer::open_file(id, canonical.clone(), threshold)?
        } else {
            let mut b = TextBuffer::empty(id);
            b.path = Some(canonical.clone());
            b
        };

        // Notify LSP didOpen for non-large files
        if !buf.is_large_file {
            if let Some(lang) = LanguageId::from_path(&canonical) {
                let text = buf.full_text();
                self.lsp.did_open(lang.lsp_id(), &canonical, &text);
            }
        }

        self.buffers.push(buf);
        if let Some(p) = self.splits.find_pane_mut(self.active_pane) {
            p.buffer_id = id;
            p.scroll_line = 0;
            p.scroll_col = 0;
        }
        self.refresh_git_gutter(id);
        self.status_message = Some(format!("Opened {}", canonical.display()));
        Ok(id)
    }

    pub fn new_untitled_buffer(&mut self) {
        let id = self.alloc_buffer_id();
        self.buffers.push(TextBuffer::empty(id));
        if let Some(p) = self.splits.find_pane_mut(self.active_pane) {
            p.buffer_id = id;
            p.scroll_line = 0;
            p.scroll_col = 0;
        }
    }

    pub fn finish_save_buffer(&mut self, bid: usize, dest: PathBuf) {
        let Some(idx) = self.buffers.iter().position(|b| b.id == bid) else {
            return;
        };
        match self.buffers[idx].save_to(&dest) {
            Ok(()) => {
                remove_recovery(&self.cwd, &dest.to_string_lossy());
                if let Some(lang) = LanguageId::from_path(&dest) {
                    self.lsp.did_save(lang.lsp_id(), &dest);
                }
                self.refresh_git_gutter(bid);
                self.status_message = Some(format!("Saved {}", dest.display()));
            }
            Err(e) => {
                self.status_message = Some(format!("Save error: {}", e));
            }
        }
    }

    pub fn save_active_buffer_now(&mut self) {
        let bid = self.active_buffer_id();
        let Some(idx) = self.buffers.iter().position(|b| b.id == bid) else {
            return;
        };
        let Some(dest) = self.buffers[idx].path.clone() else {
            self.status_message = Some("Untitled buffer: pass a filename to save".into());
            return;
        };
        self.finish_save_buffer(bid, dest);
    }

    pub fn save_active_buffer(&mut self) {
        let bid = self.active_buffer_id();
        let Some(idx) = self.buffers.iter().position(|b| b.id == bid) else {
            return;
        };
        let Some(dest) = self.buffers[idx].path.clone() else {
            self.status_message = Some("Untitled buffer: pass a filename to save".into());
            return;
        };
        if self.config.format_on_save && !self.buffers[idx].is_large_file {
            if let Some(lang) = LanguageId::from_path(&dest) {
                if self.lsp.has_server(lang.lsp_id()) {
                    let text = self.buffers[idx].full_text();
                    self.lsp.did_change(lang.lsp_id(), &dest, &text);
                    self.lsp.request_formatting(
                        lang.lsp_id(),
                        &dest,
                        self.config.tab_size,
                        self.config.insert_spaces,
                    );
                    self.pending_save_after_format = Some((
                        bid,
                        dest,
                        std::time::Instant::now() + std::time::Duration::from_millis(250),
                    ));
                    return;
                }
            }
        }
        self.finish_save_buffer(bid, dest);
    }

    pub fn toggle_markdown_preview(&mut self) {
        let is_md = crate::ui::markdown_preview::is_markdown_path(
            self.active_buffer_mut().path.as_deref(),
        );
        if !is_md {
            self.markdown_preview = false;
            self.status_message = Some("Markdown preview is only available for .md files".into());
            return;
        }
        self.markdown_preview = !self.markdown_preview;
        self.md_preview_scroll = 0;
        self.status_message = Some(if self.markdown_preview {
            "Markdown preview: ON (Ctrl+Shift+V / Esc to edit)".into()
        } else {
            "Markdown preview: OFF".into()
        });
    }

    pub fn switch_tab(&mut self, delta: isize) {
        if self.buffers.len() <= 1 {
            return;
        }
        let cur_bid = self.active_buffer_id();
        let cur_idx = self
            .buffers
            .iter()
            .position(|b| b.id == cur_bid)
            .unwrap_or(0);
        let len = self.buffers.len() as isize;
        let next_idx = ((cur_idx as isize + delta).rem_euclid(len)) as usize;
        let next_bid = self.buffers[next_idx].id;
        if let Some(pane) = self.splits.find_pane_mut(self.active_pane) {
            pane.buffer_id = next_bid;
        }
        self.pending_semantic_at = Some(std::time::Instant::now() + std::time::Duration::from_millis(120));
    }

    pub fn close_buffer(&mut self, bid: usize) {
        if self.buffers.len() <= 1 {
            self.should_quit = true;
            return;
        }
        self.buffers.retain(|b| b.id != bid);
        self.syntax_cache.remove(&bid);
        self.git_gutters.remove(&bid);
        let fallback_id = self.buffers[0].id;
        let mut pane_ids = Vec::new();
        self.splits.pane_ids(&mut pane_ids);
        for pid in pane_ids {
            if let Some(p) = self.splits.find_pane_mut(pid) {
                if p.buffer_id == bid {
                    p.buffer_id = fallback_id;
                }
            }
        }
    }

    pub fn notify_active_buffer_changed(&mut self) {
        let bid = self.active_buffer_id();
        let Some(idx) = self.buffers.iter().position(|b| b.id == bid) else {
            return;
        };
        if self.buffers[idx].is_large_file {
            return;
        }
        if let Some(path) = self.buffers[idx].path.clone() {
            if let Some(lang) = LanguageId::from_path(&path) {
                let text = self.buffers[idx].full_text();
                self.lsp.did_change(lang.lsp_id(), &path, &text);
            }
        }
        self.refresh_git_gutter(bid);
        self.pending_semantic_at = Some(std::time::Instant::now() + std::time::Duration::from_millis(250));
    }

    pub fn insert_newline(&mut self) {
        let tab_size = self.config.tab_size;
        let insert_spaces = self.config.insert_spaces;
        let auto_indent = self.config.auto_indent;
        if auto_indent && self.active_buffer_mut().is_between_empty_brackets() {
            let b = self.active_buffer_mut();
            let pos = b.cursors.primary().pos;
            let ls = b.line_start_at(pos);
            let line_prefix = b.slice_string(ls, pos);
            let outer_indent: String = line_prefix
                .chars()
                .take_while(|c| *c == ' ' || *c == '\t')
                .collect();
            let unit = if insert_spaces {
                " ".repeat(tab_size)
            } else {
                "\t".to_string()
            };
            let inner_indent = format!("{}{}", outer_indent, unit);
            let inserted = format!("\n{}\n{}", inner_indent, outer_indent);
            b.insert_text_at_cursors(&inserted);
            let target = pos + 1 + inner_indent.len();
            b.cursors.primary_mut().move_to(target, false);
            self.notify_active_buffer_changed();
            return;
        }
        let text = if auto_indent {
            let b = self.active_buffer_mut();
            let pos = b.cursors.primary().pos;
            auto_indent_newline(b, pos, tab_size, insert_spaces)
        } else {
            "\n".to_string()
        };
        self.active_buffer_mut().insert_text_at_cursors(&text);
        self.notify_active_buffer_changed();
    }

    pub fn toggle_comment(&mut self) {
        let bid = self.active_buffer_id();
        let Some(idx) = self.buffers.iter().position(|b| b.id == bid) else {
            return;
        };
        let lang = self.buffers[idx]
            .path
            .as_ref()
            .and_then(|p| LanguageId::from_path(p));
        toggle_line_comments(&mut self.buffers[idx], lang);
        self.notify_active_buffer_changed();
    }

    pub fn copy_selection(&mut self) {
        let b = self.active_buffer_mut();
        let mut pieces = Vec::new();
        let cursors = b.cursors.cursors.clone();
        for c in cursors {
            if let Some((s, e)) = c.selection() {
                pieces.push(b.slice_string(s, e));
            } else {
                let ls = b.line_start_at(c.pos);
                let le = b.line_end_at(c.pos);
                let mut line = b.slice_string(ls, le);
                line.push('\n');
                pieces.push(line);
            }
        }
        let text = pieces.join("\n");
        self.clipboard.set(text);
        self.status_message = Some("Copied to clipboard".into());
    }

    pub fn cut_selection(&mut self) {
        self.copy_selection();
        let b = self.active_buffer_mut();
        let has_sel = b.cursors.cursors.iter().any(|c| c.selection().is_some());
        if has_sel {
            b.backspace_at_cursors();
        } else {
            // Cut entire current line
            let pos = b.cursors.primary().pos;
            let ls = b.line_start_at(pos);
            let le = b.line_end_at(pos);
            let del_end = if le < b.byte_len() { le + 1 } else { le };
            b.apply_edits(vec![(ls, del_end, String::new())]);
        }
        self.notify_active_buffer_changed();
    }

    pub fn paste_clipboard(&mut self) {
        let text = self.clipboard.get();
        if !text.is_empty() {
            self.active_buffer_mut().insert_text_at_cursors(&text);
            self.notify_active_buffer_changed();
        }
    }

    pub fn move_cursors_vertical(&mut self, delta: isize, extend: bool) {
        let tab_size = self.config.tab_size;
        let b = self.active_buffer_mut();
        let total_lines = b.line_count();
        let mut updated = b.cursors.cursors.clone();

        for c in &mut updated {
            let (line, byte_col) = b.byte_to_line_col(c.pos);
            let cur_vcol = c.sticky_col.unwrap_or_else(|| {
                b.line_at_index(line)
                    .map(|(_, _, s)| byte_col_to_visual_col(&s, byte_col, tab_size))
                    .unwrap_or(0)
            });
            let target_line = if delta < 0 {
                line.saturating_sub(delta.unsigned_abs())
            } else {
                (line + delta as usize).min(total_lines.saturating_sub(1))
            };
            if let Some((ls, _, target_str)) = b.line_at_index(target_line) {
                let target_bcol = visual_col_to_byte_col(&target_str, cur_vcol, tab_size);
                c.move_to(ls + target_bcol, extend);
                c.sticky_col = Some(cur_vcol);
            }
        }
        b.cursors.cursors = updated;
        b.cursors.normalize();
    }

    pub fn move_cursors_horizontal(&mut self, forward: bool, word: bool, extend: bool) {
        let b = self.active_buffer_mut();
        let mut updated = b.cursors.cursors.clone();
        for c in &mut updated {
            let new_pos = match (forward, word) {
                (false, false) => b.prev_char_boundary(c.pos),
                (true, false) => b.next_char_boundary(c.pos),
                (false, true) => b.word_left(c.pos),
                (true, true) => b.word_right(c.pos),
            };
            c.move_to(new_pos, extend);
            c.sticky_col = None;
        }
        b.cursors.cursors = updated;
        b.cursors.normalize();
    }

    pub fn move_cursors_home_end(&mut self, to_end: bool, extend: bool) {
        let b = self.active_buffer_mut();
        let mut updated = b.cursors.cursors.clone();
        for c in &mut updated {
            let target = if to_end {
                b.line_end_at(c.pos)
            } else {
                let ls = b.line_start_at(c.pos);
                let le = b.line_end_at(c.pos);
                let line_str = b.slice_string(ls, le);
                let first_non_ws = line_str
                    .char_indices()
                    .find(|(_, ch)| !ch.is_whitespace())
                    .map(|(i, _)| ls + i)
                    .unwrap_or(ls);
                if c.pos == first_non_ws {
                    ls
                } else {
                    first_non_ws
                }
            };
            c.move_to(target, extend);
            c.sticky_col = None;
        }
        b.cursors.cursors = updated;
        b.cursors.normalize();
    }

    pub fn split_active_pane(&mut self, dir: SplitDir) {
        let new_id = self.next_pane_id;
        self.next_pane_id += 1;
        if self.splits.split_pane(self.active_pane, new_id, dir) {
            self.active_pane = new_id;
        }
    }

    pub fn close_active_split(&mut self) {
        let target = self.active_pane;
        if self.splits.close_pane(target) {
            let mut ids = Vec::new();
            self.splits.pane_ids(&mut ids);
            if let Some(&first) = ids.first() {
                self.active_pane = first;
            }
        }
    }


    pub fn adjust_terminal_height(&mut self, delta_pct: i16) {
        if !self.terminal_open {
            return;
        }
        let next = (self.config.terminal_height_pct as i16 + delta_pct).clamp(15, 85) as u16;
        self.config.terminal_height_pct = next;
    }

    pub fn run_task(&mut self, index: usize) {
        let (active_path, is_dirty) = {
            let b = self.active_buffer_mut();
            (b.path.clone(), b.is_dirty())
        };
        if active_path.is_some() && is_dirty {
            self.save_active_buffer_now();
        }
        let tasks = crate::services::tasks::load_tasks();
        let Some(task) = tasks.get(index).or_else(|| tasks.first()) else {
            self.status_message = Some("No tasks configured in tasks.json".into());
            return;
        };
        let cmd_line = crate::services::tasks::build_task_shell_line(
            task,
            active_path.as_deref(),
            &self.cwd,
        );
        if self.terminal.is_none() {
            match crate::services::terminal::EmbeddedTerminal::spawn(&self.cwd, 12, 80) {
                Ok(t) => self.terminal = Some(t),
                Err(e) => {
                    self.status_message = Some(format!("Terminal error: {}", e));
                    return;
                }
            }
        }
        self.terminal_open = true;
        self.focus = Focus::Terminal;
        if let Some(ref mut term) = self.terminal {
            term.send_line(&cmd_line);
        }
        self.status_message = Some(format!("Running task: {}", task.label));
    }

    pub fn toggle_terminal(&mut self) {
        if self.terminal_open {
            self.terminal_open = false;
            if self.focus == Focus::Terminal {
                self.focus = Focus::Editor;
            }
            if self
                .status_message
                .as_deref()
                .map_or(false, |m| m.starts_with("Running task:"))
            {
                self.status_message = None;
            }
        } else {
            if self.terminal.is_none() {
                match EmbeddedTerminal::spawn(&self.cwd, 12, 80) {
                    Ok(term) => self.terminal = Some(term),
                    Err(e) => {
                        self.status_message = Some(format!("Terminal error: {}", e));
                        return;
                    }
                }
            }
            self.terminal_open = true;
            self.focus = Focus::Terminal;
        }
    }

    pub fn open_quick_open(&mut self, prefix: &str) {
        let mut p = PaletteState::quick_open(prefix);
        let buf_list: Vec<(usize, String)> = self
            .buffers
            .iter()
            .map(|b| (b.id, b.display_name()))
            .collect();
        p.update_quick_open(&self.cwd, &self.project_files, &buf_list);
        self.palette = Some(p);
    }

    pub fn refresh_palette(&mut self) {
        let Some(ref mut pal) = self.palette else {
            return;
        };
        match pal.mode {
            OverlayMode::QuickOpen => {
                let buf_list: Vec<(usize, String)> = self
                    .buffers
                    .iter()
                    .map(|b| (b.id, b.display_name()))
                    .collect();
                pal.update_quick_open(&self.cwd, &self.project_files, &buf_list);
            }
            OverlayMode::LiveGrep => {
                let q = pal.query.clone();
                let hits = grep_project(&self.cwd, &q, 80);
                pal.items = hits.into_iter().map(PaletteItem::Grep).collect();
                pal.selected = 0;
            }
            OverlayMode::Find | OverlayMode::Replace => {
                let q = pal.query.clone();
                let use_regex = pal.use_regex;
                let in_md = self.markdown_preview
                    && crate::ui::markdown_preview::is_markdown_path(
                        self.active_buffer_mut().path.as_deref(),
                    );
                if in_md {
                    if q.is_empty() {
                        self.md_preview_active_match = None;
                        self.md_preview_jump_pending = false;
                    } else {
                        self.md_preview_active_match = Some(0);
                        self.md_preview_jump_pending = true;
                    }
                    return;
                }
                if let Some(pane) = self.splits.find_pane_mut(self.active_pane) {
                    pane.follow_cursor = true;
                }
                let matches = find_in_buffer(self.active_buffer_mut(), &q, use_regex);
                self.search_matches = matches;
                if self.search_matches.is_empty() {
                    self.active_match_idx = None;
                } else {
                    let cur = self.active_buffer_mut().cursors.primary().pos;
                    let idx = self
                        .search_matches
                        .iter()
                        .position(|m| m.start >= cur)
                        .unwrap_or(0);
                    self.active_match_idx = Some(idx);
                    let m = self.search_matches[idx];
                    let b = self.active_buffer_mut();
                    b.cursors.collapse_to_primary();
                    b.cursors.primary_mut().anchor = Some(m.start);
                    b.cursors.primary_mut().pos = m.end;
                }
            }
        }
    }

    pub fn jump_search_match(&mut self, forward: bool) {
        let in_md = self.markdown_preview
            && crate::ui::markdown_preview::is_markdown_path(
                self.active_buffer_mut().path.as_deref(),
            );
        if in_md {
            let len = self.last_layout.md_preview_match_lines.len();
            if len == 0 {
                return;
            }
            let next = match self.md_preview_active_match {
                Some(i) if forward => (i + 1) % len,
                Some(i) => (i + len - 1) % len,
                None => 0,
            };
            self.md_preview_active_match = Some(next);
            self.md_preview_jump_pending = true;
            return;
        }
        if let Some(pane) = self.splits.find_pane_mut(self.active_pane) {
            pane.follow_cursor = true;
        }
        if self.search_matches.is_empty() {
            return;
        }
        let len = self.search_matches.len();
        let next = match self.active_match_idx {
            Some(i) if forward => (i + 1) % len,
            Some(i) => (i + len - 1) % len,
            None => 0,
        };
        self.active_match_idx = Some(next);
        let m = self.search_matches[next];
        let b = self.active_buffer_mut();
        b.cursors.collapse_to_primary();
        b.cursors.primary_mut().anchor = Some(m.start);
        b.cursors.primary_mut().pos = m.end;
    }

    pub fn replace_all_in_buffer(&mut self) {
        let Some(ref pal) = self.palette else {
            return;
        };
        let repl = pal.replace_query.clone();
        if self.search_matches.is_empty() {
            return;
        }
        let edits: Vec<(usize, usize, String)> = self
            .search_matches
            .iter()
            .map(|m| (m.start, m.end, repl.clone()))
            .collect();
        let count = edits.len();
        self.active_buffer_mut().apply_edits(edits);
        self.notify_active_buffer_changed();
        self.status_message = Some(format!("Replaced {} occurrence(s)", count));
        self.refresh_palette();
    }

    pub fn execute_command_id(&mut self, id: &str) {
        match id {
            "save" => self.save_active_buffer(),
            "new_file" => self.new_untitled_buffer(),
            "close_tab" => {
                let bid = self.active_buffer_id();
                self.close_buffer(bid);
            }
            "toggle_sidebar" => {
                self.sidebar_open = !self.sidebar_open;
                self.focus = if self.sidebar_open {
                    Focus::Sidebar
                } else {
                    Focus::Editor
                };
            }
            "toggle_terminal" => self.toggle_terminal(),
            "run_task" => self.run_task(0),
            "toggle_md_preview" => self.toggle_markdown_preview(),
            "toggle_wrap" => {
                self.config.soft_wrap = !self.config.soft_wrap;
                self.status_message = Some(if self.config.soft_wrap {
                    "Soft wrap: ON".into()
                } else {
                    "Soft wrap: OFF".into()
                });
            }
            "split_h" => self.split_active_pane(SplitDir::Horizontal),
            "split_v" => self.split_active_pane(SplitDir::Vertical),
            "close_split" => self.close_active_split(),
            "next_theme" => {
                self.theme = self.theme.next_theme();
                self.status_message = Some(format!("Theme: {}", self.theme.name));
            }
            "find" => self.palette = Some(PaletteState::find(false)),
            "replace" => self.palette = Some(PaletteState::find(true)),
            "live_grep" => self.palette = Some(PaletteState::live_grep()),
            "toggle_comment" => self.toggle_comment(),
            "select_next" => {
                self.active_buffer_mut().select_next_occurrence();
            }
            "lsp_hover" => self.trigger_lsp_hover(),
            "lsp_def" => self.trigger_lsp_definition(),
            "lsp_complete" => self.trigger_lsp_completion(),
            "lsp_format" => self.trigger_lsp_format(),
            "quit" => self.should_quit = true,
            _ => {}
        }
    }

    pub fn trigger_lsp_hover(&mut self) {
        let (path_opt, line, col) = {
            let b = self.active_buffer_mut();
            let pos = b.cursors.primary().pos;
            let (l, c) = b.byte_to_line_col(pos);
            (b.path.clone(), l, c)
        };
        if let Some(path) = path_opt {
            if let Some(lang) = LanguageId::from_path(&path) {
                self.lsp.request_hover(lang.lsp_id(), &path, line, col);
            }
        }
    }

    pub fn trigger_lsp_definition(&mut self) {
        let (path_opt, line, col) = {
            let b = self.active_buffer_mut();
            let pos = b.cursors.primary().pos;
            let (l, c) = b.byte_to_line_col(pos);
            (b.path.clone(), l, c)
        };
        if let Some(path) = path_opt {
            if let Some(lang) = LanguageId::from_path(&path) {
                self.lsp.request_definition(lang.lsp_id(), &path, line, col);
            }
        }
    }

    pub fn trigger_lsp_completion(&mut self) {
        let (path_opt, line, col) = {
            let b = self.active_buffer_mut();
            let pos = b.cursors.primary().pos;
            let (l, c) = b.byte_to_line_col(pos);
            (b.path.clone(), l, c)
        };
        if let Some(path) = path_opt {
            if let Some(lang) = LanguageId::from_path(&path) {
                self.lsp.request_completion(lang.lsp_id(), &path, line, col);
            }
        }
    }

    pub fn trigger_lsp_format(&mut self) {
        let (path_opt, full_text) = {
            let b = self.active_buffer_mut();
            let text = if b.byte_len() < 1024 * 1024 {
                Some(b.full_text())
            } else {
                None
            };
            (b.path.clone(), text)
        };
        if let Some(path) = path_opt {
            if let Some(lang) = LanguageId::from_path(&path) {
                if let Some(text) = full_text {
                    self.lsp.did_open(lang.lsp_id(), &path, &text);
                    self.lsp.did_change(lang.lsp_id(), &path, &text);
                }
                self.lsp.request_formatting(
                    lang.lsp_id(),
                    &path,
                    self.config.tab_size,
                    self.config.insert_spaces,
                );
            }
        }
    }
}
