pub mod cursor;
pub mod piece_tree;
pub mod undo;

use cursor::{Cursor, CursorSet};
use piece_tree::{BufferSource, Piece, PieceTree};
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use undo::{EditOp, UndoEntry, UndoStack};

const LAZY_CHUNK_SIZE: usize = 256 * 1024;
const MAX_LINE_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone)]
pub enum OriginalChunk {
    Loaded(Arc<Vec<u8>>),
    Unloaded {
        file_offset: u64,
        _len: usize,
    },
}

#[derive(Debug, Clone)]
pub struct TextBuffer {
    pub id: usize,
    pub path: Option<PathBuf>,
    pub tree: PieceTree,
    pub original_chunks: Vec<OriginalChunk>,
    pub add_buf: Vec<u8>,
    pub cursors: CursorSet,
    pub undo: UndoStack,
    pub version: u64,
    pub is_large_file: bool,
    pub read_only: bool,
}

impl TextBuffer {
    pub fn empty(id: usize) -> Self {
        Self {
            id,
            path: None,
            tree: PieceTree::empty(),
            original_chunks: Vec::new(),
            add_buf: Vec::new(),
            cursors: CursorSet::new(),
            undo: UndoStack::new(),
            version: 0,
            is_large_file: false,
            read_only: false,
        }
    }

    pub fn from_string(id: usize, content: String) -> Self {
        let bytes = content.into_bytes();
        let len = bytes.len();
        let lfs = count_newlines(&bytes);
        let original_chunks = if len > 0 {
            vec![OriginalChunk::Loaded(Arc::new(bytes))]
        } else {
            Vec::new()
        };
        let tree = if len > 0 {
            PieceTree::from_piece(Piece {
                source: BufferSource::Original(0),
                offset: 0,
                len,
                line_feeds: Some(lfs),
            })
        } else {
            PieceTree::empty()
        };
        Self {
            id,
            path: None,
            tree,
            original_chunks,
            add_buf: Vec::new(),
            cursors: CursorSet::new(),
            undo: UndoStack::new(),
            version: 0,
            is_large_file: false,
            read_only: false,
        }
    }

    pub fn open_file(id: usize, path: PathBuf, large_threshold_bytes: u64) -> io::Result<Self> {
        let meta = fs::metadata(&path)?;
        let file_len = meta.len();

        if file_len >= large_threshold_bytes && file_len > 0 {
            let len = file_len as usize;
            let original_chunks = vec![OriginalChunk::Unloaded {
                file_offset: 0,
                _len: len,
            }];
            let tree = PieceTree::from_piece(Piece {
                source: BufferSource::Original(0),
                offset: 0,
                len,
                line_feeds: None,
            });
            return Ok(Self {
                id,
                path: Some(path),
                tree,
                original_chunks,
                add_buf: Vec::new(),
                cursors: CursorSet::new(),
                undo: UndoStack::new(),
                version: 0,
                is_large_file: true,
                read_only: meta.permissions().readonly(),
            });
        }

        let bytes = fs::read(&path)?;
        let len = bytes.len();
        let lfs = count_newlines(&bytes);
        let original_chunks = if len > 0 {
            vec![OriginalChunk::Loaded(Arc::new(bytes))]
        } else {
            Vec::new()
        };
        let tree = if len > 0 {
            PieceTree::from_piece(Piece {
                source: BufferSource::Original(0),
                offset: 0,
                len,
                line_feeds: Some(lfs),
            })
        } else {
            PieceTree::empty()
        };

        Ok(Self {
            id,
            path: Some(path),
            tree,
            original_chunks,
            add_buf: Vec::new(),
            cursors: CursorSet::new(),
            undo: UndoStack::new(),
            version: 0,
            is_large_file: false,
            read_only: meta.permissions().readonly(),
        })
    }

