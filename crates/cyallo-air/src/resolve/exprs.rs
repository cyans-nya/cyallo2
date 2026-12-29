//! Expressions, closures and blocks: the names they use and bind.

use super::{
    AirError, Barrier, CaptureTarget, Closure, ConstArg, DefId, Entry, ExprId, ExprKind, FieldName,
    HashMap, HashSet, ItemKind, LiteralRest, Lookup, PathSegment, Res, SegmentName, StmtId,
    StmtKind, Walker, flatten, to_index,
};

impl<'a, E: Extend<AirError>> Walker<'a, E> {
    pub(super) fn exprs(&mut self, list: cyallo_hir::hir::List<ExprId>) {
        for &expr in self.hir.list(list).iter() {
            self.expr(expr);
        }
    }

    pub(super) fn expr(&mut self, id: ExprId) {
        let kind = self.hir.expr(id).kind;
        match kind {
            ExprKind::Error
            | ExprKind::Lit(_)
            | ExprKind::Generated(_)
            | ExprKind::Underscore
            | ExprKind::Continue { .. } => {}
            ExprKind::Path(path) => {
                self.member_at = Some(id);
                let res = self.path_ref(path);
                self.member_at = None;
                if let Some(res) = res {
                    self.out.exprs.insert((self.file, id), res);
                }
            }
            ExprKind::GcRef { place, .. } => self.expr(place),
            ExprKind::Delete(inner) => self.expr(inner),
            ExprKind::Unary { operand, .. } => self.expr(operand),
            ExprKind::Alloc { value, .. } => self.expr(value),
            ExprKind::Tuple(list) | ExprKind::Array(list) => self.exprs(list),
            ExprKind::Repeat { value, count } => {
                self.expr(value);
                self.expr(count);
            }
            ExprKind::AnonLiteral { fields, rest } => self.literal(id, fields, rest),
            ExprKind::TypedLiteral { path, fields, rest } => {
                if let Some(res) = self.path_ref(path) {
                    self.out.exprs.insert((self.file, id), res);
                }
                self.literal(id, fields, rest);
            }
            ExprKind::Binary { first, rest } => {
                self.expr(first);
                for term in self.hir.list(rest).iter().copied() {
                    self.expr(term.operand);
                }
            }
            ExprKind::Assign { place, value, .. } => {
                self.expr(place);
                self.expr(value);
            }
            ExprKind::Cast { value, ty, .. } => {
                self.expr(value);
                self.ty(ty);
            }
            ExprKind::Call { callee, args } => {
                self.expr(callee);
                self.exprs(args);
            }
            ExprKind::MethodCall {
                receiver,
                method,
                generics,
                args,
            } => {
                self.member_at = Some(id);
                self.refer_traits(method.name);
                self.member_at = None;
                self.expr(receiver);
                if let Some(generics) = generics {
                    self.const_args(generics);
                }
                self.exprs(args);
            }
            ExprKind::Instantiate { target, args } => {
                self.expr(target);
                self.const_args(args);
            }
            ExprKind::ListInit {
                target,
                elements,
                count,
            } => {
                self.expr(target);
                self.exprs(elements);
                if let Some(count) = count {
                    self.expr(count);
                }
            }
            ExprKind::ObjectInit {
                target,
                fields,
                rest,
            } => {
                self.expr(target);
                self.literal(id, fields, rest);
            }
            ExprKind::Specialize { base, args } => {
                self.expr(base);
                self.const_args(args);
            }
            ExprKind::Field { base, .. } | ExprKind::TupleIndex { base, .. } => self.expr(base),
            ExprKind::Index { base, index } => {
                self.expr(base);
                self.expr(index);
            }
            ExprKind::Closure(closure) => self.closure(closure),
            ExprKind::If { arms, otherwise } => {
                // A condition's `let` bindings are seen by its own block only.
                for arm in self.hir.list(arms).iter().copied() {
                    self.push();
                    self.expr(arm.cond);
                    self.expr(arm.then);
                    self.pop();
                }
                if let Some(otherwise) = otherwise {
                    self.expr(otherwise);
                }
            }
            ExprKind::Let { pat, scrutinee } => {
                self.expr(scrutinee);
                self.bind_pat(pat);
            }
            ExprKind::Match { scrutinee, arms } => {
                self.expr(scrutinee);
                for arm in self.hir.list(arms).iter().copied() {
                    self.push();
                    self.bind_pat(arm.pat);
                    if let Some(guard) = arm.guard {
                        self.expr(guard);
                    }
                    self.expr(arm.body);
                    self.pop();
                }
            }
            ExprKind::Block { stmts, tail, .. } => self.block(stmts, tail),
            ExprKind::Loop { body, .. } => self.expr(body),
            ExprKind::Break { value, .. } | ExprKind::Return(value) => {
                if let Some(value) = value {
                    self.expr(value);
                }
            }
            ExprKind::Type(ty) => self.ty(ty),
        }
    }

