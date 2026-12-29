//! Building MIR from typed AIR: one body for each routine, `const` value
//! and closure.
//!
//! Expressions are lowered as rustc's MIR builder lowers THIR:
//! [`Builder::into`] writes an expression's value to a place, and the
//! control-flow forms (`if`, `match`, `loop`, blocks, `&&`, calls) make
//! blocks as they go. What HIR desugared is lowered as AIR checked it:
//! `for` and `?` are calls of trait members, and a range literal is a
//! record.
//!
//! **Scopes and drops.** Each block and each statement is a scope. Leaving
//! one, normally or by `break`, `continue` or `return`, drops what it
//! declared that isn't `Copy`, newest first, then frees each local's
//! storage. A temporary lives until the end of its statement, as in Rust.
//! Every such `drop` is written whether or not the value was moved; drop
//! elaboration ([`crate::drops`]) removes the ones that can't run and
//! guards the ones that may.
//!
//! *Assumed:* a call never unwinds, so no block has a cleanup path yet
//! (panics and cleanup, Q28, are not designed for MIR). A `match` tests
//! its arms in order, one after another, rather than through a decision
//! tree.

mod closure;
mod expr;
mod hold;
mod matches;

use crate::map::{Map, Set, map_in, set_in};
use crate::mir::MirAlloc;
use derive_where::derive_where;

use cyallo_air::program::{FileId, Program};
use cyallo_air::res::DefId;
use cyallo_air::types::{ConstClass, TyId, TyKind};
use cyallo_air::{AnalysisRef, LangItems};
use cyallo_hir::hir::{
    BindingMode, BindingName, ExprKind, ItemKind, Label, ParamKind, PatKind, StmtKind,
};
use cyallo_hir::{ExprId, Hir, PatId, StmtId};
use cyallo_lexer::{Span, Symbol};

use crate::Mir;
use crate::error::MirError;
use crate::mir::{
    BlockData, BlockId, Body, BodyId, BodyOwner, Borrow, Constant, LocalDecl, LocalId, LocalKind,
    LocalName, Operand, Place, Rvalue, Statement, StatementKind, Terminator, TerminatorKind,
};
use crate::ty::Types;

use closure::ClosureEnv;

/// Builds the MIR of every body, or of those in `only`.
pub(crate) fn build_all<A: MirAlloc>(
    program: &Program,
    analysis: AnalysisRef<'_>,
    only: Option<FileId>,
    alloc: A,
) -> Mir<A> {
    let mut mir = Mir::new_in(alloc);
    for (index, source) in program.files.iter().enumerate() {
        let file = FileId(index as u32);
        if only.is_some_and(|f| f != file) {
            continue;
        }
        for item in source.hir.item_ids() {
            build_item(program, analysis, &mut mir, DefId { file, item }, false);
        }
    }
    mir
}

/// Builds the body of the routine or `const` item `def`, and its
/// closures', into `mir`. False if it has none to build: a type-building
/// `fn` or a routine with no body, a `const` that isn't a value, or
/// another item.
pub(crate) fn build_item<A: MirAlloc>(
    program: &Program,
    analysis: AnalysisRef<'_>,
    mir: &mut Mir<A>,
    def: DefId,
    checking: bool,
) -> bool {
    let file = def.file;
    let node = program.file(file).hir.item(def.item);
    match node.kind {
        ItemKind::Routine(routine) => {
            // A type-building `fn` runs only while checking (Q44.8).
            let builds_type = analysis
                .types
                .routines
                .get(&def)
                .is_none_or(|s| s.builds_type);
            let (Some(body), false) = (routine.body, builds_type && !checking) else {
                return false;
            };
            let cx = Cx::new(program, analysis, file);
            let mut b = Builder::new(cx, mir, BodyOwner::Routine(def), node.span);
            b.routine(def, routine.params, body);
            b.finish();
            true
        }
        ItemKind::Const {
            value: Some(value), ..
        } if analysis.types.consts.get(&def) == Some(&ConstClass::Value)
            || (checking && analysis.types.consts.get(&def) == Some(&ConstClass::Computed)) =>
        {
            let cx = Cx::new(program, analysis, file);
            let mut b = Builder::new(cx, mir, BodyOwner::Const(def), node.span);
            b.const_value(value);
            b.finish();
            true
        }
        _ => false,
    }
}

