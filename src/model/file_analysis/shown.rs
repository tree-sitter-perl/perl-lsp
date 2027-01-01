//! What a person is shown of a type. [`Shown`] is an answer read back to be
//! written, and there is no way from one to a type again: a label can't
//! reach a query, a dispatch or the solver. One renderer writes it
//! (`TypeRender`), over a language's words ([`TypeWords`]), as the parts of a
//! [`TypeLabel`].

use super::*;
use crate::model::conventions::{CarrierKind, CarrierSpelling};

/// A query's answer as a person is shown it. Made from the answer by the
/// `From`s here and nowhere else, and it hands no type back: a reader asks it
/// for its text or for one of the few things that decide what gets written.
/// Code that computes asks the value itself.
#[derive(Debug, Clone, PartialEq)]
pub struct Shown(InferredType);

impl Shown {
    fn of(answer: InferredType) -> Shown {
        match answer {
            // Asked of the whole answer too, as it is written.
            InferredType::Open(known, Beside::Overload) => Shown(*known),
            answer => Shown(answer),
        }
    }
}

impl From<InferredType> for Shown {
    fn from(answer: InferredType) -> Shown {
        Shown::of(answer)
    }
}

impl From<&InferredType> for Shown {
    fn from(answer: &InferredType) -> Shown {
        Shown::of(answer.clone())
    }
}

/// What the bag holds may be written, by a reader that may not open it.
impl From<&crate::model::witnesses::BagType> for Shown {
    fn from(held: &crate::model::witnesses::BagType) -> Shown {
        Shown::of(held.handed_on().clone())
    }
}

impl From<&Shown> for Shown {
    fn from(shown: &Shown) -> Shown {
        shown.clone()
    }
}

/// A container a type names while saying nothing about what it holds that
/// a hint would write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BareContainer {
    Hash,
    Array,
}

impl FileAnalysis {
    /// The answer as this file writes it, where it says something: an
    /// unknown type is not shown, nor a class beside one above it (`Kid|Lib`
    /// reads `Lib`, though a call on it asks both).
    pub fn shown(&self, answer: InferredType, module_index: Option<&dyn CrossFileLookup>) -> Option<Shown> {
        answer.is_known().then(|| {
            let order = self.type_order(module_index);
            // An object is its class, a container's with what is in it.
            let mut object = |t: &InferredType| {
                matches!(t, InferredType::Object { .. }).then(|| match (self.contained_in(t, module_index), t.class_name()) {
                    (Some(held), Some(class)) => InferredType::Parametric(ParametricType::Instance { base: class.to_string(), args: vec![held] }),
                    _ => t.bare().clone(),
                })
            };
            let shown = answer.rewrite(&order, &mut |_| None, &mut object).unwrap_or(answer);
            Shown::of(shown.topmost(&order))
        })
    }
}

impl Shown {

    /// Whether the type names one class.
    pub fn names_a_class(&self) -> bool {
        self.0.class_name().is_some()
    }

    /// Whether the type is `class` and no more: no template arguments, no
    /// marks, not a guess at an invocant.
    pub fn is_exactly(&self, class: &str) -> bool {
        matches!(&self.0, InferredType::ClassName(c) if c.class == class)
    }

    /// Whether the type is a number or a string, which the literal beside a
    /// declaration already says.
    pub fn is_plain_scalar(&self) -> bool {
        matches!(self.0, InferredType::Numeric) || self.0.is_string()
    }

    /// The container the type is, where a hint could add nothing to its name.
    pub fn bare_container(&self) -> Option<BareContainer> {
        match &self.0 {
            // A hint writes no more of a known key set than its keys.
            InferredType::HashWithKeys { .. } => Some(BareContainer::Hash),
            _ => self.container_alone(),
        }
    }

    /// The container the type is, where a label writes nothing it holds.
    pub fn container_alone(&self) -> Option<BareContainer> {
        match self.0.made_of_anything().as_ref().unwrap_or(&self.0) {
            InferredType::HashRef => Some(BareContainer::Hash),
            InferredType::HashWithKeys { keys, .. } if keys.is_empty() => Some(BareContainer::Hash),
            InferredType::ArrayRef => Some(BareContainer::Array),
            InferredType::Sequence(seq) if seq.slots().is_empty() => Some(BareContainer::Array),
            _ => None,
        }
    }

    /// Whether the type holds itself, so that a label may write a
    /// back-reference by name.
    pub(super) fn is_recursive(&self) -> bool {
        self.0.any_node(&mut |t| matches!(t, InferredType::Rec(_)))
    }

