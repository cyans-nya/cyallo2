//! Where the optional MIR optimization pass goes. It has no rewrite yet,
//! and nothing calls it.
//!
//! What the builder can get right the first time belongs there, not here: a
//! copy-propagation pass written for this slot found too little after the
//! builder was fixed to be worth its risk.
//!
//! The rules for what is added:
//!
//! - It is off unless asked for.
//! - It runs on a program that has passed every check, so what is reported
//!   never depends on it, and never on code run while checking.
//! - It may remove or reorder code only where the program behaves the same:
//!   the same output and result, the same traps in the same order against
//!   its effects, and the same destructors in the same order.
//! - Lowering and any later tier must read the same optimized bodies, as
//!   their maps back to MIR are into those.

use crate::Mir;
use crate::mir::Body;
use crate::mir::MirAlloc;

/// One rewrite of a body, keeping to the rules above.
pub trait MirPass<A: MirAlloc> {
    /// Rewrites `body`; true if it changed it.
    fn run(&self, body: &mut Body<A>) -> bool;
}

/// The passes [`optimize`] runs, in order. None yet.
pub fn passes<'a, A: MirAlloc + 'a>() -> &'a [&'a dyn MirPass<A>] {
    &[]
}

/// Runs [`passes`] on every body of `mir`, which [`crate::build`] gave.
pub fn optimize<A: MirAlloc>(mir: &mut Mir<A>) {
    for body in &mut mir.bodies {
        let mut changed = false;
        for pass in passes() {
            changed |= pass.run(body);
        }
        if changed {
            // What lowering asks of a body must match its new code.
            crate::summarize(body);
        }
    }
}