/// Builds the body of `expr`, written in a type in the item `owner`, into
/// `mir`, as a `const` of its own run while checking (Q44.8).
pub(crate) fn build_anon<A: MirAlloc>(
    program: &Program,
    analysis: AnalysisRef<'_>,
    mir: &mut Mir<A>,
    owner: DefId,
    expr: ExprId,
) {
    let cx = Cx::new(program, analysis, owner.file);
    let span = cx.hir.expr(expr).span;
    let mut b = Builder::new(cx, mir, BodyOwner::Anon { owner, expr }, span);
    b.const_value(expr);
    b.finish();
}

/// What every part of building one body reads.
#[derive(Clone, Copy)]
pub(crate) struct Cx<'a> {
    pub program: &'a Program,
    pub analysis: AnalysisRef<'a>,
    pub types: Types<'a>,
    pub file: FileId,
    pub hir: &'a Hir,
}

impl<'a> Cx<'a> {
    fn new(program: &'a Program, analysis: AnalysisRef<'a>, file: FileId) -> Self {
        Self {
            program,
            analysis,
            types: Types {
                program,
                table: analysis.types,
            },
            file,
            hir: &program.file(file).hir,
        }
    }

    /// The type AIR gave `expr`; [`TyId::NONE`] if none.
    pub fn ty(&self, expr: ExprId) -> TyId {
        self.analysis
            .types
            .expr_type(self.file, expr)
            .unwrap_or(TyId::NONE)
    }

    /// The array AIR found the initializer `expr`, a `Path::[..]`,
    /// passes; [`TyId::NONE`] if none.
    pub fn init_arg(&self, expr: ExprId) -> TyId {
        self.analysis
            .types
            .init_args
            .get(&(self.file, expr))
            .copied()
            .unwrap_or(TyId::NONE)
    }

    /// The type AIR gave the binding `pat`; [`TyId::NONE`] if none.
    pub fn local_ty(&self, pat: PatId) -> TyId {
        self.analysis
            .types
            .local_types
            .get(&(self.file, pat))
            .copied()
            .unwrap_or(TyId::NONE)
    }

    pub fn lang(&self) -> &'a LangItems {
        self.analysis.lang
    }

    /// The source text at `span`.
    pub fn text(&self, span: Span) -> &'a str {
        let bytes = self.program.file(self.file).source.bytes();
        let range = span.start as usize..span.end as usize;
        bytes
            .get(range)
            .and_then(|b| std::str::from_utf8(b).ok())
            .unwrap_or("")
    }

    /// The symbol for `text`, if the program uses that name anywhere.
    pub fn symbol(&self, text: &str) -> Option<Symbol> {
        self.program.intern(text)
    }

    /// The binding pattern that stands for `pat`: itself, or the first
    /// alternative of an or-pattern that binds the same name.
    pub fn representative(&self, pat: PatId) -> PatId {
        self.analysis
            .resolution
            .alternatives
            .get(&(self.file, pat))
            .copied()
            .unwrap_or(pat)
    }
}

/// What a scope frees when it ends.
#[derive(Debug)]
struct Scope {
    /// True for a block, whose `let`s are declared in it; false for a
    /// statement, which only holds temporaries.
    block: bool,
    /// The locals declared in it, oldest first.
    locals: Vec<LocalId>,
    /// How many names were visible when it started.
    names: usize,
    /// For the statement that sets a desugaring's binding: the binding.
    /// What it borrows from is held as long as the binding lives, as the
    /// user wrote one expression, not a `let` (`for`, `|>`).
    binding: Option<LocalId>,
}

/// A loop or labeled block that `break` can leave.
#[derive_where(Debug)]
struct Breakable<A: MirAlloc> {
    /// The loop or block.
    expr: ExprId,
    /// Where `break` goes.
    exit: BlockId,
    /// Where `continue` goes: the loop's start.
    next: Option<BlockId>,
    /// Where `break value` writes.
    dest: Place<A>,
    /// How many scopes were open when it started.
    depth: usize,
}