    /// The type a declaration is written with: a template instance in full
    /// (`Box<Widget>`), any other type that names a class as that class.
    pub(super) fn declared_label(&self, vocab: TypeVocab, detail: TypeDetail) -> TypeLabel {
        match (&self.0, self.0.class_name()) {
            (InferredType::Parametric(p @ ParametricType::Instance { .. }), _) => parametric_label(p, vocab),
            (_, Some(class)) => TypeLabel::class(class),
            (_, None) => type_label_in(self, vocab, detail),
        }
    }
}

/// One step of a join that lost something ([`Widening`]), as
/// `--dump-package` writes it.
#[derive(Debug, Clone, PartialEq)]
pub enum ShownWidening {
    /// Too many arms, or arms nothing sits above: the join is unknown.
    Top { members: Vec<Shown> },
    /// The members read as `to`.
    Merged { members: Vec<Shown>, to: Shown },
}

impl FileAnalysis {
    /// What the join of `sym`'s return arms widened, step by step: joined again
    /// from the arms, never read from storage.
    pub fn return_widening(&self, sym: SymbolId, module_index: Option<&dyn CrossFileLookup>) -> Vec<ShownWidening> {
        use crate::model::witnesses::{WitnessAttachment, WitnessPayload};
        let arms: Vec<InferredType> = self
            .witnesses
            .return_arms(sym)
            .into_iter()
            .filter_map(|w| match w.payload.written() {
                WitnessPayload::InferredType(t) => Some(t.handed_on().clone()),
                WitnessPayload::Edge(WitnessAttachment::Expr(span)) => self.expr_type_whole(*span, module_index),
                _ => None,
            })
            .collect();
        let shown = |ts: Vec<InferredType>| ts.into_iter().map(Shown::from).collect();
        join_all_traced(&arms, &self.type_order(module_index))
            .map(|(_, steps)| steps)
            .unwrap_or_default()
            .into_iter()
            .map(|step| match step {
                Widening::Top { members } => ShownWidening::Top { members: shown(members) },
                Widening::Merged { members, to } => ShownWidening::Merged { members: shown(members), to: to.into() },
            })
            .collect()
    }

}

/// A language's words for a rendering, consulted per part at render time
/// instead of re-tokenizing the rendered label (rule #13).
pub trait TypeWords {
    /// The language's spelling for an engine type tag
    /// (`LanguageConventions::type_label`): `Some` renders the language's
    /// own word, `None` keeps the engine's. Class names never pass through
    /// it — they are identities, not vocabulary.
    fn tag(&self, tag: &str) -> Option<String>;

    /// How a label writes a reference back to the recursion's shape that
    /// `name` is the value of (`LanguageConventions::back_reference`);
    /// `None` writes the formal binder (`μT1. … T1`).
    fn back_reference(&self, _name: &super::RecName) -> Option<String> {
        None
    }

    /// How the language writes a container of this kind
    /// (`LanguageConventions::carrier_spelling`); `None` keeps the
    /// engine's spelling.
    fn carrier(&self, _kind: CarrierKind) -> Option<CarrierSpelling> {
        None
    }
}

/// A tag map alone: back-references stay formal.
impl<F: Fn(&str) -> Option<String>> TypeWords for F {
    fn tag(&self, tag: &str) -> Option<String> {
        self(tag)
    }
}

pub type TypeVocab<'a> = &'a dyn TypeWords;

/// The engine's own words: every tag as the engine names it, every
/// back-reference formal.
pub struct EngineWords;

impl TypeWords for EngineWords {
    fn tag(&self, _: &str) -> Option<String> {
        None
    }
}

/// The engine's own rendering — every tag spelled as the engine names it.
pub(crate) fn format_inferred_type(ty: impl Into<Shown>) -> String {
    format_type_with(ty, &EngineWords)
}

pub(crate) fn format_type_with(ty: impl Into<Shown>, vocab: TypeVocab) -> String {
    format_type_in(ty, vocab, TypeDetail::Label)
}

pub(crate) fn format_type_in(ty: impl Into<Shown>, vocab: TypeVocab, detail: TypeDetail) -> String {
    type_label_in(ty, vocab, detail).to_string()
}

/// A type's rendering as its parts: the text of `format_type_in`, with each
/// piece that names something declared carrying what it names.
pub(crate) fn type_label_in(ty: impl Into<Shown>, vocab: TypeVocab, detail: TypeDetail) -> TypeLabel {
    TypeRender::new(vocab, detail).render(ty.into())
}

