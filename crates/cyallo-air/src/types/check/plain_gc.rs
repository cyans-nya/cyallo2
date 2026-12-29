//! Plain `gc` pointers in memory the collector doesn't scan (Q60.8).
//!
//! The collector finds a `gc` pointer through a stack map or a `gc`
//! object's trace map. An `rc` block, a `Box` or a `Vec`'s buffer has
//! neither, so a plain `gc T` stored there would not keep its object
//! alive. A type that holds one, at any depth, can't go there: the pointer
//! must be a registered root (`pinned gc T`, `indirect gc T`), or the
//! container itself must live on the `gc` heap (`gc Vec(gc Node)`).
//! See the design note's "`gc` pointers in non-gc memory".
//!
//! A `weak gc T` may go there: it keeps nothing alive, so the program
//! can't rely on it to. The collector still has to clear it, so lowering
//! puts what holds one in a block the collector traces (`lower/trace.rs`
//! in `cyallo-bytecode`), as it does for `gc Vec(gc Node)`'s items.
//!
//! A generic parameter isn't checked here. An instance that puts a plain
//! `gc` pointer in a `Vec` is sound, as its buffer is traced then.

use cyallo_hir::ExprId;
use cyallo_hir::LangDecl;
use cyallo_hir::hir::{AllocKind, ExprKind, PointerKind as HirPointer, TypeKind};
use cyallo_lexer::Span;
use rustc_hash::FxHashSet as HashSet;

use super::{Checker, Context};
use crate::error::AirError;
use crate::program::FileId;
use crate::types::{Builder, Expansion, PointerKind, TyArg, TyId, TyKind};

