//! How tall the tree is allowed to grow.
//!
//! Every pass after the parser walks the tree by recursion, so a tall tree
//! can overflow its stack. Nesting is already limited while parsing, but
//! chains built by a loop (`a.b().c()`, `x????`, `a as T as U`) make the
//! tree taller without nesting the parser. So the height is measured as the
//! nodes are built.

use cyallo_lexer::Span;

/// The most nodes on any path from a node of the tree down to a leaf, when
/// [`ParseOptions`](crate::ParseOptions) asks for nothing else.
///
/// *Assumed:* chosen to leave room on the front end's default 8 MiB stack,
/// where a debug build survived about 2,500 levels.
pub const DEFAULT_MAX_HEIGHT: u32 = 1024;

/// The heights of the nodes while they are built.
///
/// A node is built after its children, so the built nodes without a parent
/// that start at or after a new node's start are its children.
#[derive(Clone, Debug)]
pub(crate) struct Heights {
    /// The tallest a node may be.
    max: u32,
    /// Built nodes without a parent yet, in order of building: where each
    /// starts and how tall it is.
    open: Vec<(u32, u32)>,
    /// The first node that would have been over the limit.
    too_tall: Option<Span>,
}

impl Default for Heights {
    fn default() -> Self {
        Self {
            max: DEFAULT_MAX_HEIGHT,
            open: Vec::new(),
            too_tall: None,
        }
    }
}

impl Heights {
    /// Sets the tallest a node may be, before any node is built. A leaf is
    /// one level, so a limit below 1 acts as 1.
    pub(crate) fn limit(&mut self, max: u32) {
        self.max = max.max(1);
    }

    /// Records a node over `span`. Returns `false` if it would be taller
    /// than the limit: the caller then builds an `Error` node without
    /// children in its place, so the tree never exceeds the limit.
    pub(crate) fn add(&mut self, span: Span) -> bool {
        let mut height = 1;
        while let Some(&(start, child)) = self.open.last() {
            if start < span.start {
                break;
            }
            height = height.max(child + 1);
            self.open.pop();
        }
        let fits = height <= self.max;
        if !fits {
            self.too_tall.get_or_insert(span);
            height = 1;
        }
        self.open.push((span.start, height));
        fits
    }

    /// Where the tree first grew too tall, if it did. Asked once, at the
    /// end of the parse, which also frees what was only needed while
    /// building.
    pub(crate) fn finish(&mut self) -> Option<Span> {
        self.open = Vec::new();
        self.too_tall.take()
    }
}