/// A rendered type, in the order it reads: what a human surface writes,
/// piece by piece. Its text is its parts' text in order (`Display`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TypeLabel(Vec<LabelPart>);

/// A piece of a [`TypeLabel`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LabelPart {
    Text(String),
    /// Text that names something declared: a class, or the variable or
    /// callable a recursion's back-reference is the value of.
    Named { text: String, target: LabelTarget },
}

/// What a [`LabelPart::Named`] names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LabelTarget {
    /// The declaration a recursion's back-reference is written by
    /// (`DefName`), as the pass that closed it saw it.
    Site(super::DeclSite),
    /// A class, by its name.
    Class(String),
}

impl TypeLabel {
    pub fn text(text: impl Into<String>) -> TypeLabel {
        TypeLabel(vec![LabelPart::Text(text.into())])
    }

    pub fn named(text: impl Into<String>, target: LabelTarget) -> TypeLabel {
        TypeLabel(vec![LabelPart::Named { text: text.into(), target }])
    }

    /// A class's name, naming the class.
    fn class(name: &str) -> TypeLabel {
        TypeLabel::named(name, LabelTarget::Class(name.to_string()))
    }

    pub fn parts(&self) -> &[LabelPart] {
        &self.0
    }

    /// Whether any piece names something.
    pub fn names_any(&self) -> bool {
        self.0.iter().any(|p| matches!(p, LabelPart::Named { .. }))
    }

    pub fn push_str(&mut self, text: &str) {
        match self.0.last_mut() {
            Some(LabelPart::Text(t)) => t.push_str(text),
            _ => self.0.push(LabelPart::Text(text.to_string())),
        }
    }

    pub fn push(&mut self, other: TypeLabel) {
        let mut parts = other.0.into_iter();
        if let Some(first) = parts.next() {
            match first {
                LabelPart::Text(t) => self.push_str(&t),
                named => self.0.push(named),
            }
        }
        self.0.extend(parts);
    }

    /// `self`, then `other`.
    pub fn then(mut self, other: TypeLabel) -> TypeLabel {
        self.push(other);
        self
    }

    /// `self`, then `text`.
    pub fn then_str(mut self, text: &str) -> TypeLabel {
        self.push_str(text);
        self
    }

    fn join(labels: impl IntoIterator<Item = TypeLabel>, sep: &str) -> TypeLabel {
        let mut out = TypeLabel::default();
        for (i, l) in labels.into_iter().enumerate() {
            if i > 0 {
                out.push_str(sep);
            }
            out.push(l);
        }
        out
    }

    /// `open`, the `inner` labels joined by `sep`, `close`.
    fn wrapped(open: &str, inner: impl IntoIterator<Item = TypeLabel>, sep: &str, close: &str) -> TypeLabel {
        TypeLabel::text(open).then(TypeLabel::join(inner, sep)).then_str(close)
    }
}

impl std::fmt::Display for TypeLabel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for p in &self.0 {
            match p {
                LabelPart::Text(t) | LabelPart::Named { text: t, .. } => f.write_str(t)?,
            }
        }
        Ok(())
    }
}

/// How much of a shape a rendering writes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TypeDetail {
    /// Every key at every depth (`--dump-package`).
    Whole,
    /// A label beside code (hover, signatures, completion detail): a
    /// shape's first `KEYS_SHOWN` keys with their values, `SHAPES_NESTED`
    /// levels deep.
    Label,
    /// A hint inside the line (inlay): a shape's keys without their
    /// values, so it fits the width an editor gives a hint. Hover on the
    /// same name carries the values.
    Brief,
}

/// A type with every key of every shape written out, however deep:
/// `{ type: String, of: T1 }`. What `--dump-package` prints beside the
/// label, which elides.
pub(crate) fn format_type_shape(ty: impl Into<Shown>) -> String {
    TypeRender::new(&EngineWords, TypeDetail::Whole).render(ty.into()).to_string()
}

