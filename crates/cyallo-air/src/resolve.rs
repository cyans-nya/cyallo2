//! Resolving the names inside items: locals, parameters and paths in
//! bodies, types and patterns.
//!
//! *Assumed (follows Rust):* a `let` binding is visible after its
//! statement, a match arm's bindings in its guard and body, and an
//! `if let` condition's bindings in the `then` block. A bare name in a
//! pattern that names a `const` item is a path pattern, not a new binding.
//! Items in a block see the module's names, not the block's locals.
//!
//! Method names and field names are not resolved: that needs types. Labels
//! are not resolved either.
//!
//! OPEN: worlds. A world's imports name what a host binds, so the inside of
//! `world { .. }` is not resolved yet.

use std::collections::{HashMap, HashSet};

use cyallo_hir::hir::{
    BindingName, CaptureTarget, Closure, ConstArg, ExprKind, FieldName, GenericParam, ItemKind,
    LiteralRest, ParamKind, PatKind, PathRef, PathSegment, Routine, SegmentName, StmtKind,
    TypeKind,
};
use cyallo_hir::{ExprId, Hir, ItemId, LangItem, PatId, StmtId, TypeId};
use cyallo_lexer::{Span, Symbol};

use crate::error::AirError;
use crate::program::{FileId, ModuleId, Program, to_index};
use crate::res::{DefId, Local, Res};
use crate::scope::{PathError, Scopes};

/// Something an item refers to, for reachability.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Reference {
    /// An item.
    Def(DefId),
    /// A lang item, found through the lang-item table.
    Lang(LangItem),
}

/// An `impl` block and the items its header names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImplInfo {
    /// The `impl` item.
    pub def: DefId,
    /// The item its self type names, if any: `List` in `impl List(T)`.
    pub self_def: Option<DefId>,
    /// The trait's item, for `impl Trait for Type`.
    pub trait_def: Option<DefId>,
}

/// Every resolved name of a program.
#[derive(Debug, Default)]
pub struct Resolution {
    /// Path expressions, and the paths of typed literals.
    pub exprs: HashMap<(FileId, ExprId), Res>,
    /// Path types.
    pub types: HashMap<(FileId, TypeId), Res>,
    /// Path patterns, and bare names that name a `const`.
    pub pats: HashMap<(FileId, PatId), Res>,
    /// The shorthand field `x` of a literal `.{ x }`: (literal, field
    /// index).
    pub shorthands: HashMap<(FileId, ExprId, u32), Res>,
    /// What each item refers to, in the order first seen. The items of an
    /// `impl` and the members of a trait count as part of it.
    pub references: HashMap<DefId, Vec<Reference>>,
    /// Every `impl` block.
    pub impls: Vec<ImplInfo>,
    /// Every item that can be reached by name or is an `impl`, with the
    /// module it is in.
    pub defs: Vec<(DefId, ModuleId)>,
    /// The items in `defs`, to add each only once.
    seen: HashSet<DefId>,
}

impl Resolution {
    /// Adds `def` to `defs` unless it is there already.
    fn add_def(&mut self, def: DefId, module: ModuleId) {
        if self.seen.insert(def) {
            self.defs.push((def, module));
        }
    }
}

/// Resolves every item of every module.
pub fn resolve(program: &Program, scopes: &Scopes, errors: &mut Vec<AirError>) -> Resolution {
    let mut resolution = Resolution::default();
    for (index, module) in program.modules.iter().enumerate() {
        let module_id = ModuleId(to_index(index));
        let hir = &program.file(module.file).hir;
        for &item in hir.list(module.items) {
            let def = DefId {
                file: module.file,
                item,
            };
            let mut walker = Walker::new(program, scopes, &mut resolution, errors, def, module_id);
            walker.item(item);
        }
    }
    resolution
}

/// One entry of a local scope.
#[derive(Clone, Copy)]
enum Entry {
    Local(Local),
    Def(DefId),
}

/// Walks one item, with a stack of local scopes.
struct Walker<'a> {
    program: &'a Program,
    scopes: &'a Scopes,
    out: &'a mut Resolution,
    errors: &'a mut Vec<AirError>,
    hir: &'a Hir,
    file: FileId,
    module: ModuleId,
    /// The item whose references are being collected.
    owner: DefId,
    locals: Vec<Vec<(Symbol, Entry)>>,
}

impl<'a> Walker<'a> {
    fn new(
        program: &'a Program,
        scopes: &'a Scopes,
        out: &'a mut Resolution,
        errors: &'a mut Vec<AirError>,
        owner: DefId,
        module: ModuleId,
    ) -> Self {
        Self {
            program,
            scopes,
            out,
            errors,
            hir: &program.file(owner.file).hir,
            file: owner.file,
            module,
            owner,
            locals: Vec::new(),
        }
    }

