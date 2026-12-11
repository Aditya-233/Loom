use ratatui::layout::Rect;

pub type PaneId = usize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitDir {
    Horizontal, // side-by-side (left | right)
    Vertical,   // stacked (top / bottom)
}

#[derive(Debug, Clone)]
pub struct Pane {
    pub id: PaneId,
    pub buffer_id: usize,
    pub scroll_line: usize,
    pub scroll_col: usize,
    pub follow_cursor: bool,
}

impl Pane {
    pub fn new(id: PaneId, buffer_id: usize) -> Self {
        Self {
            id,
            buffer_id,
            scroll_line: 0,
            scroll_col: 0,
            follow_cursor: true,
        }
    }
}

#[derive(Debug, Clone)]
pub enum SplitNode {
    Leaf(Pane),
    Split {
        dir: SplitDir,
        ratio: f32, // 0.1..0.9
        first: Box<SplitNode>,
        second: Box<SplitNode>,
    },
}

impl SplitNode {
    pub fn leaf(id: PaneId, buffer_id: usize) -> Self {
        Self::Leaf(Pane::new(id, buffer_id))
    }

    pub fn find_pane(&self, id: PaneId) -> Option<&Pane> {
        match self {
            Self::Leaf(p) if p.id == id => Some(p),
            Self::Leaf(_) => None,
            Self::Split { first, second, .. } => {
                first.find_pane(id).or_else(|| second.find_pane(id))
            }
        }
    }

    pub fn find_pane_mut(&mut self, id: PaneId) -> Option<&mut Pane> {
        match self {
            Self::Leaf(p) if p.id == id => Some(p),
            Self::Leaf(_) => None,
            Self::Split { first, second, .. } => {
                first.find_pane_mut(id).or_else(|| second.find_pane_mut(id))
            }
        }
    }

    pub fn pane_ids(&self, out: &mut Vec<PaneId>) {
        match self {
            Self::Leaf(p) => out.push(p.id),
            Self::Split { first, second, .. } => {
                first.pane_ids(out);
                second.pane_ids(out);
            }
        }
    }

    pub fn split_pane(&mut self, target_id: PaneId, new_id: PaneId, dir: SplitDir) -> bool {
        match self {
            Self::Leaf(p) if p.id == target_id => {
                let first = Box::new(Self::Leaf(p.clone()));
                let second = Box::new(Self::Leaf(Pane::new(new_id, p.buffer_id)));
                *self = Self::Split {
                    dir,
                    ratio: 0.5,
                    first,
                    second,
                };
                true
            }
            Self::Leaf(_) => false,
            Self::Split { first, second, .. } => {
                first.split_pane(target_id, new_id, dir)
                    || second.split_pane(target_id, new_id, dir)
            }
        }
    }

    /// Close `target_id` if more than one pane exists. Returns the replacement node if this node collapsed.
    pub fn close_pane(&mut self, target_id: PaneId) -> bool {
        match self {
            Self::Leaf(_) => false,
            Self::Split { first, second, .. } => {
                if matches!(first.as_ref(), Self::Leaf(p) if p.id == target_id) {
                    *self = second.as_ref().clone();
                    return true;
                }
                if matches!(second.as_ref(), Self::Leaf(p) if p.id == target_id) {
                    *self = first.as_ref().clone();
                    return true;
                }
                first.close_pane(target_id) || second.close_pane(target_id)
            }
        }
    }

    /// Compute `(PaneId, Rect)` for every visible leaf pane.
    pub fn layout(&self, area: Rect, out: &mut Vec<(PaneId, Rect)>) {
        match self {
            Self::Leaf(p) => out.push((p.id, area)),
            Self::Split {
                dir,
                ratio,
                first,
                second,
            } => match dir {
                SplitDir::Horizontal => {
                    let left_w = ((area.width as f32) * ratio).round() as u16;
                    let left_w = left_w.clamp(4, area.width.saturating_sub(4).max(4));
                    let right_w = area.width.saturating_sub(left_w);
                    let r1 = Rect::new(area.x, area.y, left_w, area.height);
                    let r2 = Rect::new(area.x + left_w, area.y, right_w, area.height);
                    first.layout(r1, out);
                    second.layout(r2, out);
                }
                SplitDir::Vertical => {
                    let top_h = ((area.height as f32) * ratio).round() as u16;
                    let top_h = top_h.clamp(3, area.height.saturating_sub(3).max(3));
                    let bot_h = area.height.saturating_sub(top_h);
                    let r1 = Rect::new(area.x, area.y, area.width, top_h);
                    let r2 = Rect::new(area.x, area.y + top_h, area.width, bot_h);
                    first.layout(r1, out);
                    second.layout(r2, out);
                }
            },
        }
    }
}