/// One rendering of a type. A value that holds itself is never unrolled: a
/// label writes a reference back to a shape by what the shape is the value
/// of, where the recursion knows and the language spells it
/// (`{ head: Numeric, tail: $n }`), and otherwise — and always written
/// whole — with its binder (`μT1. { head: Numeric, tail: T1 }`).
///
/// Written whole, a shape the value holds more than once is written once
/// and named (`S1`, listed after `where`), so the text is linear in the
/// value however it shares. A label is one line beside code, so it writes
/// a shape's first `KEYS_SHOWN` keys and `SHAPES_NESTED` levels of shapes,
/// and `…` for the rest: `{ name: String, limits: { depth: Numeric, burst: {…} }, … }`.
struct TypeRender<'v> {
    vocab: TypeVocab<'v>,
    detail: TypeDetail,
    /// How many written shapes enclose the type being written.
    depth: usize,
    /// The shapes of a recursion being written, outermost first.
    open: Vec<(usize, u32)>,
    /// How many times the rendering reaches each shared list, and each
    /// shape of a recursion (by its defs and its place in them).
    reached: std::collections::HashMap<(usize, u32), u32>,
    /// The name of each one reached more than once, once it has one.
    names: std::collections::HashMap<(usize, u32), TypeLabel>,
    defs: Vec<(String, TypeLabel)>,
    /// The recursions the rendering is inside, innermost last: what a
    /// back-reference refers into.
    inside: Vec<super::Recursion>,
    /// Each recursion's shapes by value, and where each one seen lies
    /// (`def_key`).
    defs_by_value: std::collections::HashMap<super::types::Shared<InferredType>, usize>,
    same_defs: std::collections::HashMap<usize, usize>,
    recursions: usize,
    /// Each back-reference written by what its shape is the value of, by
    /// the text: two shapes written alike would read as one.
    friendly: std::collections::HashMap<String, (usize, u32)>,
}

/// Written slots, then any number of values nothing types: a tuple code
/// out of sight may have added to.
fn open_tuple(seq: &super::Seq) -> bool {
    !seq.prefix().is_empty() && matches!(seq.rest(), [one] if matches!(*one.term(), InferredType::Unknown))
}

/// A shared list's key in the tables: no recursion has this many shapes.
const LIST: u32 = u32::MAX;

impl<'v> TypeRender<'v> {
    fn new(vocab: TypeVocab<'v>, detail: TypeDetail) -> Self {
        TypeRender {
            vocab,
            detail,
            depth: 0,
            open: Vec::new(),
            reached: Default::default(),
            names: Default::default(),
            defs: Vec::new(),
            inside: Vec::new(),
            defs_by_value: Default::default(),
            same_defs: Default::default(),
            recursions: 0,
            friendly: Default::default(),
        }
    }

    fn render(mut self, shown: Shown) -> TypeLabel {
        // A value that is a recursion read one level out is written as the
        // recursion.
        let held = super::types::Held::new(shown.0);
        self.count(held.term());
        let mut out = self.fmt_held(&held);
        if !self.defs.is_empty() {
            let defs = std::mem::take(&mut self.defs);
            out.push_str(" where ");
            out.push(TypeLabel::join(defs.into_iter().map(|(n, d)| TypeLabel::text(format!("{n} = ")).then(d)), "; "));
        }
        out
    }

    fn tag(&self, t: &str) -> String {
        self.vocab.tag(t).unwrap_or_else(|| t.to_string())
    }

    fn tag_label(&self, t: &str) -> TypeLabel {
        TypeLabel::text(self.tag(t))
    }

    /// The language's spelling for a container a type is, when it has one.
    fn carrier_of(&self, ty: &InferredType) -> Option<(CarrierKind, CarrierSpelling)> {
        let kind = match ty {
            InferredType::Sequence(seq) if seq.prefix().is_empty() && seq.rest().len() == 1 => {
                CarrierKind::List
            }
            InferredType::Sequence(seq) if seq.rest().is_empty() || open_tuple(seq) => CarrierKind::Tuple,
            InferredType::HashWithKeys { keys, rest: Some(rest), .. }
                if keys.is_empty()
                    && !(matches!(rest.key.term(), InferredType::Unknown)
                        && matches!(rest.value.term(), InferredType::Unknown)) =>
            {
                CarrierKind::Map
            }
            InferredType::HashWithKeys { keys, .. } if !keys.is_empty() => CarrierKind::Shape,
            _ => return None,
        };
        self.vocab.carrier(kind).map(|sp| (kind, sp))
    }

    fn first_reach(&mut self, key: (usize, u32)) -> bool {
        let n = self.reached.entry(key).or_insert(0);
        *n += 1;
        *n == 1
    }

    /// Count what the rendering will go through, each one's parts once.
    fn count(&mut self, ty: &InferredType) {
        crate::util::stack::with_stack_headroom(|| self.count_node(ty))
    }

