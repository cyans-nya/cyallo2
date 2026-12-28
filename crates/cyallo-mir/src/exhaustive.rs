//! Exhaustiveness: which values no pattern of a `match` covers, with the
//! usefulness algorithm rustc runs on THIR (Maranget, "Warnings for
//! pattern matching", 2007), constructor splitting for integer ranges
//! included.
//!
//! Patterns become constructors applied to sub-patterns. A `bool` has
//! `true` and `false`; an enum its variants; a tuple or record one
//! constructor with a field per element; an integer or `char` the ranges
//! its patterns split its values into. Any other type (strings, floats)
//! has too many values to list, so only a pattern that matches anything
//! covers it. Patterns look through references, as AIR types them.
//!
//! Only exhaustiveness is checked, so the value tested is always the
//! wildcard and the algorithm only asks which values a matrix misses.

use cyallo_air::LangTarget;
use cyallo_air::int_range::IntRange;
use cyallo_air::prim::Prim;
use cyallo_air::res::Res;
use cyallo_air::types::{TyId, TyKind};
use cyallo_hir::PatId;
use cyallo_hir::hir::{LitKind, PatKind, PathRef, RangeKind, SegmentName};
use cyallo_lexer::number::IntLiteral;
use cyallo_lexer::value::char_value;

use crate::build::Cx;

/// How many witnesses are worked out at most, so a match over many
/// independent columns stays fast.
const MAX_WITNESSES: usize = 8;

/// How many alternatives or-patterns may expand into in one column.
const MAX_ALTERNATIVES: usize = 1024;

/// A pattern, as constructors.
#[derive(Clone, Debug)]
enum Pat {
    /// Matches anything.
    Wild,
    /// A constructor and its fields' patterns.
    Ctor(Ctor, Vec<Pat>),
    /// Any of these.
    Or(Vec<Pat>),
}

/// A constructor of values.
#[derive(Clone, Debug, PartialEq)]
enum Ctor {
    /// The one constructor of a tuple or record.
    Single,
    /// The `index`-th variant of an enum.
    Variant(u32),
    /// `true` or `false`.
    Bool(bool),
    /// The integers (or `char`s) from the first to the second, inclusive.
    Range(i128, i128),
    /// A value of a type with too many to list, such as a string.
    Opaque,
}

/// A value no pattern covers, as a pattern.
#[derive(Clone, Debug)]
enum Witness {
    Wild,
    Ctor(Ctor, Vec<Witness>),
}

/// The constructors of a type.
enum Universe {
    Bool,
    /// The positions of the variants a value can have: not those whose
    /// payload has no values, such as `Ok` of a `Result(never, E)`.
    Variants(Vec<u32>),
    Single,
    Ranges(Vec<(i128, i128)>),
    /// Too many values to list.
    Infinite,
}

/// Checks exhaustiveness over the types of one body.
pub(crate) struct Checker<'a> {
    cx: Cx<'a>,
}

impl<'a> Checker<'a> {
    pub(crate) fn new(cx: Cx<'a>) -> Self {
        Self { cx }
    }

    /// Patterns of the values of type `ty` that none of `pats` matches,
    /// as Cyallo writes them; empty if they cover every value.
    pub(crate) fn missing(&self, pats: &[PatId], ty: TyId) -> Vec<String> {
        let ty = self.strip(ty);
        let rows: Vec<Vec<Pat>> = pats.iter().map(|&p| vec![self.lower(p, ty)]).collect();
        self.usefulness(rows, &[ty])
            .into_iter()
            .filter_map(|w| w.into_iter().next())
            .map(|w| self.show(&w, ty))
            .collect()
    }

    /// `ty` without references, which patterns look through.
    fn strip(&self, mut ty: TyId) -> TyId {
        while let TyKind::Ref { inner, .. } = self.cx.types.kind(ty) {
            ty = *inner;
        }
        ty
    }

    // ---- From HIR ----

