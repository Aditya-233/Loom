use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BufferSource {
    /// Original file bytes (either loaded into `original_chunks` or lazily unloaded on disk).
    Original(usize),
    /// Append-only add buffer holding inserted text.
    Add,
}

#[derive(Debug, Clone)]
pub struct Piece {
    pub source: BufferSource,
    /// Byte offset inside the chunk or add buffer (or file offset if unloaded).
    pub offset: u64,
    pub len: usize,
    /// Exact number of `\n` bytes if known, or `None` for unloaded large-file pieces.
    pub line_feeds: Option<usize>,
}

#[derive(Debug, Clone)]
pub enum Node {
    Leaf(Piece),
    Internal {
        left_bytes: usize,
        _left_lfs: Option<usize>,
        total_bytes: usize,
        total_lfs: Option<usize>,
        depth: u16,
        leaf_count: usize,
        left: Arc<Node>,
        right: Arc<Node>,
    },
}

impl Node {
    pub fn leaf(piece: Piece) -> Arc<Self> {
        Arc::new(Node::Leaf(piece))
    }

    pub fn branch(left: Arc<Node>, right: Arc<Node>) -> Arc<Self> {
        let left_bytes = left.byte_len();
        let right_bytes = right.byte_len();
        let left_lfs = left.lf_count();
        let right_lfs = right.lf_count();
        let total_lfs = match (left_lfs, right_lfs) {
            (Some(a), Some(b)) => Some(a + b),
            _ => None,
        };
        let depth = 1 + left.depth().max(right.depth());
        let leaf_count = left.leaf_count() + right.leaf_count();
        Arc::new(Node::Internal {
            left_bytes,
            _left_lfs: left_lfs,
            total_bytes: left_bytes + right_bytes,
            total_lfs,
            depth,
            leaf_count,
            left,
            right,
        })
    }

    pub fn byte_len(&self) -> usize {
        match self {
            Node::Leaf(p) => p.len,
            Node::Internal { total_bytes, .. } => *total_bytes,
        }
    }

    pub fn lf_count(&self) -> Option<usize> {
        match self {
            Node::Leaf(p) => p.line_feeds,
            Node::Internal { total_lfs, .. } => *total_lfs,
        }
    }

    pub fn depth(&self) -> u16 {
        match self {
            Node::Leaf(_) => 1,
            Node::Internal { depth, .. } => *depth,
        }
    }

    pub fn leaf_count(&self) -> usize {
        match self {
            Node::Leaf(_) => 1,
            Node::Internal { leaf_count, .. } => *leaf_count,
        }
    }

    pub fn collect_pieces(&self, out: &mut Vec<Piece>) {
        match self {
            Node::Leaf(p) => {
                if p.len > 0 {
                    out.push(p.clone());
                }
            }
            Node::Internal { left, right, .. } => {
                left.collect_pieces(out);
                right.collect_pieces(out);
            }
        }
    }
}

/// Persistent (O(1) clone) binary piece tree with depth-threshold rebalancing.
#[derive(Debug, Clone)]
pub struct PieceTree {
    pub root: Option<Arc<Node>>,
}

impl Default for PieceTree {
    fn default() -> Self {
        Self::empty()
    }
}

impl PieceTree {
    pub fn empty() -> Self {
        Self { root: None }
    }

    pub fn from_piece(piece: Piece) -> Self {
        if piece.len == 0 {
            Self::empty()
        } else {
            Self {
                root: Some(Node::leaf(piece)),
            }
        }
    }

    #[allow(dead_code)]
    pub fn from_pieces(pieces: Vec<Piece>) -> Self {
        let non_empty: Vec<Piece> = pieces.into_iter().filter(|p| p.len > 0).collect();
        if non_empty.is_empty() {
            return Self::empty();
        }
        Self {
            root: Some(build_balanced(&non_empty)),
        }
    }

    pub fn byte_len(&self) -> usize {
        self.root.as_ref().map_or(0, |n| n.byte_len())
    }

    pub fn lf_count(&self) -> Option<usize> {
        match &self.root {
            None => Some(0),
            Some(n) => n.lf_count(),
        }
    }

    pub fn pieces(&self) -> Vec<Piece> {
        let mut out = Vec::new();
        if let Some(root) = &self.root {
            root.collect_pieces(&mut out);
        }
        out
    }

    /// Split a tree at `byte_pos` into `(left, right)`.
    pub fn split_at<F>(&self, byte_pos: usize, count_lfs: &F) -> (PieceTree, PieceTree)
    where
        F: Fn(&Piece, usize, usize) -> Option<usize>,
    {
        let total = self.byte_len();
        if byte_pos == 0 {
            return (PieceTree::empty(), self.clone());
        }
        if byte_pos >= total {
            return (self.clone(), PieceTree::empty());
        }
        let Some(root) = &self.root else {
            return (PieceTree::empty(), PieceTree::empty());
        };
        let (l, r) = split_node(root, byte_pos, count_lfs);
        (PieceTree { root: l }, PieceTree { root: r })
    }

