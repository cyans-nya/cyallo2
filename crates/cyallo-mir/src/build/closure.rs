//! Closures: each is a body of its own, built when the closure expression
//! is reached. `_1` is the closure itself, whose fields are its captures;
//! its parameters follow.
//!
//! A `proc` closure captures what its list names, in that order, each in
//! its mode (by value, `&`, `&mut`, `weak`). A `fn` closure captures by
//! copy whatever outer variable its body reads, in the order first read.
//!
//! *Assumed:* the closure owns its captures and its body may move out of
//! them, as a Rust `FnOnce` may. Whether a closure can be called more than
//! once, and so whether that is allowed, is not decided.

use crate::mir::MirAlloc;
use cyallo_air::types::{TyId, TyKind};
use cyallo_hir::ExprId;
use cyallo_hir::hir::{CaptureMode, CaptureTarget, Closure, ClosureKind};
use cyallo_lexer::Symbol;

use super::Builder;
use crate::error::MirError;
use crate::mir::{
    BodyOwner, Capture, LocalId, LocalKind, LocalName, Operand, Place, Projection, Rvalue,
};

/// The captures of the closure whose body is being built.
pub(crate) struct ClosureEnv {
    /// Each capture: its name, its mode, and its type outside.
    captures: Vec<(LocalName, CaptureMode, TyId)>,
    /// Each capture taken by value that isn't `Copy`, moved out of the
    /// closure's record into a local of its own, which the body drops (and
    /// may move out of) as it does any other.
    owned: Vec<(LocalName, LocalId)>,
}