/// Builds one body.
pub(crate) struct Builder<'a, 'm, A: MirAlloc> {
    pub cx: Cx<'a>,
    /// The heap of `mir`, which the body is built in.
    pub alloc: A,
    mir: &'m mut Mir<A>,
    id: BodyId,
    body: Body<A>,
    /// The block code is added to.
    current: BlockId,
    /// Blocks whose branch is set.
    ended: Vec<bool>,
    /// The local of each binding pattern.
    bindings: Map<PatId, LocalId, A>,
    /// The local of each generated binding `<_n>`.
    generated: Map<u32, LocalId, A>,
    /// Where `self` is.
    self_place: Option<Place<A>>,
    /// User variables in scope, newest last, for a closure's captures.
    names: Vec<(Symbol, LocalId)>,
    scopes: Vec<Scope>,
    breakables: Vec<Breakable<A>>,
    /// The block every `return` reaches.
    return_block: BlockId,
    /// A closure's captures, while its body is built.
    env: Option<ClosureEnv>,
    /// Where each binding is read from while a guard runs: the matched
    /// place, through a reference unless it is `Copy`.
    guard_places: Map<PatId, Place<A>, A>,
    /// While a `match`'s tests are built: the places whose variant it
    /// read once, before its arms, and the local holding each tag.
    tags: Vec<(Place<A>, LocalId)>,
    /// The temporaries [`Self::discard`] made.
    discards: Set<LocalId, A>,
    /// A `match` arm that only gives back a binding: that binding's local,
    /// where the arm's value goes, and whether it was put there.
    pub(crate) give: Option<(LocalId, Place<A>, bool)>,
    /// The expression whose value is being built before it is seen as a
    /// trait object.
    to_dyn: Option<ExprId>,
    /// The expression whose anonymous record is being built, before it
    /// becomes the record type AIR recorded for it.
    to_record: Option<ExprId>,
}

impl<'a, 'm, A: MirAlloc> Builder<'a, 'm, A> {
    fn new(cx: Cx<'a>, mir: &'m mut Mir<A>, owner: BodyOwner, span: Span) -> Self {
        let id = BodyId(mir.bodies.len() as u32);
        let alloc = mir.alloc();
        let body = Body {
            owner,
            file: cx.file,
            span,
            arg_count: 0,
            locals: Vec::new_in(alloc.clone()),
            blocks: Vec::new_in(alloc.clone()),
            feedback_slots: 0,
            inline: Default::default(),
            live_in: Vec::new_in(alloc.clone()),
        };
        // Held in place, so closures built meanwhile come after it.
        mir.bodies.push(body.clone());
        let mut b = Self {
            cx,
            alloc: alloc.clone(),
            mir,
            id,
            body,
            current: BlockId::START,
            ended: Vec::new(),
            bindings: map_in(alloc.clone()),
            generated: map_in(alloc.clone()),
            self_place: None,
            names: Vec::new(),
            scopes: Vec::new(),
            breakables: Vec::new(),
            return_block: BlockId::START,
            env: None,
            guard_places: map_in(alloc.clone()),
            tags: Vec::new(),
            discards: set_in(alloc),
            give: None,
            to_dyn: None,
            to_record: None,
        };
        b.current = b.new_block();
        b.return_block = b.new_block();
        b.body.blocks[b.return_block.index()].terminator.kind = TerminatorKind::Return;
        b.ended[b.return_block.index()] = true;
        b
    }

    /// Stores the finished body, without the blocks nothing reaches.
    fn finish(mut self) -> BodyId {
        crate::drops::prune(&mut self.body);
        let id = self.id;
        self.mir.bodies[id.index()] = self.body;
        id
    }

    /// Reports a problem.
    fn error(&mut self, error: MirError) {
        self.mir.errors.push(error);
    }

    // ---- Bodies ----

