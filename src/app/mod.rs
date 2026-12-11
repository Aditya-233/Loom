pub mod actions;
pub mod input;

use crate::buffer::TextBuffer;
use crate::clipboard::Clipboard;
use crate::config::Config;
use crate::search::{list_project_files, SearchMatch};
use crate::services::git::{compute_diff_gutter, current_branch, GutterChange};
use crate::services::lsp::{Diagnostic, LspEvent, LspManager, SemanticToken};
use crate::services::session::{
    clear_all_recovery, load_all_recovery, load_session, save_session, write_recovery,
    RecoveryEntry, SavedBufferEntry, WorkspaceSession,
};
use crate::services::terminal::EmbeddedTerminal;
use crate::syntax::{HighlightSpan, LanguageId, SyntaxEngine};
use crate::theme::Theme;
use crate::ui::file_tree::FileTree;
use crate::ui::palette::PaletteState;
use crate::ui::popups::CompletionPopup;
use crate::ui::splits::{PaneId, SplitNode};
use crate::ui::LayoutMetrics;
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    Editor,
    Sidebar,
    Terminal,
}

pub struct SyntaxCacheEntry {
    pub version: u64,
    pub base_byte: usize,
    pub spans: Vec<HighlightSpan>,
}

pub struct App {
    pub config: Config,
    pub theme: Theme,
    pub cwd: PathBuf,
    pub buffers: Vec<TextBuffer>,
    pub next_buffer_id: usize,
    pub splits: SplitNode,
    pub next_pane_id: PaneId,
    pub active_pane: PaneId,
    pub focus: Focus,
    pub sidebar_open: bool,
    pub file_tree: FileTree,
    pub terminal_open: bool,
    pub terminal: Option<EmbeddedTerminal>,
    pub palette: Option<PaletteState>,
    pub completion_popup: Option<CompletionPopup>,
    pub pending_completion_at: Option<Instant>,
    pub hover_text: Option<String>,
    pub hover_anchor_screen: Option<(u16, u16)>,
    pub hover_scroll: usize,
    pub hover_mouse_pos: Option<(u16, u16)>,
    pub hover_mouse_since: Option<Instant>,
    pub syntax: SyntaxEngine,
    pub syntax_cache: HashMap<usize, SyntaxCacheEntry>,
    pub lsp: LspManager,
    pub diagnostics: HashMap<PathBuf, Vec<Diagnostic>>,
    pub diagnostics_by_server: HashMap<(PathBuf, String), Vec<Diagnostic>>,
    pub semantic_tokens: HashMap<PathBuf, Vec<SemanticToken>>,
    pub pending_semantic_at: Option<Instant>,
    pub git_branch: Option<String>,
    pub git_gutters: HashMap<usize, HashMap<usize, GutterChange>>,
    pub project_files: Vec<PathBuf>,
    pub search_matches: Vec<SearchMatch>,
    pub active_match_idx: Option<usize>,
    pub clipboard: Clipboard,
    pub status_message: Option<String>,
    pub last_layout: LayoutMetrics,
    pub dragging_selection: bool,
    pub resizing_terminal: bool,
    pub hovering_term_border: bool,
    pub markdown_preview: bool,
    pub md_preview_scroll: usize,
    pub md_preview_active_match: Option<usize>,
    pub md_preview_jump_pending: bool,
    pub pending_save_after_format: Option<(usize, PathBuf, Instant)>,
    pub last_recovery: Instant,
    pub file_launch: bool,
    pub should_quit: bool,
}

