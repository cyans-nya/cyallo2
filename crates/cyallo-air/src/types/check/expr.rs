//! Checking expressions, blocks and statements.

use super::assign::Target;
use super::field::LiteralPath;
use super::known::Known;
use super::obligation::Wait;
use super::{
    Arc, CastKind, Checker, ExprId, ExprKind, LitKind, LoopTy, PatId, PatKind, PointerKind, Prim,
    Region, Span, StmtKind, TyId, TyKind, VarKind, literal_text, suffix,
};
use cyallo_hir::LangDecl;

impl<'c, 'b, 'a> Checker<'c, 'b, 'a> {
    /// The type of `expr`, with `expected` as a hint. The caller checks it
    /// against what it needs.
    pub(super) fn expr(&mut self, expr: ExprId, expected: Option<TyId>) -> TyId {
        let ty = self.expr_kind(expr, expected);
        self.exprs.push((expr, ty));
        ty
    }

    /// Checks `expr` against `expected`, reporting a mismatch.
    pub(super) fn expect(&mut self, expr: ExprId, expected: TyId) -> TyId {
        let found = self.expr(expr, Some(expected));
        let span = self.b.program.file(self.file).hir.expr(expr).span;
        self.coercing = Some(expr);
        self.coerce(found, expected, span);
        found
    }

    /// A block's statements and tail; a labeled block is a target of
    /// `break`.
    pub(super) fn block_body(
        &mut self,
        expr: ExprId,
        stmts: cyallo_hir::hir::List<cyallo_hir::StmtId>,
        tail: Option<ExprId>,
        label: Option<cyallo_hir::hir::Label>,
        expected: Option<TyId>,
    ) -> TyId {
        if label.is_some() {
            let ty = expected.unwrap_or_else(|| self.fresh(VarKind::Any));
            self.loops.insert(
                expr,
                LoopTy {
                    ty,
                    left: false,
                    generated: false,
                },
            );
        }
        let diverges = self.stmts(stmts);
        let ty = match tail {
            Some(tail) => self.expr(tail, expected),
            None if diverges => self.prim(Prim::Never),
            None => self.unit(),
        };
        if label.is_some() {
            let loop_ty = self.loops[&expr].ty;
            let span = self.span(expr);
            self.coerce(ty, loop_ty, span);
            return loop_ty;
        }
        ty
    }

    pub(super) fn span(&self, expr: ExprId) -> Span {
        self.b.program.file(self.file).hir.expr(expr).span
    }