    pub fn concat(left: PieceTree, right: PieceTree) -> PieceTree {
        let root = match (left.root, right.root) {
            (None, r) => r,
            (l, None) => l,
            (Some(l), Some(r)) => Some(Node::branch(l, r)),
        };
        let mut tree = PieceTree { root };
        tree.maybe_rebalance();
        tree
    }

    pub fn insert_piece<F>(&mut self, byte_pos: usize, piece: Piece, count_lfs: &F)
    where
        F: Fn(&Piece, usize, usize) -> Option<usize>,
    {
        if piece.len == 0 {
            return;
        }
        let (left, right) = self.split_at(byte_pos, count_lfs);
        let mid = PieceTree::from_piece(piece);
        *self = PieceTree::concat(PieceTree::concat(left, mid), right);
    }

    pub fn delete_range<F>(&mut self, start: usize, end: usize, count_lfs: &F)
    where
        F: Fn(&Piece, usize, usize) -> Option<usize>,
    {
        if start >= end || start >= self.byte_len() {
            return;
        }
        let end = end.min(self.byte_len());
        let (left, rest) = self.split_at(start, count_lfs);
        let (_, right) = rest.split_at(end - start, count_lfs);
        *self = PieceTree::concat(left, right);
    }

    pub fn replace_range<F>(&mut self, start: usize, end: usize, replacement: Piece, count_lfs: &F)
    where
        F: Fn(&Piece, usize, usize) -> Option<usize>,
    {
        let end = end.min(self.byte_len());
        let (left, rest) = self.split_at(start, count_lfs);
        let (_, right) = rest.split_at(end.saturating_sub(start), count_lfs);
        let mid = PieceTree::from_piece(replacement);
        *self = PieceTree::concat(PieceTree::concat(left, mid), right);
    }

    fn maybe_rebalance(&mut self) {
        let Some(root) = &self.root else {
            return;
        };
        let leaves = root.leaf_count();
        if leaves <= 8 {
            return;
        }
        let ideal = (usize::BITS - leaves.leading_zeros()) as u16;
        if root.depth() > (ideal * 2).max(16) {
            let pieces = self.pieces();
            self.root = Some(build_balanced(&pieces));
        }
    }
}

fn build_balanced(pieces: &[Piece]) -> Arc<Node> {
    if pieces.len() == 1 {
        return Node::leaf(pieces[0].clone());
    }
    let mid = pieces.len() / 2;
    let left = build_balanced(&pieces[..mid]);
    let right = build_balanced(&pieces[mid..]);
    Node::branch(left, right)
}

fn split_node<F>(
    node: &Arc<Node>,
    pos: usize,
    count_lfs: &F,
) -> (Option<Arc<Node>>, Option<Arc<Node>>)
where
    F: Fn(&Piece, usize, usize) -> Option<usize>,
{
    if pos == 0 {
        return (None, Some(Arc::clone(node)));
    }
    if pos >= node.byte_len() {
        return (Some(Arc::clone(node)), None);
    }
    match node.as_ref() {
        Node::Leaf(p) => {
            let left_len = pos;
            let right_len = p.len - pos;
            let left_lfs = count_lfs(p, 0, left_len);
            let right_lfs = match (p.line_feeds, left_lfs) {
                (Some(tot), Some(l)) => Some(tot.saturating_sub(l)),
                _ => count_lfs(p, left_len, p.len),
            };
            let lp = Piece {
                source: p.source,
                offset: p.offset,
                len: left_len,
                line_feeds: left_lfs,
            };
            let rp = Piece {
                source: p.source,
                offset: p.offset + left_len as u64,
                len: right_len,
                line_feeds: right_lfs,
            };
            (Some(Node::leaf(lp)), Some(Node::leaf(rp)))
        }
        Node::Internal {
            left_bytes,
            left,
            right,
            ..
        } => {
            if pos == *left_bytes {
                (Some(Arc::clone(left)), Some(Arc::clone(right)))
            } else if pos < *left_bytes {
                let (ll, lr) = split_node(left, pos, count_lfs);
                let new_right = match lr {
                    Some(lr_node) => Some(Node::branch(lr_node, Arc::clone(right))),
                    None => Some(Arc::clone(right)),
                };
                (ll, new_right)
            } else {
                let (rl, rr) = split_node(right, pos - *left_bytes, count_lfs);
                let new_left = match rl {
                    Some(rl_node) => Some(Node::branch(Arc::clone(left), rl_node)),
                    None => Some(Arc::clone(left)),
                };
                (new_left, rr)
            }
        }
    }
}
