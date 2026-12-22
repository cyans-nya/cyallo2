use crate::{
    Result,
    abi::ABI,
    isa::{Builder, TargetIsa},
    regalloc::RegAlloc,
};
use cranelift_codegen::settings::{self, Flags};
use cranelift_codegen::{MachBufferFinalized, isa::aarch64::settings as aarch64_settings};
use cranelift_codegen::{MachTextSectionBuilder, TextSectionBuilder};
use target_lexicon::Triple;

mod abi;
mod address;
mod asm;
mod masm;
mod regs;

/// Create an ISA from the given triple.
pub(crate) fn isa_builder(triple: Triple) -> Builder {
    Builder::new(
        triple,
        aarch64_settings::builder(),
        |triple, shared_flags, settings| {
            let isa_flags = aarch64_settings::Flags::new(&shared_flags, settings);
            let isa = Aarch64::new(triple, shared_flags, isa_flags);
            Ok(Box::new(isa))
        },
    )
}

/// Aarch64 ISA.
pub(crate) struct Aarch64 {
    /// The target triple.
    triple: Triple,
    /// ISA specific flags.
    isa_flags: aarch64_settings::Flags,
    /// Shared flags.
    shared_flags: Flags,
}

impl Aarch64 {
    /// Create an Aarch64 ISA.
    pub fn new(triple: Triple, shared_flags: Flags, isa_flags: aarch64_settings::Flags) -> Self {
        Self {
            isa_flags,
            shared_flags,
            triple,
        }
    }
}

impl TargetIsa for Aarch64 {
    fn name(&self) -> &'static str {
        "aarch64"
    }

    fn triple(&self) -> &Triple {
        &self.triple
    }

    fn flags(&self) -> &settings::Flags {
        &self.shared_flags
    }

    fn isa_flags(&self) -> Vec<settings::Value> {
        self.isa_flags.iter().collect()
    }

    fn is_branch_protection_enabled(&self) -> bool {
        self.isa_flags.use_bti()
    }

    fn text_section_builder(&self, num_funcs: usize) -> Box<dyn TextSectionBuilder> {
        Box::new(MachTextSectionBuilder::<
            cranelift_codegen::isa::aarch64::inst::Inst,
        >::new(num_funcs))
    }

    fn function_alignment(&self) -> u32 {
        // See `cranelift_codegen::isa::TargetIsa::function_alignment`.
        32
    }

    fn emit_unwind_info(
        &self,
        _result: &MachBufferFinalized,
        _kind: cranelift_codegen::isa::unwind::UnwindInfoKind,
    ) -> Result<Option<cranelift_codegen::isa::unwind::UnwindInfo>> {
        // TODO: should fill this in with an actual implementation
        Ok(None)
    }

    fn page_size_align_log2(&self) -> u8 {
        use target_lexicon::*;
        match self.triple().operating_system {
            OperatingSystem::MacOSX { .. }
            | OperatingSystem::Darwin(_)
            | OperatingSystem::IOS(_)
            | OperatingSystem::TvOS(_) => {
                debug_assert_eq!(1 << 14, 0x4000);
                14
            }
            _ => {
                debug_assert_eq!(1 << 16, 0x10000);
                16
            }
        }
    }
}

/// What a Cyallo function is translated with on this target, with the
/// baseline CPU features: `translate` uses no instruction beyond them.
pub(crate) fn translation_host(
    vmoffsets: &wasmtime_environ::VMOffsets<u8>,
) -> Result<crate::translate::Host<'_, masm::MacroAssembler>> {
    let shared = settings::Flags::new(settings::builder());
    let flags = aarch64_settings::Flags::new(&shared, &aarch64_settings::builder());
    let masm = masm::MacroAssembler::new(crate::translate::POINTER_BYTES, shared, flags)?;
    // A frame for a function of nothing: the translator has no locals of
    // its own, but the code generation context wants a frame.
    let ty = wasmtime_environ::WasmFuncType::new([], [])?;
    let sig = crate::abi::wasm_sig::<abi::Aarch64ABI>(&ty)?;
    let frame = crate::frame::Frame::new::<abi::Aarch64ABI>(&sig, &Default::default())?;
    let regalloc = RegAlloc::from(regs::gpr_bit_set(), regs::fpr_bit_set());
    let context =
        crate::codegen::CodeGenContext::new(regalloc, crate::stack::Stack::new(), frame, vmoffsets)
            .for_emission();
    Ok(crate::translate::Host {
        masm,
        context,
        vmctx: regs::vmctx(),
        argument: regs::xreg(0),
        registers: regs::xreg(19),
    })
}