    pub(super) fn expr_kind(&mut self, expr: ExprId, expected: Option<TyId>) -> TyId {
        let node = *self.b.program.file(self.file).hir.expr(expr);
        match node.kind {
            ExprKind::Error => self.intern(TyKind::Error),
            ExprKind::Lit(kind) => self.literal(expr, kind, false, expected),
            ExprKind::Path(path) => self.path(expr, path, expected),
            ExprKind::Generated(local) => match self.generated.get(&local.number()) {
                Some(&ty) => ty,
                // A `$` in an expression checked on its own, as a `const`
                // argument is: the value piped in, which its `let` isn't
                // part of.
                None => match self.b.program.file(self.file).hir.piped_value(local) {
                    Some(piped) => self.expr(piped, expected),
                    // A `$` outside a pipe is reported by the parser.
                    None => self.reported(),
                },
            },
            ExprKind::Underscore => self.fresh(VarKind::Any),
            ExprKind::Tuple(items) => {
                let items = self.list(items);
                let hints = match expected.map(|e| self.shallow(e)).map(|e| self.kind(e)) {
                    Some(TyKind::Tuple(h)) if h.len() == items.len() => h,
                    _ => Arc::from([]),
                };
                let tys = items
                    .iter()
                    .enumerate()
                    .map(|(i, &e)| self.expr(e, hints.get(i).copied()))
                    .collect();
                self.intern(TyKind::Tuple(tys))
            }
            ExprKind::Array(items) => {
                let items = self.list(items);
                let elem = match expected.map(|e| self.shallow(e)).map(|e| self.kind(e)) {
                    Some(TyKind::Array { elem, .. } | TyKind::Slice(elem)) => elem,
                    _ => self.fresh(VarKind::Any),
                };
                for &item in items {
                    self.expect(item, elem);
                }
                let len = crate::types::Written::Count(crate::program::to_index(items.len()));
                self.intern(TyKind::Array { elem, len })
            }
            ExprKind::Repeat { value, count } => {
                let elem = match expected.map(|e| self.shallow(e)).map(|e| self.kind(e)) {
                    Some(TyKind::Array { elem, .. }) => elem,
                    _ => self.fresh(VarKind::Any),
                };
                self.expect(value, elem);
                let usize = self.prim(Prim::Usize);
                self.expect(count, usize);
                self.intern(TyKind::Array {
                    elem,
                    len: crate::types::Written::Expr(self.file, count),
                })
            }
            ExprKind::AnonLiteral { fields, rest } => {
                self.anon_literal(expr, fields, rest, expected)
            }
            ExprKind::TypedLiteral { path, fields, rest } => {
                match self.literal_variant(expr, path, expected) {
                    LiteralPath::Variant(enum_ty, variant) => {
                        self.variant_literal(expr, enum_ty, variant, fields, rest)
                    }
                    LiteralPath::Other => match self.literal_type(expr, path) {
                        Some(ty) => self.literal_fields(expr, Some(ty), fields, rest, expected),
                        None => {
                            // What is written is still checked.
                            self.literal_fields(expr, None, fields, rest, None);
                            self.reported()
                        }
                    },
                    LiteralPath::Reported => {
                        self.literal_fields(expr, None, fields, rest, None);
                        self.reported()
                    }
                }
            }
            ExprKind::Unary { op, operand } => self.unary(expr, op, operand, expected),
            ExprKind::Alloc { kind, value } => {
                let hint = match expected.map(|e| self.shallow(e)).map(|e| self.kind(e)) {
                    Some(TyKind::Pointer { inner, .. }) => Some(inner),
                    _ => None,
                };
                let inner = self.expr(value, hint);
                // `gc T` of a type is a type, as `&T` is (S38).
                let shown = self.shallow(inner);
                if self.b.table.kind(shown) == &TyKind::Prim(Prim::Type) {
                    return inner;
                }
                self.note_alloc(expr);
                let kind = kind.pointer();
                if kind != PointerKind::Rc {
                    self.gc_values.push(value);
                }
                self.intern(TyKind::Pointer { kind, inner })
            }
            ExprKind::Binary { first, rest } => self.binary(first, rest, expected),
            ExprKind::Assign { op, place, value } => {
                let mark = self.targets.len();
                self.gather_targets(place, op == cyallo_hir::hir::AssignOp::Assign);
                // A record literal taken apart is of the value's type, as
                // a pattern is: written alone, `.{ .. }` would be an
                // anonymous record, which no record converts to.
                if self.targets[mark..]
                    .iter()
                    .any(|t| matches!(t, super::assign::Target::Record(_)))
                {
                    let found = self.expr(value, None);
                    let target = self.expr(place, Some(found));
                    self.check_targets(mark);
                    let span = self.span(value);
                    self.coercing = Some(value);
                    self.coerce(found, target, span);
                } else {
                    let target = self.expr(place, None);
                    self.check_targets(mark);
                    if op == cyallo_hir::hir::AssignOp::Assign {
                        self.expect(value, target);
                    } else {
                        let found = self.expr(value, Some(target));
                        self.compound_assign(expr, op, target, found);
                    }
                }
                self.unit()
            }
            ExprKind::Cast { kind, value, ty } => {
                let target = self.annotation(ty);
                let from = self.expr(value, None);
                match kind {
                    CastKind::As => {
                        self.cast(expr, from, target);
                        target
                    }
                    // `v as? T` gives an `Option(T)`.
                    CastKind::Checked => {
                        self.checked_cast(expr, from, target);
                        self.option_of(target)
                    }
                }
            }
            ExprKind::Call { callee, args } => self.call(expr, callee, args, expected),
            ExprKind::MethodCall {
                receiver,
                method,
                args,
                ..
            } => {
                let recv = self.expr(receiver, None);
                let args = self.list(args);
                self.method_call(
                    expr,
                    receiver,
                    recv,
                    method.name,
                    super::call::Args::Written(args),
                    expected,
                )
            }
            ExprKind::Closure(closure) => self.closure(closure, expected),
            ExprKind::ListInit {
                target,
                elements,
                count,
            } => self.list_init(expr, target, elements, count, expected),
            ExprKind::ObjectInit {
                target,
                fields,
                rest,
            } => self.fields_init(expr, target, fields, rest, expected),
            ExprKind::GcRef { frozen, place } => self.gc_ref(expr, frozen, place, expected),
            ExprKind::Delete(place) => self.delete(expr, place),
            ExprKind::Instantiate { target, args } => self.instantiation(expr, target, args),
            ExprKind::Specialize { base, args } => self.specialization(expr, base, args),
            ExprKind::Field { base, name } => {
                let writing = self.targets.contains(&Target::Place(expr));
                let base_ty = self.expr(base, None);
                self.note_through(expr, base_ty, None);
                self.field(expr, base_ty, name.name, writing)
            }
            ExprKind::TupleIndex { base, index, .. } => {
                let base_ty = self.expr(base, None);
                self.tuple_index(expr, base_ty, index)
            }
            ExprKind::Index { base, index } => {
                let base_ty = self.expr(base, None);
                let base_ty = self.fix_text(base_ty);
                let index_ty = self.expr(index, None);
                self.index_on(expr, index, base_ty, index_ty)
            }
            ExprKind::If { arms, otherwise } => {
                let arms = self.b.program.file(self.file).hir.list(arms);
                let result = match (otherwise, expected) {
                    (None, _) => self.unit(),
                    (Some(_), Some(e)) => e,
                    (Some(_), None) => self.fresh(VarKind::Any),
                };
                for arm in arms {
                    self.condition(arm.cond);
                    self.expect(arm.then, result);
                }
                if let Some(otherwise) = otherwise {
                    self.expect(otherwise, result);
                }
                result
            }
            ExprKind::Let { pat, scrutinee } => {
                let ty = self.expr(scrutinee, None);
                self.pattern(pat, ty);
                self.changes_matched(scrutinee, pat);
                self.prim(Prim::Bool)
            }
            ExprKind::Match { scrutinee, arms } => {
                let scrutinee_ty = self.expr(scrutinee, None);
                let arms = self.b.program.file(self.file).hir.list(arms);
                let shapes: Vec<(PatId, bool)> =
                    arms.iter().map(|a| (a.pat, a.guard.is_some())).collect();
                self.check_match_grows(expr, scrutinee_ty, &shapes);
                let result = expected.unwrap_or_else(|| self.fresh(VarKind::Any));
                for arm in arms {
                    self.pattern(arm.pat, scrutinee_ty);
                    self.changes_matched(scrutinee, arm.pat);
                    if let Some(guard) = arm.guard {
                        self.condition(guard);
                    }
                    self.expect(arm.body, result);
                }
                if arms.is_empty() {
                    return self.prim(Prim::Never);
                }
                result
            }
            ExprKind::Block {
                stmts,
                tail,
                label,
                safety,
            } => {
                let is_unsafe = safety == cyallo_hir::hir::Safety::Unsafe;
                // The parser reports one in a `fn` or `const` (Q17.7).
                if is_unsafe {
                    self.unsafe_depth += 1;
                }
                let ty = self.block_body(expr, stmts, tail, label, expected);
                if is_unsafe {
                    self.unsafe_depth -= 1;
                }
                ty
            }
            ExprKind::Loop { body, .. } => {
                let generated = node.desugaring.is_some();
                let ty = match (generated, expected) {
                    (true, _) => self.unit(),
                    (false, Some(e)) => e,
                    (false, None) => self.fresh(VarKind::Any),
                };
                self.loops.insert(
                    expr,
                    LoopTy {
                        ty,
                        left: false,
                        generated,
                    },
                );
                let unit = self.unit();
                self.expect(body, unit);
                if generated || self.loops[&expr].left {
                    ty
                } else {
                    self.prim(Prim::Never)
                }
            }
            ExprKind::Break { value, .. } => {
                let target = self.cx.jumps.targets.get(&(self.file, expr)).copied();
                match target.and_then(|t| self.loops.get(&t).copied().map(|l| (t, l))) {
                    Some((target, l)) => {
                        self.loops.insert(target, LoopTy { left: true, ..l });
                        match value {
                            Some(value) if l.generated => {
                                self.expr(value, None);
                            }
                            Some(value) => {
                                self.expect(value, l.ty);
                            }
                            None => {
                                let unit = self.unit();
                                let span = self.span(expr);
                                self.coerce(unit, l.ty, span);
                            }
                        }
                    }
                    None => {
                        if let Some(value) = value {
                            self.expr(value, None);
                        }
                    }
                }
                self.prim(Prim::Never)
            }
            ExprKind::Continue { .. } => self.prim(Prim::Never),
            ExprKind::Return(value) => {
                let ret = self.ret;
                match value {
                    Some(value) => {
                        self.expect(value, ret);
                    }
                    None => {
                        let unit = self.unit();
                        let span = self.span(expr);
                        self.coerce(unit, ret, span);
                    }
                }
                self.prim(Prim::Never)
            }
            ExprKind::Type(t) => {
                let ty = self.annotation(t);
                let prim = self.type_or_constraint(ty);
                self.prim(prim)
            }
        }
    }

