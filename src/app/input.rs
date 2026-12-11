use super::{App, Focus};
use crate::services::lsp::expand_snippet;
use crate::ui::palette::{OverlayMode, PaletteItem, PaletteState};
use crate::ui::splits::SplitDir;
use crate::wrap::visual_col_to_byte_col;
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use std::time::{Duration, Instant};

impl App {
    /// Returns `true` if the event mutated visible state and requires a redraw.
    /// Pure mouse-move events in empty space return `false` so the terminal's
    /// native blinking cursor is never interrupted.
    pub fn handle_event(&mut self, event: Event) -> bool {
        match event {
            Event::Key(key) => {
                self.handle_key(key);
                true
            }
            Event::Mouse(mouse) => self.handle_mouse(mouse),
            Event::Paste(text) => {
                self.hover_text = None;
                if let Some(ref mut pal) = self.palette {
                    if pal.focus_replace {
                        pal.replace_query.push_str(&text);
                    } else {
                        pal.query.push_str(&text);
                    }
                    self.refresh_palette();
                } else if self.focus == Focus::Editor {
                    self.active_buffer_mut().insert_text_at_cursors(&text);
                    self.notify_active_buffer_changed();
                }
                true
            }
            Event::Resize(_, _) => true,
            _ => false,
        }
    }

    fn schedule_auto_completion(&mut self) {
        self.pending_completion_at = Some(Instant::now() + Duration::from_millis(120));
    }

    fn handle_key(&mut self, key: KeyEvent) {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);
        let alt = key.modifiers.contains(KeyModifiers::ALT);

        // Global quit
        if ctrl && matches!(key.code, KeyCode::Char('q') | KeyCode::Char('Q')) {
            self.should_quit = true;
            return;
        }

        // Global terminal toggle: Ctrl+` (or Ctrl+@ on some Unix terminals)
        if ctrl && matches!(key.code, KeyCode::Char('`') | KeyCode::Char('@')) {
            self.toggle_terminal();
            return;
        }

        // Auto-close hover popup on any keypress (Esc consumes the key, other keys pass through)
        if self.hover_text.is_some() {
            self.hover_text = None;
            self.hover_anchor_screen = None;
            self.hover_scroll = 0;
            if key.code == KeyCode::Esc {
                return;
            }
        }

        // 1. Active completion popup
        if self.completion_popup.is_some() {
            match key.code {
                KeyCode::Esc => {
                    self.completion_popup = None;
                    self.pending_completion_at = None;
                    return;
                }
                KeyCode::Up => {
                    if let Some(ref mut c) = self.completion_popup {
                        c.move_up();
                    }
                    return;
                }
                KeyCode::Down => {
                    if let Some(ref mut c) = self.completion_popup {
                        c.move_down();
                    }
                    return;
                }
                KeyCode::Enter | KeyCode::Tab => {
                    self.pending_completion_at = None;
                    if let Some(comp) = self.completion_popup.take() {
                        if let Some(item) = comp.items.get(comp.selected) {
                            let b = self.active_buffer_mut();
                            let pos = b.cursors.primary().pos;
                            let word_bounds = b.word_bounds_at(pos);
                            let after_pos = word_bounds.map_or(pos, |(_, we)| we);
                            let next_is_paren = after_pos < b.byte_len()
                                && b.slice_bytes(after_pos, after_pos + 1) == b"(";
                            let (expanded, cursor_rel) = if item.is_snippet {
                                expand_snippet(&item.insert_text)
                            } else if matches!(item.kind, Some(2 | 3 | 4))
                                && !item.insert_text.contains('(')
                                && !next_is_paren
                            {
                                let len = item.insert_text.len();
                                (format!("{}()", item.insert_text), len + 1)
                            } else {
                                (item.insert_text.clone(), item.insert_text.len())
                            };
                            if let Some((ws, we)) = word_bounds {
                                b.apply_edits(vec![(ws, we, expanded)]);
                                b.cursors.collapse_to_primary();
                                b.cursors.primary_mut().pos = ws + cursor_rel;
                            } else {
                                b.insert_text_at_cursors(&expanded);
                                let new_pos = pos + cursor_rel;
                                b.cursors.collapse_to_primary();
                                b.cursors.primary_mut().pos = new_pos.min(b.byte_len());
                            }
                            self.notify_active_buffer_changed();
                        }
                    }
                    return;
                }
                // Keep typing/backspacing smoothly and re-query completions
                KeyCode::Char(c) if !ctrl && !alt && (c.is_alphanumeric() || c == '_') => {
                    let mut s = [0u8; 4];
                    let str_val = c.encode_utf8(&mut s);
                    self.active_buffer_mut().insert_text_at_cursors(str_val);
                    self.notify_active_buffer_changed();
                    self.schedule_auto_completion();
                    return;
                }
                KeyCode::Backspace if !ctrl && !alt => {
                    self.active_buffer_mut().backspace_at_cursors();
                    self.notify_active_buffer_changed();
                    self.schedule_auto_completion();
                    return;
                }
                _ => {
                    self.completion_popup = None;
                }
            }
        }

