//! The types of a body's locals, operands and places, for an instance,
//! and the instance a call resolves to.

use super::{
    Aggregate, BinaryOp, Body, CArg, CTy, CallKind, Callee, ConstValue, Constant, DefId, Driver,
    LocalKind, Operand, Place, Prim, Projection, Resolved, Rvalue, Scalar, StatementKind, Subst,
    TerminatorKind, Types, Unlowered, const_positions, literal, param_ty, signature_params,
};
use crate::lower::layout::is_run;
use crate::lower::place::derefs_as_address;
use cyallo_air::program::FileId;
use cyallo_air::res::Res;
use cyallo_air::types::TyId;
use cyallo_hir::ExprId;
use cyallo_hir::LangDecl;
use cyallo_hir::hir::{ExprKind, LitKind, PathRef, PointerKind, SegmentName};
use cyallo_mir::MirAlloc;
use cyallo_mir::mir::LocalDecl;
use std::sync::Arc;

/// How many times array lengths are worked out again from what is
/// assigned to the locals that have them.
pub(super) const LENGTH_PASSES: usize = 8;

/// The types of a body's results and parameters, for an instance: as MIR
/// declares them, or from the signature where MIR has none.
pub(in crate::lower) fn signature_types<A: MirAlloc>(
    types: Types<'_>,
    body: &Body<A>,
    def: DefId,
    subst: &Subst,
) -> Vec<CTy> {
    let declared = signature_params(types, def);
    (0..=body.arg_count as usize)
        .map(|i| {
            let ty = types.concrete(body.locals[i].ty, subst);
            if !has_unknown(&ty) {
                return ty;
            }
            let from_sig = match i {
                0 => types
                    .analysis
                    .types
                    .routines
                    .get(&def)
                    .map(|s| types.concrete(s.ret, subst)),
                _ => declared.get(i - 1).map(|&p| param_ty(types, p, subst)),
            };
            from_sig.unwrap_or(ty)
        })
        .collect()
}