    /// `base[index]`: an array or slice by `usize`, or by a range or
    /// anything else through `Index`.
    pub(super) fn index_on(
        &mut self,
        expr: ExprId,
        index: ExprId,
        base_ty: TyId,
        index_ty: TyId,
    ) -> TyId {
        let base_ty = self.deref_all(base_ty);
        let t = match self.known(base_ty) {
            Known::Is(t) => t,
            Known::Unbound(var) => {
                let span = self.span(expr);
                return self.wait(
                    span,
                    var,
                    Wait::Index {
                        expr,
                        index,
                        base: base_ty,
                        index_ty,
                    },
                );
            }
            Known::Pending => return self.pending(),
            Known::Reported => return self.reported(),
        };
        match self.kind(t) {
            TyKind::Array { elem, .. } | TyKind::Slice(elem) => {
                let shallow = self.shallow(index_ty);
                if matches!(self.kind(shallow), TyKind::Named(_) | TyKind::Apply { .. }) {
                    // By a range: through `Index`, as the slice an array is
                    // seen as.
                    let slice = self.intern(TyKind::Slice(elem));
                    self.want_operator(expr, LangDecl::Index, slice, Some(index_ty));
                    let output = self.operator_output(LangDecl::Index, slice, Some(index_ty));
                    match output {
                        Ok(Some(out)) => out,
                        Ok(None) => self.bad_operand(expr, "[]", slice),
                        Err(indices) => {
                            self.ambiguous_index(expr, base_ty, index, index_ty, &indices)
                        }
                    }
                } else {
                    let usize = self.prim(Prim::Usize);
                    let span = self.span(index);
                    self.coerce(index_ty, usize, span);
                    elem
                }
            }
            _ => {
                self.want_operator(expr, LangDecl::Index, t, Some(index_ty));
                match self.operator_output(LangDecl::Index, t, Some(index_ty)) {
                    Ok(Some(out)) => {
                        let span = self.span(expr);
                        self.note_operator(span, "[]", t);
                        out
                    }
                    Ok(None) => {
                        let resolved = self.resolve(t);
                        self.bad_operand(expr, "[]", resolved)
                    }
                    Err(indices) => self.ambiguous_index(expr, base_ty, index, index_ty, &indices),
                }
            }
        }
    }