    fn lower(&self, pat: PatId, ty: TyId) -> Pat {
        let ty = self.strip(ty);
        let node = *self.cx.hir.pat(pat);
        match node.kind {
            PatKind::Error | PatKind::Wild | PatKind::Rest => Pat::Wild,
            PatKind::Binding { sub, .. } => {
                if self.resolved(pat).is_some() {
                    return self.path(pat, None, ty);
                }
                match sub {
                    Some(sub) => self.lower(sub, ty),
                    None => Pat::Wild,
                }
            }
            PatKind::Or(alts) => Pat::Or(
                self.cx
                    .hir
                    .list(alts)
                    .iter()
                    .map(|&a| self.lower(a, ty))
                    .collect(),
            ),
            PatKind::Lit {
                negative,
                kind,
                lit,
            } => self.literal(lit, negative, kind, ty),
            PatKind::Range { kind, start, end } => {
                let bound = |p: Option<PatId>| -> Option<Option<i128>> {
                    match p {
                        None => Some(None),
                        Some(p) => match self.cx.hir.pat(p).kind {
                            PatKind::Lit {
                                negative,
                                kind,
                                lit,
                            } => self.value(self.cx.text(lit), negative, kind).map(Some),
                            _ => None,
                        },
                    }
                };
                let full = self.int_range(ty);
                match (bound(start), bound(end), full) {
                    (Some(lo), Some(hi), Some((min, max))) => {
                        let lo = lo.unwrap_or(min);
                        let hi = match (hi, kind) {
                            (None, _) => max,
                            (Some(h), RangeKind::HalfOpen) => h - 1,
                            (Some(h), _) => h,
                        };
                        Pat::Ctor(Ctor::Range(lo, hi), Vec::new())
                    }
                    _ => Pat::Ctor(Ctor::Opaque, Vec::new()),
                }
            }
            PatKind::Path(path) => self.path(pat, Some(path), ty),
            PatKind::Tuple(items) => {
                let items = self.cx.hir.list(items);
                let tys = match self.cx.types.kind(ty) {
                    TyKind::Tuple(tys) => tys.clone(),
                    // The type checker reports a pattern that doesn't fit;
                    // one it couldn't tell must not count as matching.
                    _ => return Pat::Ctor(Ctor::Opaque, Vec::new()),
                };
                Pat::Ctor(Ctor::Single, self.positional(items, &tys))
            }
            PatKind::TupleStruct { path, elems } => {
                let Some(index) = self.variant(pat, path, ty) else {
                    return Pat::Ctor(Ctor::Opaque, Vec::new());
                };
                let elems = self.cx.hir.list(elems);
                let payload = self.cx.types.payload(ty, index);
                let fields = match (payload, elems) {
                    (None, _) => Vec::new(),
                    (Some(p), [one]) if !self.is_rest(*one) => vec![self.lower(*one, p)],
                    (Some(p), many) => {
                        let p = self.strip(p);
                        let tys = match self.cx.types.kind(p) {
                            TyKind::Tuple(tys) => tys.clone(),
                            _ => return Pat::Ctor(Ctor::Variant(index), vec![Pat::Wild]),
                        };
                        vec![Pat::Ctor(Ctor::Single, self.positional(many, &tys))]
                    }
                };
                Pat::Ctor(Ctor::Variant(index), fields)
            }
            PatKind::Struct { path, fields, .. } => {
                let fields = self.cx.hir.list(fields);
                match self.variant(pat, path, ty) {
                    Some(index) => {
                        let fields = match self.cx.types.payload(ty, index) {
                            Some(p) => vec![self.record(fields, self.strip(p))],
                            None => Vec::new(),
                        };
                        Pat::Ctor(Ctor::Variant(index), fields)
                    }
                    None => self.record(fields, ty),
                }
            }
            PatKind::AnonStruct { fields, .. } => {
                let fields = self.cx.hir.list(fields);
                self.record(fields, ty)
            }
        }
    }

    fn is_rest(&self, pat: PatId) -> bool {
        matches!(self.cx.hir.pat(pat).kind, PatKind::Rest)
    }

    /// Elements written with an optional `..`, against element types.
    fn positional(&self, items: &[PatId], tys: &[TyId]) -> Vec<Pat> {
        let mut out = vec![Pat::Wild; tys.len()];
        let rest = items.iter().position(|&p| self.is_rest(p));
        let (before, after) = match rest {
            Some(r) => (&items[..r], &items[r + 1..]),
            None => (items, &[][..]),
        };
        for (i, &p) in before.iter().enumerate() {
            if let Some(&t) = tys.get(i) {
                out[i] = self.lower(p, t);
            }
        }
        let start = tys.len().saturating_sub(after.len());
        for (i, &p) in after.iter().enumerate() {
            if let Some(&t) = tys.get(start + i) {
                out[start + i] = self.lower(p, t);
            }
        }
        out
    }

