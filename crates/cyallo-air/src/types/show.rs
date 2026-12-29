//! Writing types as Cyallo would, for messages and the playground.

use super::{
    DefId, FileId, GenericParamKind, GenericSig, ItemKind, LitTy, ParamKind, ParamSig, PointerKind,
    Program, Region, Resolution, RoutineKind, RoutineSig, SelfMode, ShapeKind, TyArg, TyId, TyKind,
    TypeId, TypeTable, VAR_FLAG, Written, generics_of, given_up_header, span_text,
};

impl TypeTable {
    /// `ty` as Cyallo would write it.
    pub fn display(&self, program: &Program, ty: TyId) -> String {
        let mut out = String::new();
        Show {
            table: self,
            program,
            paths: None,
        }
        .ty(&mut out, ty);
        out
    }

    /// [`Self::display`], with every item's full path.
    pub(crate) fn display_qualified(
        &self,
        program: &Program,
        resolution: &Resolution,
        ty: TyId,
    ) -> String {
        let mut out = String::new();
        Show {
            table: self,
            program,
            paths: Some(resolution),
        }
        .ty(&mut out, ty);
        out
    }

    /// The signature of the routine `def` as Cyallo would write it, from
    /// the brackets on: `['a, T: Ord](x: &'a T) -> T`.
    pub fn display_routine(&self, program: &Program, sig: &RoutineSig) -> String {
        let show = Show {
            table: self,
            program,
            paths: None,
        };
        let mut out = String::new();
        if !sig.generics.is_empty() {
            out.push('[');
            for (i, generic) in sig.generics.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                match generic {
                    GenericSig::Type { name, bound, .. } => {
                        out.push_str(&program.name(*name));
                        if let Some(bound) = bound {
                            out.push_str(": ");
                            show.ty(&mut out, *bound);
                        }
                    }
                    GenericSig::Lifetime { name, outlives } => {
                        out.push_str(&program.name(*name));
                        for (j, other) in outlives.iter().enumerate() {
                            out.push_str(if j == 0 { ": " } else { " + " });
                            out.push_str(&program.name(*other));
                        }
                    }
                }
            }
            out.push(']');
        }
        out.push('(');
        for (i, param) in sig.params.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            match param {
                ParamSig::Value(ty) | ParamSig::SelfTyped(ty) => show.ty(&mut out, *ty),
                ParamSig::Const { name, ty, .. } => {
                    out.push_str("const ");
                    out.push_str(&program.name(*name));
                    out.push_str(": ");
                    show.ty(&mut out, *ty);
                }
                ParamSig::SelfShort(mode) => out.push_str(match mode {
                    SelfMode::Value => "self",
                    SelfMode::Ref => "&self",
                    SelfMode::RefMut => "&mut self",
                }),
                ParamSig::Lifetime(name) => out.push_str(&program.name(*name)),
            }
        }
        out.push_str(") -> ");
        show.ty(&mut out, sig.ret);
        out
    }
}

/// Writes types as Cyallo would.
struct Show<'a> {
    table: &'a TypeTable,
    program: &'a Program,
    /// Where items are, to write their full paths.
    paths: Option<&'a Resolution>,
}