    fn routine(
        &mut self,
        def: DefId,
        params: cyallo_hir::hir::List<cyallo_hir::hir::Param>,
        body: ExprId,
    ) {
        let ret = self
            .cx
            .analysis
            .types
            .routines
            .get(&def)
            .map_or(TyId::NONE, |s| self.self_in(def, s.ret));
        let ret = match self.cx.ty(body) {
            ty if ret == TyId::NONE => ty,
            _ => ret,
        };
        self.new_local(LocalKind::Return, ret, None, self.body.span);
        self.scopes.push(Scope {
            block: true,
            locals: Vec::new(),
            names: 0,
            binding: None,
        });
        let mut patterns = Vec::new();
        for param in self.cx.hir.list(params) {
            let span = param.span;
            match param.kind {
                ParamKind::Value { pat, .. } => {
                    let ty = self.cx.local_ty(pat);
                    let simple = self.simple_binding(pat);
                    let name = simple.map(LocalName::Ident);
                    let local = self.new_local(LocalKind::Arg, ty, name, span);
                    self.body.locals[local.index()].mutable = simple.is_some() && self.is_mut(pat);
                    self.body.arg_count += 1;
                    self.scope_local(local);
                    match simple {
                        Some(sym) => {
                            self.bindings.insert(pat, local);
                            self.names.push((sym, local));
                        }
                        None => patterns.push((pat, local, ty)),
                    }
                }
                ParamKind::SelfShort(_) | ParamKind::SelfTyped(_) => {
                    let ty = self
                        .cx
                        .analysis
                        .types
                        .self_types
                        .get(&def)
                        .copied()
                        .unwrap_or(TyId::NONE);
                    let local =
                        self.new_local(LocalKind::Arg, ty, Some(LocalName::SelfValue), span);
                    self.body.arg_count += 1;
                    self.scope_local(local);
                    self.self_place = Some(self.place(local));
                }
                ParamKind::Const { .. } | ParamKind::Lifetime(_) => {}
            }
        }
        for (pat, local, ty) in patterns {
            self.irrefutable(pat, self.place(local), ty, None);
        }
        self.into(self.place(LocalId::RETURN), body);
        let span = self.cx.hir.expr(body).span;
        self.pop_scope(span);
        let ret = self.return_block;
        self.goto(ret, span);
    }

    fn const_value(&mut self, value: ExprId) {
        let ty = self.cx.ty(value);
        self.new_local(LocalKind::Return, ty, None, self.body.span);
        self.scopes.push(Scope {
            block: true,
            locals: Vec::new(),
            names: 0,
            binding: None,
        });
        self.into(self.place(LocalId::RETURN), value);
        let span = self.cx.hir.expr(value).span;
        self.pop_scope(span);
        let ret = self.return_block;
        self.goto(ret, span);
    }

    /// `Self` in a method's signature is the `impl`'s self type, which the
    /// body's own types already have; a signature's bare `Self` gives way
    /// to the body's.
    fn self_in(&self, _def: DefId, ty: TyId) -> TyId {
        if matches!(self.cx.types.kind(ty), TyKind::SelfTy(_)) {
            TyId::NONE
        } else {
            ty
        }
    }

    /// The name a pattern binds, if it is just `x` or `mut x`.
    /// True if `pat` is `mut name`.
    fn is_mut(&self, pat: PatId) -> bool {
        match self.cx.hir.pat(pat).kind {
            PatKind::Binding { mode, .. } => mode == BindingMode::ValueMut,
            _ => false,
        }
    }

    fn simple_binding(&self, pat: PatId) -> Option<Symbol> {
        if self
            .cx
            .analysis
            .resolution
            .pats
            .contains_key(&(self.cx.file, pat))
        {
            return None;
        }
        match self.cx.hir.pat(pat).kind {
            PatKind::Binding {
                mode: BindingMode::Value | BindingMode::ValueMut,
                name: BindingName::Ident(ident),
                sub: None,
            } => Some(ident.name),
            _ => None,
        }
    }

    /// True if `pat` binds a desugaring's `<_n>` by value.
    fn generated_binding(&self, pat: PatId) -> bool {
        matches!(
            self.cx.hir.pat(pat).kind,
            PatKind::Binding {
                mode: BindingMode::Value | BindingMode::ValueMut,
                name: BindingName::Generated(_),
                sub: None,
            }
        )
    }

    // ---- Blocks and locals ----

    pub(crate) fn new_block(&mut self) -> BlockId {
        let id = BlockId(self.body.blocks.len() as u32);
        self.body.blocks.push(BlockData {
            statements: Vec::new_in(self.alloc.clone()),
            terminator: Terminator {
                kind: TerminatorKind::Unreachable,
                span: self.body.span,
            },
        });
        self.ended.push(false);
        id
    }

