#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    pub pos: usize,
    pub anchor: Option<usize>,
    pub sticky_col: Option<usize>,
}

impl Cursor {
    pub fn new(pos: usize) -> Self {
        Self {
            pos,
            anchor: None,
            sticky_col: None,
        }
    }

    pub fn with_selection(anchor: usize, pos: usize) -> Self {
        Self {
            pos,
            anchor: if anchor == pos { None } else { Some(anchor) },
            sticky_col: None,
        }
    }

    pub fn selection(&self) -> Option<(usize, usize)> {
        self.anchor.and_then(|a| {
            if a == self.pos {
                None
            } else if a < self.pos {
                Some((a, self.pos))
            } else {
                Some((self.pos, a))
            }
        })
    }

    pub fn clear_selection(&mut self) {
        self.anchor = None;
    }

    pub fn move_to(&mut self, new_pos: usize, extend: bool) {
        if extend {
            if self.anchor.is_none() {
                self.anchor = Some(self.pos);
            }
            self.pos = new_pos;
            if self.anchor == Some(self.pos) {
                self.anchor = None;
            }
        } else {
            self.pos = new_pos;
            self.anchor = None;
        }
    }
}

#[derive(Debug, Clone)]
pub struct CursorSet {
    pub cursors: Vec<Cursor>,
    pub primary: usize,
}

impl Default for CursorSet {
    fn default() -> Self {
        Self::new()
    }
}

impl CursorSet {
    pub fn new() -> Self {
        Self {
            cursors: vec![Cursor::new(0)],
            primary: 0,
        }
    }

    pub fn primary(&self) -> &Cursor {
        &self.cursors[self.primary.min(self.cursors.len().saturating_sub(1))]
    }

    pub fn primary_mut(&mut self) -> &mut Cursor {
        let idx = self.primary.min(self.cursors.len().saturating_sub(1));
        self.primary = idx;
        &mut self.cursors[idx]
    }

    pub fn collapse_to_primary(&mut self) {
        let p = *self.primary();
        self.cursors.clear();
        self.cursors.push(p);
        self.primary = 0;
    }

    pub fn add_cursor(&mut self, cursor: Cursor) {
        self.cursors.push(cursor);
        self.primary = self.cursors.len() - 1;
        self.normalize();
    }

    pub fn normalize(&mut self) {
        if self.cursors.is_empty() {
            self.cursors.push(Cursor::new(0));
            self.primary = 0;
            return;
        }
        let primary_pos = self.primary().pos;
        self.cursors.sort_by_key(|c| {
            let start = c.selection().map_or(c.pos, |(s, _)| s);
            (start, c.pos)
        });

        let mut merged: Vec<Cursor> = Vec::with_capacity(self.cursors.len());
        for c in self.cursors.drain(..) {
            if let Some(last) = merged.last_mut() {
                let (ls, le) = last.selection().unwrap_or((last.pos, last.pos));
                let (cs, ce) = c.selection().unwrap_or((c.pos, c.pos));
                let overlaps = if last.selection().is_some() || c.selection().is_some() {
                    cs < le || (cs == ls && ce == le)
                } else {
                    cs == ls
                };
                if overlaps {
                    let ns = ls.min(cs);
                    let ne = le.max(ce);
                    if ns == ne {
                        last.pos = ns;
                        last.anchor = None;
                    } else {
                        last.anchor = Some(ns);
                        last.pos = ne;
                    }
                    continue;
                }
            }
            merged.push(c);
        }
        self.cursors = merged;
        self.primary = self
            .cursors
            .iter()
            .position(|c| c.pos == primary_pos)
            .unwrap_or(self.cursors.len().saturating_sub(1));
    }

    pub fn clamp(&mut self, max_len: usize) {
        for c in &mut self.cursors {
            c.pos = c.pos.min(max_len);
            if let Some(a) = c.anchor {
                c.anchor = Some(a.min(max_len));
                if c.anchor == Some(c.pos) {
                    c.anchor = None;
                }
            }
        }
        self.normalize();
    }
}