    /// Several `Index` `impl`s for an indexing: what isn't known of the
    /// index yet may choose, and otherwise it is ambiguous.
    fn ambiguous_index(
        &mut self,
        expr: ExprId,
        base: TyId,
        index: ExprId,
        index_ty: TyId,
        indices: &[usize],
    ) -> TyId {
        let span = self.span(expr);
        if let Known::Unbound(var) = self.known(index_ty) {
            return self.wait(
                span,
                var,
                Wait::Index {
                    expr,
                    index,
                    base,
                    index_ty,
                },
            );
        }
        self.report_ambiguous_impls(span, indices);
        self.reported()
    }

    /// The expressions of `list`, for the program's lifetime, so they can
    /// be walked while the checker changes.
    pub(super) fn list(&self, list: cyallo_hir::hir::List<ExprId>) -> &'b [ExprId] {
        self.b.program.file(self.file).hir.list(list)
    }

    /// An `if` condition or a guard: `bool`, or a `let` chain.
    pub(super) fn condition(&mut self, cond: ExprId) {
        let bool_ = self.prim(Prim::Bool);
        self.expect(cond, bool_);
    }

    /// The statements of a block. True if one of them always diverges.
    pub(super) fn stmts(&mut self, stmts: cyallo_hir::hir::List<cyallo_hir::StmtId>) -> bool {
        let ids = self.b.program.file(self.file).hir.list(stmts);
        let mut diverges = false;
        for &id in ids {
            let stmt = *self.b.program.file(self.file).hir.stmt(id);
            match stmt.kind {
                StmtKind::Let {
                    pat,
                    ty,
                    init,
                    otherwise,
                } => {
                    let annotated = ty.map(|t| self.annotation(t));
                    let ty = match (annotated, init) {
                        (Some(t), Some(init)) => {
                            self.expect(init, t);
                            t
                        }
                        (Some(t), None) => t,
                        (None, Some(init)) => self.expr(init, None),
                        (None, None) => self.fresh(VarKind::Any),
                    };
                    self.pattern(pat, ty);
                    // `let g = f;` with `f` given: `g` is given too.
                    if let Some(init) = init {
                        self.alias_given(pat, init);
                        self.changes_matched(init, pat);
                    }
                    // Like Zig's `var`, a mutable variable needs a type; an
                    // immutable one is a constant, and its literal may stay
                    // a literal (Q26.3).
                    let node = *self.b.program.file(self.file).hir.pat(pat);
                    if annotated.is_none()
                        && matches!(
                            node.kind,
                            PatKind::Binding {
                                mode: cyallo_hir::hir::BindingMode::ValueMut,
                                ..
                            }
                        )
                    {
                        self.lets.push((pat, node.span));
                    }
                    if let Some(otherwise) = otherwise {
                        let never = self.prim(Prim::Never);
                        self.expect(otherwise, never);
                    }
                }
                StmtKind::Expr { expr, semi } => {
                    let ty = self.expr(expr, None);
                    let ty = self.shallow(ty);
                    if self.kind(ty) == TyKind::Prim(Prim::Never) {
                        diverges = true;
                    }
                    // A block-like expression without `;` must give `()`.
                    if !semi && !matches!(self.kind(ty), TyKind::Prim(Prim::Never)) {
                        let unit = self.unit();
                        let span = self.span(expr);
                        self.coerce(ty, unit, span);
                    }
                }
                StmtKind::Item(_) | StmtKind::Empty | StmtKind::Error => {}
            }
        }
        diverges
    }

    /// A literal's type. `negative` is set for the operand of a `-`.
    pub(super) fn literal(
        &mut self,
        expr: ExprId,
        kind: LitKind,
        negative: bool,
        expected: Option<TyId>,
    ) -> TyId {
        match kind {
            LitKind::Bool(_) => self.prim(Prim::Bool),
            LitKind::Char => self.prim(Prim::Char),
            LitKind::Byte => self.prim(Prim::U8),
            LitKind::ByteStr => {
                let u8_ = self.prim(Prim::U8);
                let slice = self.intern(TyKind::Slice(u8_));
                self.intern(TyKind::Ref {
                    region: Region::Elided,
                    mutable: false,
                    inner: slice,
                })
            }
            LitKind::Str => {
                let var = self.fresh(VarKind::Str);
                if let Some(e) = expected {
                    let e = self.shallow(e);
                    if self.is_text_ref(e) {
                        self.unify(var, e);
                    }
                }
                var
            }
            LitKind::Int | LitKind::Float => {
                let span = self.span(expr);
                let program = self.b.program;
                let ty = match suffix(literal_text(program, self.file, span)) {
                    Some(name) => self.prim(name),
                    None if kind == LitKind::Int => self.fresh(VarKind::Int),
                    None => self.fresh(VarKind::Float),
                };
                if kind == LitKind::Int {
                    self.literals.push((span, ty, negative));
                }
                ty
            }
        }
    }
}
