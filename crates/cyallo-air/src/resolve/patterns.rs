//! Patterns: the bindings they make, and the constants they name.

use super::{
    AirError, BindingName, Bound, Entry, HashMap, HashSet, ItemKind, Local, Lookup, Names, PatId,
    PatKind, Res, Span, Symbol, Walker,
};

impl<'a, E: Extend<AirError>> Walker<'a, E> {
    /// Resolves the paths in a pattern and binds its names.
    pub(super) fn bind_pat(&mut self, id: PatId) {
        self.bind_param(id, &mut HashSet::new());
    }

    /// [`Self::bind_pat`] for one of the parameters of a routine or closure:
    /// `taken` has the names of the earlier ones.
    pub(super) fn bind_param(&mut self, id: PatId, taken: &mut HashSet<Symbol>) {
        let mut names = Names::default();
        self.pattern(id, &mut names);
        for bound in names.found {
            self.claim(bound.name, bound.span, taken);
            for other in bound.others {
                self.out.alternatives.insert((self.file, other), bound.pat);
            }
            self.bind(
                bound.name,
                Entry::Local(Local::Binding {
                    file: self.file,
                    pat: bound.pat,
                }),
            );
        }
    }

    /// Takes `name`, reporting it if it is taken already.
    pub(super) fn claim(&mut self, name: Symbol, span: Span, taken: &mut HashSet<Symbol>) {
        if !taken.insert(name) {
            self.duplicate_binding(span);
        }
    }

    pub(super) fn duplicate_binding(&mut self, span: Span) {
        self.errors.extend([AirError::DuplicateBinding {
            file: self.file,
            span,
        }]);
    }

    /// Adds `bound` to the names of a pattern, which may not repeat one.
    pub(super) fn add_bound(&mut self, names: &mut Names, bound: Bound) {
        if names.at.contains_key(&bound.name) {
            self.duplicate_binding(bound.span);
        } else {
            names.push(bound);
        }
    }

    /// Resolves the paths in a pattern and gathers the names it binds.
    pub(super) fn pattern(&mut self, id: PatId, names: &mut Names) {
        let kind = self.hir.pat(id).kind;
        match kind {
            PatKind::Error | PatKind::Wild | PatKind::Rest | PatKind::Lit { .. } => {}
            PatKind::Binding { mode, name, sub } => {
                if let BindingName::Ident(ident) = name {
                    // It could name a constant, so it has to mean one thing.
                    let ambiguous = self.is_ambiguous(ident.name);
                    if ambiguous {
                        self.ambiguous(ident.span);
                    }
                    let names_const = if sub.is_none() {
                        self.names_const(ident.name)
                    } else {
                        None
                    };
                    if let Some(res) = names_const {
                        self.refer(res);
                        self.out.pats.insert((self.file, id), res);
                    } else {
                        // A capital first letter usually means a `const` that
                        // isn't in scope, which as a binding matches anything
                        // (Q24, AIR 3). `X @ pat` is plainly a binding.
                        if sub.is_none()
                            && !ambiguous
                            && self
                                .program
                                .name(ident.name)
                                .starts_with(|c: char| c.is_uppercase())
                        {
                            self.errors.extend([AirError::CapitalBinding {
                                file: self.file,
                                span: ident.span,
                            }]);
                        }
                        self.add_bound(
                            names,
                            Bound {
                                name: ident.name,
                                mode,
                                pat: id,
                                span: ident.span,
                                others: Vec::new(),
                            },
                        );
                    }
                }
                if let Some(sub) = sub {
                    self.pattern(sub, names);
                }
            }
            PatKind::Range { start, end, .. } => {
                if let Some(start) = start {
                    self.pattern(start, names);
                }
                if let Some(end) = end {
                    self.pattern(end, names);
                }
            }
            PatKind::Path(path) => {
                if let Some(res) = self.path_ref(path) {
                    self.out.pats.insert((self.file, id), res);
                }
            }
            PatKind::Or(list) => {
                let alternatives = self.hir.list(list);
                self.or_pattern(alternatives, names);
            }
            PatKind::Tuple(list) => {
                for pat in self.hir.list(list).iter().copied() {
                    self.pattern(pat, names);
                }
            }
            PatKind::Paren(inner) => self.pattern(inner, names),
            PatKind::TupleStruct { path, elems } => {
                if let Some(res) = self.path_ref(path) {
                    self.out.pats.insert((self.file, id), res);
                }
                for pat in self.hir.list(elems).iter().copied() {
                    self.pattern(pat, names);
                }
            }
            PatKind::Struct { path, fields, .. } => {
                if let Some(res) = self.path_ref(path) {
                    self.out.pats.insert((self.file, id), res);
                }
                for field in self.hir.list(fields).iter().copied() {
                    self.pattern(field.pat, names);
                }
            }
            PatKind::AnonStruct { fields, .. } => {
                for field in self.hir.list(fields).iter().copied() {
                    self.pattern(field.pat, names);
                }
            }
        }
    }

    /// Every alternative must bind the same names in the same way (as in
    /// Rust), and each name is one local, whichever alternative matched.
    pub(super) fn or_pattern(&mut self, alternatives: &[PatId], names: &mut Names) {
        let mut all = Names::default();
        // How many alternatives bind each name.
        let mut count: HashMap<Symbol, usize> = HashMap::new();
        let mut broken = false;
        for &alternative in alternatives {
            broken |= matches!(self.hir.pat(alternative).kind, PatKind::Error);
            let mut own = Names::default();
            self.pattern(alternative, &mut own);
            for bound in own.found {
                *count.entry(bound.name).or_default() += 1;
                match all.get_mut(bound.name) {
                    Some(first) => {
                        if first.mode != bound.mode {
                            self.errors.extend([AirError::BoundDifferently {
                                file: self.file,
                                span: bound.span,
                            }]);
                        }
                        first.others.push(bound.pat);
                        first.others.extend(bound.others);
                    }
                    None => all.push(bound),
                }
            }
        }
        for bound in all.found {
            // A syntax error may have taken a binding with it.
            if !broken && count.get(&bound.name) != Some(&alternatives.len()) {
                self.errors.extend([AirError::NotInEveryAlternative {
                    file: self.file,
                    span: bound.span,
                }]);
            }
            self.add_bound(names, bound);
        }
    }

    /// `Some(res)` if `name`, written alone in a pattern, names a `const`
    /// item or a variant (not a variable), so it is a path pattern rather
    /// than a binding.
    pub(super) fn names_const(&self, name: Symbol) -> Option<Res> {
        let res = match self.lookup(name) {
            // A variable counts even where a `proc` closure hides it.
            Lookup::NotCaptured(_) | Lookup::Found(Entry::Local(_)) => return None,
            Lookup::Found(Entry::Def(def)) => Res::Def(def),
            Lookup::Found(Entry::Import(res)) => res,
            Lookup::Found(Entry::Ambiguous) => return None,
            Lookup::Missing => self.scopes.module(self.module).get(name)?,
        };
        match res {
            Res::Def(def) => match self.program.file(def.file).hir.item(def.item).kind {
                ItemKind::Const { .. } => Some(Res::Def(def)),
                _ => None,
            },
            Res::Variant { def, index } => Some(Res::Variant { def, index }),
            _ => None,
        }
    }
}
