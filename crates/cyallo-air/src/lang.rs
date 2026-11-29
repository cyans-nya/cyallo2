//! Binding lang items to the items in `core` that implement them.
//!
//! An item is marked with `#[lang = "Name"]` (`docs/design_note.md`,
//! "Components and `core`"). Lang items that are members of another
//! (`Iterator::next`, `Option`'s `Some`) are found inside the marked item
//! by name. *Assumed:* only the enclosing item carries the attribute, since
//! enum variants and trait members can't hold attributes.

use std::collections::HashMap;

use cyallo_hir::LangItem;
use cyallo_hir::hir::ItemKind;
use cyallo_lexer::Span;

use crate::error::AirError;
use crate::program::{FileId, Program};
use crate::res::DefId;
use crate::resolve::Resolution;
use crate::scope::{trait_member, variant_index};

/// Every lang item HIR can generate.
pub const ALL: [LangItem; 14] = [
    LangItem::IntoIter,
    LangItem::Next,
    LangItem::Some,
    LangItem::None,
    LangItem::Range,
    LangItem::RangeInclusive,
    LangItem::RangeFrom,
    LangItem::RangeTo,
    LangItem::RangeToInclusive,
    LangItem::RangeFull,
    LangItem::TryBranch,
    LangItem::ControlFlowContinue,
    LangItem::ControlFlowBreak,
    LangItem::FromResidual,
];

/// The names `#[lang = ".."]` accepts.
pub const DECLS: [&str; 12] = [
    "Option",
    "Iterator",
    "IntoIterator",
    "Range",
    "RangeInclusive",
    "RangeFrom",
    "RangeTo",
    "RangeToInclusive",
    "RangeFull",
    "Try",
    "ControlFlow",
    "FromResidual",
];

/// Where a lang item is: the marked item, and the member inside it if the
/// lang item is a member.
fn location(item: LangItem) -> (&'static str, Option<&'static str>) {
    match item {
        LangItem::IntoIter => ("IntoIterator", Some("into_iter")),
        LangItem::Next => ("Iterator", Some("next")),
        LangItem::Some => ("Option", Some("Some")),
        LangItem::None => ("Option", Some("None")),
        LangItem::Range => ("Range", None),
        LangItem::RangeInclusive => ("RangeInclusive", None),
        LangItem::RangeFrom => ("RangeFrom", None),
        LangItem::RangeTo => ("RangeTo", None),
        LangItem::RangeToInclusive => ("RangeToInclusive", None),
        LangItem::RangeFull => ("RangeFull", None),
        LangItem::TryBranch => ("Try", Some("branch")),
        LangItem::ControlFlowContinue => ("ControlFlow", Some("Continue")),
        LangItem::ControlFlowBreak => ("ControlFlow", Some("Break")),
        LangItem::FromResidual => ("FromResidual", Some("from_residual")),
    }
}

/// What a lang item is bound to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LangTarget {
    /// The marked item itself.
    Item(DefId),
    /// A variant of the enum the marked item defines.
    Variant {
        /// The marked item.
        def: DefId,
        /// The variant's position.
        index: u32,
    },
    /// A member routine of the trait the marked item defines.
    Member {
        /// The marked item.
        def: DefId,
        /// The member.
        member: cyallo_hir::ItemId,
    },
}

impl LangTarget {
    /// The marked item.
    pub fn def(self) -> DefId {
        match self {
            Self::Item(def) | Self::Variant { def, .. } | Self::Member { def, .. } => def,
        }
    }
}

/// The lang-item table.
#[derive(Clone, Debug, Default)]
pub struct LangItems {
    /// Marked items, by the name in their attribute.
    pub decls: HashMap<&'static str, DefId>,
    /// Lang items HIR generates, by what they are bound to.
    pub items: HashMap<LangItem, LangTarget>,
}

impl LangItems {
    /// What `item` is bound to, if `core` provides it.
    pub fn get(&self, item: LangItem) -> Option<LangTarget> {
        self.items.get(&item).copied()
    }
}

/// Collects `#[lang = ".."]` attributes from every item, and binds the lang
/// items. Missing ones are reported only if `require` is set, which is the
/// case when `core` was loaded.
pub fn bind(
    program: &Program,
    resolution: &Resolution,
    require: bool,
    errors: &mut Vec<AirError>,
) -> LangItems {
    let mut table = LangItems::default();
    for &(def, _) in &resolution.defs {
        let file = program.file(def.file);
        let item = file.hir.item(def.item);
        if !matches!(item.kind, ItemKind::Const { .. } | ItemKind::Routine(_)) {
            continue;
        }
        for attr in file.hir.list(item.attrs) {
            let is_lang = matches!(
                file.hir.list(attr.path.segments),
                [segment] if matches!(segment.name, cyallo_hir::hir::SegmentName::Ident(name)
                    if program.name(name) == "lang")
            );
            let Some(value) = attr.value.filter(|_| is_lang) else {
                continue;
            };
            match DECLS
                .iter()
                .find(|&&name| literal_is(program, def.file, value, name))
            {
                Some(&name) => {
                    if table.decls.insert(name, def).is_some() {
                        errors.push(AirError::DuplicateLangItem {
                            file: def.file,
                            span: attr.span,
                        });
                    }
                }
                None => errors.push(AirError::UnknownLangItem {
                    file: def.file,
                    span: attr.span,
                }),
            }
        }
    }
    for item in ALL {
        let (decl, member) = location(item);
        let Some(&def) = table.decls.get(decl) else {
            continue;
        };
        let target = match member {
            None => Some(LangTarget::Item(def)),
            Some(name) => program.intern(name).and_then(|symbol| {
                variant_index(program, def, symbol)
                    .map(|index| LangTarget::Variant { def, index })
                    .or_else(|| {
                        trait_member(program, def, symbol)
                            .map(|member| LangTarget::Member { def, member })
                    })
            }),
        };
        if let Some(target) = target {
            table.items.insert(item, target);
        }
    }
    if require {
        for item in ALL {
            if !table.items.contains_key(&item) {
                errors.push(AirError::MissingLangItem { name: item.name() });
            }
        }
    }
    table
}

/// True if the string literal at `span` is `"name"`.
fn literal_is(program: &Program, file: FileId, span: Span, name: &str) -> bool {
    let bytes = program
        .file(file)
        .source
        .bytes()
        .get(span.start as usize..span.end as usize)
        .unwrap_or_default();
    bytes
        .strip_prefix(b"\"")
        .and_then(|b| b.strip_suffix(b"\""))
        == Some(name.as_bytes())
}