impl<A: MirAlloc> Builder<'_, '_, A> {
    /// The closure value `expr`, after building its body.
    pub(crate) fn closure(&mut self, expr: ExprId, closure: Closure) -> Rvalue<A> {
        let span = self.cx.hir.expr(expr).span;
        let listed: Vec<(LocalName, CaptureMode, TyId)> = closure
            .captures
            .map(|list| {
                self.cx
                    .hir
                    .list(list)
                    .iter()
                    .map(|c| {
                        let name = match c.target {
                            CaptureTarget::Ident(sym) => LocalName::Ident(sym),
                            CaptureTarget::SelfValue => LocalName::SelfValue,
                        };
                        (name, c.mode, self.captured_ty(c.target))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let parent = self.id;
        let (body, captures) = {
            let mut child = Builder::new(
                self.cx,
                &mut *self.mir,
                BodyOwner::Closure { parent, expr },
                span,
            );
            child.env = Some(ClosureEnv {
                captures: listed,
                owned: Vec::new(),
            });
            child.closure_body(expr, closure);
            let captures = child.env.take().map(|e| e.captures).unwrap_or_default();
            (child.finish(), captures)
        };
        let fn_closure = closure.kind == ClosureKind::Fn;
        let mut operands = Vec::new_in(self.alloc.clone());
        for (name, mode, ty) in captures {
            let place = match name {
                LocalName::Ident(sym) => match self.names.iter().rev().find(|(s, _)| *s == sym) {
                    Some(&(_, local)) => Some(self.place(local)),
                    None => self.capture(name, ty),
                },
                LocalName::SelfValue => match &self.self_place {
                    Some(p) => Some(p.clone()),
                    None => self.capture(name, ty),
                },
                LocalName::Generated(n) => match self.generated.get(&n) {
                    Some(&local) => Some(self.place(local)),
                    None => self.capture(name, ty),
                },
            };
            let operand = match place {
                None => Operand::Constant(crate::mir::Constant::Error),
                Some(place) => match mode {
                    CaptureMode::Ref | CaptureMode::RefMut => {
                        let ty = self.place_ty(&place);
                        let mutable = mode == CaptureMode::RefMut;
                        let temp = self.borrow_temp(mutable, ty, span);
                        self.assign(
                            self.place(temp),
                            Rvalue::Ref {
                                mutable: mode == CaptureMode::RefMut,
                                place,
                                two_phase: false,
                            },
                            span,
                        );
                        Operand::Move(self.place(temp))
                    }
                    CaptureMode::Weak => Operand::Copy(place),
                    CaptureMode::Value if fn_closure => {
                        self.must_copy(name, &place, span);
                        Operand::Copy(place)
                    }
                    CaptureMode::Value => {
                        let ty = self.place_ty(&place);
                        self.read(place, ty)
                    }
                },
            };
            operands.push(Capture {
                name,
                mode,
                operand,
            });
        }
        Rvalue::Closure {
            body,
            captures: operands,
        }
    }

    /// The type of the variable a capture list names, from where the closure
    /// is written; [`TyId::NONE`] where it isn't known.
    fn captured_ty(&self, target: CaptureTarget) -> TyId {
        let local = match target {
            CaptureTarget::Ident(sym) => self
                .names
                .iter()
                .rev()
                .find(|(s, _)| *s == sym)
                .map(|&(_, local)| local),
            CaptureTarget::SelfValue => None,
        };
        match local.map(|l| self.body.local(l)) {
            Some(decl) if decl.borrow.is_none() => decl.ty,
            _ => TyId::NONE,
        }
    }

    /// A `proc` closure is consumed by its call, so what its body leaves of
    /// what it captured by value is dropped when it ends. Each such capture
    /// that isn't `Copy` is moved out of the record `env` into a local the
    /// body's scope drops.
    fn own_captures(&mut self, env: LocalId, span: cyallo_lexer::Span) {
        let count = self.env.as_ref().map_or(0, |e| e.captures.len());
        for i in 0..count {
            let Some(&(name, mode, ty)) = self.env.as_ref().and_then(|e| e.captures.get(i)) else {
                continue;
            };
            if mode != CaptureMode::Value || ty == TyId::NONE || self.cx.types.is_copy(ty) {
                continue;
            }
            let LocalName::Ident(sym) = name else {
                continue;
            };
            let local = self.new_local(LocalKind::User, ty, Some(name), span);
            self.body.locals[local.index()].mutable = true;
            self.scope_local(local);
            let field = self.place(env).project(Projection::Field(sym));
            self.assign(self.place(local), Rvalue::Use(Operand::Move(field)), span);
            if let Some(e) = self.env.as_mut() {
                e.owned.push((name, local));
            }
        }
    }

    /// A `fn` closure takes what it reads by copy, so what it reads must be
    /// `Copy`: a value that isn't would be in the closure and in the
    /// routine that made it at once.
    fn must_copy(&mut self, name: LocalName, place: &Place<A>, span: cyallo_lexer::Span) {
        let ty = self.place_ty(place);
        if ty == TyId::NONE || self.cx.types.is_copy(ty) {
            return;
        }
        let name = match name {
            LocalName::Ident(sym) => self.cx.program.name(sym),
            LocalName::SelfValue => "self".to_owned(),
            LocalName::Generated(_) => "$".to_owned(),
        };
        let ty = self.cx.types.table.display(self.cx.program, ty);
        self.error(MirError::CaptureNotCopy {
            file: self.cx.file,
            span,
            name: name.into(),
            ty: ty.into(),
        });
    }

    fn closure_body(&mut self, expr: ExprId, closure: Closure) {
        let ty = self.cx.ty(expr);
        let (param_tys, ret) = match self.cx.types.kind(ty) {
            TyKind::Routine { params, ret, .. } => (params.clone(), *ret),
            _ => (std::sync::Arc::from([]), self.cx.ty(closure.body)),
        };
        let span = self.body.span;
        self.new_local(LocalKind::Return, ret, None, span);
        let env = self.new_local(LocalKind::Arg, ty, None, span);
        self.body.locals[env.index()].copy = false;
        self.body.arg_count = 1;
        self.push_scope(true);
        let mut patterns = Vec::new();
        for (i, param) in self.cx.hir.list(closure.params).iter().copied().enumerate() {
            let pty = match self.cx.local_ty(param.pat) {
                t if t == TyId::NONE => param_tys.get(i).copied().unwrap_or(TyId::NONE),
                t => t,
            };
            let simple = self.simple_binding(param.pat);
            let local = self.new_local(
                LocalKind::Arg,
                pty,
                simple.map(LocalName::Ident),
                param.span,
            );
            self.body.arg_count += 1;
            self.scope_local(local);
            match simple {
                Some(sym) => {
                    self.bindings.insert(param.pat, local);
                    self.names.push((sym, local));
                }
                None => patterns.push((param.pat, local, pty)),
            }
        }
        for (pat, local, ty) in patterns {
            self.irrefutable(pat, self.place(local), ty, None);
        }
        if closure.kind != ClosureKind::Fn {
            self.own_captures(env, span);
        }
        self.into(self.place(LocalId::RETURN), closure.body);
        let body_span = self.cx.hir.expr(closure.body).span;
        self.pop_scope(body_span);
        let ret = self.return_block;
        self.goto(ret, body_span);
    }

    /// Where the closure being built keeps the capture `name`, capturing it
    /// first if a `fn` closure reads it for the first time. `None` outside
    /// a closure.
    pub(crate) fn capture(&mut self, name: LocalName, ty: TyId) -> Option<Place<A>> {
        let env = self.env.as_mut()?;
        if let Some(&(_, local)) = env.owned.iter().find(|(n, _)| *n == name) {
            return Some(self.place(local));
        }
        let index = match env.captures.iter().position(|c| c.0 == name) {
            Some(i) => i,
            None => {
                env.captures.push((name, CaptureMode::Value, ty));
                env.captures.len() - 1
            }
        };
        let mode = env.captures[index].1;
        let field = self.capture_field(name)?;
        let place = self.place(LocalId(1)).project(Projection::Field(field));
        Some(match mode {
            CaptureMode::Ref | CaptureMode::RefMut => place.project(Projection::Deref),
            CaptureMode::Value | CaptureMode::Weak => place,
        })
    }

    /// The field of the closure's record that keeps the capture `name`.
    fn capture_field(&self, name: LocalName) -> Option<Symbol> {
        match name {
            LocalName::Ident(sym) => Some(sym),
            LocalName::SelfValue => self.cx.symbol("self"),
            LocalName::Generated(n) => self.cx.symbol(&LocalName::generated_field(n)),
        }
    }

    /// For `local` then `steps` that reach a capture of the closure being
    /// built: the capture's type outside, and the steps on from it.
    pub(super) fn captured_field<'s>(
        &self,
        local: LocalId,
        steps: &'s [Projection],
    ) -> Option<(TyId, &'s [Projection])> {
        let env = self.env.as_ref()?;
        let (Projection::Field(field), rest) = steps.split_first()? else {
            return None;
        };
        if local != LocalId(1) {
            return None;
        }
        let &(_, mode, ty) =
            (env.captures.iter()).find(|(name, ..)| self.capture_field(*name) == Some(*field))?;
        Some(match mode {
            // The capture is a reference to the variable.
            CaptureMode::Ref | CaptureMode::RefMut => match rest.split_first() {
                Some((Projection::Deref, rest)) => (ty, rest),
                _ => (TyId::NONE, rest),
            },
            CaptureMode::Value | CaptureMode::Weak => (ty, rest),
        })
    }
}