impl Show<'_> {
    fn ty(&self, out: &mut String, ty: TyId) {
        // A variable's kind lives only as long as the body that made it, so
        // an error that outlived the body may hold one that means nothing.
        if ty.0 & VAR_FLAG != 0 {
            out.push('_');
            return;
        }
        match self.table.kind(ty) {
            TyKind::Error => out.push_str("{error}"),
            TyKind::Prim(p) => out.push_str(p.name()),
            TyKind::Ranged(range) => {
                use std::fmt::Write as _;
                let _ = write!(out, "{range}");
            }
            TyKind::InRange { base, start, end } => {
                self.ty(out, *base);
                out.push_str(" in ");
                if let Some(start) = start {
                    self.written(out, *start);
                }
                out.push_str("..");
                if let Some(end) = end {
                    out.push('=');
                    self.written(out, *end);
                }
            }
            TyKind::Tuple(items) => {
                out.push('(');
                self.list(out, items, ", ");
                if items.len() == 1 {
                    out.push(',');
                }
                out.push(')');
            }
            TyKind::Array { elem, len } => {
                out.push('[');
                self.written(out, *len);
                out.push(']');
                self.ty(out, *elem);
            }
            TyKind::Slice(elem) => {
                out.push_str("[]");
                self.ty(out, *elem);
            }
            TyKind::Ref {
                region,
                mutable,
                inner,
            } => {
                out.push('&');
                match region {
                    Region::Named(name) => {
                        out.push_str(&self.program.name(*name));
                        out.push(' ');
                    }
                    Region::Anonymous => out.push_str("'_ "),
                    Region::Elided | Region::Inferred => {}
                }
                if *mutable {
                    out.push_str("mut ");
                }
                self.ty(out, *inner);
            }
            TyKind::Pointer { kind, inner } => {
                out.push_str(match kind {
                    PointerKind::Gc => "gc ",
                    PointerKind::Rc => "rc ",
                    PointerKind::WeakGc => "weak gc ",
                    PointerKind::WeakRc => "weak rc ",
                    PointerKind::PinnedGc => "pinned gc ",
                    PointerKind::IndirectGc => "indirect gc ",
                    PointerKind::FrozenGc => "frozen gc ",
                    PointerKind::GcRef => "gc ref ",
                    PointerKind::FrozenGcRef => "frozen gc ref ",
                });
                self.ty(out, *inner);
            }
            TyKind::Named(def) | TyKind::Const(def) => out.push_str(&self.def_name(*def)),
            TyKind::Apply { def, args } => {
                out.push_str(&self.def_name(*def));
                out.push('(');
                for (i, arg) in args.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    match arg {
                        TyArg::Ty(ty) => self.ty(out, *ty),
                        TyArg::Value(written) => self.written(out, *written),
                        TyArg::Region(region) => out.push_str(&match region {
                            Region::Named(name) => self.program.name(*name),
                            Region::Anonymous | Region::Elided | Region::Inferred => {
                                "'_".to_owned()
                            }
                        }),
                    }
                }
                out.push(')');
            }
            TyKind::Param { def, index } => out.push_str(&self.generic_name(*def, *index)),
            TyKind::ConstParam { def, index } => out.push_str(&self.param_name(*def, *index)),
            TyKind::SelfTy(_) => out.push_str("Self"),
            TyKind::Deferred(file, ty) => out.push_str(&self.text(*file, *ty)),
            TyKind::Projection { base, name } => {
                self.ty(out, *base);
                out.push_str("::");
                out.push_str(&self.program.name(*name));
            }
            TyKind::Inline(file, ty) => out.push_str(&self.text(*file, *ty)),
            TyKind::Constrained { base, constraints } => {
                self.ty(out, *base);
                out.push('[');
                for (i, (name, ty)) in constraints.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    out.push_str(&self.program.name(*name));
                    out.push_str(" = ");
                    self.ty(out, *ty);
                }
                out.push(']');
            }
            TyKind::Shape {
                kind,
                site,
                fields,
                open,
                given_up,
            } => {
                // An anonymous record, as the literal that made it.
                let anonymous = *kind == ShapeKind::Record && site.is_none();
                if anonymous {
                    out.push_str(".{");
                } else {
                    out.push_str(match kind {
                        ShapeKind::Record => "record",
                        ShapeKind::Object => "object",
                        ShapeKind::Dynamic => "dynamic",
                    });
                    given_up_header(out, *given_up);
                    out.push_str(" {");
                }
                for (i, field) in fields.iter().enumerate() {
                    out.push_str(if i == 0 { " " } else { ", " });
                    out.push_str(&self.program.name(field.name));
                    if field.optional {
                        out.push('?');
                    }
                    out.push_str(": ");
                    self.ty(out, field.ty);
                }
                if *open {
                    out.push_str(if fields.is_empty() { " .." } else { ", .." });
                }
                out.push_str(if anonymous && fields.is_empty() {
                    "}"
                } else {
                    " }"
                });
            }
            TyKind::Enum(variants, given_up, _) => {
                out.push_str("enum");
                given_up_header(out, *given_up);
                out.push_str(" {");
                for (i, (name, payload)) in variants.iter().enumerate() {
                    out.push_str(if i == 0 { " " } else { ", " });
                    out.push_str(&self.program.name(*name));
                    if let Some(payload) = payload {
                        out.push_str(": ");
                        self.ty(out, *payload);
                    }
                }
                out.push_str(" }");
            }
            TyKind::Dyn(bounds, region) => {
                out.push_str("dyn ");
                self.list(out, bounds, " + ");
                match region {
                    Region::Named(name) => {
                        out.push_str(" + ");
                        out.push_str(&self.program.name(*name));
                    }
                    Region::Anonymous => out.push_str(" + '_"),
                    Region::Elided | Region::Inferred => {}
                }
            }
            TyKind::Bounds(bounds) => self.list(out, bounds, " + "),
            TyKind::Maybe(inner) => {
                out.push('?');
                self.ty(out, *inner);
            }
            TyKind::Var(_) | TyKind::Unknown => out.push('_'),
            TyKind::Literal(LitTy::Int) => out.push_str("{integer}"),
            TyKind::Literal(LitTy::Float) => out.push_str("{float}"),
            TyKind::Routine { kind, params, ret } => {
                out.push_str(match kind {
                    RoutineKind::Fn => "fn(",
                    RoutineKind::Proc => "proc(",
                    RoutineKind::UnsafeProc => "unsafe proc(",
                });
                self.list(out, params, ", ");
                out.push_str(") -> ");
                self.ty(out, *ret);
            }
        }
    }

    fn list(&self, out: &mut String, items: &[TyId], sep: &str) {
        for (i, &item) in items.iter().enumerate() {
            if i > 0 {
                out.push_str(sep);
            }
            self.ty(out, item);
        }
    }

    fn written(&self, out: &mut String, written: Written) {
        let (file, span) = match written {
            // A `$` names no value, so the value it stands for is shown.
            Written::Expr(file, expr)
                if matches!(
                    self.program.file(file).hir.expr(expr).kind,
                    cyallo_hir::hir::ExprKind::Generated(_)
                ) && self.table.counts.contains_key(&written) =>
            {
                out.push_str(&self.table.counts[&written].to_string());
                return;
            }
            Written::Expr(file, expr) => (file, self.program.file(file).hir.expr(expr).span),
            Written::Path(file, ty) => (file, self.program.file(file).hir.ty(ty).span),
            Written::Count(n) => {
                out.push_str(&n.to_string());
                return;
            }
            // What it evaluated to for its call, or as written.
            Written::Applied(id) => {
                if let Some(n) = self.table.counts.get(&written) {
                    out.push_str(&n.to_string());
                    return;
                }
                let applied = self.table.applied(id);
                let span = self.program.file(applied.file).hir.expr(applied.expr).span;
                (applied.file, span)
            }
        };
        out.push_str(&span_text(self.program, file, span));
    }

    fn text(&self, file: FileId, ty: TypeId) -> String {
        span_text(self.program, file, self.program.file(file).hir.ty(ty).span)
    }

    fn def_name(&self, def: DefId) -> String {
        if let Some(resolution) = self.paths {
            return crate::paths::item_path(self.program, resolution, def);
        }
        let hir = &self.program.file(def.file).hir;
        crate::resolve::item_name(hir, def.item)
            .map_or_else(|| "?".to_owned(), |(name, _)| self.program.name(name))
    }

    fn generic_name(&self, def: DefId, index: u32) -> String {
        let hir = &self.program.file(def.file).hir;
        let generics = generics_of(hir, def.item);
        match hir.list(generics).get(index as usize).map(|g| g.kind) {
            Some(GenericParamKind::Type { name, .. }) => self.program.name(name.name),
            _ => "?".to_owned(),
        }
    }

    fn param_name(&self, def: DefId, index: u32) -> String {
        let hir = &self.program.file(def.file).hir;
        match hir.item(def.item).kind {
            ItemKind::Routine(routine) => match hir.list(routine.params).get(index as usize) {
                Some(param) => match param.kind {
                    ParamKind::Const { name, .. } => self.program.name(name.name),
                    _ => "?".to_owned(),
                },
                None => "?".to_owned(),
            },
            _ => "?".to_owned(),
        }
    }
}