impl App {
    pub fn new(cli_args: Vec<PathBuf>) -> Self {
        let config = Config::load();
        let theme = Theme::by_name(&config.theme);
        let mut cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let mut cli_files = Vec::new();
        let mut dir_arg_passed = false;

        for arg in cli_args {
            if arg.is_dir() {
                cwd = std::fs::canonicalize(&arg).unwrap_or(arg);
                dir_arg_passed = true;
            } else {
                cli_files.push(arg);
            }
        }

        let file_tree = FileTree::new(cwd.clone());
        let git_branch = current_branch(&cwd);
        let project_files = list_project_files(&cwd, 15_000);
        let lsp = LspManager::new(config.lsp.clone(), config.extra_lsp.clone(), cwd.clone());
        let file_launch = !cli_files.is_empty();

        let mut app = Self {
            config,
            theme,
            cwd: cwd.clone(),
            buffers: Vec::new(),
            next_buffer_id: 1,
            splits: SplitNode::leaf(1, 1),
            next_pane_id: 2,
            active_pane: 1,
            focus: if dir_arg_passed && !file_launch { Focus::Sidebar } else { Focus::Editor },
            sidebar_open: dir_arg_passed,
            file_tree,
            terminal_open: false,
            terminal: None,
            palette: None,
            completion_popup: None,
            pending_completion_at: None,
            hover_text: None,
            hover_anchor_screen: None,
            hover_scroll: 0,
            hover_mouse_pos: None,
            hover_mouse_since: None,
            syntax: SyntaxEngine::new(),
            syntax_cache: HashMap::new(),
            lsp,
            diagnostics: HashMap::new(),
            diagnostics_by_server: HashMap::new(),
            semantic_tokens: HashMap::new(),
            pending_semantic_at: None,
            git_branch,
            git_gutters: HashMap::new(),
            project_files,
            search_matches: Vec::new(),
            active_match_idx: None,
            clipboard: Clipboard::default(),
            status_message: None,
            last_layout: LayoutMetrics::default(),
            dragging_selection: false,
            resizing_terminal: false,
            hovering_term_border: false,
            markdown_preview: false,
            md_preview_scroll: 0,
            md_preview_active_match: None,
            md_preview_jump_pending: false,
            pending_save_after_format: None,
            last_recovery: Instant::now(),
            file_launch,
            should_quit: false,
        };

        if file_launch {
            for p in cli_files {
                let _ = app.open_file_path(p);
            }
        } else {
            // 1. Restore saved workspace session on bare `loom`
            if app.config.restore_session {
                if let Some(session) = load_session(&cwd) {
                    app.sidebar_open = session.sidebar_open;
                    for entry in &session.buffers {
                        if entry.path.exists() {
                            if let Ok(bid) = app.open_file_path(entry.path.clone()) {
                                if let Some(b) = app.buffers.iter_mut().find(|b| b.id == bid) {
                                    let clamped = entry.cursor_pos.min(b.byte_len());
                                    b.cursors.primary_mut().pos = clamped;
                                }
                            }
                        }
                    }
                    if let Some(buf) = app.buffers.get(session.active_index) {
                        let bid = buf.id;
                        if let Some(p) = app.splits.find_pane_mut(app.active_pane) {
                            p.buffer_id = bid;
                        }
                    }
                }
            }
            if !app.sidebar_open && app.focus == Focus::Sidebar {
                app.focus = Focus::Editor;
            }

            // 2. Restore any crash-recovery dirty buffers
            let recovered = load_all_recovery(&cwd);
            if !recovered.is_empty() {
                for rec in recovered {
                    let id = app.alloc_buffer_id();
                    let mut buf = TextBuffer::from_string(id, rec.content);
                    buf.path = rec.original_path;
                    let clamped = rec.cursor_pos.min(buf.byte_len());
                    buf.cursors.primary_mut().pos = clamped;
                    // Mark dirty so user knows to save
                    buf.undo.push(crate::buffer::undo::UndoEntry {
                        ops: vec![],
                        cursors_before: buf.cursors.cursors.clone(),
                        cursors_after: buf.cursors.cursors.clone(),
                    });
                    app.buffers.push(buf);
                    if let Some(p) = app.splits.find_pane_mut(app.active_pane) {
                        p.buffer_id = id;
                    }
                }
                app.status_message = Some("Recovered unsaved buffer(s) from crash".into());
            }
        }

        if app.buffers.is_empty() {
            let id = app.alloc_buffer_id();
            app.buffers.push(TextBuffer::empty(id));
            app.splits = SplitNode::leaf(1, id);
            app.active_pane = 1;
        }

        app
    }