    pub fn display_name(&self) -> String {
        self.path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| format!("[Untitled-{}]", self.id))
    }

    pub fn byte_len(&self) -> usize {
        self.tree.byte_len()
    }

    pub fn is_dirty(&self) -> bool {
        self.undo.is_dirty()
    }

    pub fn line_count(&self) -> usize {
        if let Some(lfs) = self.tree.lf_count() {
            lfs + 1
        } else {
            (self.byte_len() / 48).max(1)
        }
    }

    pub fn ensure_loaded(&mut self, start: usize, end: usize) {
        if !self.is_large_file || self.path.is_none() {
            return;
        }
        let total = self.byte_len();
        if start >= total {
            return;
        }
        let end = end.min(total);
        let pieces = self.tree.pieces();
        let mut cursor = 0usize;
        let mut to_load: Vec<(usize, usize, u64, usize)> = Vec::new();

        for p in &pieces {
            let p_end = cursor + p.len;
            if p_end > start && cursor < end {
                if let BufferSource::Original(idx) = p.source {
                    if let Some(OriginalChunk::Unloaded { file_offset, .. }) =
                        self.original_chunks.get(idx)
                    {
                        let rel_start = start.saturating_sub(cursor);
                        let rel_end = (end - cursor).min(p.len);
                        let aligned_start = (rel_start / LAZY_CHUNK_SIZE) * LAZY_CHUNK_SIZE;
                        let aligned_end = ((rel_end + LAZY_CHUNK_SIZE - 1) / LAZY_CHUNK_SIZE)
                            * LAZY_CHUNK_SIZE;
                        let clamped_end = aligned_end.min(p.len);
                        let abs_byte_start = cursor + aligned_start;
                        let load_len = clamped_end - aligned_start;
                        let disk_off = *file_offset + p.offset + aligned_start as u64;
                        if load_len > 0 {
                            to_load.push((
                                abs_byte_start,
                                abs_byte_start + load_len,
                                disk_off,
                                load_len,
                            ));
                        }
                    }
                }
            }
            cursor = p_end;
        }

        if to_load.is_empty() {
            return;
        }
        let Some(path) = self.path.clone() else {
            return;
        };
        let Ok(mut file) = File::open(&path) else {
            return;
        };

        for (byte_start, byte_end, disk_off, load_len) in to_load {
            let mut buf = vec![0u8; load_len];
            if file.seek(SeekFrom::Start(disk_off)).is_err() {
                continue;
            }
            let Ok(n) = read_exact_or_eof(&mut file, &mut buf) else {
                continue;
            };
            buf.truncate(n);
            let lfs = count_newlines(&buf);
            let chunk_idx = self.original_chunks.len();
            self.original_chunks
                .push(OriginalChunk::Loaded(Arc::new(buf)));
            let replacement = Piece {
                source: BufferSource::Original(chunk_idx),
                offset: 0,
                len: n,
                line_feeds: Some(lfs),
            };
            let orig_ref = &self.original_chunks;
            let add_ref = &self.add_buf;
            self.tree
                .replace_range(byte_start, byte_end, replacement, &|p, s, e| {
                    count_piece_lfs(orig_ref, add_ref, p, s, e)
                });
        }
    }

    pub fn slice_bytes(&mut self, start: usize, end: usize) -> Vec<u8> {
        let total = self.byte_len();
        let start = start.min(total);
        let end = end.min(total);
        if start >= end {
            return Vec::new();
        }
        self.ensure_loaded(start, end);
        self.slice_bytes_immut(start, end)
    }

    pub fn slice_bytes_immut(&self, start: usize, end: usize) -> Vec<u8> {
        let total = self.byte_len();
        let start = start.min(total);
        let end = end.min(total);
        if start >= end {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(end - start);
        let mut cursor = 0usize;
        for p in self.tree.pieces() {
            let p_end = cursor + p.len;
            if p_end <= start {
                cursor = p_end;
                continue;
            }
            if cursor >= end {
                break;
            }
            let rel_s = start.saturating_sub(cursor);
            let rel_e = (end - cursor).min(p.len);
            if let Some(bytes) = piece_slice(&self.original_chunks, &self.add_buf, &p, rel_s, rel_e)
            {
                out.extend_from_slice(bytes);
            } else {
                out.resize(out.len() + (rel_e - rel_s), b' ');
            }
            cursor = p_end;
        }
        out
    }

    pub fn slice_string(&mut self, start: usize, end: usize) -> String {
        String::from_utf8_lossy(&self.slice_bytes(start, end)).into_owned()
    }

    pub fn full_text(&mut self) -> String {
        let len = self.byte_len();
        self.slice_string(0, len)
    }

    pub fn line_to_byte(&mut self, target_line: usize) -> usize {
        if target_line == 0 {
            return 0;
        }
        if self.is_large_file && self.tree.lf_count().is_none() {
            let est = (target_line * 48).min(self.byte_len());
            self.ensure_loaded(est.saturating_sub(4096), (est + 4096).min(self.byte_len()));
            return self.line_start_at(est);
        }
        let mut seen_lfs = 0usize;
        let mut offset = 0usize;
        for p in self.tree.pieces() {
            let p_lfs = p.line_feeds.unwrap_or(0);
            if seen_lfs + p_lfs >= target_line {
                let needed = target_line - seen_lfs;
                if let Some(bytes) = piece_slice(&self.original_chunks, &self.add_buf, &p, 0, p.len)
                {
                    let mut count = 0usize;
                    for (i, &b) in bytes.iter().enumerate() {
                        if b == b'\n' {
                            count += 1;
                            if count == needed {
                                return offset + i + 1;
                            }
                        }
                    }
                }
                return offset + p.len;
            }
            seen_lfs += p_lfs;
            offset += p.len;
        }
        self.byte_len()
    }

    pub fn byte_to_line_col(&mut self, byte_pos: usize) -> (usize, usize) {
        let pos = byte_pos.min(self.byte_len());
        if self.is_large_file && self.tree.lf_count().is_none() {
            self.ensure_loaded(pos.saturating_sub(4096), (pos + 4096).min(self.byte_len()));
            let ls = self.line_start_at(pos);
            return (pos / 48, pos.saturating_sub(ls));
        }
        let mut line = 0usize;
        let mut last_nl_end = 0usize;
        let mut offset = 0usize;
        for p in self.tree.pieces() {
            if offset + p.len <= pos {
                if let Some(lfs) = p.line_feeds {
                    if lfs > 0 {
                        line += lfs;
                        if let Some(bytes) =
                            piece_slice(&self.original_chunks, &self.add_buf, &p, 0, p.len)
                        {
                            if let Some(rel) = bytes.iter().rposition(|&b| b == b'\n') {
                                last_nl_end = offset + rel + 1;
                            }
                        }
                    }
                }
                offset += p.len;
            } else {
                let take = pos - offset;
                if let Some(bytes) = piece_slice(&self.original_chunks, &self.add_buf, &p, 0, take)
                {
                    for (i, &b) in bytes.iter().enumerate() {
                        if b == b'\n' {
                            line += 1;
                            last_nl_end = offset + i + 1;
                        }
                    }
                }
                break;
            }
        }
        (line, pos.saturating_sub(last_nl_end))
    }

    pub fn line_start_at(&mut self, byte_pos: usize) -> usize {
        let pos = byte_pos.min(self.byte_len());
        let search_start = pos.saturating_sub(MAX_LINE_BYTES);
        let chunk = self.slice_bytes(search_start, pos);
        match chunk.iter().rposition(|&b| b == b'\n') {
            Some(idx) => search_start + idx + 1,
            None => search_start,
        }
    }

    pub fn line_end_at(&mut self, byte_pos: usize) -> usize {
        let pos = byte_pos.min(self.byte_len());
        let search_end = (pos + MAX_LINE_BYTES).min(self.byte_len());
        let chunk = self.slice_bytes(pos, search_end);
        match chunk.iter().position(|&b| b == b'\n') {
            Some(idx) => pos + idx,
            None => search_end,
        }
    }

    pub fn line_at_index(&mut self, line_idx: usize) -> Option<(usize, usize, String)> {
        if line_idx >= self.line_count() {
            return None;
        }
        let start = self.line_to_byte(line_idx);
        if start > self.byte_len()
            || (line_idx > 0 && start == self.byte_len() && !self.ends_with_newline())
        {
            return None;
        }
        let end = self.line_end_at(start);
        let mut s = self.slice_string(start, end);
        if s.ends_with('\r') {
            s.pop();
        }
        Some((start, end, s))
    }

    fn ends_with_newline(&mut self) -> bool {
        let len = self.byte_len();
        if len == 0 {
            return false;
        }
        self.slice_bytes(len - 1, len) == b"\n"
    }

    fn raw_insert(&mut self, pos: usize, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let pos = pos.min(self.byte_len());
        let add_offset = self.add_buf.len() as u64;
        self.add_buf.extend_from_slice(bytes);
        let piece = Piece {
            source: BufferSource::Add,
            offset: add_offset,
            len: bytes.len(),
            line_feeds: Some(count_newlines(bytes)),
        };
        let orig_ref = &self.original_chunks;
        let add_ref = &self.add_buf;
        self.tree.insert_piece(pos, piece, &|p, s, e| {
            count_piece_lfs(orig_ref, add_ref, p, s, e)
        });
        self.version += 1;
    }

    fn raw_delete(&mut self, start: usize, end: usize) -> Vec<u8> {
        let total = self.byte_len();
        let start = start.min(total);
        let end = end.min(total);
        if start >= end {
            return Vec::new();
        }
        let removed = self.slice_bytes(start, end);
        let orig_ref = &self.original_chunks;
        let add_ref = &self.add_buf;
        self.tree.delete_range(start, end, &|p, s, e| {
            count_piece_lfs(orig_ref, add_ref, p, s, e)
        });
        self.version += 1;
        removed
    }

    pub fn insert_text_at_cursors(&mut self, text: &str) {
        if self.read_only || text.is_empty() {
            return;
        }
        self.cursors.normalize();
        let cursors_before = self.cursors.cursors.clone();
        let mut ops = Vec::new();
        let bytes = text.as_bytes();

        let mut new_cursors = cursors_before.clone();
        for idx in (0..new_cursors.len()).rev() {
            let c = new_cursors[idx];
            let (ins_pos, deleted_len) = if let Some((s, e)) = c.selection() {
                let removed = self.raw_delete(s, e);
                ops.push(EditOp::Delete {
                    pos: s,
                    text: removed,
                });
                (s, e - s)
            } else {
                (c.pos, 0)
            };
            self.raw_insert(ins_pos, bytes);
            ops.push(EditOp::Insert {
                pos: ins_pos,
                text: bytes.to_vec(),
            });
            let delta = bytes.len() as isize - deleted_len as isize;
            new_cursors[idx] = Cursor::new(ins_pos + bytes.len());
            for later in &mut new_cursors[idx + 1..] {
                later.pos = (later.pos as isize + delta).max(0) as usize;
                later.anchor = None;
            }
        }

        self.cursors.cursors = new_cursors;
        self.cursors.normalize();
        self.undo.push(UndoEntry {
            ops,
            cursors_before,
            cursors_after: self.cursors.cursors.clone(),
        });
    }

    pub fn backspace_at_cursors(&mut self) {
        if self.read_only {
            return;
        }
        self.cursors.normalize();
        let cursors_before = self.cursors.cursors.clone();
        let mut ops = Vec::new();
        let mut new_cursors = cursors_before.clone();

        for idx in (0..new_cursors.len()).rev() {
            let c = new_cursors[idx];
            let range = if let Some((s, e)) = c.selection() {
                Some((s, e))
            } else if c.pos > 0 {
                let prev = self.prev_char_boundary(c.pos);
                let mut end = c.pos;
                if end < self.byte_len() {
                    let before = self.slice_bytes(prev, c.pos);
                    let next_end = self.next_char_boundary(c.pos);
                    let after = self.slice_bytes(c.pos, next_end);
                    if before.len() == 1
                        && after.len() == 1
                        && closing_pair_for(before[0] as char) == Some(after[0] as char)
                    {
                        end = next_end;
                    }
                }
                Some((prev, end))
            } else {
                None
            };
            if let Some((s, e)) = range {
                let removed = self.raw_delete(s, e);
                let del_len = removed.len();
                ops.push(EditOp::Delete {
                    pos: s,
                    text: removed,
                });
                new_cursors[idx] = Cursor::new(s);
                for later in &mut new_cursors[idx + 1..] {
                    later.pos = later.pos.saturating_sub(del_len);
                    later.anchor = None;
                }
            }
        }

        if !ops.is_empty() {
            self.cursors.cursors = new_cursors;
            self.cursors.normalize();
            self.undo.push(UndoEntry {
                ops,
                cursors_before,
                cursors_after: self.cursors.cursors.clone(),
            });
        }
    }

    /// VS Code Ctrl+L: select the entire current line (and extend to next line if already selected).
    pub fn select_current_line(&mut self) {
        self.cursors.collapse_to_primary();
        let c = *self.cursors.primary();
        let (sel_start, sel_end) = if let Some((s, e)) = c.selection() {
            let cur_line_start = self.line_start_at(s);
            if s == cur_line_start && e > s {
                // Already selecting from line start: extend to include the next line
                let next_end = if e < self.byte_len() {
                    let le = self.line_end_at(e);
                    if le < self.byte_len() { le + 1 } else { le }
                } else {
                    e
                };
                (s, next_end)
            } else {
                let ls = self.line_start_at(c.pos);
                let le = self.line_end_at(c.pos);
                let end = if le < self.byte_len() { le + 1 } else { le };
                (ls, end)
            }
        } else {
            let ls = self.line_start_at(c.pos);
            let le = self.line_end_at(c.pos);
            let end = if le < self.byte_len() { le + 1 } else { le };
            (ls, end)
        };
        let p = self.cursors.primary_mut();
        p.anchor = Some(sel_start);
        p.pos = sel_end;
    }

    pub fn delete_word_backward_at_cursors(&mut self) {
        if self.read_only {
            return;
        }
        self.cursors.normalize();
        let cursors_before = self.cursors.cursors.clone();
        let mut ops = Vec::new();
        let mut new_cursors = cursors_before.clone();

        for idx in (0..new_cursors.len()).rev() {
            let c = new_cursors[idx];
            let range = if let Some((s, e)) = c.selection() {
                Some((s, e))
            } else if c.pos > 0 {
                let target = self.word_left_for_delete(c.pos);
                let s = if target == c.pos {
                    self.prev_char_boundary(c.pos)
                } else {
                    target
                };
                Some((s, c.pos))
            } else {
                None
            };
            if let Some((s, e)) = range {
                let removed = self.raw_delete(s, e);
                let del_len = removed.len();
                ops.push(EditOp::Delete {
                    pos: s,
                    text: removed,
                });
                new_cursors[idx] = Cursor::new(s);
                for later in &mut new_cursors[idx + 1..] {
                    later.pos = later.pos.saturating_sub(del_len);
                    later.anchor = None;
                }
            }
        }

        if !ops.is_empty() {
            self.cursors.cursors = new_cursors;
            self.cursors.normalize();
            self.undo.push(UndoEntry {
                ops,
                cursors_before,
                cursors_after: self.cursors.cursors.clone(),
            });
        }
    }

    pub fn delete_word_forward_at_cursors(&mut self) {
        if self.read_only {
            return;
        }
        self.cursors.normalize();
        let cursors_before = self.cursors.cursors.clone();
        let mut ops = Vec::new();
        let mut new_cursors = cursors_before.clone();

        for idx in (0..new_cursors.len()).rev() {
            let c = new_cursors[idx];
            let range = if let Some((s, e)) = c.selection() {
                Some((s, e))
            } else if c.pos < self.byte_len() {
                let target = self.word_right(c.pos);
                let e = if target == c.pos {
                    self.next_char_boundary(c.pos)
                } else {
                    target
                };
                Some((c.pos, e))
            } else {
                None
            };
            if let Some((s, e)) = range {
                let removed = self.raw_delete(s, e);
                let del_len = removed.len();
                ops.push(EditOp::Delete {
                    pos: s,
                    text: removed,
                });
                new_cursors[idx] = Cursor::new(s);
                for later in &mut new_cursors[idx + 1..] {
                    later.pos = later.pos.saturating_sub(del_len);
                    later.anchor = None;
                }
            }
        }

        if !ops.is_empty() {
            self.cursors.cursors = new_cursors;
            self.cursors.normalize();
            self.undo.push(UndoEntry {
                ops,
                cursors_before,
                cursors_after: self.cursors.cursors.clone(),
            });
        }
    }

    pub fn delete_forward_at_cursors(&mut self) {
        if self.read_only {
            return;
        }
        self.cursors.normalize();
        let cursors_before = self.cursors.cursors.clone();
        let mut ops = Vec::new();
        let mut new_cursors = cursors_before.clone();

        for idx in (0..new_cursors.len()).rev() {
            let c = new_cursors[idx];
            let range = if let Some((s, e)) = c.selection() {
                Some((s, e))
            } else if c.pos < self.byte_len() {
                let next = self.next_char_boundary(c.pos);
                Some((c.pos, next))
            } else {
                None
            };
            if let Some((s, e)) = range {
                let removed = self.raw_delete(s, e);
                let del_len = removed.len();
                ops.push(EditOp::Delete {
                    pos: s,
                    text: removed,
                });
                new_cursors[idx] = Cursor::new(s);
                for later in &mut new_cursors[idx + 1..] {
                    later.pos = later.pos.saturating_sub(del_len);
                    later.anchor = None;
                }
            }
        }

        if !ops.is_empty() {
            self.cursors.cursors = new_cursors;
            self.cursors.normalize();
            self.undo.push(UndoEntry {
                ops,
                cursors_before,
                cursors_after: self.cursors.cursors.clone(),
            });
        }
    }

    pub fn apply_edits(&mut self, mut edits: Vec<(usize, usize, String)>) {
        if self.read_only || edits.is_empty() {
            return;
        }
        edits.sort_by(|a, b| b.0.cmp(&a.0));
        let cursors_before = self.cursors.cursors.clone();
        let mut ops = Vec::new();

        for (start, end, replacement) in edits {
            if start < end {
                let removed = self.raw_delete(start, end);
                ops.push(EditOp::Delete {
                    pos: start,
                    text: removed,
                });
            }
            if !replacement.is_empty() {
                let bytes = replacement.into_bytes();
                self.raw_insert(start, &bytes);
                ops.push(EditOp::Insert {
                    pos: start,
                    text: bytes,
                });
            }
        }

        self.cursors.clamp(self.byte_len());
        self.undo.push(UndoEntry {
            ops,
            cursors_before,
            cursors_after: self.cursors.cursors.clone(),
        });
    }

    pub fn undo(&mut self) -> bool {
        let Some(entry) = self.undo.undo().cloned() else {
            return false;
        };
        for op in entry.ops.iter().rev() {
            match op {
                EditOp::Insert { pos, text } => {
                    self.raw_delete(*pos, *pos + text.len());
                }
                EditOp::Delete { pos, text } => {
                    self.raw_insert(*pos, text);
                }
            }
        }
        self.cursors.cursors = entry.cursors_before;
        self.cursors.clamp(self.byte_len());
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(entry) = self.undo.redo().cloned() else {
            return false;
        };
        for op in &entry.ops {
            match op {
                EditOp::Insert { pos, text } => {
                    self.raw_insert(*pos, text);
                }
                EditOp::Delete { pos, text } => {
                    self.raw_delete(*pos, *pos + text.len());
                }
            }
        }
        self.cursors.cursors = entry.cursors_after;
        self.cursors.clamp(self.byte_len());
        true
    }

    pub fn save_to(&mut self, dest: &Path) -> io::Result<()> {
        let tmp_path = dest.with_extension(format!(
            "{}.loom.tmp",
            dest.extension()
                .and_then(|e| e.to_str())
                .unwrap_or("file")
        ));
        let mut out = File::create(&tmp_path)?;
        let mut src_file = self.path.as_ref().and_then(|p| File::open(p).ok());
        let mut copy_buf = vec![0u8; 64 * 1024];

        for piece in self.tree.pieces() {
            match piece.source {
                BufferSource::Add => {
                    let s = piece.offset as usize;
                    out.write_all(&self.add_buf[s..s + piece.len])?;
                }
                BufferSource::Original(idx) => match &self.original_chunks[idx] {
                    OriginalChunk::Loaded(data) => {
                        let s = piece.offset as usize;
                        out.write_all(&data[s..s + piece.len])?;
                    }
                    OriginalChunk::Unloaded { file_offset, .. } => {
                        let Some(ref mut f) = src_file else {
                            return Err(io::Error::new(
                                io::ErrorKind::NotFound,
                                "Source file missing for unloaded chunk",
                            ));
                        };
                        f.seek(SeekFrom::Start(*file_offset + piece.offset))?;
                        let mut remaining = piece.len;
                        while remaining > 0 {
                            let to_read = remaining.min(copy_buf.len());
                            let n = f.read(&mut copy_buf[..to_read])?;
                            if n == 0 {
                                break;
                            }
                            out.write_all(&copy_buf[..n])?;
                            remaining -= n;
                        }
                    }
                },
            }
        }
        out.sync_all()?;
        drop(out);
        drop(src_file);

        fs::rename(&tmp_path, dest)?;
        self.path = Some(dest.to_path_buf());
        self.undo.mark_saved();

        if self.is_large_file {
            let new_len = fs::metadata(dest)?.len() as usize;
            self.original_chunks = vec![OriginalChunk::Unloaded {
                file_offset: 0,
                _len: new_len,
            }];
            self.add_buf.clear();
            self.tree = PieceTree::from_piece(Piece {
                source: BufferSource::Original(0),
                offset: 0,
                len: new_len,
                line_feeds: None,
            });
        }
        Ok(())
    }

    pub fn prev_char_boundary(&mut self, pos: usize) -> usize {
        if pos == 0 {
            return 0;
        }
        let start = pos.saturating_sub(4);
        let bytes = self.slice_bytes(start, pos);
        let mut i = bytes.len().saturating_sub(1);
        while i > 0 && (bytes[i] & 0xC0) == 0x80 {
            i -= 1;
        }
        start + i
    }

    pub fn next_char_boundary(&mut self, pos: usize) -> usize {
        let len = self.byte_len();
        if pos >= len {
            return len;
        }
        let end = (pos + 4).min(len);
        let bytes = self.slice_bytes(pos, end);
        let mut i = 1;
        while i < bytes.len() && (bytes[i] & 0xC0) == 0x80 {
            i += 1;
        }
        pos + i
    }

    /// Insert a typed character with Zed/VS Code-style auto-closing pairs and skip-over.
    pub fn insert_char_with_autoclose(&mut self, ch: char) {
        if self.read_only {
            return;
        }
        // Only apply smart auto-close on single cursor for clean undo/cursor placement
        if self.cursors.cursors.len() == 1 {
            let c = *self.cursors.primary();
            // 1. Wrap selection if typing an opening bracket or quote
            if let Some((s, e)) = c.selection() {
                if let Some(close) = closing_pair_for(ch) {
                    let selected = self.slice_string(s, e);
                    let wrapped = format!("{}{}{}", ch, selected, close);
                    self.apply_edits(vec![(s, e, wrapped)]);
                    let p = self.cursors.primary_mut();
                    p.anchor = Some(s + ch.len_utf8());
                    p.pos = s + ch.len_utf8() + selected.len();
                    return;
                }
            } else {
                let pos = c.pos;
                let total = self.byte_len();
                let next_char = if pos < total {
                    let ne = self.next_char_boundary(pos);
                    self.slice_string(pos, ne).chars().next()
                } else {
                    None
                };
                let prev_char = if pos > 0 {
                    let ps = self.prev_char_boundary(pos);
                    self.slice_string(ps, pos).chars().next()
                } else {
                    None
                };

                // 2. Skip over matching closing bracket or quote already right after cursor
                if is_closing_pair_char(ch) && next_char == Some(ch) {
                    let ne = self.next_char_boundary(pos);
                    self.cursors.primary_mut().move_to(ne, false);
                    return;
                }

                // 3. Auto-close opening bracket or quote
                if let Some(close) = closing_pair_for(ch) {
                    let is_quote = matches!(ch, '"' | '\'' | '`');
                    let prev_is_word = prev_char.map_or(false, |pc| pc.is_alphanumeric() || pc == '_');
                    let next_is_word = next_char.map_or(false, |nc| nc.is_alphanumeric() || nc == '_');
                    // For quotes: don't auto-close mid-word (e.g. don't, it's) or before a word
                    // For brackets: don't auto-close right before an identifier char
                    let should_close = if is_quote {
                        !prev_is_word && !next_is_word && prev_char != Some('\\')
                    } else {
                        !next_is_word
                    };
                    if should_close {
                        let pair = format!("{}{}", ch, close);
                        self.insert_text_at_cursors(&pair);
                        let target = pos + ch.len_utf8();
                        self.cursors.primary_mut().move_to(target, false);
                        return;
                    }
                }
            }
        }
        let mut s = [0u8; 4];
        self.insert_text_at_cursors(ch.encode_utf8(&mut s));
    }

    /// Returns true if cursor sits directly between an empty `{|}`, `(|)`, or `[|]` pair.
    pub fn is_between_empty_brackets(&mut self) -> bool {
        if self.cursors.cursors.len() != 1 {
            return false;
        }
        let c = *self.cursors.primary();
        if c.selection().is_some() || c.pos == 0 || c.pos >= self.byte_len() {
            return false;
        }
        let before = self.slice_bytes(c.pos - 1, c.pos);
        let after = self.slice_bytes(c.pos, c.pos + 1);
        matches!(
            (before.first().copied(), after.first().copied()),
            (Some(b'{'), Some(b'}')) | (Some(b'('), Some(b')')) | (Some(b'['), Some(b']'))
        )
    }

    /// Zed-style Ctrl+Backspace target: never jumps across multiple lines.
    /// - At col 0: deletes only the preceding newline (`\n` or `\r\n`).
    /// - On leading whitespace: deletes back to col 0 on the current line.
    /// - Otherwise: deletes trailing horizontal spaces + one word or punctuation run on this line.
    pub fn word_left_for_delete(&mut self, pos: usize) -> usize {
        if pos == 0 {
            return 0;
        }
        let line_start = self.line_start_at(pos);
        if pos == line_start {
            // At column 0: delete only the preceding newline
            if pos >= 2 && self.slice_bytes(pos - 2, pos) == b"\r\n" {
                return pos - 2;
            }
            return pos - 1;
        }
        let prefix = self.slice_bytes(line_start, pos);
        if prefix.iter().all(|&b| b == b' ' || b == b'\t') {
            return line_start;
        }
        let mut i = prefix.len();
        while i > 0 && matches!(prefix[i - 1], b' ' | b'\t') {
            i -= 1;
        }
        if i > 0 {
            if is_word_byte(prefix[i - 1]) {
                while i > 0 && is_word_byte(prefix[i - 1]) {
                    i -= 1;
                }
            } else {
                while i > 0
                    && !is_word_byte(prefix[i - 1])
                    && !matches!(prefix[i - 1], b' ' | b'\t')
                {
                    i -= 1;
                }
            }
        }
        line_start + i
    }

    pub fn word_left(&mut self, pos: usize) -> usize {
        if pos == 0 {
            return 0;
        }
        let start = pos.saturating_sub(256);
        let bytes = self.slice_bytes(start, pos);
        let mut i = bytes.len();
        while i > 0 && !is_word_byte(bytes[i - 1]) {
            i -= 1;
        }
        while i > 0 && is_word_byte(bytes[i - 1]) {
            i -= 1;
        }
        start + i
    }

    pub fn word_right(&mut self, pos: usize) -> usize {
        let len = self.byte_len();
        if pos >= len {
            return len;
        }
        let end = (pos + 256).min(len);
        let bytes = self.slice_bytes(pos, end);
        let mut i = 0;
        while i < bytes.len() && is_word_byte(bytes[i]) {
            i += 1;
        }
        while i < bytes.len() && !is_word_byte(bytes[i]) {
            i += 1;
        }
        pos + i
    }

    pub fn word_bounds_at(&mut self, pos: usize) -> Option<(usize, usize)> {
        let len = self.byte_len();
        if len == 0 {
            return None;
        }
        let p = pos.min(len);
        let win_start = p.saturating_sub(128);
        let win_end = (p + 128).min(len);
        let bytes = self.slice_bytes(win_start, win_end);
        let rel = p - win_start;
        let idx = if rel < bytes.len() && is_word_byte(bytes[rel]) {
            rel
        } else if rel > 0 && is_word_byte(bytes[rel - 1]) {
            rel - 1
        } else {
            return None;
        };
        let mut s = idx;
        while s > 0 && is_word_byte(bytes[s - 1]) {
            s -= 1;
        }
        let mut e = idx + 1;
        while e < bytes.len() && is_word_byte(bytes[e]) {
            e += 1;
        }
        Some((win_start + s, win_start + e))
    }

    pub fn select_next_occurrence(&mut self) -> bool {
        let primary = *self.cursors.primary();
        let Some((s, e)) = primary.selection() else {
            if let Some((ws, we)) = self.word_bounds_at(primary.pos) {
                let c = self.cursors.primary_mut();
                c.anchor = Some(ws);
                c.pos = we;
                return true;
            }
            return false;
        };
        let needle = self.slice_bytes(s, e);
        if needle.is_empty() {
            return false;
        }
        let search_from = self
            .cursors
            .cursors
            .iter()
            .map(|c| c.selection().map_or(c.pos, |(_, ce)| ce))
            .max()
            .unwrap_or(e);
        let total = self.byte_len();
        if total > 16 * 1024 * 1024 {
            let win_end = (search_from + 2 * 1024 * 1024).min(total);
            let hay = self.slice_bytes(search_from, win_end);
            if let Some(pos) = find_subslice(&hay, &needle) {
                let abs = search_from + pos;
                self.cursors
                    .add_cursor(Cursor::with_selection(abs, abs + needle.len()));
                return true;
            }
            return false;
        }

        let full = self.slice_bytes(0, total);
        if let Some(pos) = find_subslice(&full[search_from..], &needle) {
            let abs = search_from + pos;
            self.cursors
                .add_cursor(Cursor::with_selection(abs, abs + needle.len()));
            return true;
        }
        if let Some(pos) = find_subslice(&full[..s], &needle) {
            let already = self
                .cursors
                .cursors
                .iter()
                .any(|c| c.selection() == Some((pos, pos + needle.len())));
            if !already {
                self.cursors
                    .add_cursor(Cursor::with_selection(pos, pos + needle.len()));
                return true;
            }
        }
        false
    }
}

