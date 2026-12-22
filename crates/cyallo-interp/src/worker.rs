//! The thread the baseline JIT translates on, so that a run goes on
//! interpreting meanwhile.
//!
//! It only translates. The VM's thread asks for a function, installs what
//! comes back and traces it: native code and the table it calls through are
//! touched by that thread alone.
//!
//! The thread has its own copy of the module and is never joined. A panic in
//! it prints to stderr, which a command holds for as long as it runs, so
//! joining a thread that panicked would hang the command.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;
use std::time::Instant;

use cyallo_bytecode::decode::instructions;
use cyallo_bytecode::{Module, Op};
use cyallo_winch::translate::{Code, CompileError, Compiler, Options};

/// The most bytes of bytecode a function may have to be translated before
/// it has run long, because translated code calls it.
const SMALL: usize = 512;

/// The most functions one request translates ahead.
const AHEAD: usize = 32;

/// What the thread sends back.
pub(crate) enum Message {
    /// A function, translated or refused.
    Built {
        function: u32,
        /// The function whose call of it had it translated unasked.
        ahead_of: Option<u32>,
        code: Result<Code, CompileError>,
        micros: u128,
    },
    /// Everything one request leads to has been sent.
    Done,
}

/// The thread, from the VM's side. Dropping it stops the thread once it has
/// finished the function it is translating.
pub(crate) struct Worker {
    pub(crate) requests: Sender<u32>,
    pub(crate) results: Receiver<Message>,
}

impl Worker {
    /// Starts a thread translating functions of `module`, which the caller
    /// has verified.
    pub(crate) fn start(module: Arc<Module>, options: Options) -> std::io::Result<Self> {
        let (requests, wanted) = channel();
        let (built, results) = channel();
        thread::Builder::new()
            .name("cyallo-jit".to_owned())
            .spawn(move || work(&module, options, &wanted, &built))?;
        Ok(Self { requests, results })
    }
}

/// Translates what is `wanted` until the VM is gone.
fn work(module: &Module, options: Options, wanted: &Receiver<u32>, built: &Sender<Message>) {
    // A module that doesn't verify has no compiler; the VM sees the
    // channel close and goes on interpreting.
    let Ok(mut compiler) = Compiler::new(module, options) else {
        return;
    };
    let mut asked = vec![false; module.functions.len()];
    // The functions whose callees are still to be looked at.
    let mut pending = Vec::new();
    for function in wanted {
        if translate(module, &mut compiler, &mut asked, built, function, None).is_none() {
            return;
        }
        // The small functions it calls, and those they call: they are
        // likely to run, and a call to one stays native only once it is
        // translated.
        pending.clear();
        pending.push(function);
        let (mut next, mut ahead) = (0, 0);
        while let Some(&caller) = pending.get(next) {
            next += 1;
            // Verified code decodes, and its calls name functions.
            let code = &module.functions[caller as usize].code;
            for insn in instructions(code).flatten() {
                if insn.op != Op::BrCall {
                    continue;
                }
                let callee = insn.operand(0) as u32;
                let small = module.functions[callee as usize].code.len() <= SMALL;
                if ahead == AHEAD || !small || asked[callee as usize] {
                    continue;
                }
                ahead += 1;
                let from = Some(caller);
                if translate(module, &mut compiler, &mut asked, built, callee, from).is_none() {
                    return;
                }
                pending.push(callee);
            }
        }
        if built.send(Message::Done).is_err() {
            return;
        }
    }
}

/// Translates `function`, once, and sends it; `None` if the VM is gone.
fn translate(
    module: &Module,
    compiler: &mut Compiler<'_>,
    asked: &mut [bool],
    built: &Sender<Message>,
    function: u32,
    ahead_of: Option<u32>,
) -> Option<()> {
    let seen = asked.get_mut(function as usize)?;
    if std::mem::replace(seen, true) || function as usize >= module.functions.len() {
        return Some(());
    }
    let started = Instant::now();
    let code = compiler.compile(function);
    built
        .send(Message::Built {
            function,
            ahead_of,
            code,
            micros: started.elapsed().as_micros(),
        })
        .ok()
}