    fn record(&self, fields: &[cyallo_hir::hir::FieldPat], ty: TyId) -> Pat {
        let Some(declared) = self.cx.types.fields(ty) else {
            return Pat::Ctor(Ctor::Opaque, Vec::new());
        };
        let subs = declared
            .iter()
            .map(|d| match fields.iter().find(|f| f.name.name == d.name) {
                Some(f) => self.lower(f.pat, d.ty),
                None => Pat::Wild,
            })
            .collect();
        Pat::Ctor(Ctor::Single, subs)
    }

    fn resolved(&self, pat: PatId) -> Option<Res> {
        self.cx
            .analysis
            .resolution
            .pats
            .get(&(self.cx.file, pat))
            .copied()
    }

    /// A pattern that names a variant or a `const`.
    fn path(&self, pat: PatId, path: Option<PathRef>, ty: TyId) -> Pat {
        let index = match path {
            Some(p) => self.variant(pat, p, ty),
            None => match self.resolved(pat) {
                Some(Res::Variant { index, .. }) => Some(index),
                _ => None,
            },
        };
        match index {
            Some(index) => {
                let arity = usize::from(self.cx.types.payload(ty, index).is_some());
                Pat::Ctor(Ctor::Variant(index), vec![Pat::Wild; arity])
            }
            None => Pat::Ctor(Ctor::Opaque, Vec::new()),
        }
    }

    /// The position of the variant a pattern names in `ty`, if it names one.
    fn variant(&self, pat: PatId, path: PathRef, ty: TyId) -> Option<u32> {
        variant_index(&self.cx, pat, path, ty)
    }

    fn literal(&self, span: cyallo_lexer::Span, negative: bool, kind: LitKind, ty: TyId) -> Pat {
        if let LitKind::Bool(b) = kind {
            return Pat::Ctor(Ctor::Bool(b), Vec::new());
        }
        match (
            self.value(self.cx.text(span), negative, kind),
            self.int_range(ty),
        ) {
            (Some(v), Some(_)) => Pat::Ctor(Ctor::Range(v, v), Vec::new()),
            _ => Pat::Ctor(Ctor::Opaque, Vec::new()),
        }
    }

    /// The value of an integer, byte or `char` literal.
    fn value(&self, text: &str, negative: bool, kind: LitKind) -> Option<i128> {
        let value = match kind {
            LitKind::Int => IntLiteral::new(text).magnitude()?,
            LitKind::Char | LitKind::Byte => u128::from(char_value(text)?),
            _ => return None,
        };
        if negative {
            // `i128::MIN`'s magnitude is one more than `i128::MAX`.
            0i128.checked_sub_unsigned(value)
        } else {
            i128::try_from(value).ok()
        }
    }

    /// The smallest and largest value of an integer or `char` type.
    fn int_range(&self, ty: TyId) -> Option<(i128, i128)> {
        let prim = match *self.cx.types.kind(ty) {
            TyKind::Ranged(range) => return self.ranged(range),
            TyKind::Prim(prim) => prim,
            _ => return None,
        };
        self.prim_range(prim)
    }

    /// The first and last value of a ranged integer (Q61); `None` for one
    /// past what `i128` holds, which is asked for a `_` arm.
    fn ranged(&self, range: IntRange) -> Option<(i128, i128)> {
        let base = range.base();
        let (min, max) = self.prim_range(base)?;
        let end = |end: Option<u128>, own: i128| match end {
            None if base == Prim::U128 && own == max => None,
            None => Some(own),
            Some(bits) if base.is_signed() => Some(bits.cast_signed()),
            Some(bits) => i128::try_from(bits).ok(),
        };
        Some((end(range.low_bits(), min)?, end(range.high_bits(), max)?))
    }

    fn prim_range(&self, prim: Prim) -> Option<(i128, i128)> {
        if prim == Prim::Char {
            return Some((0, 0x10_FFFF));
        }
        if !prim.is_int() {
            return None;
        }
        let bits = prim.bits();
        Some(if prim.is_signed() {
            let max = if bits == 128 {
                i128::MAX
            } else {
                (1i128 << (bits - 1)) - 1
            };
            (-max - 1, max)
        } else if bits == 128 {
            // Values above `i128::MAX` are beyond what this counts.
            (0, i128::MAX)
        } else {
            (0, (1i128 << bits) - 1)
        })
    }