    /// Adds a statement to the current block.
    pub(crate) fn push(&mut self, kind: StatementKind<A>, span: Span) {
        let current = self.current;
        self.body.blocks[current.index()]
            .statements
            .push(Statement { kind, span });
    }

    pub(crate) fn assign(&mut self, place: Place<A>, value: Rvalue<A>, span: Span) {
        if matches!(value, Rvalue::Use(Operand::Constant(Constant::Unit)))
            && place.projection.is_empty()
            && self.discards.contains(&place.local)
        {
            return;
        }
        let value = self.holding(value, span);
        self.push(StatementKind::Assign(place, value), span);
    }

    /// Ends the current block with `kind`.
    pub(crate) fn terminate(&mut self, kind: TerminatorKind<A>, span: Span) {
        let current = self.current;
        if !self.ended[current.index()] {
            self.body.blocks[current.index()].terminator = Terminator { kind, span };
            self.ended[current.index()] = true;
        }
    }

    pub(crate) fn goto(&mut self, target: BlockId, span: Span) {
        self.terminate(TerminatorKind::Goto(target), span);
    }

    /// Goes on in `block`.
    pub(crate) fn enter(&mut self, block: BlockId) {
        self.current = block;
    }

    /// After a jump: what follows can't be reached, so it goes in a block
    /// of its own, which pruning removes.
    fn diverge(&mut self) {
        let dead = self.new_block();
        self.current = dead;
    }

    pub(crate) fn new_local(
        &mut self,
        kind: LocalKind,
        ty: TyId,
        name: Option<LocalName>,
        span: Span,
    ) -> LocalId {
        let id = LocalId(self.body.locals.len() as u32);
        let copy = self.cx.types.is_copy(ty);
        self.body.locals.push(LocalDecl {
            kind,
            ty,
            borrow: None,
            name,
            mutable: false,
            copy,
            kept: false,
            span,
        });
        id
    }