    fn count_node(&mut self, ty: &InferredType) {
        match ty {
            // A label's shapes are bounded by its elision and never named,
            // so each is gone through wherever it is written.
            InferredType::HashWithKeys { rest: Some(rest), .. } if self.carrier_of(ty).is_some_and(|(k, _)| k == CarrierKind::Map) => {
                let (_, sp) = self.carrier_of(ty).expect("guarded");
                if sp.writes_key {
                    self.count(rest.key.term());
                }
                self.count(rest.value.term());
            }
            InferredType::HashWithKeys { keys, .. } => {
                if self.writes_values() && !self.elided() && (!self.whole() || self.first_reach((keys.addr(), LIST))) {
                    self.depth += 1;
                    keys.iter().zip(self.keys_written(keys)).filter(|(_, w)| *w).filter_map(|((_, v), _)| v.as_ref()).for_each(|t| self.count(t.term()));
                    self.depth -= 1;
                }
            }
            InferredType::Sequence(seq) => {
                let elems = seq.slots();
                if self.first_reach((elems.addr(), LIST)) {
                    elems.iter().take(SEQUENCE_SHOWN).for_each(|t| self.count(t.term()));
                }
            }
            InferredType::Parametric(ParametricType::Instance { args, .. }) => args.iter().for_each(|t| self.count(t)),
            InferredType::CodeRef { return_edge: Some(Returns::Stated(sig)) } => {
                sig.takes().iter().chain([sig.returns()]).for_each(|t| self.count(t))
            }
            InferredType::Union(arms) => arms.iter().for_each(|t| self.count(t)),
            InferredType::AllOf(facts) => facts.iter().for_each(|t| self.count(t)),
            InferredType::TypeConstraintOf(Some(t))
            | InferredType::Optional(t)
            | InferredType::Open(t, _)
            | InferredType::Hopefully(t) => self.count(t),
            InferredType::Branded { base, .. } => self.count(base),
            InferredType::Rec(r) => self.count_def(r.clone(), r.root()),
            InferredType::RecVar(i) => {
                if let Some(r) = self.inside.last().cloned() {
                    self.count_def(r, i.get());
                }
            }
            _ => {}
        }
    }

    /// The key of a recursion's shape: a recursion is known by its value,
    /// so two that are equal are one in the text wherever each lies. Which
    /// answers share their storage is the memo's business, not the label's.
    fn def_key(&mut self, r: &super::Recursion, i: u32) -> (usize, u32) {
        let addr = r.defs().addr();
        let known = match self.same_defs.get(&addr) {
            Some(&known) => known,
            None => {
                let known = *self.defs_by_value.entry(r.defs().clone()).or_insert(addr);
                self.same_defs.insert(addr, known);
                known
            }
        };
        (known, i)
    }

    fn count_def(&mut self, r: super::Recursion, i: u32) {
        let key = self.def_key(&r, i);
        if self.elided() && !self.open.contains(&key) {
            return;
        }
        if self.first_reach(key) {
            let def = r.defs()[i as usize].clone();
            self.inside.push(r);
            self.open.push(key);
            self.count(&def);
            self.open.pop();
            self.inside.pop();
        }
    }

    /// Whether a label has no room left for a shape here. A reference back
    /// to a shape being written is its name, at any depth.
    fn elided(&self) -> bool {
        !self.whole() && self.depth >= SHAPES_NESTED
    }

    fn whole(&self) -> bool {
        self.detail == TypeDetail::Whole
    }

    fn writes_values(&self) -> bool {
        self.detail != TypeDetail::Brief
    }

    /// Which of its keys a shape is written with. A label short of room for
    /// all of them writes the ones whose value has a type first: a name the
    /// code only tests for (`exists $args{k}`) says less.
    fn keys_written(&self, keys: &crate::solver::value::SharedKeys<super::types::EngineKinds>) -> Vec<bool> {
        if self.whole() || keys.len() <= KEYS_SHOWN {
            return vec![true; keys.len()];
        }
        let typed: Vec<bool> = keys.iter().map(|(_, v)| self.writes_values() && v.as_ref().is_some_and(|t| t.term().is_known())).collect();
        let mut of_typed = typed.iter().filter(|t| **t).count().min(KEYS_SHOWN);
        let mut of_others = KEYS_SHOWN - of_typed;
        let mut room = |typed: bool| {
            let left = if typed { &mut of_typed } else { &mut of_others };
            let writes = *left > 0;
            *left -= writes as usize;
            writes
        };
        typed.into_iter().map(&mut room).collect()
    }