    pub(super) fn literal(
        &mut self,
        literal: ExprId,
        fields: cyallo_hir::hir::List<cyallo_hir::hir::FieldInit>,
        rest: Option<LiteralRest>,
    ) {
        for (index, field) in self.hir.list(fields).iter().enumerate() {
            match (field.value, field.name) {
                (Some(value), _) => self.expr(value),
                (None, FieldName::Ident(name)) => {
                    let segment = PathSegment {
                        name: SegmentName::Ident(name.name),
                        span: name.span,
                    };
                    if let Some(res) = self.path(&[segment]) {
                        self.out
                            .shorthands
                            .insert((self.file, literal, to_index(index)), res);
                    }
                }
                (None, FieldName::Lang(_)) => {}
            }
        }
        if let Some(base) = rest.and_then(|r| r.base) {
            self.expr(base);
        }
    }

    pub(super) fn const_args(&mut self, args: cyallo_hir::hir::List<ConstArg>) {
        for arg in self.hir.list(args).iter().copied() {
            match arg {
                ConstArg::Type(ty) => self.ty(ty),
                ConstArg::Expr(expr) => self.expr(expr),
                ConstArg::Lifetime(lifetime) => self.use_lifetime(lifetime),
            }
        }
    }

    pub(super) fn closure(&mut self, closure: Closure) {
        // What the list brings into the body. Only a `proc` closure has one.
        let mut listed = Vec::new();
        let mut captures_self = false;
        if let Some(captures) = closure.captures {
            // One entry per variable, whatever its mode; `None` is `self`.
            let mut captured = HashSet::new();
            for capture in self.hir.list(captures).iter().copied() {
                let name = match capture.target {
                    CaptureTarget::Ident(name) => Some(name),
                    CaptureTarget::SelfValue => None,
                };
                if !captured.insert(name) {
                    self.errors.extend([AirError::DuplicateCapture {
                        file: self.file,
                        span: capture.span,
                    }]);
                    continue;
                }
                let Some(name) = name else {
                    if !self.has_self {
                        self.no_self(capture.span);
                    } else if self.needs_capture(SegmentName::SelfValue, true) {
                        self.not_captured(capture.span);
                    }
                    captures_self = true;
                    continue;
                };
                match self.lookup(name) {
                    Lookup::Found(entry) => listed.push((name, entry)),
                    Lookup::NotCaptured(entry) => {
                        self.not_captured(capture.span);
                        // Listed all the same, to report it only once.
                        listed.push((name, entry));
                    }
                    Lookup::Missing => self.errors.extend([AirError::Unresolved {
                        file: self.file,
                        span: capture.span,
                    }]),
                }
            }
        }
        let around = self.barrier;
        if closure.captures.is_some() {
            self.barrier = Some(Barrier {
                outer: self.locals.len(),
                captures_self,
            });
        }
        self.push();
        for (name, entry) in listed {
            self.bind(name, entry);
        }
        let mut taken = HashSet::new();
        for param in self.hir.list(closure.params).iter().copied() {
            if let Some(ty) = param.ty {
                self.ty(ty);
            }
            self.bind_param(param.pat, &mut taken);
        }
        self.opt_ty(closure.ret);
        self.expr(closure.body);
        self.pop();
        self.barrier = around;
    }

    /// A block: its items and `use`s first, visible in the whole block,
    /// then its statements in order.
    pub(super) fn block(&mut self, stmts: cyallo_hir::hir::List<StmtId>, tail: Option<ExprId>) {
        self.push();
        let stmts = self.hir.list(stmts);
        let mut items = Vec::new();
        let mut declared = HashMap::new();
        let mut imports = Vec::new();
        for &stmt in stmts {
            if let StmtKind::Item(item) = self.hir.stmt(stmt).kind {
                let def = DefId {
                    file: self.file,
                    item,
                };
                let named = match self.hir.item(item).kind {
                    ItemKind::Const { name, .. } => Some(name),
                    ItemKind::Routine(r) => Some(r.name),
                    ItemKind::Use(tree) => {
                        flatten(self.hir, self.module, self.file, tree, &[], &mut imports);
                        None
                    }
                    ItemKind::Mod { name, .. } => {
                        self.errors.extend([AirError::ModuleInBlock {
                            file: self.file,
                            span: name.span,
                        }]);
                        None
                    }
                    ItemKind::Impl { .. } | ItemKind::Error => None,
                };
                if let Some(name) = named {
                    self.declare(name.name, name.span, Res::Def(def), &mut declared);
                    self.bind(name.name, Entry::Def(def));
                }
                items.push(def);
            }
        }
        self.imports(imports, &mut declared);
        // An item in the block sees the same, but none of the variables.
        let item_scopes = self.item_scopes();
        for def in items {
            let mut walker = Walker::new(
                self.program,
                self.scopes,
                self.traits,
                self.out,
                self.errors,
                def,
                self.module,
            );
            walker.locals.clone_from(&item_scopes);
            walker.item(def.item);
            self.out.add_def(def, self.module);
        }
        for &stmt in stmts {
            match self.hir.stmt(stmt).kind {
                StmtKind::Let {
                    pat,
                    ty,
                    init,
                    otherwise,
                } => {
                    if let Some(init) = init {
                        self.expr(init);
                    }
                    if let Some(otherwise) = otherwise {
                        self.expr(otherwise);
                    }
                    self.opt_ty(ty);
                    self.bind_pat(pat);
                }
                StmtKind::Expr { expr, .. } => self.expr(expr),
                StmtKind::Item(_) | StmtKind::Empty | StmtKind::Error => {}
            }
        }
        if let Some(tail) = tail {
            self.expr(tail);
        }
        self.pop();
    }
}