fn closing_pair_for(ch: char) -> Option<char> {
    match ch {
        '(' => Some(')'),
        '[' => Some(']'),
        '{' => Some('}'),
        '"' => Some('"'),
        '\'' => Some('\''),
        '`' => Some('`'),
        _ => None,
    }
}

fn is_closing_pair_char(ch: char) -> bool {
    matches!(ch, ')' | ']' | '}' | '"' | '\'' | '`')
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn count_newlines(bytes: &[u8]) -> usize {
    bytes.iter().filter(|&&b| b == b'\n').count()
}

fn piece_slice<'a>(
    originals: &'a [OriginalChunk],
    add_buf: &'a [u8],
    piece: &Piece,
    rel_start: usize,
    rel_end: usize,
) -> Option<&'a [u8]> {
    match piece.source {
        BufferSource::Add => {
            let base = piece.offset as usize;
            Some(&add_buf[base + rel_start..base + rel_end])
        }
        BufferSource::Original(idx) => match originals.get(idx)? {
            OriginalChunk::Loaded(data) => {
                let base = piece.offset as usize;
                Some(&data[base + rel_start..base + rel_end])
            }
            OriginalChunk::Unloaded { .. } => None,
        },
    }
}

fn count_piece_lfs(
    originals: &[OriginalChunk],
    add_buf: &[u8],
    piece: &Piece,
    rel_start: usize,
    rel_end: usize,
) -> Option<usize> {
    piece_slice(originals, add_buf, piece, rel_start, rel_end).map(count_newlines)
}