    /// A list's text: in place where the value holds it once, else its name.
    fn shared(&mut self, addr: usize, nests: bool, text: impl FnOnce(&mut Self) -> TypeLabel) -> TypeLabel {
        if !nests || self.reached.get(&(addr, LIST)).copied().unwrap_or(0) < 2 {
            return text(self);
        }
        if let Some(name) = self.names.get(&(addr, LIST)) {
            return name.clone();
        }
        let name = format!("S{}", self.defs.len() + 1);
        self.names.insert((addr, LIST), TypeLabel::text(name.clone()));
        // Listed in the order the names are first written, outermost first.
        let at = self.defs.len();
        self.defs.push((name.clone(), TypeLabel::default()));
        self.defs[at].1 = text(self);
        TypeLabel::text(name)
    }

    /// A value written beside `|`: an `A&B` in parentheses, as PHP and
    /// TypeScript write one there.
    fn fmt_arm(&mut self, t: &InferredType) -> TypeLabel {
        match t.without_hope() {
            InferredType::AllOf(_) => TypeLabel::text("(").then(self.fmt(t)).then_str(")"),
            _ => self.fmt(t),
        }
    }

    /// A shape of a recursion: written out where the text first reaches
    /// it, and by its name after — in a label the name of what the shape is
    /// the value of, with no binder, naming its declaration where the
    /// recursion knows it; else a binder's. One the text reaches once has
    /// no name to give.
    fn fmt_def(&mut self, r: super::Recursion, i: u32) -> TypeLabel {
        let key = self.def_key(&r, i);
        if self.elided() && !self.open.contains(&key) {
            return TypeLabel::text("…");
        }
        if let Some(name) = self.names.get(&key) {
            return name.clone();
        }
        let named = self.reached.get(&key).copied().unwrap_or(0) > 1;
        let friendly = (named && !self.whole())
            .then(|| r.name_of(i).and_then(|n| self.vocab.back_reference(&n.name).map(|text| (text, n.site.clone()))))
            .flatten()
            .filter(|(f, _)| self.friendly.get(f).is_none_or(|k| *k == key));
        let binder = match friendly {
            Some((f, site)) => {
                self.friendly.insert(f.clone(), key);
                let name = match site {
                    Some(site) => TypeLabel::named(f, LabelTarget::Site(site)),
                    None => TypeLabel::text(f),
                };
                self.names.insert(key, name);
                None
            }
            None => named.then(|| {
                self.recursions += 1;
                let name = format!("T{}", self.recursions);
                self.names.insert(key, TypeLabel::text(name.clone()));
                name
            }),
        };
        let def = r.defs()[i as usize].clone();
        self.inside.push(r);
        self.open.push(key);
        let body = self.fmt(&def);
        self.open.pop();
        self.inside.pop();
        match binder {
            Some(name) => TypeLabel::text(format!("μ{name}. ")).then(body),
            None => body,
        }
    }

    /// A slot's value as written: its term, and the mark of a slot not
    /// proven present around it.
    fn fmt_held(&mut self, held: &super::types::Held) -> TypeLabel {
        let label = self.fmt(held.term());
        match held.is_hoped() {
            true => TypeLabel::wrapped(&format!("{}<", self.tag("Hopefully")), [label], "", ">"),
            false => label,
        }
    }

    fn fmt(&mut self, ty: &InferredType) -> TypeLabel {
        crate::util::stack::with_stack_headroom(|| self.fmt_node(ty))
    }