    pub fn alloc_buffer_id(&mut self) -> usize {
        let id = self.next_buffer_id;
        self.next_buffer_id += 1;
        id
    }

    pub fn active_buffer_id(&self) -> usize {
        self.splits
            .find_pane(self.active_pane)
            .map(|p| p.buffer_id)
            .or_else(|| self.buffers.first().map(|b| b.id))
            .unwrap_or(1)
    }

    pub fn active_buffer_mut(&mut self) -> &mut TextBuffer {
        let bid = self.active_buffer_id();
        let idx = self
            .buffers
            .iter()
            .position(|b| b.id == bid)
            .unwrap_or(0);
        &mut self.buffers[idx]
    }

    pub fn ensure_syntax_cache(&mut self, buf_id: usize) {
        let Some(idx) = self.buffers.iter().position(|b| b.id == buf_id) else {
            return;
        };
        let version = self.buffers[idx].version;
        if let Some(entry) = self.syntax_cache.get(&buf_id) {
            if entry.version == version {
                return;
            }
        }
        let Some(lang) = self.buffers[idx]
            .path
            .as_ref()
            .and_then(|p| LanguageId::from_path(p))
        else {
            self.syntax_cache.remove(&buf_id);
            return;
        };

        // Highlight full buffer if <= 512 KiB, else viewport window around primary cursor
        let total = self.buffers[idx].byte_len();
        let (base_byte, slice) = if total <= 512 * 1024 {
            (0, self.buffers[idx].slice_bytes(0, total))
        } else {
            let c = self.buffers[idx].cursors.primary().pos;
            let s = c.saturating_sub(32 * 1024);
            let e = (c + 32 * 1024).min(total);
            (s, self.buffers[idx].slice_bytes(s, e))
        };

        let spans = self.syntax.highlight_slice(lang, &slice);
        self.syntax_cache.insert(
            buf_id,
            SyntaxCacheEntry {
                version,
                base_byte,
                spans,
            },
        );
    }

    pub fn refresh_git_gutter(&mut self, buf_id: usize) {
        let Some(idx) = self.buffers.iter().position(|b| b.id == buf_id) else {
            return;
        };
        if self.buffers[idx].is_large_file {
            return;
        }
        let Some(path) = self.buffers[idx].path.clone() else {
            return;
        };
        let text = self.buffers[idx].full_text();
        let markers = compute_diff_gutter(&path, &text);
        self.git_gutters.insert(buf_id, markers);
    }

