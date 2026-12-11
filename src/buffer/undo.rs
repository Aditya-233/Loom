use super::cursor::Cursor;

#[derive(Debug, Clone)]
pub enum EditOp {
    Insert { pos: usize, text: Vec<u8> },
    Delete { pos: usize, text: Vec<u8> },
}

#[derive(Debug, Clone)]
pub struct UndoEntry {
    pub ops: Vec<EditOp>,
    pub cursors_before: Vec<Cursor>,
    pub cursors_after: Vec<Cursor>,
}

#[derive(Debug, Default, Clone)]
pub struct UndoStack {
    entries: Vec<UndoEntry>,
    cursor: usize,
    saved_cursor: Option<usize>,
}

impl UndoStack {
    pub fn new() -> Self {
        Self {
            entries: Vec::new(),
            cursor: 0,
            saved_cursor: Some(0),
        }
    }

    pub fn push(&mut self, entry: UndoEntry) {
        if self.cursor < self.entries.len() {
            self.entries.truncate(self.cursor);
            if let Some(saved) = self.saved_cursor {
                if saved > self.cursor {
                    self.saved_cursor = None;
                }
            }
        }
        self.entries.push(entry);
        self.cursor += 1;
    }

    pub fn undo(&mut self) -> Option<&UndoEntry> {
        if self.cursor == 0 {
            return None;
        }
        self.cursor -= 1;
        self.entries.get(self.cursor)
    }

    pub fn redo(&mut self) -> Option<&UndoEntry> {
        if self.cursor >= self.entries.len() {
            return None;
        }
        let entry = self.entries.get(self.cursor);
        self.cursor += 1;
        entry
    }

    pub fn mark_saved(&mut self) {
        self.saved_cursor = Some(self.cursor);
    }

    pub fn is_dirty(&self) -> bool {
        self.saved_cursor != Some(self.cursor)
    }
}
