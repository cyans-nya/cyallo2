//! How the front end runs.
//!
//! Lowering, name resolution and the other tree passes recurse, so how deep
//! a tree they can take depends on the stack they run on. The two choices go
//! together: the parser keeps trees below a height limit, and the front end
//! gives its threads a stack that fits it. The defaults fit each other.
//!
//! WebAssembly has no threads to start, so there everything runs on the
//! caller's stack, whose size is set when the module is linked.

use std::fmt;
use std::io;

use cyallo_parser::{DEFAULT_MAX_HEIGHT, ParseOptions};

/// Bytes in a mebibyte.
const MIB: usize = 1024 * 1024;

/// The stack of a front-end thread when nothing else is asked for.
pub const DEFAULT_STACK_SIZE: usize = 8 * MIB;

/// Choices a caller of the front end can make.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    /// Bytes of stack for each thread the front end runs on. A stack much
    /// smaller than the default can overflow on a tall tree. Ignored on
    /// WebAssembly.
    pub stack_size: usize,
    /// The tallest tree the parser builds
    /// ([`ParseOptions::max_tree_height`]). Raising it far above the default
    /// needs a bigger stack too.
    pub max_tree_height: u32,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            stack_size: DEFAULT_STACK_SIZE,
            max_tree_height: DEFAULT_MAX_HEIGHT,
        }
    }
}

impl Options {
    /// What of these options the parser takes.
    pub fn parse_options(self) -> ParseOptions {
        ParseOptions {
            max_tree_height: self.max_tree_height,
        }
    }

    /// False where `std` cannot start threads.
    pub(crate) const HAS_THREADS: bool = !cfg!(target_family = "wasm");

    /// A thread with the stack these options ask for, not started yet.
    pub(crate) fn thread(self) -> std::thread::Builder {
        std::thread::Builder::new().stack_size(self.stack_size)
    }

    /// Runs `work` on a thread with the stack these options ask for, and
    /// waits for it. A panic in `work` is carried on to the caller.
    pub fn run<T: Send>(self, work: impl FnOnce() -> T + Send) -> Result<T, ThreadError> {
        if !Self::HAS_THREADS {
            return Ok(work());
        }
        std::thread::scope(|scope| {
            let thread = self
                .thread()
                .spawn_scoped(scope, work)
                .map_err(|error| ThreadError::new(self, &error))?;
            match thread.join() {
                Ok(value) => Ok(value),
                Err(payload) => std::panic::resume_unwind(payload),
            }
        })
    }
}

/// A thread of the asked-for size could not be started, for example because
/// there is not that much memory.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThreadError {
    /// The stack size asked for, in bytes.
    pub stack_size: usize,
    /// What the system reported.
    pub kind: io::ErrorKind,
}

impl ThreadError {
    pub(crate) fn new(options: Options, error: &io::Error) -> Self {
        Self {
            stack_size: options.stack_size,
            kind: error.kind(),
        }
    }
}

impl fmt::Display for ThreadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "cannot start a thread with a {}-byte stack: {}",
            self.stack_size, self.kind
        )
    }
}

impl std::error::Error for ThreadError {}