fn read_exact_or_eof(file: &mut File, buf: &mut [u8]) -> io::Result<usize> {
    let mut total = 0;
    while total < buf.len() {
        let n = file.read(&mut buf[total..])?;
        if n == 0 {
            break;
        }
        total += n;
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn piece_tree_insert_delete_undo_redo() {
        let mut buf = TextBuffer::from_string(1, "hello world\nsecond line".into());
        assert_eq!(buf.line_count(), 2);
        buf.cursors.primary_mut().pos = 5;
        buf.insert_text_at_cursors(" loom");
        assert_eq!(buf.full_text(), "hello loom world\nsecond line");
        assert!(buf.is_dirty());
        assert!(buf.undo());
        assert_eq!(buf.full_text(), "hello world\nsecond line");
        assert!(!buf.is_dirty());
        assert!(buf.redo());
        assert_eq!(buf.full_text(), "hello loom world\nsecond line");
    }

    #[test]
    fn select_current_line_and_extend() {
        let mut buf = TextBuffer::from_string(1, "first\nsecond\nthird".into());
        buf.cursors.primary_mut().move_to(2, false);
        buf.select_current_line();
        assert_eq!(buf.cursors.primary().selection(), Some((0, 6)));
        buf.select_current_line();
        assert_eq!(buf.cursors.primary().selection(), Some((0, 13)));
    }

    #[test]
    fn word_delete_backward_and_forward() {
        let mut buf = TextBuffer::from_string(1, "vector<int> alpha_beta".into());
        let end = buf.byte_len();
        buf.cursors.primary_mut().move_to(end, false);
        buf.delete_word_backward_at_cursors();
        assert_eq!(buf.full_text(), "vector<int> ");
        buf.delete_word_backward_at_cursors();
        assert_eq!(buf.full_text(), "vector<int");
        assert!(buf.undo());
        assert_eq!(buf.full_text(), "vector<int> ");
        buf.cursors.primary_mut().move_to(0, false);
        buf.delete_word_forward_at_cursors();
        assert_eq!(buf.full_text(), "int> ");
    }

    #[test]
    fn zed_ctrl_backspace_never_jumps_lines() {
        let mut buf = TextBuffer::from_string(1, "    foo();\n\n    ".into());
        let end = buf.byte_len();
        buf.cursors.primary_mut().move_to(end, false);
        // Deletes only leading spaces on current line, NOT jumping up to foo()
        buf.delete_word_backward_at_cursors();
        assert_eq!(buf.full_text(), "    foo();\n\n");
        // At col 0: deletes only a single newline
        buf.delete_word_backward_at_cursors();
        assert_eq!(buf.full_text(), "    foo();\n");
    }

    #[test]
    fn line_at_index_returns_none_past_eof_with_trailing_newline() {
        let mut buf = TextBuffer::from_string(1, "a\nb\n".into());
        assert_eq!(buf.line_count(), 3);
        assert!(buf.line_at_index(0).is_some());
        assert!(buf.line_at_index(1).is_some());
        assert!(buf.line_at_index(2).is_some());
        assert!(buf.line_at_index(3).is_none());
        assert!(buf.line_at_index(30).is_none());
    }

    #[test]
    fn autoclose_brackets_quotes_skipover_and_backspace() {
        let mut buf = TextBuffer::empty(1);
        buf.insert_char_with_autoclose('(');
        assert_eq!(buf.full_text(), "()");
        assert_eq!(buf.cursors.primary().pos, 1);
        // Skip over closing ')'
        buf.insert_char_with_autoclose(')');
        assert_eq!(buf.full_text(), "()");
        assert_eq!(buf.cursors.primary().pos, 2);
        // Backspace inside empty pair deletes both
        buf.insert_char_with_autoclose('"');
        assert_eq!(buf.full_text(), "()\"\"");
        assert_eq!(buf.cursors.primary().pos, 3);
        buf.backspace_at_cursors();
        assert_eq!(buf.full_text(), "()");
        // Don't auto-close apostrophe after word char
        let mut buf2 = TextBuffer::from_string(2, "don".into());
        buf2.cursors.primary_mut().move_to(3, false);
        buf2.insert_char_with_autoclose('\'');
        assert_eq!(buf2.full_text(), "don'");
    }

    #[test]
    fn multi_cursor_ctrl_d() {
        let mut buf = TextBuffer::from_string(1, "foo bar foo baz foo".into());
        buf.cursors.primary_mut().pos = 1;
        assert!(buf.select_next_occurrence());
        assert_eq!(buf.cursors.cursors.len(), 1);
        assert!(buf.select_next_occurrence());
        assert_eq!(buf.cursors.cursors.len(), 2);
        buf.insert_text_at_cursors("qux");
        assert_eq!(buf.full_text(), "qux bar qux baz foo");
    }

    #[test]
    fn lazy_large_file_paging_and_save() {
        let dir = std::env::temp_dir().join("loom_test_lazy");
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("big.txt");
        let content = "line1\nline2\nline3\n".repeat(100);
        fs::write(&path, &content).unwrap();

        let mut buf = TextBuffer::open_file(1, path.clone(), 64).unwrap();
        assert!(buf.is_large_file);
        assert_eq!(buf.slice_string(0, 5), "line1");
        buf.cursors.primary_mut().pos = 0;
        buf.insert_text_at_cursors("PREFIX:");
        let out_path = dir.join("big_saved.txt");
        buf.save_to(&out_path).unwrap();
        let saved = fs::read_to_string(&out_path).unwrap();
        assert!(saved.starts_with("PREFIX:line1\n"));
        assert_eq!(saved.len(), content.len() + 7);
        let _ = fs::remove_dir_all(&dir);
    }
}