    // ---- Scopes ----

    fn push(&mut self) {
        self.locals.push(Vec::new());
    }

    fn pop(&mut self) {
        self.locals.pop();
    }

    fn bind(&mut self, name: Symbol, entry: Entry) {
        if self.locals.is_empty() {
            self.push();
        }
        if let Some(scope) = self.locals.last_mut() {
            scope.push((name, entry));
        }
    }

    /// The innermost local named `name`.
    fn local(&self, name: Symbol) -> Option<Res> {
        self.locals.iter().rev().find_map(|scope| {
            scope
                .iter()
                .rev()
                .find(|(n, _)| *n == name)
                .map(|&(_, entry)| match entry {
                    Entry::Local(local) => Res::Local(local),
                    Entry::Def(def) => Res::Def(def),
                })
        })
    }

    /// Records that the current item refers to `res`.
    fn refer(&mut self, res: Res) {
        let reference = match res {
            Res::Def(def) | Res::Variant { def, .. } | Res::Deferred { base: Some(def) } => {
                Reference::Def(def)
            }
            Res::Lang(item) => Reference::Lang(item),
            _ => return,
        };
        let list = self.out.references.entry(self.owner).or_default();
        if !list.contains(&reference) {
            list.push(reference);
        }
    }

    /// Resolves a written path, reporting it if it names nothing.
    fn path(&mut self, segments: &[PathSegment]) -> Option<Res> {
        let result = {
            let local = |name| self.local(name);
            self.scopes
                .resolve_path(self.program, self.module, segments, &local)
        };
        match result {
            Ok(res) => {
                self.refer(res);
                Some(res)
            }
            Err(PathError::NotFound(span)) => {
                self.errors.push(AirError::Unresolved {
                    file: self.file,
                    span,
                });
                None
            }
            Err(PathError::SuperAtRoot(span)) => {
                self.errors.push(AirError::SuperAtRoot {
                    file: self.file,
                    span,
                });
                None
            }
        }
    }

    fn path_ref(&mut self, path: PathRef) -> Option<Res> {
        match path {
            PathRef::Written(path) => {
                let segments = self.hir.list(path.segments).to_vec();
                self.path(&segments)
            }
            PathRef::Lang(item) => {
                let res = Res::Lang(item);
                self.refer(res);
                Some(res)
            }
        }
    }

    // ---- Items ----

    fn item(&mut self, id: ItemId) {
        let item = *self.hir.item(id);
        match item.kind {
            ItemKind::Const { ty, value, .. } => {
                self.opt_ty(ty);
                if let Some(value) = value {
                    self.expr(value);
                }
            }
            ItemKind::Routine(routine) => self.routine(id, routine),
            ItemKind::Impl {
                generics,
                trait_ref,
                self_ty,
                items,
            } => {
                self.push();
                self.generics(id, generics);
                let trait_def = trait_ref.and_then(|t| self.ty_def(t));
                let self_def = self.ty_def(self_ty);
                self.out.impls.push(ImplInfo {
                    def: DefId {
                        file: self.file,
                        item: id,
                    },
                    self_def,
                    trait_def,
                });
                for &member in self.hir.list(items) {
                    self.item(member);
                }
                self.pop();
            }
            ItemKind::Mod { .. } | ItemKind::Use(_) | ItemKind::Error => {}
        }
        if self.locals.is_empty() {
            let def = DefId {
                file: self.file,
                item: id,
            };
            if def == self.owner {
                self.out.add_def(def, self.module);
            }
        }
    }

    /// Resolves a type and returns the item it names, if it is a path to
    /// one: `List` in `List(T)`.
    fn ty_def(&mut self, ty: TypeId) -> Option<DefId> {
        self.ty(ty);
        match self.out.types.get(&(self.file, ty)) {
            Some(Res::Def(def)) => Some(*def),
            _ => None,
        }
    }

    fn generics(&mut self, def_item: ItemId, generics: cyallo_hir::hir::List<GenericParam>) {
        let def = DefId {
            file: self.file,
            item: def_item,
        };
        let params: Vec<GenericParam> = self.hir.list(generics).to_vec();
        for (index, param) in params.iter().enumerate() {
            self.bind(
                param.name.name,
                Entry::Local(Local::GenericParam {
                    def,
                    index: to_index(index),
                }),
            );
        }
        for param in &params {
            self.opt_ty(param.bound);
        }
    }