    /// Notes that the innermost scope frees `local` when it ends.
    fn scope_local(&mut self, local: LocalId) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.locals.push(local);
        }
    }

    /// A temporary for a value that is only built, never read.
    pub(crate) fn discard(&mut self, ty: TyId, span: Span) -> LocalId {
        let local = self.temp(ty, span);
        self.discards.insert(local);
        local
    }

    /// A new temporary of type `ty`, live until the end of the statement.
    pub(crate) fn temp(&mut self, ty: TyId, span: Span) -> LocalId {
        let local = self.new_local(LocalKind::Temp, ty, None, span);
        self.push(StatementKind::StorageLive(local), span);
        self.scope_local(local);
        local
    }

    /// A temporary for a reference MIR takes to a `ty`, `&mut` if
    /// `mutable`, which the types checking recorded don't name.
    pub(crate) fn borrow_temp(&mut self, mutable: bool, ty: TyId, span: Span) -> LocalId {
        let borrow = Borrow {
            mutable,
            slice: false,
        };
        self.reference_temp(borrow, ty, span)
    }

    /// A temporary for the reference `borrow`, to a `ty`.
    pub(crate) fn reference_temp(&mut self, borrow: Borrow, ty: TyId, span: Span) -> LocalId {
        let local = self.temp(ty, span);
        let decl = &mut self.body.locals[local.index()];
        decl.borrow = Some(borrow);
        decl.copy = !borrow.mutable;
        local
    }

    /// The local for the binding `pat`, declared in the innermost block
    /// scope the first time it is asked for.
    pub(crate) fn declare(&mut self, pat: PatId) -> LocalId {
        let pat = self.cx.representative(pat);
        if let Some(&local) = self.bindings.get(&pat) {
            return local;
        }
        let node = *self.cx.hir.pat(pat);
        let (name, mutable) = match node.kind {
            PatKind::Binding { name, mode, .. } => (
                match name {
                    BindingName::Ident(ident) => LocalName::Ident(ident.name),
                    BindingName::Generated(g) => LocalName::Generated(g.number()),
                },
                mode == BindingMode::ValueMut,
            ),
            _ => unreachable!("only a binding pattern declares a local"),
        };
        let ty = self.cx.local_ty(pat);
        let local = self.new_local(LocalKind::User, ty, Some(name), node.span);
        self.body.locals[local.index()].mutable = mutable;
        self.push(StatementKind::StorageLive(local), node.span);
        if let Some(scope) = self.scopes.iter_mut().rev().find(|s| s.block) {
            scope.locals.push(local);
        }
        self.bindings.insert(pat, local);
        match name {
            LocalName::Ident(sym) => self.names.push((sym, local)),
            LocalName::Generated(n) => {
                self.generated.insert(n, local);
            }
            LocalName::SelfValue => {}
        }
        local
    }

    /// The place that is the local itself.
    pub(crate) fn place(&self, local: LocalId) -> Place<A> {
        Place::local(local, self.alloc.clone())
    }

    /// A read of `place`, of type `ty`: a copy or a move.
    pub(crate) fn read(&self, place: Place<A>, ty: TyId) -> Operand<A> {
        if self.cx.types.is_copy(ty) {
            Operand::Copy(place)
        } else {
            Operand::Move(place)
        }
    }

    /// The type of a place, from its local's type and its steps.
    pub(crate) fn place_ty(&self, place: &Place<A>) -> TyId {
        crate::ty::place_ty(self.cx.types, &self.body, place)
    }

    // ---- Scopes ----

    fn push_scope(&mut self, block: bool) {
        self.scopes.push(Scope {
            block,
            locals: Vec::new(),
            names: self.names.len(),
            binding: None,
        });
    }

    /// Ends the innermost scope here: drops and frees what it declared.
    fn pop_scope(&mut self, span: Span) {
        let depth = self.scopes.len() - 1;
        self.exit_scope(depth, span);
        if let Some(scope) = self.scopes.pop() {
            self.names.truncate(scope.names);
        }
    }

    /// Drops and frees what the scope at `depth` declared, newest first,
    /// without closing it: for a jump out of it, or one path out of two.
    fn exit_scope(&mut self, depth: usize, span: Span) {
        for i in (0..self.scopes[depth].locals.len()).rev() {
            let local = self.scopes[depth].locals[i];
            if !self.body.local(local).copy {
                let next = self.new_block();
                self.terminate(
                    TerminatorKind::Drop {
                        place: self.place(local),
                        target: next,
                    },
                    span,
                );
                self.enter(next);
            }
            self.push(StatementKind::StorageDead(local), span);
        }
    }

    /// Drops and frees what every scope from the innermost down to `depth`
    /// declared, for a jump that leaves them.
    fn exit_scopes_to(&mut self, depth: usize, span: Span) {
        for d in (depth..self.scopes.len()).rev() {
            self.exit_scope(d, span);
        }
    }

    // ---- Statements and blocks ----

    fn block_into(
        &mut self,
        dest: Place<A>,
        expr: ExprId,
        label: Option<Label>,
        stmts: cyallo_hir::hir::List<StmtId>,
        tail: Option<ExprId>,
    ) {
        let span = self.cx.hir.expr(expr).span;
        let exit = label.map(|_| {
            let exit = self.new_block();
            self.breakables.push(Breakable {
                expr,
                exit,
                next: None,
                dest: dest.clone(),
                depth: self.scopes.len(),
            });
            exit
        });
        self.push_scope(true);
        for &stmt in self.cx.hir.list(stmts) {
            self.stmt(stmt);
        }
        match tail {
            Some(tail) => self.into(dest, tail),
            None => self.assign(dest, Rvalue::Use(Operand::Constant(Constant::Unit)), span),
        }
        self.pop_scope(span);
        if let Some(exit) = exit {
            self.breakables.pop();
            self.goto(exit, span);
            self.enter(exit);
        }
    }

    fn stmt(&mut self, stmt: StmtId) {
        let node = *self.cx.hir.stmt(stmt);
        match node.kind {
            StmtKind::Let {
                pat,
                init,
                otherwise,
                ..
            } => self.let_stmt(pat, init, otherwise, node.span),
            StmtKind::Expr { expr, .. } => {
                self.push_scope(false);
                self.effect(expr);
                self.pop_scope(node.span);
            }
            StmtKind::Item(_) | StmtKind::Empty | StmtKind::Error => {}
        }
    }

    /// Runs `expr` for what it does, dropping its value.
    fn effect(&mut self, expr: ExprId) {
        let node = *self.cx.hir.expr(expr);
        match node.kind {
            ExprKind::Assign { op, place, value } => {
                self.assign_expr(expr, (op, place, value), node.span);
            }
            _ => {
                let temp = self.discard(self.cx.ty(expr), node.span);
                self.into(self.place(temp), expr);
            }
        }
    }

    fn let_stmt(
        &mut self,
        pat: PatId,
        init: Option<ExprId>,
        otherwise: Option<ExprId>,
        span: Span,
    ) {
        if self.simple_binding(pat).is_some() || self.generated_binding(pat) {
            let local = self.declare(pat);
            if let Some(init) = init {
                self.push_scope(false);
                if self.generated_binding(pat)
                    && let Some(scope) = self.scopes.last_mut()
                {
                    scope.binding = Some(local);
                }
                self.into(self.place(local), init);
                self.pop_scope(span);
            }
            return;
        }
        self.declare_bindings(pat);
        let Some(init) = init else {
            return;
        };
        self.push_scope(false);
        let ty = self.cx.ty(init);
        let ty = if ty == TyId::NONE {
            self.pattern_ty(pat)
        } else {
            ty
        };
        let place = self.as_place_value(init);
        self.irrefutable(pat, place, ty, otherwise);
        self.pop_scope(span);
    }

    /// The type a pattern's bindings imply, when the value has none.
    fn pattern_ty(&self, pat: PatId) -> TyId {
        match self.cx.hir.pat(pat).kind {
            PatKind::Binding { .. } => self.cx.local_ty(pat),
            _ => TyId::NONE,
        }
    }

    // ---- Loops and jumps ----

    fn loop_into(&mut self, dest: Place<A>, expr: ExprId, body: ExprId) {
        let span = self.cx.hir.expr(expr).span;
        let head = self.new_block();
        self.goto(head, span);
        self.enter(head);
        let exit = self.new_block();
        self.breakables.push(Breakable {
            expr,
            exit,
            next: Some(head),
            dest,
            depth: self.scopes.len(),
        });
        self.push_scope(false);
        let unit = self.discard(self.cx.ty(body), span);
        self.into(self.place(unit), body);
        self.pop_scope(span);
        // The back edge: a required safepoint poll site.
        self.goto(head, span);
        self.breakables.pop();
        self.enter(exit);
    }

    fn break_expr(&mut self, expr: ExprId, value: Option<ExprId>, next: bool) {
        let span = self.cx.hir.expr(expr).span;
        let target = self
            .cx
            .analysis
            .jumps
            .targets
            .get(&(self.cx.file, expr))
            .copied();
        let found = self
            .breakables
            .iter()
            .rposition(|b| Some(b.expr) == target)
            .or_else(|| {
                // A jump AIR didn't match is already reported; go to the
                // innermost loop.
                self.breakables.iter().rposition(|b| b.next.is_some())
            });
        let Some(index) = found else {
            self.terminate(TerminatorKind::Unreachable, span);
            self.diverge();
            return;
        };
        let (depth, to) = {
            let b = &self.breakables[index];
            (b.depth, if next { b.next } else { Some(b.exit) })
        };
        if !next {
            let dest = self.breakables[index].dest.clone();
            match value {
                Some(value) => self.into(dest, value),
                None => self.assign(dest, Rvalue::Use(Operand::Constant(Constant::Unit)), span),
            }
        }
        self.exit_scopes_to(depth, span);
        match to {
            Some(to) => self.goto(to, span),
            None => self.terminate(TerminatorKind::Unreachable, span),
        }
        self.diverge();
    }

    fn return_expr(&mut self, expr: ExprId, value: Option<ExprId>) {
        let span = self.cx.hir.expr(expr).span;
        let ret = self.place(LocalId::RETURN);
        match value {
            Some(value) => self.into(ret, value),
            None => self.assign(ret, Rvalue::Use(Operand::Constant(Constant::Unit)), span),
        }
        self.exit_scopes_to(0, span);
        let target = self.return_block;
        self.goto(target, span);
        self.diverge();
    }
}