    fn universe(&self, ty: TyId) -> Universe {
        if let Some(variants) = self.cx.types.variants(ty) {
            let inhabited = (0..variants.len() as u32)
                .filter(|&i| {
                    !variants[i as usize]
                        .1
                        .is_some_and(|p| self.uninhabited(p, 0))
                })
                .collect();
            return Universe::Variants(inhabited);
        }
        if self.cx.types.fields(ty).is_some() {
            return Universe::Single;
        }
        match self.cx.types.kind(ty) {
            TyKind::Prim(Prim::Bool) => Universe::Bool,
            TyKind::Prim(Prim::Char) => Universe::Ranges(vec![(0, 0xD7FF), (0xE000, 0x10_FFFF)]),
            TyKind::Tuple(_) => Universe::Single,
            // Ranges are counted in `i128`, which holds only half of
            // `u128`. Asking for a `_` arm can only reject a match, such
            // as `0..`, never pass one that misses a value.
            TyKind::Prim(Prim::U128) => Universe::Infinite,
            _ => match self.int_range(ty) {
                Some(range) => Universe::Ranges(vec![range]),
                None => Universe::Infinite,
            },
        }
    }

    /// True if no value has type `ty`: `never`, an enum without variants,
    /// or a tuple or record with such a field. As Rust's
    /// `min_exhaustive_patterns`, a reference to one is not empty.
    fn uninhabited(&self, ty: TyId, depth: u32) -> bool {
        if depth > cyallo_air::types::MAX_NESTING {
            return false;
        }
        if let Some(variants) = self.cx.types.variants(ty) {
            return variants
                .iter()
                .all(|(_, p)| p.is_some_and(|p| self.uninhabited(p, depth + 1)));
        }
        if let Some(fields) = self.cx.types.fields(ty) {
            return fields.iter().any(|f| self.uninhabited(f.ty, depth + 1));
        }
        match self.cx.types.kind(ty) {
            TyKind::Prim(Prim::Never) => true,
            TyKind::Tuple(items) => items.iter().any(|&t| self.uninhabited(t, depth + 1)),
            _ => false,
        }
    }