    /// Periodic non-blocking housekeeping: drain LSP events & write crash recovery snapshots.
    pub fn tick(&mut self) -> bool {
        let mut changed = false;
        // 1. Drain LSP events
        let mut events = Vec::new();
        while let Ok(ev) = self.lsp.event_rx.try_recv() {
            events.push(ev);
        }
        if !events.is_empty() {
            changed = true;
        }
        for ev in events {
            match ev {
                LspEvent::Diagnostics { server, path, items } => {
                    self.diagnostics_by_server.insert((path.clone(), server), items);
                    let mut merged = Vec::new();
                    for ((p, _), ds) in &self.diagnostics_by_server {
                        if p == &path {
                            merged.extend(ds.iter().cloned());
                        }
                    }
                    self.diagnostics.insert(path, merged);
                }
                LspEvent::SemanticTokens { path, tokens } => {
                    self.semantic_tokens.insert(path, tokens);
                }
                LspEvent::Hover { text } => {
                    self.hover_text = Some(text);
                    self.hover_scroll = 0;
                }
                LspEvent::Definition { path, line, col } => {
                    if let Ok(bid) = self.open_file_path(path) {
                        if let Some(b) = self.buffers.iter_mut().find(|b| b.id == bid) {
                            let lb = b.line_to_byte(line);
                            let le = b.line_end_at(lb);
                            let pos = (lb + col).min(le);
                            b.cursors.collapse_to_primary();
                            b.cursors.primary_mut().move_to(pos, false);
                        }
                    }
                }
                LspEvent::Completions { items } => {
                    self.completion_popup = Some(CompletionPopup::new(items));
                }
                LspEvent::FormatEdits { path, edits } => {
                    let had_edits = !edits.is_empty();
                    if had_edits {
                        if let Some(b) = self
                            .buffers
                            .iter_mut()
                            .find(|b| b.path.as_ref() == Some(&path))
                        {
                            let mut byte_edits = Vec::new();
                            for e in edits {
                                let s = b.line_to_byte(e.start_line) + e.start_col;
                                let end = b.line_to_byte(e.end_line) + e.end_col;
                                byte_edits.push((s.min(b.byte_len()), end.min(b.byte_len()), e.new_text));
                            }
                            b.apply_edits(byte_edits);
                            self.notify_active_buffer_changed();
                        }
                    }
                    let pending_match = self
                        .pending_save_after_format
                        .as_ref()
                        .map_or(false, |(_, p, _)| p == &path);
                    if pending_match {
                        if let Some((bid, dest, _)) = self.pending_save_after_format.take() {
                            self.finish_save_buffer(bid, dest);
                        }
                    } else if had_edits {
                        self.status_message = Some("Formatted via LSP".into());
                    }
                }
                LspEvent::ServerInstalled { group } => {
                    self.lsp.mark_installed(&group);
                    let to_open: Vec<(String, PathBuf, String)> = self
                        .buffers
                        .iter_mut()
                        .filter_map(|b| {
                            if b.is_large_file {
                                return None;
                            }
                            let path = b.path.clone()?;
                            let lang = LanguageId::from_path(&path)?;
                            if crate::services::lsp::langs_for_group(&group)
                                .contains(&lang.lsp_id())
                            {
                                Some((lang.lsp_id().to_string(), path, b.full_text()))
                            } else {
                                None
                            }
                        })
                        .collect();
                    for (lang_id, path, text) in to_open {
                        self.lsp.did_open(&lang_id, &path, &text);
                    }
                    self.pending_semantic_at = Some(Instant::now() + Duration::from_millis(400));
                }
                LspEvent::Status(msg) => {
                    self.status_message = Some(msg);
                }
            }
        }

        // 1c. Debounced LSP semantic tokens refresh
        if let Some(due) = self.pending_semantic_at {
            if Instant::now() >= due {
                self.pending_semantic_at = None;
                changed = true;
                let path_opt = self.active_buffer_mut().path.clone();
                if let Some(path) = path_opt {
                    if let Some(lang) = LanguageId::from_path(&path) {
                        self.lsp.request_semantic_tokens(lang.lsp_id(), &path);
                    }
                }
            }
        }

        // 1b. Debounced auto-completion while typing
        if let Some(due) = self.pending_completion_at {
            if Instant::now() >= due {
                self.pending_completion_at = None;
                if self.focus == Focus::Editor && self.palette.is_none() {
                    let should_trigger = {
                        let b = self.active_buffer_mut();
                        let pos = b.cursors.primary().pos;
                        if pos == 0 {
                            false
                        } else {
                            let start = pos.saturating_sub(2);
                            let tail = b.slice_string(start, pos);
                            let last = tail.chars().last().unwrap_or(' ');
                            matches!(last, '.' | ':' | '>' | '/')
                                || (tail.len() >= 2 && tail.chars().all(|c| c.is_alphanumeric() || c == '_'))
                        }
                    };
                    if should_trigger {
                        self.trigger_lsp_completion();
                    }
                }
            }
        }

        // 1c. Debounced mouse-hover LSP docs (350ms dwell)
        if let (Some((mx, my)), Some(since)) = (self.hover_mouse_pos, self.hover_mouse_since) {
            if since.elapsed() >= Duration::from_millis(350) {
                self.hover_mouse_since = None;
                changed = true;
                if self.palette.is_none() && self.completion_popup.is_none() {
                    self.request_hover_at_screen(mx, my);
                }
            }
        }

        // 2. Periodic crash-recovery autosave for dirty buffers
        let interval = Duration::from_secs(self.config.recovery_interval_secs.max(2));
        if self.last_recovery.elapsed() >= interval {
            self.last_recovery = Instant::now();
            for buf in &mut self.buffers {
                if buf.is_dirty() && !buf.is_large_file {
                    let key = buf
                        .path
                        .as_ref()
                        .map(|p| p.to_string_lossy().to_string())
                        .unwrap_or_else(|| format!("untitled-{}", buf.id));
                    let entry = RecoveryEntry {
                        original_path: buf.path.clone(),
                        content: buf.full_text(),
                        cursor_pos: buf.cursors.primary().pos,
                    };
                    write_recovery(&self.cwd, &key, &entry);
                }
            }
        }

        if let Some((_, _, deadline)) = self.pending_save_after_format {
            if Instant::now() >= deadline {
                if let Some((bid, dest, _)) = self.pending_save_after_format.take() {
                    self.finish_save_buffer(bid, dest);
                    changed = true;
                }
            }
        }

        if let Some(ref term) = self.terminal {
            if term.has_exited() {
                self.terminal = None;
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
                changed = true;
            } else if term.take_dirty() {
                changed = true;
            }
        }
        changed
    }