impl Checker<'_, '_, '_> {
    /// True if `ty` holds a `gc` or `frozen gc` pointer at any depth: directly, or in a field, item, element or payload. A
    /// registered root (`pinned`, `indirect`), a weak pointer, an `rc`
    /// pointer and a container that owns non-gc memory (`Box`, `Vec`) don't
    /// count: the last two are checked where they are written.
    pub(in crate::types) fn contains_plain_gc(&mut self, ty: TyId) -> bool {
        let ty = self.shallow(ty);
        let cacheable = !self.b.table.has_var(ty);
        if cacheable && let Some(&known) = self.b.plain_gc_cache.get(&ty) {
            return known;
        }
        // A search of everything the outermost type holds, each type once,
        // as one may be a part many times over: one met before has shown
        // no `gc` pointer yet, or is still being looked into. So a "yes"
        // is final at once, and a "no" once the whole search ends.
        let outermost = self.b.plain_gc_seen.is_empty();
        if !self.b.plain_gc_seen.insert(ty) {
            return false;
        }
        let found = self.compute_plain_gc(ty);
        if cacheable && found {
            self.b.plain_gc_cache.insert(ty, true);
        }
        if outermost {
            let mut seen = std::mem::take(&mut self.b.plain_gc_seen);
            for ty in seen.drain() {
                if !found && !self.b.table.has_var(ty) {
                    self.b.plain_gc_cache.insert(ty, false);
                }
            }
            self.b.plain_gc_seen = seen;
        }
        found
    }

    fn compute_plain_gc(&mut self, ty: TyId) -> bool {
        match self.kind(ty) {
            TyKind::Pointer { kind, .. } => match kind {
                // A `gc ref` keeps its object alive too.
                PointerKind::Gc
                | PointerKind::FrozenGc
                | PointerKind::GcRef
                | PointerKind::FrozenGcRef => true,
                // Keeps nothing alive; registered roots; and `rc` blocks,
                // which are checked where they are written.
                PointerKind::WeakGc
                | PointerKind::PinnedGc
                | PointerKind::IndirectGc
                | PointerKind::Rc
                | PointerKind::WeakRc => false,
            },
            TyKind::Prim(_) | TyKind::Ranged(_) | TyKind::InRange { .. } => false,
            TyKind::Tuple(items) => items.iter().any(|&t| self.contains_plain_gc(t)),
            TyKind::Array { elem, .. } | TyKind::Slice(elem) => self.contains_plain_gc(elem),
            // A reference holds no object: it borrows one, and can't be
            // stored past what it borrows.
            TyKind::Ref { .. } => false,
            // What a closure captured lives in a block of its own, and
            // its type doesn't say what that is: the closure is checked
            // where it is made, not here.
            TyKind::Routine { .. } => false,
            // By the fields declared. An `object` or `dynamic` lives
            // behind `gc`, which is where a property it gains is kept.
            TyKind::Shape { fields, .. } => fields.iter().any(|f| self.contains_plain_gc(f.ty)),
            TyKind::Enum(variants, ..) => variants
                .iter()
                .filter_map(|(_, p)| *p)
                .any(|p| self.contains_plain_gc(p)),
            TyKind::Named(def) => match self.named_body(def) {
                Some(body) => self.contains_plain_gc(body),
                // A trait or world, or a type only evaluation gives,
                // which is a `Const`.
                None => false,
            },
            TyKind::Apply { .. } => match self.expansion(ty) {
                Some(Expansion::Nominal { body, .. }) => self.contains_plain_gc(body),
                Some(Expansion::Alias(to)) => self.contains_plain_gc(to),
                // `Box` and `Vec` own non-gc memory, checked where they
                // are written; the runtime's other types hold nothing.
                Some(Expansion::Native) => false,
                // A body that branches on its parameters is known only
                // for an instance, which lowering checks.
                Some(Expansion::Stuck) | None => false,
            },
            // Generic: lowering checks each instance.
            TyKind::Param { .. }
            | TyKind::ConstParam { .. }
            | TyKind::SelfTy(_)
            | TyKind::Projection { .. }
            | TyKind::Deferred(..)
            | TyKind::Const(_)
            | TyKind::Inline(..) => false,
            // A trait object's type is hidden. No owned value becomes one
            // by coercion (`Box(H)` isn't a `Box(dyn T)`), and what is put
            // in one has its concrete type checked where it was made.
            TyKind::Dyn(..) => false,
            // Not known yet, a number, or in error: asked again or
            // reported.
            TyKind::Literal(_) | TyKind::Var(_) | TyKind::Unknown | TyKind::Error => false,
            // Bounds, not types of values.
            TyKind::Bounds(_) | TyKind::Maybe(_) | TyKind::Constrained { .. } => false,
        }
    }

    /// True if `ty` is `rc X` or `weak rc X`.
    fn is_rc(&self, ty: TyId) -> bool {
        matches!(
            self.b.table.kind(ty),
            TyKind::Pointer {
                kind: PointerKind::Rc | PointerKind::WeakRc,
                ..
            }
        )
    }

    /// What `ty` keeps in non-gc memory, if it is `rc X`, `weak rc X`,
    /// `Box(X)` or `Vec(X)`.
    fn heap_contents(&self, ty: TyId) -> Option<TyId> {
        match self.b.table.kind(ty) {
            TyKind::Pointer {
                kind: PointerKind::Rc | PointerKind::WeakRc,
                inner,
            } => Some(*inner),
            TyKind::Apply { def, args } => {
                let lang = &self.cx.lang;
                let heap = lang.decl(LangDecl::Vec) == Some(*def)
                    || lang.decl(LangDecl::Box) == Some(*def);
                match args.first() {
                    Some(TyArg::Ty(inner)) if heap => Some(*inner),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// The error for `ty`, at `span`, if it keeps a plain `gc` pointer in
    /// non-gc memory.
    fn plain_gc_in_heap(&mut self, file: FileId, span: Span, ty: TyId) -> Option<AirError> {
        let inner = self.heap_contents(ty)?;
        self.contains_plain_gc(inner)
            .then_some(AirError::PlainGcInHeap {
                file,
                span,
                ty,
                inner,
            })
    }

    /// Notes `expr`, of the resolved type `ty`, if it makes a value that
    /// keeps a plain `gc` pointer in non-gc memory: an `rc` allocation, a
    /// call, or a list. Reported after every body, unless a written type
    /// in the file already says so. A place of that type, as a local or a
    /// field, got it from one of these or from a written type.
    pub(super) fn note_plain_gc_in_heap(&mut self, expr: ExprId, ty: TyId) {
        if self.b.table.has_var(ty) || self.heap_contents(ty).is_none() {
            return;
        }
        let makes = matches!(
            self.b.program.file(self.file).hir.expr(expr).kind,
            ExprKind::Alloc {
                kind: AllocKind::Rc,
                ..
            } | ExprKind::Call { .. }
                | ExprKind::MethodCall { .. }
                | ExprKind::ListInit { .. }
                | ExprKind::Array(_)
        );
        // Rare: the type is already a container.
        if !makes || (self.gc_values.contains(&expr) && !self.is_rc(ty)) {
            return;
        }
        if let Some(error) = self.plain_gc_in_heap(self.file, self.span(expr), ty) {
            self.b.plain_gc_uses.push(error);
        }
    }
}

impl Builder<'_> {
    /// Reports each written type that keeps a plain `gc` pointer in
    /// non-gc memory, then each such type that only an expression has,
    /// once per file, at its first expression.
    pub(in crate::types) fn check_plain_gc_in_heap(&mut self, cx: &Context<'_>) {
        let Some(entry) = cx.lang.decl(LangDecl::Sized) else {
            return;
        };
        let program = self.program;
        let mut uses = std::mem::take(&mut self.plain_gc_uses);
        // The types reported in each file; once per run.
        let mut shown = HashSet::default();
        // The types written right after `gc` or `frozen gc`, which put
        // them on the `gc` heap, as `gc Vec(gc Node)`; once per run.
        let mut on_gc_heap = HashSet::default();
        let mut checker = Checker::new(self, cx, entry, None);
        for (index, source) in program.files.iter().enumerate() {
            let file = FileId(crate::program::to_index(index));
            // A type comes after the types inside it, so going backwards
            // meets each `gc` before what it points to.
            for t in source.hir.type_ids().rev() {
                // An `rc` block isn't on the `gc` heap wherever its
                // pointer is, so `gc rc H` doesn't exempt `rc H`.
                if let TypeKind::Pointer {
                    kind:
                        HirPointer::Gc
                        | HirPointer::FrozenGc
                        | HirPointer::GcRef
                        | HirPointer::FrozenGcRef,
                    inner,
                } = source.hir.ty(t).kind
                    && !matches!(
                        source.hir.ty(inner).kind,
                        TypeKind::Pointer {
                            kind: HirPointer::Rc | HirPointer::WeakRc,
                            ..
                        }
                    )
                {
                    on_gc_heap.insert((file, inner));
                }
                if on_gc_heap.contains(&(file, t)) {
                    continue;
                }
                let Some(&ty) = checker.b.table.written.get(&(file, t)) else {
                    continue;
                };
                let span = source.hir.ty(t).span;
                if let Some(error) = checker.plain_gc_in_heap(file, span, ty) {
                    shown.insert((file, ty));
                    checker.b.errors.push(error);
                }
            }
        }
        drop(checker);
        uses.sort_by_key(|e| e.place().map(|(file, span)| (file, span.start, span.end)));
        for error in uses {
            if let AirError::PlainGcInHeap { file, ty, .. } = error
                && shown.insert((file, ty))
            {
                self.errors.push(error);
            }
        }
    }
}