    /// The types of a constructor's fields.
    fn field_types(&self, ty: TyId, ctor: &Ctor) -> Vec<TyId> {
        match ctor {
            Ctor::Single => match self.cx.types.kind(ty) {
                TyKind::Tuple(tys) => tys.iter().map(|&t| self.strip(t)).collect(),
                _ => self
                    .cx
                    .types
                    .fields(ty)
                    .map(|f| f.iter().map(|f| self.strip(f.ty)).collect())
                    .unwrap_or_default(),
            },
            Ctor::Variant(index) => self
                .cx
                .types
                .payload(ty, *index)
                .map(|p| vec![self.strip(p)])
                .unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    // ---- Usefulness ----

    // This allocates a matrix of rows for each column it narrows, and the
    // lists beside it, as the textbook algorithm does. It runs once for each
    // `match`, not for each token or node, and the rows differ in each
    // recursion, so none can be borrowed or reused. The proper fix, if a
    // `match` with thousands of arms makes it slow, is rows as views into
    // one arena of patterns.

    /// The witnesses of values none of `rows` matches: one pattern per
    /// column for each.
    fn usefulness(&self, rows: Vec<Vec<Pat>>, tys: &[TyId]) -> Vec<Vec<Witness>> {
        let Some((&ty, rest_tys)) = tys.split_first() else {
            return if rows.is_empty() {
                vec![Vec::new()]
            } else {
                Vec::new()
            };
        };
        let rows = expand_or(rows);
        let heads: Vec<&Ctor> = rows
            .iter()
            .filter_map(|r| match &r[0] {
                Pat::Ctor(c, _) => Some(c),
                _ => None,
            })
            .collect();
        let all = self.split(&self.universe(ty), &heads);
        let missing: Vec<Ctor> = match &all {
            Some(all) => all
                .iter()
                .filter(|c| !heads.iter().any(|h| covers(h, c)))
                .cloned()
                .collect(),
            None => Vec::new(),
        };
        // Each constructor present (all of them, if none is missing) is
        // checked under it, as rustc does; the missing ones together below.
        let mut found = Vec::new();
        if let Some(all) = &all {
            for ctor in all.iter().filter(|c| !missing.contains(c)) {
                let field_tys = self.field_types(ty, ctor);
                let arity = field_tys.len();
                let spec = specialize(&rows, ctor, arity);
                let tys: Vec<TyId> = field_tys
                    .into_iter()
                    .chain(rest_tys.iter().copied())
                    .collect();
                for mut w in self.usefulness(spec, &tys) {
                    let rest = w.split_off(arity);
                    let mut out = vec![Witness::Ctor(ctor.clone(), w)];
                    out.extend(rest);
                    found.push(out);
                    if found.len() >= MAX_WITNESSES {
                        return found;
                    }
                }
            }
            if missing.is_empty() {
                return found;
            }
        }
        let default: Vec<Vec<Pat>> = rows
            .iter()
            .filter(|r| matches!(r[0], Pat::Wild))
            .map(|r| r[1..].to_vec())
            .collect();
        let tails = self.usefulness(default, rest_tys);
        if tails.is_empty() {
            return found;
        }
        let heads: Vec<Witness> = if heads.is_empty() || all.is_none() {
            vec![Witness::Wild]
        } else {
            missing
                .into_iter()
                .map(|c| {
                    let arity = self.field_types(ty, &c).len();
                    Witness::Ctor(c, vec![Witness::Wild; arity])
                })
                .collect()
        };
        for head in heads {
            for tail in &tails {
                let mut w = vec![head.clone()];
                w.extend(tail.iter().cloned());
                found.push(w);
                if found.len() >= MAX_WITNESSES {
                    return found;
                }
            }
        }
        found
    }

    /// Every constructor of a type, with integer ranges split at the
    /// bounds of the ranges the patterns name; `None` for a type with too
    /// many values to list.
    fn split(&self, universe: &Universe, heads: &[&Ctor]) -> Option<Vec<Ctor>> {
        match universe {
            Universe::Bool => Some(vec![Ctor::Bool(false), Ctor::Bool(true)]),
            Universe::Variants(v) => Some(v.iter().copied().map(Ctor::Variant).collect()),
            Universe::Single => Some(vec![Ctor::Single]),
            Universe::Infinite => None,
            Universe::Ranges(ranges) => {
                let mut cuts: Vec<i128> = Vec::new();
                for h in heads {
                    if let Ctor::Range(lo, hi) = h {
                        cuts.push(*lo);
                        if let Some(next) = hi.checked_add(1) {
                            cuts.push(next);
                        }
                    }
                }
                cuts.sort_unstable();
                cuts.dedup();
                let mut out = Vec::new();
                for &(lo, hi) in ranges {
                    let mut start = lo;
                    for &cut in cuts.iter().filter(|&&c| c > lo && c <= hi) {
                        out.push(Ctor::Range(start, cut - 1));
                        start = cut;
                    }
                    out.push(Ctor::Range(start, hi));
                }
                Some(out)
            }
        }
    }

    // ---- Showing witnesses ----

    fn show(&self, w: &Witness, ty: TyId) -> String {
        let ty = self.strip(ty);
        match w {
            Witness::Wild => "_".to_owned(),
            Witness::Ctor(Ctor::Bool(b), _) => b.to_string(),
            Witness::Ctor(Ctor::Range(lo, hi), _) => self.show_range(*lo, *hi, ty),
            Witness::Ctor(Ctor::Opaque, _) => "_".to_owned(),
            Witness::Ctor(Ctor::Variant(index), fields) => {
                let name = self
                    .cx
                    .types
                    .variants(ty)
                    .and_then(|v| v.get(*index as usize))
                    .map_or_else(|| "_".to_owned(), |v| self.cx.program.name(v.0));
                match (fields.first(), self.cx.types.payload(ty, *index)) {
                    (Some(field), Some(payload)) => {
                        let inner = self.show(field, payload);
                        let payload = self.strip(payload);
                        match (field, self.cx.types.kind(payload)) {
                            (Witness::Ctor(Ctor::Single, _), TyKind::Tuple(_)) => {
                                format!("{name}{inner}")
                            }
                            (Witness::Ctor(Ctor::Single, _), _) => format!("{name}{inner}"),
                            _ => format!("{name}({inner})"),
                        }
                    }
                    _ => name,
                }
            }
            Witness::Ctor(Ctor::Single, fields) => match self.cx.types.kind(ty) {
                TyKind::Tuple(tys) => {
                    let parts: Vec<String> = fields
                        .iter()
                        .zip(tys.iter())
                        .map(|(f, &t)| self.show(f, t))
                        .collect();
                    if parts.len() == 1 {
                        format!("({},)", parts[0])
                    } else {
                        format!("({})", parts.join(", "))
                    }
                }
                _ => {
                    let declared = self.cx.types.fields(ty).unwrap_or_default();
                    let parts: Vec<String> = fields
                        .iter()
                        .zip(declared)
                        .filter(|(f, _)| !matches!(f, Witness::Wild))
                        .map(|(f, d)| {
                            format!("{}: {}", self.cx.program.name(d.name), self.show(f, d.ty))
                        })
                        .collect();
                    if parts.is_empty() {
                        "{ .. }".to_owned()
                    } else {
                        format!("{{ {}, .. }}", parts.join(", "))
                    }
                }
            },
        }
    }

    fn show_range(&self, lo: i128, hi: i128, ty: TyId) -> String {
        let prim = self.cx.types.prim(ty);
        let (min, max) = self.int_range(ty).unwrap_or((i128::MIN, i128::MAX));
        let ranged = matches!(self.cx.types.kind(ty), TyKind::Ranged(_));
        let one = |v: i128| -> String {
            if prim == Some(Prim::Char) {
                return char::from_u32(v as u32)
                    .map_or_else(|| format!("'\\u{{{v:x}}}'"), |c| format!("{c:?}"));
            }
            if ranged {
                v.to_string()
            } else if v == min && v != 0 {
                format!("{}::MIN", prim.map_or("", Prim::name))
            } else if v == max {
                format!("{}::MAX", prim.map_or("", Prim::name))
            } else {
                v.to_string()
            }
        };
        if lo == hi {
            one(lo)
        } else if hi == max {
            format!("{}..", one(lo))
        } else {
            format!("{}..={}", one(lo), one(hi))
        }
    }
}

/// The position of the variant a pattern names in `ty`, if it names one:
/// through resolution, a lang item, or the variant's name for a path only
/// types can follow (`Self::None`, or an enum a `fn` builds).
pub(crate) fn variant_index(cx: &Cx<'_>, pat: PatId, path: PathRef, ty: TyId) -> Option<u32> {
    match path {
        PathRef::Lang(item) => match cx.lang().get(item)? {
            LangTarget::Variant { index, .. } => Some(index),
            _ => None,
        },
        PathRef::Written(path) => match cx.analysis.resolution.pats.get(&(cx.file, pat)) {
            Some(Res::Variant { index, .. }) => Some(*index),
            Some(Res::Deferred { .. } | Res::SelfType) => {
                let last = cx.hir.list(path.segments).last()?;
                let SegmentName::Ident(name) = last.name else {
                    return None;
                };
                cx.types
                    .variants(ty)?
                    .iter()
                    .position(|(n, _)| *n == name)
                    .map(|i| i as u32)
            }
            _ => None,
        },
    }
}

/// True if a pattern's constructor `head` matches every value `ctor`
/// builds. Split ranges are either inside a pattern's range or apart.
fn covers(head: &Ctor, ctor: &Ctor) -> bool {
    match (head, ctor) {
        (Ctor::Range(a, b), Ctor::Range(c, d)) => a <= c && d <= b,
        (Ctor::Opaque, _) | (_, Ctor::Opaque) => false,
        (h, c) => h == c,
    }
}

/// Rows whose first pattern is an or-pattern, one per alternative.
fn expand_or(rows: Vec<Vec<Pat>>) -> Vec<Vec<Pat>> {
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        expand_row(row, &mut out);
    }
    out
}

fn expand_row(row: Vec<Pat>, out: &mut Vec<Vec<Pat>>) {
    match &row[0] {
        Pat::Or(alts) if out.len() < MAX_ALTERNATIVES => {
            for alt in alts {
                let mut r = Vec::with_capacity(row.len());
                r.push(alt.clone());
                r.extend(row[1..].iter().cloned());
                expand_row(r, out);
            }
        }
        Pat::Or(_) => {}
        _ => out.extend([row]),
    }
}

/// The rows that match values `ctor` builds, with its fields in place of
/// the first column.
fn specialize(rows: &[Vec<Pat>], ctor: &Ctor, arity: usize) -> Vec<Vec<Pat>> {
    rows.iter()
        .filter_map(|row| {
            let mut out: Vec<Pat> = match &row[0] {
                Pat::Wild => vec![Pat::Wild; arity],
                Pat::Ctor(c, fields) if covers(c, ctor) => {
                    let mut f = fields.clone();
                    f.resize(arity, Pat::Wild);
                    f
                }
                _ => return None,
            };
            out.extend(row[1..].iter().cloned());
            Some(out)
        })
        .collect()
}