    pub fn persist_on_clean_exit(&mut self) {
        clear_all_recovery(&self.cwd);
        if self.file_launch || !self.config.restore_session {
            return;
        }
        let active_bid = self.active_buffer_id();
        let active_index = self
            .buffers
            .iter()
            .position(|b| b.id == active_bid)
            .unwrap_or(0);
        let entries: Vec<SavedBufferEntry> = self
            .buffers
            .iter()
            .filter_map(|b| {
                let path = b.path.clone()?;
                Some(SavedBufferEntry {
                    path,
                    cursor_pos: b.cursors.primary().pos,
                    scroll_line: 0,
                })
            })
            .collect();
        save_session(
            &self.cwd,
            &WorkspaceSession {
                buffers: entries,
                active_index,
                sidebar_open: self.sidebar_open,
            },
        );
    }

    pub fn request_hover_at_screen(&mut self, mx: u16, my: u16) {
        let layout = self.last_layout.clone();
        for pinfo in &layout.panes {
            let r = pinfo.text_area;
            if mx >= r.x && mx < r.x + r.width && my >= r.y && my < r.y + r.height {
                let Some((buf_id, scroll_line, scroll_col)) = self
                    .splits
                    .find_pane(pinfo.pane_id)
                    .map(|p| (p.buffer_id, p.scroll_line, p.scroll_col))
                else {
                    return;
                };
                let Some(idx) = self.buffers.iter().position(|b| b.id == buf_id) else {
                    return;
                };
                let target_line = scroll_line + (my - r.y) as usize;
                let rel_col = (mx - r.x) as usize + scroll_col;
                let tab_size = self.config.tab_size;
                let path_opt = self.buffers[idx].path.clone();
                if let Some(path) = path_opt {
                    if let Some(lang) = LanguageId::from_path(&path) {
                        if let Some((_, _, line_str)) = self.buffers[idx].line_at_index(target_line) {
                            let bcol = crate::wrap::visual_col_to_byte_col(&line_str, rel_col, tab_size);
                            if bcol < line_str.len() {
                                self.hover_anchor_screen = Some((mx, my));
                                self.lsp.request_hover(lang.lsp_id(), &path, target_line, bcol);
                            }
                        }
                    }
                }
                return;
            }
        }
    }
}