/// Every local's type, as MIR declares it, for an instance.
///
/// One thing is still worked out here: an array length that a callee's
/// value argument gives, as in `make(K)`'s `[K]u8`, which checking leaves
/// as the callee writes it. It is taken from what is assigned.
pub(in crate::lower) fn local_types<A: MirAlloc>(
    driver: &Driver<'_, A>,
    body: &Body<A>,
    def: DefId,
    subst: &Subst,
) -> Vec<CTy> {
    let types = driver.types;
    let sig = signature_types(types, body, def, subst);
    let env = subst.closure_env.as_ref();
    let mut tys: Vec<CTy> = body
        .locals
        .iter()
        .enumerate()
        .map(|(i, d)| match sig.get(i) {
            // A closure's own value is where its captures are: a reference
            // to their record.
            _ if i == 1 && env.is_some() => CTy::Ref {
                mutable: true,
                inner: Arc::new(env.cloned().unwrap_or(CTy::Unknown)),
                sized: true,
            },
            Some(t) => t.clone(),
            // MIR gives a drop flag no type: it is a `bool`.
            None if d.kind == LocalKind::DropFlag => CTy::Prim(Prim::Bool),
            None if d.kind == LocalKind::Tag => CTy::Prim(Prim::U64),
            None => declared_ty(types, d, subst),
        })
        .collect();
    // A local no code names holds nothing, whatever it was declared as.
    for (i, used) in body.mentioned().into_iter().enumerate().skip(sig.len()) {
        if !used {
            tys[i] = CTy::unit();
        }
    }
    for _ in 0..LENGTH_PASSES {
        let mut changed = false;
        for block in &body.blocks {
            for statement in &block.statements {
                let StatementKind::Assign(place, rvalue) = &statement.kind else {
                    continue;
                };
                let l = place.local.index();
                if !place.projection.is_empty() || !has_open_length(&tys[l]) {
                    continue;
                }
                if let Some(t) = rvalue_ty(types, subst, &tys, rvalue)
                    && improves(&t, &tys[l])
                {
                    tys[l] = t;
                    changed = true;
                }
            }
            if let TerminatorKind::Call {
                callee,
                args,
                dest,
                generics,
                ..
            } = &block.terminator.kind
            {
                let l = dest.local.index();
                if dest.projection.is_empty() && has_open_length(&tys[l]) {
                    let arg_tys: Vec<CTy> =
                        args.iter().map(|a| operand_ty(types, &tys, a)).collect();
                    let types_of = (&arg_tys[..], &tys[l], &generics[..]);
                    if let Ok(r) = resolve(driver, callee, args, subst, types_of)
                        && improves(&r.ret, &tys[l])
                    {
                        tys[l] = r.ret;
                        changed = true;
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }
    tys
}

/// The type MIR declares `local` to hold, for an instance.
fn declared_ty(types: Types<'_>, local: &LocalDecl, subst: &Subst) -> CTy {
    let ty = types.concrete(local.ty, subst);
    let Some(borrow) = local.borrow else {
        return ty;
    };
    let inner = if borrow.slice {
        CTy::Slice(Arc::new(ty))
    } else {
        ty
    };
    CTy::Ref {
        mutable: borrow.mutable,
        sized: !is_run(&inner) && !matches!(inner, CTy::Dyn(_)),
        inner: Arc::new(inner),
    }
}

/// True if part of `ty` is an array whose length isn't known.
fn has_open_length(ty: &CTy) -> bool {
    match ty {
        CTy::Array { elem, len } => len.is_none() || has_open_length(elem),
        CTy::Tuple(items) => items.iter().any(has_open_length),
        CTy::Apply(_, args) => args.iter().any(|a| match a {
            CArg::Ty(t) => has_open_length(t),
            _ => false,
        }),
        CTy::Ref { inner, .. } | CTy::Pointer { inner, .. } => has_open_length(inner),
        CTy::Slice(elem) => has_open_length(elem),
        _ => false,
    }
}

/// True if `new` says more than `old`.
pub(super) fn improves(new: &CTy, old: &CTy) -> bool {
    new != old && (*old == CTy::Unknown || !has_unknown(new))
}

/// True if part of `ty` isn't known.
pub(in crate::lower) fn has_unknown(ty: &CTy) -> bool {
    match ty {
        CTy::Unknown => true,
        CTy::Prim(_) | CTy::Ranged(_) | CTy::Named(_) | CTy::Dyn(_) => false,
        CTy::Tuple(items) => items.iter().any(has_unknown),
        CTy::Apply(_, args) => args.iter().any(|a| match a {
            crate::lower::cty::CArg::Ty(t) => has_unknown(t),
            _ => false,
        }),
        CTy::Ref { inner, .. } | CTy::Pointer { inner, .. } => has_unknown(inner),
        // A length that names a callee's `const` parameter isn't known
        // here until the call says which instance it is.
        CTy::Array { elem, len } => len.is_none() || has_unknown(elem),
        CTy::Slice(elem) => has_unknown(elem),
        CTy::Shape(_, fields) => fields.iter().any(|(_, t)| has_unknown(t)),
        CTy::Enum(variants) => variants
            .iter()
            .any(|(_, p)| p.as_ref().is_some_and(has_unknown)),
        CTy::Routine { params, ret, .. } => params.iter().any(has_unknown) || has_unknown(ret),
    }
}

/// The type of what `rvalue` computes, if it shows.
pub(super) fn rvalue_ty<A: MirAlloc>(
    types: Types<'_>,
    subst: &Subst,
    tys: &[CTy],
    rvalue: &Rvalue<A>,
) -> Option<CTy> {
    Some(match rvalue {
        Rvalue::Use(operand) | Rvalue::Unary(_, operand) => operand_ty(types, tys, operand),
        Rvalue::Ref { mutable, place, .. } => {
            let (inner, sized) = place_ty(types, tys, place);
            CTy::Ref {
                mutable: *mutable,
                inner: Arc::new(inner),
                sized,
            }
        }
        Rvalue::GcRef { frozen, place } => CTy::Pointer {
            kind: PointerKind::gc_ref(*frozen),
            inner: Arc::new(place_ty(types, tys, place).0),
        },
        Rvalue::Discriminant(_) => CTy::Prim(Prim::U64),
        Rvalue::Len(_) => CTy::Prim(Prim::Usize),
        Rvalue::Binary(op, a, b) => {
            if is_comparison(*op) {
                CTy::Prim(Prim::Bool)
            } else {
                match operand_ty(types, tys, a) {
                    CTy::Unknown => operand_ty(types, tys, b),
                    t => t,
                }
            }
        }
        Rvalue::Cast { ty, .. } | Rvalue::ToDyn { ty, .. } => types.concrete(*ty, subst),
        Rvalue::Aggregate(Aggregate::Tuple, operands) => {
            CTy::Tuple(operands.iter().map(|o| operand_ty(types, tys, o)).collect())
        }
        Rvalue::Aggregate(Aggregate::Record { ty, .. } | Aggregate::Variant { ty, .. }, _) => {
            types.concrete(*ty, subst)
        }
        Rvalue::Aggregate(Aggregate::Array, operands) => CTy::Array {
            elem: Arc::new(
                operands
                    .iter()
                    .map(|o| operand_ty(types, tys, o))
                    .find(|t| !has_unknown(t))
                    .unwrap_or(CTy::Unknown),
            ),
            len: Some(operands.len() as u64),
        },
        Rvalue::Repeat(value, count) => {
            let len = match count {
                Operand::Constant(Constant::Lit { kind, text, .. }) => {
                    literal(*kind, text, Scalar::U64)?
                }
                Operand::Constant(Constant::Param {
                    def,
                    index,
                    generic: false,
                }) => match subst.consts.get(&(*def, *index)) {
                    Some(CArg::Const(v)) => v.number()?,
                    _ => return None,
                },
                _ => return None,
            };
            CTy::Array {
                elem: Arc::new(operand_ty(types, tys, value)),
                len: Some(len),
            }
        }
        _ => return None,
    })
}

/// An operand's type; [`CTy::Unknown`] for a literal other than text.
pub(in crate::lower) fn operand_ty<A: MirAlloc>(
    types: Types<'_>,
    tys: &[CTy],
    operand: &Operand<A>,
) -> CTy {
    match operand {
        Operand::Copy(place) | Operand::Move(place) => place_ty(types, tys, place).0,
        Operand::Constant(Constant::Unit) => CTy::unit(),
        Operand::Constant(Constant::Text { utf16, .. }) => CTy::Ref {
            mutable: false,
            inner: Arc::new(CTy::Prim(if *utf16 { Prim::Utf16 } else { Prim::Utf8 })),
            sized: false,
        },
        Operand::Constant(constant) => constant_ty(types, constant),
    }
}

/// The type a constant has of its own: a literal's with a suffix, a
/// `bool`'s, `char`'s or byte's, a `const` item's, argument's or
/// parameter's. Unknown for one that takes the type of where it goes, as
/// an integer literal or an untyped `const` does. A call's generic
/// parameters and a cast's source are found from it, as from a place's.
fn constant_ty<A: MirAlloc>(types: Types<'_>, constant: &Constant<A>) -> CTy {
    let table = types.analysis.types;
    let own = |ty: Option<cyallo_air::types::TyId>| match ty {
        Some(t) if !matches!(table.kind(t), cyallo_air::types::TyKind::Literal(_)) => {
            types.concrete(t, &Subst::default())
        }
        _ => CTy::Unknown,
    };
    match constant {
        Constant::Lit { kind, text, ty } => {
            // The type checking gave it, if it fixed one, or `f64` for a
            // float nothing fixed; else what its kind or suffix says.
            let float = |t| {
                matches!(
                    table.kind(t),
                    cyallo_air::types::TyKind::Literal(cyallo_air::types::LitTy::Float)
                )
            };
            let checked = (*ty != cyallo_air::types::TyId::NONE).then(|| match float(*ty) {
                true => CTy::Prim(Prim::F64),
                false => own(Some(*ty)),
            });
            match checked {
                Some(ty) if ty != CTy::Unknown => ty,
                _ => lit_ty(*kind, text),
            }
        }
        Constant::Const(def) => own(table.const_types.get(def).copied()),
        Constant::ConstArg(file, expr) => own(table.expr_type(*file, *expr)),
        Constant::Param {
            def,
            index,
            generic: false,
        } => match table
            .routines
            .get(def)
            .and_then(|sig| sig.params.get(*index as usize))
        {
            Some(&cyallo_air::types::ParamSig::Const {
                ty, is_type: false, ..
            }) => own(Some(ty)),
            _ => CTy::Unknown,
        },
        _ => CTy::Unknown,
    }
}

/// The type checking gave a constant that nothing around it fixes: a
/// literal's default, as `i64` or, while checking, `core::Int`, and `type`
/// for a type. Unknown for any other operand.
pub(super) fn default_ty<A: MirAlloc>(types: Types<'_>, operand: &Operand<A>) -> CTy {
    let table = types.analysis.types;
    let Operand::Constant(constant) = operand else {
        return CTy::Unknown;
    };
    let checked = match constant {
        Constant::Lit { ty, .. } => Some(*ty),
        Constant::Const(def) => table.const_types.get(def).copied(),
        Constant::ConstArg(file, expr) => table.expr_type(*file, *expr),
        Constant::Param { def, index, .. } => {
            match table
                .routines
                .get(def)
                .and_then(|sig| sig.params.get(*index as usize))
            {
                Some(&cyallo_air::types::ParamSig::Const { is_type: true, .. }) => {
                    return CTy::Prim(Prim::Type);
                }
                Some(&cyallo_air::types::ParamSig::Const { ty, .. }) => Some(ty),
                _ => None,
            }
        }
        Constant::Type(_) => return CTy::Prim(Prim::Type),
        _ => None,
    };
    match checked {
        Some(ty) if ty != cyallo_air::types::TyId::NONE => types.concrete(ty, &Subst::default()),
        _ => CTy::Unknown,
    }
}

/// The type a literal's kind or suffix gives it: unknown for an integer
/// or float written without a suffix.
fn lit_ty(kind: LitKind, text: &str) -> CTy {
    match kind {
        LitKind::Bool(_) => CTy::Prim(Prim::Bool),
        LitKind::Char => CTy::Prim(Prim::Char),
        LitKind::Byte => CTy::Prim(Prim::U8),
        LitKind::Int | LitKind::Float => {
            let unsigned = text.strip_prefix('-').unwrap_or(text);
            let (_, suffix) = cyallo_lexer::number::split_suffix(unsigned);
            Prim::from_name(suffix).map_or(CTy::Unknown, CTy::Prim)
        }
        _ => CTy::Unknown,
    }
}

/// A place's type, and whether a reference to it is an address alone:
/// what a local holds lives in registers, so it has a size; what is
/// reached through a reference has the size that reference knows.
pub(in crate::lower) fn place_ty<A: MirAlloc>(
    types: Types<'_>,
    tys: &[CTy],
    place: &Place<A>,
) -> (CTy, bool) {
    path_ty(types, &tys[place.local.index()], &place.projection)
}

/// [`place_ty`] of the steps `projection` from a value of type `from`.
pub(in crate::lower) fn path_ty(
    types: Types<'_>,
    from: &CTy,
    projection: &[Projection],
) -> (CTy, bool) {
    let mut ty = from.clone();
    let mut sized = true;
    for step in projection {
        (ty, sized) = match (step, ty) {
            (Projection::Deref, CTy::Ref { inner, sized, .. }) => {
                (Arc::unwrap_or_clone(inner), sized)
            }
            (Projection::Deref, CTy::Pointer { kind, inner }) if derefs_as_address(kind) => {
                (Arc::unwrap_or_clone(inner), true)
            }
            // A field of a reference is a field of what it points to (see
            // `BodyLowerer::place`).
            (Projection::Field(name), CTy::Ref { inner, .. }) => {
                (types.field_ty(&inner, *name).unwrap_or(CTy::Unknown), true)
            }
            (Projection::Field(name), t) => {
                (types.field_ty(&t, *name).unwrap_or(CTy::Unknown), true)
            }
            (Projection::TupleField(i), CTy::Tuple(items)) => (
                items.get(*i as usize).cloned().unwrap_or(CTy::Unknown),
                true,
            ),
            (Projection::Downcast { index, .. }, t) => (
                types.payload(&t, *index).map_or(CTy::Unknown, |f| f.1),
                true,
            ),
            (Projection::Index(_), CTy::Array { elem, .. } | CTy::Slice(elem)) => {
                (Arc::unwrap_or_clone(elem), true)
            }
            _ => (CTy::Unknown, true),
        };
    }
    (ty, sized)
}

pub(super) fn is_comparison(op: BinaryOp) -> bool {
    matches!(
        op,
        BinaryOp::Eq | BinaryOp::Ne | BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge
    )
}

/// What `callee` runs for these types.
pub(in crate::lower) fn resolve<A: MirAlloc>(
    driver: &Driver<'_, A>,
    callee: &Callee<A>,
    operands: &[Operand<A>],
    subst: &Subst,
    (args, dest, generics): (&[CTy], &CTy, &[TyId]),
) -> Result<Resolved, Unlowered> {
    let def = match callee {
        Callee::Routine(def) => *def,
        Callee::Operator(op) => driver
            .index
            .operator(driver.types, op.lang_trait(), op.method_name())
            .ok_or(Unlowered::Callee(CallKind::OperatorMethod))?,
        Callee::Value(_) => return Err(Unlowered::Callee(CallKind::RoutineValue)),
        Callee::Prop { .. } => return Err(Unlowered::Callee(CallKind::PropertyMethod)),
        // `Path::[..]` and `Path::{ .. }` call `FromList::from_list` and
        // `FromFields::from_fields`, chosen for the type built (S31).
        Callee::Init { list, .. } => {
            let (name, method) = if *list {
                (LangDecl::FromList, "from_list")
            } else {
                (LangDecl::FromFields, "from_fields")
            };
            driver
                .index
                .operator(driver.types, name, method)
                .ok_or(Unlowered::Callee(CallKind::Initializer))?
        }
        Callee::Path(file, expr) => trait_path_member(driver.types, (*file, *expr))
            .ok_or(Unlowered::Callee(CallKind::UnresolvedPath))?,
    };
    let mut consts = vec![None; operands.len()];
    for (arg, _) in const_positions(driver.types, def) {
        if let (Some(slot), Some(operand)) = (consts.get_mut(arg), operands.get(arg)) {
            *slot = const_argument(driver.types, subst, operand);
        }
    }
    let given: Vec<CTy> = generics
        .iter()
        .map(|&t| match t {
            TyId::NONE => CTy::Unknown,
            t => driver.types.concrete(t, subst),
        })
        .collect();
    driver
        .index
        .resolve(driver.types, def, (args, dest, &given), &consts)
}

/// The trait's member a path such as `Iterator::next` names, which MIR
/// leaves as written; the `impl` is chosen per instance.
pub(in crate::lower) fn trait_path_member(
    types: Types<'_>,
    (file, path): (FileId, ExprId),
) -> Option<DefId> {
    let hir = &types.program.file(file).hir;
    let ExprKind::Path(PathRef::Written(written)) = hir.expr(path).kind else {
        return None;
    };
    let SegmentName::Ident(name) = hir.list(written.segments).last()?.name else {
        return None;
    };
    let &Res::Deferred { base: Some(def) } = types.analysis.resolution.exprs.get(&(file, path))?
    else {
        return None;
    };
    // The `const` before the name may be another name for the trait.
    let def = types.trait_named(types.analysis.types.const_type(def)?)?;
    let item = cyallo_air::scope::trait_member(types.program, def, name)?;
    Some(DefId {
        file: def.file,
        item,
    })
}

/// The value `operand` gives a `const` parameter: what checking
/// evaluated it to, or the caller's own parameter, whatever its type.
pub(super) fn const_argument<A: MirAlloc>(
    types: Types<'_>,
    subst: &Subst,
    operand: &Operand<A>,
) -> Option<CArg> {
    match operand {
        Operand::Constant(Constant::ConstArg(file, expr)) => {
            let value = types.analysis.types.const_args.get(&(*file, *expr))?;
            Some(CArg::Const(ConstValue::new(value.clone())))
        }
        Operand::Constant(Constant::Param {
            def,
            index,
            generic: false,
        }) => match subst.consts.get(&(*def, *index)) {
            Some(arg @ CArg::Const(_)) => Some(arg.clone()),
            _ => None,
        },
        _ => None,
    }
}