    fn routine(&mut self, id: ItemId, routine: Routine) {
        let def = DefId {
            file: self.file,
            item: id,
        };
        self.push();
        self.generics(id, routine.generics);
        let params = self.hir.list(routine.params).to_vec();
        for (index, param) in params.iter().enumerate() {
            match param.kind {
                ParamKind::Value { pat, ty } => {
                    self.ty(ty);
                    self.bind_pat(pat);
                }
                ParamKind::Const { name, ty } => {
                    self.ty(ty);
                    self.bind(
                        name.name,
                        Entry::Local(Local::ConstParam {
                            def,
                            index: to_index(index),
                        }),
                    );
                }
                ParamKind::SelfShort(_) => {}
                ParamKind::SelfTyped(ty) => self.ty(ty),
            }
        }
        self.opt_ty(routine.ret);
        if let Some(body) = routine.body {
            self.expr(body);
        }
        self.pop();
    }

    // ---- Expressions ----

    fn exprs(&mut self, list: cyallo_hir::hir::List<ExprId>) {
        for &expr in self.hir.list(list).to_vec().iter() {
            self.expr(expr);
        }
    }

    fn expr(&mut self, id: ExprId) {
        let kind = self.hir.expr(id).kind;
        match kind {
            ExprKind::Error
            | ExprKind::Lit(_)
            | ExprKind::Generated(_)
            | ExprKind::Underscore
            | ExprKind::Continue { .. } => {}
            ExprKind::Path(path) => {
                if let Some(res) = self.path_ref(path) {
                    self.out.exprs.insert((self.file, id), res);
                }
            }
            ExprKind::Paren(inner) | ExprKind::Delete(inner) => self.expr(inner),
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
            ExprKind::Binary { lhs, rhs, .. } => {
                self.expr(lhs);
                self.expr(rhs);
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
                generics,
                args,
                ..
            } => {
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
            ExprKind::If {
                cond,
                then,
                otherwise,
            } => {
                self.push();
                self.expr(cond);
                self.expr(then);
                self.pop();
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
                for arm in self.hir.list(arms).to_vec() {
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

    fn literal(
        &mut self,
        literal: ExprId,
        fields: cyallo_hir::hir::List<cyallo_hir::hir::FieldInit>,
        rest: Option<LiteralRest>,
    ) {
        for (index, field) in self.hir.list(fields).to_vec().iter().enumerate() {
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

    fn const_args(&mut self, args: cyallo_hir::hir::List<ConstArg>) {
        for arg in self.hir.list(args).to_vec() {
            match arg {
                ConstArg::Type(ty) => self.ty(ty),
                ConstArg::Expr(expr) => self.expr(expr),
            }
        }
    }

    fn closure(&mut self, closure: Closure) {
        if let Some(captures) = closure.captures {
            for capture in self.hir.list(captures).to_vec() {
                if let CaptureTarget::Ident(name) = capture.target
                    && self.local(name).is_none()
                {
                    self.errors.push(AirError::Unresolved {
                        file: self.file,
                        span: capture.span,
                    });
                }
            }
        }
        self.push();
        for param in self.hir.list(closure.params).to_vec() {
            if let Some(ty) = param.ty {
                self.ty(ty);
            }
            self.bind_pat(param.pat);
        }
        self.opt_ty(closure.ret);
        self.expr(closure.body);
        self.pop();
    }

    /// A block: its items first, visible in the whole block, then its
    /// statements in order.
    fn block(&mut self, stmts: cyallo_hir::hir::List<StmtId>, tail: Option<ExprId>) {
        self.push();
        let stmts = self.hir.list(stmts).to_vec();
        let mut items = Vec::new();
        for &stmt in &stmts {
            if let StmtKind::Item(item) = self.hir.stmt(stmt).kind {
                let def = DefId {
                    file: self.file,
                    item,
                };
                match self.hir.item(item).kind {
                    ItemKind::Const { name, .. } => self.bind(name.name, Entry::Def(def)),
                    ItemKind::Routine(r) => self.bind(r.name.name, Entry::Def(def)),
                    _ => {}
                }
                items.push(def);
            }
        }
        for def in items {
            let mut walker = Walker::new(
                self.program,
                self.scopes,
                self.out,
                self.errors,
                def,
                self.module,
            );
            walker.item(def.item);
            self.out.add_def(def, self.module);
        }
        for stmt in stmts {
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

    // ---- Patterns ----

    /// Resolves the paths in a pattern and binds its names.
    fn bind_pat(&mut self, id: PatId) {
        let kind = self.hir.pat(id).kind;
        match kind {
            PatKind::Error | PatKind::Wild | PatKind::Rest | PatKind::Lit { .. } => {}
            PatKind::Binding { name, sub, .. } => {
                if let BindingName::Ident(ident) = name {
                    let names_const = if sub.is_none() {
                        self.names_const(ident.name)
                    } else {
                        None
                    };
                    if let Some(res) = names_const {
                        self.refer(res);
                        self.out.pats.insert((self.file, id), res);
                    } else {
                        self.bind(
                            ident.name,
                            Entry::Local(Local::Binding {
                                file: self.file,
                                pat: id,
                            }),
                        );
                    }
                }
                if let Some(sub) = sub {
                    self.bind_pat(sub);
                }
            }
            PatKind::Range { start, end, .. } => {
                if let Some(start) = start {
                    self.bind_pat(start);
                }
                if let Some(end) = end {
                    self.bind_pat(end);
                }
            }
            PatKind::Path(path) => {
                if let Some(res) = self.path_ref(path) {
                    self.out.pats.insert((self.file, id), res);
                }
            }
            PatKind::Tuple(list) | PatKind::Or(list) => {
                for pat in self.hir.list(list).to_vec() {
                    self.bind_pat(pat);
                }
            }
            PatKind::Paren(inner) => self.bind_pat(inner),
            PatKind::TupleStruct { path, elems } => {
                if let Some(res) = self.path_ref(path) {
                    self.out.pats.insert((self.file, id), res);
                }
                for pat in self.hir.list(elems).to_vec() {
                    self.bind_pat(pat);
                }
            }
            PatKind::Struct { path, fields, .. } => {
                if let Some(res) = self.path_ref(path) {
                    self.out.pats.insert((self.file, id), res);
                }
                for field in self.hir.list(fields).to_vec() {
                    self.bind_pat(field.pat);
                }
            }
            PatKind::AnonStruct { fields, .. } => {
                for field in self.hir.list(fields).to_vec() {
                    self.bind_pat(field.pat);
                }
            }
        }
    }

    /// `Some(res)` if `name`, written alone in a pattern, names a `const`
    /// item (not a local), so it is a path pattern rather than a binding.
    fn names_const(&self, name: Symbol) -> Option<Res> {
        if self.local(name).is_some() {
            return None;
        }
        match self.scopes.module(self.module).get(name)? {
            Res::Def(def) => match self.program.file(def.file).hir.item(def.item).kind {
                ItemKind::Const { .. } => Some(Res::Def(def)),
                _ => None,
            },
            Res::Variant { def, index } => Some(Res::Variant { def, index }),
            _ => None,
        }
    }

    // ---- Types ----

    fn opt_ty(&mut self, ty: Option<TypeId>) {
        if let Some(ty) = ty {
            self.ty(ty);
        }
    }

    fn types(&mut self, list: cyallo_hir::hir::List<TypeId>) {
        for ty in self.hir.list(list).to_vec() {
            self.ty(ty);
        }
    }

    fn ty(&mut self, id: TypeId) {
        let kind = self.hir.ty(id).kind;
        match kind {
            TypeKind::Error | TypeKind::World(_) => {}
            TypeKind::Path { path, args } => {
                let segments = self.hir.list(path.segments).to_vec();
                if let Some(res) = self.path(&segments) {
                    self.out.types.insert((self.file, id), res);
                }
                if let Some(args) = args {
                    self.const_args(args);
                }
            }
            TypeKind::Paren(inner)
            | TypeKind::Slice(inner)
            | TypeKind::Dyn(inner)
            | TypeKind::Ref { inner, .. }
            | TypeKind::Pointer { inner, .. } => self.ty(inner),
            TypeKind::Tuple(list) | TypeKind::Bounds(list) => self.types(list),
            TypeKind::Array { elem, len } => {
                self.ty(elem);
                self.expr(len);
            }
            TypeKind::Shape { fields, .. } => {
                for field in self.hir.list(fields).to_vec() {
                    self.ty(field.ty);
                }
            }
            TypeKind::Enum(variants) => {
                for variant in self.hir.list(variants).to_vec() {
                    self.opt_ty(variant.payload);
                }
            }
            TypeKind::Trait(items) => {
                for member in self.hir.list(items).to_vec() {
                    self.item(member);
                }
            }
            TypeKind::Routine { params, ret, .. } => {
                self.types(params);
                self.opt_ty(ret);
            }
        }
    }
}

/// The span of an item's name, for messages.
pub fn item_name(hir: &Hir, item: ItemId) -> Option<(Symbol, Span)> {
    match hir.item(item).kind {
        ItemKind::Const { name, .. } => Some((name.name, name.span)),
        ItemKind::Routine(routine) => Some((routine.name.name, routine.name.span)),
        ItemKind::Mod { name, .. } => Some((name.name, name.span)),
        _ => None,
    }
}