        // 2. Active palette / find / live-grep overlay
        if self.palette.is_some() {
            self.handle_palette_key(key);
            return;
        }

        // 3. Focused embedded terminal
        if self.focus == Focus::Terminal {
            if key.code == KeyCode::Esc {
                self.focus = Focus::Editor;
                return;
            }
            if (ctrl && shift && key.code == KeyCode::Char('d'))
                || (ctrl && key.code == KeyCode::Char('D'))
            {
                self.terminal = None;
                self.terminal_open = false;
                self.focus = Focus::Editor;
                if self
                    .status_message
                    .as_deref()
                    .map_or(false, |m| m.starts_with("Running task:"))
                {
                    self.status_message = None;
                }
                return;
            }
            if alt && key.code == KeyCode::Up {
                self.adjust_terminal_height(5);
                return;
            }
            if alt && key.code == KeyCode::Down {
                self.adjust_terminal_height(-5);
                return;
            }
            if (ctrl && shift && key.code == KeyCode::F(12)) || key.code == KeyCode::F(5) {
                self.run_task(0);
                return;
            }
            if let Some(ref mut term) = self.terminal {
                term.send_key(key);
            }
            return;
        }

        // 4. Focused file explorer sidebar
        if self.focus == Focus::Sidebar {
            match key.code {
                KeyCode::Esc => self.focus = Focus::Editor,
                KeyCode::Char('b') if ctrl => {
                    self.sidebar_open = false;
                    self.focus = Focus::Editor;
                }
                KeyCode::Up => self.file_tree.move_up(),
                KeyCode::Down => self.file_tree.move_down(),
                KeyCode::Enter => {
                    if let Some(path) = self.file_tree.activate_selected() {
                        let _ = self.open_file_path(path);
                        self.focus = Focus::Editor;
                    }
                }
                _ => {}
            }
            return;
        }

        // 4b. Markdown preview navigation when active on a .md file
        let in_md_preview = self.markdown_preview
            && crate::ui::markdown_preview::is_markdown_path(
                self.active_buffer_mut().path.as_deref(),
            );
        if in_md_preview {
            match key.code {
                KeyCode::Esc => {
                    self.markdown_preview = false;
                    return;
                }
                KeyCode::Char('V') if ctrl => {
                    self.toggle_markdown_preview();
                    return;
                }
                KeyCode::Char('v') if ctrl && shift => {
                    self.toggle_markdown_preview();
                    return;
                }
                KeyCode::Char('m') if alt => {
                    self.toggle_markdown_preview();
                    return;
                }
                KeyCode::Up => {
                    self.md_preview_scroll = self.md_preview_scroll.saturating_sub(1);
                    return;
                }
                KeyCode::Down => {
                    self.md_preview_scroll = (self.md_preview_scroll + 1)
                        .min(self.last_layout.md_preview_max_scroll);
                    return;
                }
                KeyCode::PageUp => {
                    self.md_preview_scroll = self.md_preview_scroll.saturating_sub(15);
                    return;
                }
                KeyCode::PageDown => {
                    self.md_preview_scroll = (self.md_preview_scroll + 15)
                        .min(self.last_layout.md_preview_max_scroll);
                    return;
                }
                KeyCode::Home => {
                    self.md_preview_scroll = 0;
                    return;
                }
                KeyCode::End => {
                    self.md_preview_scroll = self.last_layout.md_preview_max_scroll;
                    return;
                }
                _ => {}
            }
        }

