use unicode_width::UnicodeWidthChar;

#[derive(Debug, Clone)]
pub struct WrappedSegment {
    /// Byte offset relative to the start of the logical line.
    pub byte_start: usize,
    pub byte_end: usize,
    pub _text: String,
}

/// Split a single logical line into wrapped visual segments of at most `max_cols` terminal cells.
pub fn wrap_line(line: &str, max_cols: usize, tab_size: usize) -> Vec<WrappedSegment> {
    let max_cols = max_cols.max(1);
    if line.is_empty() {
        return vec![WrappedSegment {
            byte_start: 0,
            byte_end: 0,
            _text: String::new(),
        }];
    }

    let mut segments = Vec::new();
    let mut seg_start = 0usize;
    let mut col = 0usize;
    let mut buf = String::new();

    for (idx, ch) in line.char_indices() {
        let w = if ch == '\t' {
            let rem = tab_size - (col % tab_size.max(1));
            rem.max(1)
        } else {
            ch.width().unwrap_or(1)
        };

        if col + w > max_cols && col > 0 {
            segments.push(WrappedSegment {
                byte_start: seg_start,
                byte_end: idx,
                _text: std::mem::take(&mut buf),
            });
            seg_start = idx;
            col = 0;
        }

        if ch == '\t' {
            for _ in 0..w {
                buf.push(' ');
            }
        } else {
            buf.push(ch);
        }
        col += w;
    }

    segments.push(WrappedSegment {
        byte_start: seg_start,
        byte_end: line.len(),
        _text: buf,
    });
    segments
}

/// Compute visual column of a byte offset within a logical line.
pub fn byte_col_to_visual_col(line: &str, byte_col: usize, tab_size: usize) -> usize {
    let clamped = byte_col.min(line.len());
    let mut col = 0usize;
    for (idx, ch) in line.char_indices() {
        if idx >= clamped {
            break;
        }
        if ch == '\t' {
            col += tab_size - (col % tab_size.max(1));
        } else {
            col += ch.width().unwrap_or(1);
        }
    }
    col
}

/// Convert a visual column within a logical line to the nearest valid UTF-8 byte offset.
pub fn visual_col_to_byte_col(line: &str, target_col: usize, tab_size: usize) -> usize {
    let mut col = 0usize;
    for (idx, ch) in line.char_indices() {
        let w = if ch == '\t' {
            tab_size - (col % tab_size.max(1))
        } else {
            ch.width().unwrap_or(1)
        };
        if col + w > target_col {
            return idx;
        }
        col += w;
    }
    line.len()
}