    fn fmt_node(&mut self, ty: &InferredType) -> TypeLabel {
        let bare = ty.made_of_anything();
        let ty = bare.as_ref().unwrap_or(ty);
        match ty {
            InferredType::ClassName(name) => TypeLabel::class(&name.class),
            InferredType::FirstParam { package } => TypeLabel::class(package),
            // What an object holds is its class's affair: the class is what
            // the reader of a label asks for.
            InferredType::Object { on, .. } => self.fmt(on),
            InferredType::HashRef => self.tag_label("HashRef"),
            InferredType::HashWithKeys { rest: Some(rest), .. } if self.carrier_of(ty).is_some_and(|(k, _)| k == CarrierKind::Map) => {
                let (_, sp) = self.carrier_of(ty).expect("guarded");
                let mut parts = Vec::new();
                if sp.writes_key {
                    parts.push(self.fmt_held(&rest.key));
                }
                parts.push(self.fmt_held(&rest.value));
                TypeLabel::wrapped(sp.open, parts, ", ", sp.close)
            }
            // A label with no key to write names the kind of value.
            InferredType::HashWithKeys { keys, .. } if !self.whole() && keys.is_empty() => self.tag_label("HashRef"),
            InferredType::HashWithKeys { .. } if self.elided() => TypeLabel::text("{…}"),
            InferredType::HashWithKeys { keys, rest, .. } => {
                let nests = self.whole() && keys.iter().any(|(_, v)| v.as_ref().is_some_and(|t| holds_list(t.term())));
                self.shared(keys.addr(), nests, |r| {
                    let shown: Vec<_> = keys.iter().zip(r.keys_written(keys)).filter(|(_, w)| *w).map(|(k, _)| k).collect();
                    r.depth += 1;
                    let mut parts: Vec<TypeLabel> = shown
                        .iter()
                        .map(|(k, v)| {
                            // The mark goes on the key: it is the key that
                            // may be missing, whatever its value is.
                            let mark = if v.as_ref().is_some_and(|t| t.is_hoped()) { "?" } else { "" };
                            match v {
                                Some(t) if r.writes_values() => {
                                    TypeLabel::text(format!("{k}{mark}: ")).then(r.fmt(t.term()))
                                }
                                _ => TypeLabel::text(format!("{k}{mark}")),
                            }
                        })
                        .collect();
                    r.depth -= 1;
                    if rest.is_some() || keys.len() > shown.len() {
                        parts.push(TypeLabel::text("…"));
                    }
                    match r.vocab.carrier(CarrierKind::Shape) {
                        Some(sp) => TypeLabel::wrapped(sp.open, parts, ", ", sp.close),
                        None => TypeLabel::wrapped("{ ", parts, ", ", " }"),
                    }
                })
            }
            InferredType::ArrayRef => self.tag_label("ArrayRef"),
            InferredType::CodeRef { return_edge: Some(Returns::Stated(sig)) } => {
                let more = sig.form().open.then(|| TypeLabel::text("…"));
                let takes: Vec<TypeLabel> = sig.takes().iter().map(|t| self.fmt(t)).chain(more).collect();
                let named = sig.form().on.as_deref().map_or_else(|| self.tag_label("CodeRef"), TypeLabel::class);
                let of = named.then(TypeLabel::wrapped("(", takes, ", ", ")"));
                match sig.returns().is_known() {
                    true => of.then_str(": ").then(self.fmt(sig.returns())),
                    false => of,
                }
            }
            InferredType::CodeRef { return_edge: None | Some(Returns::At(_)) } => self.tag_label("CodeRef"),
            InferredType::Regexp => self.tag_label("Regexp"),
            InferredType::Numeric => self.tag_label("Numeric"),
            InferredType::Text(text) => TypeLabel::text(format!("'{text}'")),
            InferredType::String | InferredType::RefTagOf { .. } => self.tag_label("String"),
            InferredType::Parametric(p) => parametric_label(p, self.vocab),
            InferredType::Sequence(seq) => {
                let carrier = self.carrier_of(ty);
                let elems = seq.slots();
                // Angle brackets, not `[...]` — markdown renderers treat
                // bracketed text as link syntax and either swallow it
                // or render it as a broken link. Matches the
                // `Parametric<T1, T2>` style.
                // Elide long tuples — a 64-slot literal's hover shouldn't be
                // a wall of element types.
                let nests = elems.iter().take(SEQUENCE_SHOWN).any(|t| holds_list(t.term()));
                self.shared(elems.addr(), nests, |r| {
                    // A list of one type writes the type once, no `…`.
                    if let Some((CarrierKind::List, sp)) = carrier {
                        return TypeLabel::wrapped(sp.open, [r.fmt_held(&seq.rest()[0])], "", sp.close);
                    }
                    let rest = seq.prefix().len()..seq.prefix().len() + seq.rest().len();
                    // A tuple with room past its slots ends as the
                    // language's open shape does.
                    let open_end = carrier.is_some() && open_tuple(seq);
                    let mut parts: Vec<TypeLabel> = elems
                        .iter()
                        .take(SEQUENCE_SHOWN)
                        .enumerate()
                        .map(|(i, e)| {
                            if open_end && i + 1 == rest.end {
                                return TypeLabel::text("…");
                            }
                            let label = r.fmt_held(e);
                            if !rest.is_empty() && i + 1 == rest.end {
                                // An open rest slot ends in its own `…`:
                                // grouped, so the rest's reads apart from it.
                                let label = match e.term() {
                                    InferredType::Open(_, Beside::Anything) => TypeLabel::wrapped("(", [label], "", ")"),
                                    _ => label,
                                };
                                label.then_str("…")
                            } else {
                                label
                            }
                        })
                        .collect();
                    // The slots left out are counted, so the elision never
                    // reads as an open end; one among them ends the count.
                    if elems.len() > SEQUENCE_SHOWN {
                        let open = !rest.is_empty() && rest.end > SEQUENCE_SHOWN;
                        parts.push(TypeLabel::text(format!("{} more{}", elems.len() - SEQUENCE_SHOWN, if open { "…" } else { "" })));
                    }
                    match carrier {
                        Some((_, sp)) => TypeLabel::wrapped(sp.open, parts, ", ", sp.close),
                        None => TypeLabel::wrapped(&format!("{}<", r.tag("Sequence")), parts, ", ", ">"),
                    }
                })
            }
            InferredType::TypeConstraintOf(inner) => match inner {
                Some(i) => TypeLabel::wrapped(&format!("{}<", self.tag("TypeConstraint")), [self.fmt(i)], "", ">"),
                None => self.tag_label("TypeConstraint"),
            },
            InferredType::Branded { base, marks } => {
                let marks: Vec<String> = marks.iter().map(|m| format!("{}={}", m.key, m.value)).collect();
                self.fmt(base).then_str(&format!("<{}>", marks.join(", ")))
            }
            // A language with its own word for the null value writes an
            // optional as a union with it (php `?string` reads `string|null`).
            InferredType::Optional(inner) => match self.vocab.tag("Undef") {
                Some(null) => self.fmt(inner).then_str(&format!("|{null}")),
                None => TypeLabel::wrapped(&format!("{}<", self.tag("Maybe")), [self.fmt(inner)], "", ">"),
            },
            // Printed whether or not the lint that reads the mark is on: a
            // setting never changes a type.
            InferredType::Hopefully(inner) => TypeLabel::wrapped(
                &format!("{}<", self.tag("Hopefully")),
                [self.fmt(inner)],
                "",
                ">",
            ),
            InferredType::Undef => self.tag_label("Undef"),
            InferredType::Bool => self.tag_label("Bool"),
            InferredType::Unknown | InferredType::Pending { .. } | InferredType::Lazy(_) => self.tag_label("unknown"),
            InferredType::Never => self.tag_label("never"),
            InferredType::Union(arms) => {
                // two strings that name different subjects read alike
                let mut labels: Vec<TypeLabel> = Vec::with_capacity(arms.len());
                for a in arms.iter() {
                    let l = self.fmt_arm(a);
                    if !labels.contains(&l) {
                        labels.push(l);
                    }
                }
                TypeLabel::join(labels, "|")
            }
            InferredType::AllOf(facts) => {
                let labels: Vec<TypeLabel> = facts.iter().map(|f| self.fmt(f)).collect();
                TypeLabel::join(labels, "&")
            }
            // An overload may give anything, and the operator's own answer
            // is what a reader of the code expects.
            InferredType::Open(known, Beside::Overload) => self.fmt(known),
            InferredType::Open(known, Beside::Anything) => self.fmt_arm(known).then_str("|…"),
            InferredType::Rec(r) => self.fmt_def(r.clone(), r.root()),
            InferredType::RecVar(i) => match self.inside.last().cloned() {
                Some(r) => self.fmt_def(r, i.get()),
                None => self.tag_label("unknown"),
            },
        }
    }
}

/// How many of a tuple's slots a rendering writes.
const SEQUENCE_SHOWN: usize = 4;

/// How many of a shape's keys a label writes, and how many levels of
/// shapes inside one another.
const KEYS_SHOWN: usize = 4;
const SHAPES_NESTED: usize = 2;

fn holds_list(t: &InferredType) -> bool {
    t.any_node(&mut |t| matches!(t, InferredType::HashWithKeys { .. } | InferredType::Sequence(_)))
}

/// Presentation keeps the args (`b: Box<Widget>`) even though dispatch
/// projects the base; the args render through the same vocabulary.
fn parametric_label(p: &ParametricType, vocab: TypeVocab) -> TypeLabel {
    match p {
        ParametricType::Instance { base, args } => {
            let args = args.iter().map(|a| type_label_in(a, vocab, TypeDetail::Label));
            TypeLabel::class(base).then(TypeLabel::wrapped("<", args, ", ", ">"))
        }
    }
}