        // Any keyboard action in the editor re-enables cursor-following scroll
        if let Some(pane) = self.splits.find_pane_mut(self.active_pane) {
            pane.follow_cursor = true;
        }

        // 5. Editor CUA / VS Code keybindings
        match key.code {
            KeyCode::Char('s') if ctrl => self.save_active_buffer(),
            KeyCode::Char('n') if ctrl => self.new_untitled_buffer(),
            KeyCode::Char('w') if ctrl => {
                let bid = self.active_buffer_id();
                self.close_buffer(bid);
            }
            KeyCode::Char('b') if ctrl => {
                self.sidebar_open = !self.sidebar_open;
                self.focus = if self.sidebar_open {
                    Focus::Sidebar
                } else {
                    Focus::Editor
                };
            }
            // Command Palette: Ctrl+Shift+P (including terminals that fold Shift into 'P') or F1
            KeyCode::Char('P') if ctrl => self.open_quick_open(">"),
            KeyCode::Char('p') if ctrl && shift => self.open_quick_open(">"),
            KeyCode::F(1) => self.open_quick_open(">"),
            KeyCode::Char('p') if ctrl => self.open_quick_open(""),
            // Live Grep: Ctrl+Shift+F (including uppercase 'F' + ctrl)
            KeyCode::Char('F') if ctrl => self.palette = Some(PaletteState::live_grep()),
            KeyCode::Char('f') if ctrl && shift => self.palette = Some(PaletteState::live_grep()),
            KeyCode::Char('f') if ctrl => {
                self.palette = Some(PaletteState::find(false));
            }
            KeyCode::Char('h') if ctrl => {
                self.palette = Some(PaletteState::find(true));
            }
            KeyCode::Char('g') if ctrl => self.open_quick_open(":"),
            KeyCode::Char('D') if ctrl => {
                self.terminal = None;
                self.terminal_open = false;
                self.focus = Focus::Editor;
                if self
                    .status_message
                    .as_deref()
                    .map_or(false, |m| m.starts_with("Running task:"))
                {
                    self.status_message = None;
                }
            }
            KeyCode::Char('d') if ctrl && shift => {
                self.terminal = None;
                self.terminal_open = false;
                self.focus = Focus::Editor;
                if self
                    .status_message
                    .as_deref()
                    .map_or(false, |m| m.starts_with("Running task:"))
                {
                    self.status_message = None;
                }
            }
            KeyCode::Char('d') if ctrl => {
                self.active_buffer_mut().select_next_occurrence();
            }
            KeyCode::Char('/') | KeyCode::Char('_') if ctrl => self.toggle_comment(),
            KeyCode::Char('z') if ctrl => {
                if self.active_buffer_mut().undo() {
                    self.notify_active_buffer_changed();
                }
            }
            KeyCode::Char('y') if ctrl => {
                if self.active_buffer_mut().redo() {
                    self.notify_active_buffer_changed();
                }
            }
            KeyCode::Char('c') if ctrl => self.copy_selection(),
            KeyCode::Char('x') if ctrl => self.cut_selection(),
            KeyCode::Char('V') if ctrl => self.toggle_markdown_preview(),
            KeyCode::Char('v') if ctrl && shift => self.toggle_markdown_preview(),
            KeyCode::Char('m') if alt => self.toggle_markdown_preview(),
            KeyCode::Char('v') if ctrl => self.paste_clipboard(),
            KeyCode::Char('a') if ctrl => {
                let b = self.active_buffer_mut();
                let len = b.byte_len();
                b.cursors.collapse_to_primary();
                let c = b.cursors.primary_mut();
                c.anchor = Some(0);
                c.pos = len;
            }
            KeyCode::Char('\\') if ctrl && shift => self.split_active_pane(SplitDir::Vertical),
            KeyCode::Char('\\') if ctrl => self.split_active_pane(SplitDir::Horizontal),
            KeyCode::Char('k') if ctrl => {
                self.hover_anchor_screen = None;
                self.trigger_lsp_hover();
            }
            KeyCode::Char(' ') if ctrl => self.trigger_lsp_completion(),
            KeyCode::F(12) if ctrl && shift => self.run_task(0),
            KeyCode::F(5) => self.run_task(0),
            KeyCode::F(12) => self.trigger_lsp_definition(),
            KeyCode::Up if alt && self.terminal_open => self.adjust_terminal_height(5),
            KeyCode::Down if alt && self.terminal_open => self.adjust_terminal_height(-5),
            // Format Document: Alt+Shift+F (including 'F'+alt) or Ctrl+Shift+I
            KeyCode::Char('F') if alt => self.trigger_lsp_format(),
            KeyCode::Char('f') if alt && shift => self.trigger_lsp_format(),
            KeyCode::Char('I') if ctrl => self.trigger_lsp_format(),
            KeyCode::Char('i') if ctrl && shift => self.trigger_lsp_format(),
            KeyCode::Char('z') if alt => self.execute_command_id("toggle_wrap"),
            KeyCode::Char('t') if alt => self.execute_command_id("next_theme"),
            KeyCode::F(3) => self.jump_search_match(!shift),
            KeyCode::Esc => {
                self.active_buffer_mut().cursors.collapse_to_primary();
                self.active_buffer_mut()
                    .cursors
                    .primary_mut()
                    .clear_selection();
                self.search_matches.clear();
                self.active_match_idx = None;
            }
            KeyCode::Left => self.move_cursors_horizontal(false, ctrl || alt, shift),
            KeyCode::Right => self.move_cursors_horizontal(true, ctrl || alt, shift),
            KeyCode::Up => self.move_cursors_vertical(-1, shift),
            KeyCode::Down => self.move_cursors_vertical(1, shift),
            KeyCode::PageUp if ctrl => self.switch_tab(-1),
            KeyCode::PageDown if ctrl => self.switch_tab(1),
            KeyCode::PageUp => self.move_cursors_vertical(-20, shift),
            KeyCode::PageDown => self.move_cursors_vertical(20, shift),
            KeyCode::Home => self.move_cursors_home_end(false, shift),
            KeyCode::End => self.move_cursors_home_end(true, shift),
            KeyCode::Enter => self.insert_newline(),
            // Ctrl+Backspace / Alt+Backspace deletes 1 word backward
            KeyCode::Backspace if ctrl || alt => {
                self.active_buffer_mut().delete_word_backward_at_cursors();
                self.notify_active_buffer_changed();
            }
            KeyCode::Backspace => {
                self.active_buffer_mut().backspace_at_cursors();
                self.notify_active_buffer_changed();
            }
            // Ctrl+Delete / Alt+Delete deletes 1 word forward
            KeyCode::Delete if ctrl || alt => {
                self.active_buffer_mut().delete_word_forward_at_cursors();
                self.notify_active_buffer_changed();
            }
            KeyCode::Delete => {
                self.active_buffer_mut().delete_forward_at_cursors();
                self.notify_active_buffer_changed();
            }
            KeyCode::Char('l') if ctrl => self.active_buffer_mut().select_current_line(),
            KeyCode::Tab if ctrl && shift => self.switch_tab(-1),
            KeyCode::BackTab if ctrl => self.switch_tab(-1),
            KeyCode::Tab if ctrl => self.switch_tab(1),
            KeyCode::Tab => {
                let indent = if self.config.insert_spaces {
                    " ".repeat(self.config.tab_size)
                } else {
                    "\t".to_string()
                };
                self.active_buffer_mut().insert_text_at_cursors(&indent);
                self.notify_active_buffer_changed();
            }
            KeyCode::Char(c) if !ctrl && !alt => {
                self.active_buffer_mut().insert_char_with_autoclose(c);
                self.notify_active_buffer_changed();
                if c.is_alphanumeric() || matches!(c, '_' | '.' | ':' | '>' | '/') {
                    self.schedule_auto_completion();
                } else {
                    self.pending_completion_at = None;
                }
            }
            _ => {}
        }
    }

    fn handle_palette_key(&mut self, key: KeyEvent) {
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let shift = key.modifiers.contains(KeyModifiers::SHIFT);

        let mode = self.palette.as_ref().unwrap().mode;
        match key.code {
            KeyCode::Esc => {
                self.palette = None;
                if matches!(mode, OverlayMode::Find | OverlayMode::Replace) {
                    self.search_matches.clear();
                    self.active_match_idx = None;
                    self.md_preview_active_match = None;
                    self.md_preview_jump_pending = false;
                }
            }
            KeyCode::Up => {
                if let Some(ref mut p) = self.palette {
                    p.move_up();
                }
            }
            KeyCode::Down => {
                if let Some(ref mut p) = self.palette {
                    p.move_down();
                }
            }
            KeyCode::Tab if mode == OverlayMode::Replace => {
                if let Some(ref mut p) = self.palette {
                    p.focus_replace = !p.focus_replace;
                }
            }
            KeyCode::Char('r')
                if alt && matches!(mode, OverlayMode::Find | OverlayMode::Replace) =>
            {
                if let Some(ref mut p) = self.palette {
                    p.use_regex = !p.use_regex;
                }
                self.refresh_palette();
            }
            KeyCode::Enter => match mode {
                OverlayMode::Find => self.jump_search_match(!shift),
                OverlayMode::Replace => {
                    if self.palette.as_ref().is_some_and(|p| p.focus_replace) {
                        self.replace_all_in_buffer();
                    } else {
                        self.jump_search_match(!shift);
                    }
                }
                OverlayMode::QuickOpen | OverlayMode::LiveGrep => {
                    let selected_item = self
                        .palette
                        .as_ref()
                        .and_then(|p| p.items.get(p.selected).cloned());
                    self.palette = None;
                    if let Some(item) = selected_item {
                        match item {
                            PaletteItem::File(path) => {
                                let _ = self.open_file_path(path);
                            }
                            PaletteItem::Buffer { id, .. } => {
                                if let Some(pane) = self.splits.find_pane_mut(self.active_pane) {
                                    pane.buffer_id = id;
                                }
                            }
                            PaletteItem::Command { id, .. } => self.execute_command_id(id),
                            PaletteItem::Grep(g) => {
                                if let Ok(bid) = self.open_file_path(g.path) {
                                    if let Some(b) = self.buffers.iter_mut().find(|b| b.id == bid) {
                                        let lb = b.line_to_byte(g.line);
                                        let pos = (lb + g.col).min(b.line_end_at(lb));
                                        b.cursors.collapse_to_primary();
                                        b.cursors.primary_mut().move_to(pos, false);
                                    }
                                }
                            }
                            PaletteItem::GotoLine(line) => {
                                let b = self.active_buffer_mut();
                                let pos = b.line_to_byte(line);
                                b.cursors.collapse_to_primary();
                                b.cursors.primary_mut().move_to(pos, false);
                            }
                        }
                    }
                }
            },
            KeyCode::Backspace => {
                if let Some(ref mut p) = self.palette {
                    if p.focus_replace {
                        p.replace_query.pop();
                    } else {
                        p.query.pop();
                    }
                }
                self.refresh_palette();
            }
            KeyCode::Char(c) if !ctrl && !alt => {
                if let Some(ref mut p) = self.palette {
                    if p.focus_replace {
                        p.replace_query.push(c);
                    } else {
                        p.query.push(c);
                    }
                }
                self.refresh_palette();
            }
            _ => {}
        }
    }

    fn handle_mouse(&mut self, mouse: MouseEvent) -> bool {
        let mut changed = false;
        let mx = mouse.column;
        let my = mouse.row;
        let layout = self.last_layout.clone();

        match mouse.kind {
            MouseEventKind::Moved => {
                let on_term_border = layout
                    .terminal_area
                    .map_or(false, |ta| my == ta.y && mx >= ta.x && mx < ta.x + ta.width);
                if self.hovering_term_border != on_term_border {
                    self.hovering_term_border = on_term_border;
                    changed = true;
                }
                let over_hover_popup = self.hover_text.is_some()
                    && layout
                        .hover_area
                        .map_or(false, |r| rect_contains(r, mx, my));
                // Keep hover open when pointer is inside the hover popup (so user can scroll it)
                // or right on/adjacent to its anchor symbol; otherwise auto-close.
                if let Some((hx, hy)) = self.hover_anchor_screen {
                    if self.hover_text.is_some()
                        && !over_hover_popup
                        && (mx.abs_diff(hx) > 2 || my.abs_diff(hy) > 1)
                    {
                        self.hover_text = None;
                        self.hover_anchor_screen = None;
                        self.hover_scroll = 0;
                        changed = true;
                    }
                }
                // Don't start a new hover dwell while pointer is reading/scrolling inside current popup
                if over_hover_popup {
                    self.hover_mouse_pos = None;
                    self.hover_mouse_since = None;
                } else {
                    let over_editor = layout
                        .panes
                        .iter()
                        .any(|p| rect_contains(p.text_area, mx, my));
                    if over_editor {
                        if self.hover_mouse_pos != Some((mx, my)) {
                            self.hover_mouse_pos = Some((mx, my));
                            self.hover_mouse_since = Some(Instant::now());
                        }
                    } else {
                        self.hover_mouse_pos = None;
                        self.hover_mouse_since = None;
                    }
                }
            }
            MouseEventKind::Down(MouseButton::Left) => {
                changed = true;
                if self.hover_text.is_some()
                    && layout
                        .hover_area
                        .map_or(false, |r| rect_contains(r, mx, my))
                {
                    return true;
                }
                self.hover_text = None;
                self.hover_anchor_screen = None;
                self.hover_scroll = 0;
                self.completion_popup = None;

                if let Some(sa) = layout.sidebar_area {
                    if rect_contains(sa, mx, my) {
                        self.focus = Focus::Sidebar;
                        if my > sa.y {
                            let rel_row = (my - sa.y - 1) as usize;
                            if let Some(path) = self.file_tree.click_row(rel_row) {
                                let _ = self.open_file_path(path);
                                self.focus = Focus::Editor;
                            }
                        }
                        return true;
                    }
                }
                if let Some(ta) = layout.terminal_area {
                    if my == ta.y && mx >= ta.x && mx < ta.x + ta.width {
                        self.resizing_terminal = true;
                        return true;
                    }
                    if rect_contains(ta, mx, my) {
                        self.focus = Focus::Terminal;
                        return true;
                    }
                }
                for pinfo in &layout.panes {
                    if !rect_contains(pinfo.area, mx, my) {
                        continue;
                    }
                    self.focus = Focus::Editor;
                    self.active_pane = pinfo.pane_id;
                    if my == pinfo.tab_bar_y {
                        for hit in &pinfo.tab_hits {
                            if mx >= hit.x_start && mx < hit.x_end {
                                if mx >= hit.close_x {
                                    self.close_buffer(hit.buffer_id);
                                } else if let Some(pane) = self.splits.find_pane_mut(pinfo.pane_id)
                                {
                                    pane.buffer_id = hit.buffer_id;
                                }
                                return true;
                            }
                        }
                        return true;
                    }
                    if rect_contains(pinfo.text_area, mx, my) {
                        if let Some(pane) = self.splits.find_pane_mut(pinfo.pane_id) {
                            pane.follow_cursor = true;
                        }
                        self.place_cursor_from_mouse(pinfo.pane_id, pinfo.text_area, mx, my, false);
                        self.dragging_selection = true;
                        return true;
                    }
                }
            }
            MouseEventKind::Drag(MouseButton::Left) if self.resizing_terminal => {
                changed = true;
                let main = layout.main_area;
                if main.height > 8 {
                    let bottom = main.y + main.height;
                    let new_h = bottom.saturating_sub(my);
                    let pct = ((new_h as u32 * 100) / main.height as u32).clamp(15, 85) as u16;
                    self.config.terminal_height_pct = pct;
                }
            }
            MouseEventKind::Drag(MouseButton::Left) if self.dragging_selection => {
                changed = true;
                if let Some(pinfo) = layout.panes.iter().find(|p| p.pane_id == self.active_pane) {
                    if rect_contains(pinfo.text_area, mx, my) {
                        self.place_cursor_from_mouse(pinfo.pane_id, pinfo.text_area, mx, my, true);
                    }
                }
            }
            MouseEventKind::Up(MouseButton::Left) => {
                if self.dragging_selection || self.resizing_terminal {
                    changed = true;
                }
                self.dragging_selection = false;
                self.resizing_terminal = false;
            }
            MouseEventKind::ScrollUp => {
                changed = true;
                if layout.terminal_area.map_or(false, |ta| rect_contains(ta, mx, my)) {
                    if let Some(ref mut term) = self.terminal {
                        term.scroll_up(3);
                    }
                    return true;
                }
                if self.hover_text.is_some()
                    && layout
                        .hover_area
                        .map_or(false, |r| rect_contains(r, mx, my))
                {
                    self.hover_scroll = self.hover_scroll.saturating_sub(3);
                    return true;
                }
                self.hover_text = None;
                self.hover_anchor_screen = None;
                self.hover_scroll = 0;
                if self.markdown_preview
                    && crate::ui::markdown_preview::is_markdown_path(
                        self.active_buffer_mut().path.as_deref(),
                    )
                {
                    self.md_preview_scroll = self.md_preview_scroll.saturating_sub(3);
                } else if let Some(pane) = self.splits.find_pane_mut(self.active_pane) {
                    pane.follow_cursor = false;
                    pane.scroll_line = pane.scroll_line.saturating_sub(3);
                }
            }
            MouseEventKind::ScrollDown => {
                changed = true;
                if layout.terminal_area.map_or(false, |ta| rect_contains(ta, mx, my)) {
                    if let Some(ref mut term) = self.terminal {
                        term.scroll_down(3);
                    }
                    return true;
                }
                if self.hover_text.is_some()
                    && layout
                        .hover_area
                        .map_or(false, |r| rect_contains(r, mx, my))
                {
                    self.hover_scroll =
                        (self.hover_scroll + 3).min(layout.hover_max_scroll);
                    return true;
                }
                self.hover_text = None;
                self.hover_anchor_screen = None;
                self.hover_scroll = 0;
                if self.markdown_preview
                    && crate::ui::markdown_preview::is_markdown_path(
                        self.active_buffer_mut().path.as_deref(),
                    )
                {
                    self.md_preview_scroll =
                        (self.md_preview_scroll + 3).min(layout.md_preview_max_scroll);
                } else {
                    let max_line = self.active_buffer_mut().line_count().saturating_sub(1);
                    if let Some(pane) = self.splits.find_pane_mut(self.active_pane) {
                        pane.follow_cursor = false;
                        pane.scroll_line = (pane.scroll_line + 3).min(max_line);
                    }
                }
            }
            _ => {}
        }
        changed
    }

    fn place_cursor_from_mouse(
        &mut self,
        pane_id: usize,
        text_area: ratatui::layout::Rect,
        mx: u16,
        my: u16,
        extend: bool,
    ) {
        let Some((scroll_line, scroll_col)) = self
            .splits
            .find_pane(pane_id)
            .map(|p| (p.scroll_line, p.scroll_col))
        else {
            return;
        };
        let rel_row = (my - text_area.y) as usize;
        let rel_col = (mx - text_area.x) as usize + scroll_col;
        let target_line = scroll_line + rel_row;
        let tab_size = self.config.tab_size;

        let b = self.active_buffer_mut();
        let clamped_line = target_line.min(b.line_count().saturating_sub(1));
        if let Some((ls, _, line_str)) = b.line_at_index(clamped_line) {
            let bcol = visual_col_to_byte_col(&line_str, rel_col, tab_size);
            b.cursors.collapse_to_primary();
            b.cursors.primary_mut().move_to(ls + bcol, extend);
        }
    }
}

fn rect_contains(r: ratatui::layout::Rect, x: u16, y: u16) -> bool {
    x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height
}
