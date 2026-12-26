//! The lattice's join and the canonical forms it keeps: the one total join
//! every fold reads (`docs/adr/union-types.md`), the widening past
//! [`UNION_WIDTH_CAP`], the rewrite every walk over a value shares, and the
//! constructors that keep a slot, a list and a recursion canonical.

use super::*;
use crate::solver::order::{Ancestry, Subsumption, TypeOrder, Unordered};
use crate::solver::shared::{HoldsMark, HoldsShared, Met, NodeMark, Shared};
use crate::solver::value as v;
use crate::util::stack::with_stack_headroom;

/// What [`Value::holds_never_part`] found of each shared list it walked, by
/// the list and the layout it was read through.
type NeverParts = crate::solver::HashMap<(usize, u32, u32), bool>;

/// Where a list ends early: its first slot that may be missing and holds
/// nothing (`Seq::new`).
fn absent_at<K: Kinds>(slots: &[v::Held<K>]) -> Option<usize> {
    slots.iter().position(|h| h.is_hoped() && h.term().is_never())
}

impl<K: Kinds> v::Seq<K> {
    /// Whether this is a reference to a list of any length of values
    /// nothing names: what `ArrayRef` spells. A slot only hoped for is not
    /// one: the mark is something known of it, and `ArrayRef` has no place
    /// to keep it.
    fn is_any_array(&self) -> bool {
        self.form == ListForm::Ref && self.rest == 1 && self.slots.len() == 1 && untyped(&self.slots[0])
    }

    /// This list as a value, in its one spelling: a reference to a list of
    /// anything is `ArrayRef`, whoever builds it.
    pub fn into_value(self) -> Value<K> {
        match self.is_any_array() {
            true => Value::ArrayRef,
            false => Value::Sequence(self),
        }
    }

    /// An exact tuple of `slots`.
    pub fn tuple(slots: v::SharedSeq<K>, form: ListForm) -> v::Seq<K> {
        match absent_at(&slots) {
            Some(i) => v::Seq { slots: v::SharedSeq::new(slots[..i].to_vec()), rest: 0, suffix: 0, form },
            None => v::Seq { slots, rest: 0, suffix: 0, form },
        }
    }

    /// A prefix, a rest group (empty for none) and a suffix.
    ///
    /// A slot that may be missing and holds nothing is missing, and a list
    /// is contiguous, so the list ends there: in the prefix, it and every
    /// slot after it go; in the rest group, no lap is whole, so the list is
    /// the prefix and at most the group's slots before it (each maybe
    /// missing); in the suffix, it and the suffix after it go.
    pub fn new(prefix: Vec<v::Held<K>>, rest: Vec<v::Held<K>>, suffix: Vec<v::Held<K>>, form: ListForm) -> v::Seq<K> {
        if let Some(i) = absent_at(&prefix) {
            let mut prefix = prefix;
            prefix.truncate(i);
            return v::Seq::new(prefix, Vec::new(), Vec::new(), form);
        }
        if let Some(j) = absent_at(&rest) {
            let lap = rest.into_iter().take(j).map(|h| h.hoped(true));
            return v::Seq::new(prefix.into_iter().chain(lap).collect(), Vec::new(), Vec::new(), form);
        }
        if let Some(k) = absent_at(&suffix) {
            let mut suffix = suffix;
            suffix.truncate(k);
            return v::Seq::new(prefix, rest, suffix, form);
        }
        // With no rest the length is exact and every slot is the prefix:
        // one layout per list, so a read or edit from the front finds them.
        if rest.is_empty() {
            let slots = prefix.into_iter().chain(suffix).collect::<Vec<_>>();
            return v::Seq { slots: v::SharedSeq::new(slots), rest: 0, suffix: 0, form };
        }
        if !suffix.is_empty() {
            let h = crate::solver::graph::suffix_period(rest.len() as u32, suffix.len() as u32);
            return v::Seq::folded(prefix, &rest.into_iter().chain(suffix).collect::<Vec<_>>(), h, form);
        }
        let r = rest.len() as u32;
        let slots = prefix.into_iter().chain(rest).collect::<Vec<_>>();
        v::Seq { slots: v::SharedSeq::new(slots), rest: r, suffix: 0, form }
    }

    /// An open list keeps a prefix and a repeated part, no suffix: what
    /// follows the prefix is a group of `period` slots, each any of the
    /// `tail`'s a lap apart (the solver's rule, `Core::folded`).
    fn folded(prefix: Vec<v::Held<K>>, tail: &[v::Held<K>], period: u32, form: ListForm) -> v::Seq<K> {
        let period = period as usize;
        let lap = (0..period).map(|k| {
            let one = tail
                .iter()
                .skip(k)
                .step_by(period)
                .map(|h| h.open().into_owned())
                .reduce(|a, b| join(&a, &b, &Unordered))
                .expect("an open list repeats a slot");
            v::Held::new(one)
        });
        let slots = prefix.into_iter().chain(lap).collect::<Vec<_>>();
        v::Seq { slots: v::SharedSeq::new(slots), rest: period as u32, suffix: 0, form }
    }

    /// `slots` laid out as a group of `rest` slots and `suffix` slots after
    /// it, the rest the prefix: for a walker that made the slots of a
    /// layout it knows (an escape's opening, kept once per allocation).
    pub fn laid_out(slots: v::SharedSeq<K>, rest: u32, suffix: u32, form: ListForm) -> v::Seq<K> {
        debug_assert!((rest + suffix) as usize <= slots.len() && (rest > 0 || suffix == 0));
        if absent_at(&slots).is_some() {
            return v::Seq::split(&slots, rest, suffix, form);
        }
        if suffix > 0 {
            let p = slots.len() - (rest + suffix) as usize;
            return v::Seq::folded(slots[..p].to_vec(), &slots[p..], crate::solver::graph::suffix_period(rest, suffix), form);
        }
        v::Seq { slots, rest, suffix, form }
    }

    /// The value this sequence's layout over other slots is, in the same
    /// order. The rest group and the suffix are counted from the end, so what
    /// more or less there is stands in the prefix.
    pub fn with_slots(&self, slots: v::SharedSeq<K>) -> Value<K> {
        debug_assert!(slots.len() >= (self.rest + self.suffix) as usize);
        if absent_at(&slots).is_some() {
            return v::Seq::split(&slots, self.rest, self.suffix, self.form).into_value();
        }
        v::Seq { slots, rest: self.rest, suffix: self.suffix, form: self.form }.into_value()
    }

    /// `slots` read as a prefix, a `rest` group and a `suffix`, through
    /// [`Seq::new`].
    fn split(slots: &[v::Held<K>], rest: u32, suffix: u32, form: ListForm) -> v::Seq<K> {
        let (n, r, x) = (slots.len(), rest as usize, suffix as usize);
        let p = if r == 0 { n } else { n - r - x };
        let (prefix, tail) = slots.split_at(p);
        let (group, suffix) = tail.split_at(if r == 0 { 0 } else { r });
        v::Seq::new(prefix.to_vec(), group.to_vec(), suffix.to_vec(), form)
    }

    /// Every slot: prefix, rest group, suffix.
    pub fn slots(&self) -> &v::SharedSeq<K> {
        &self.slots
    }

    pub fn slots_mut(&mut self) -> &mut v::SharedSeq<K> {
        &mut self.slots
    }

    pub fn prefix(&self) -> &[v::Held<K>] {
        &self.slots[..self.slots.len() - (self.rest + self.suffix) as usize]
    }

    /// The group the rest repeats; empty when the length is exact.
    pub fn rest(&self) -> &[v::Held<K>] {
        let end = self.slots.len() - self.suffix as usize;
        &self.slots[end - self.rest as usize..end]
    }

    pub fn suffix(&self) -> &[v::Held<K>] {
        &self.slots[self.slots.len() - self.suffix as usize..]
    }

    /// No rest group: the length is the slot count.
    pub fn is_exact(&self) -> bool {
        self.rest == 0
    }

    /// How the slots lie: prefix, rest group and suffix lengths. An exact
    /// length is all prefix.
    pub(super) fn layout(&self) -> (usize, usize, usize) {
        match self.is_exact() {
            true => (self.slots.len(), 0, 0),
            false => (self.prefix().len(), self.rest as usize, self.suffix as usize),
        }
    }
}


impl<K: Kinds> v::KeyRest<K> {
    /// A rest nothing types: the key set is not all known.
    pub fn unknown() -> v::KeyRest<K> {
        v::KeyRest { key: v::Held::new(Value::Unknown), value: v::Held::new(Value::Unknown) }
    }
}


impl<K: Kinds> From<Value<K>> for v::Held<K> {
    fn from(value: Value<K>) -> v::Held<K> {
        v::Held::new(value)
    }
}

impl<K: Kinds> v::Held<K> {
    pub fn new(value: Value<K>) -> v::Held<K> {
        match value {
            Value::Hopefully(inner) => super::recursion::fold(*inner).hoped(true),
            Value::Open(known) if matches!(*known, Value::Hopefully(_)) => {
                let Value::Hopefully(inner) = *known else {
                    unreachable!("matched above")
                };
                super::recursion::fold(Value::Open(inner)).hoped(true)
            }
            value => super::recursion::fold(value),
        }
    }

    /// A slot over exactly `term`: for the walkers that carry a recursion
    /// as it is written.
    pub(super) fn raw(term: Value<K>) -> v::Held<K> {
        v::Held {
            term: Box::new(term),
            hoped: false,
        }
    }

    /// This slot, marked not proven present (or proven).
    pub fn hoped(mut self, hoped: bool) -> v::Held<K> {
        self.hoped = hoped;
        self
    }

    /// Whether the slot is not proven present.
    pub fn is_hoped(&self) -> bool {
        self.hoped
    }

    /// What the slot holds as it is written, a recursion unopened and its
    /// mark off: for the walkers that carry one (rendering, the graph),
    /// never for a read.
    pub(crate) fn term(&self) -> &Value<K> {
        &self.term
    }

    /// The value the slot holds.
    pub fn open(&self) -> std::borrow::Cow<'_, Value<K>> {
        let value = match &*self.term {
            Value::Rec(r) => std::borrow::Cow::Owned(r.open()),
            t => std::borrow::Cow::Borrowed(t),
        };
        match self.hoped {
            true => std::borrow::Cow::Owned(Value::hoped(value.into_owned())),
            false => value,
        }
    }

    /// [`Self::open`], owned.
    pub fn into_open(self) -> Value<K> {
        let value = match *self.term {
            Value::Rec(r) => r.open(),
            t => t,
        };
        match self.hoped {
            true => Value::hoped(value),
            false => value,
        }
    }

    /// Change the value the slot holds in place.
    ///
    /// A write proves nothing present, so the mark stays: through the value
    /// alone it would not, as a slot that may only be missing opens as
    /// `Never`, which carries no mark.
    pub fn edit<R>(&mut self, f: impl FnOnce(&mut Value<K>) -> R) -> R {
        self.map(|value| {
            let mut value = value.clone();
            let out = f(&mut value);
            (value, out)
        })
    }

    /// The slot holding what `f` makes of its value, the mark kept (see [`Self::edit`]).
    pub fn map<R>(&mut self, f: impl FnOnce(&Value<K>) -> (Value<K>, R)) -> R {
        let hoped = self.hoped;
        let (value, out) = f(&self.open());
        let new = v::Held::new(value);
        let hoped = hoped || new.hoped;
        *self = new.hoped(hoped);
        out
    }
}


/// The one order a shape's keys are held in. The order keys were written
/// in is no part of a shape, and two spellings of one shape are two values
/// to every comparison: a literal met alone would differ from the same
/// literal once a join had passed over it. An index sorts as the number it
/// is, so a list read as a map keeps its positions in order.
pub fn key_order(a: &str, b: &str) -> std::cmp::Ordering {
    use crate::solver::graph::place_in_list;
    match (place_in_list(a), place_in_list(b)) {
        (Some(x), Some(y)) => x.cmp(&y),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.cmp(b),
    }
}

impl<K: Kinds> v::SharedKeys<K> {
    /// `keys`, each named once, in [`key_order`]; a proven key holding a
    /// value nothing names is a key nothing types, spelled the one way.
    pub fn in_order(mut keys: Vec<(String, Option<v::Held<K>>)>) -> v::SharedKeys<K> {
        crate::util::ghost_stats::count_by("shape.keys.in_order", keys.len() as u64);
        if !keys.is_sorted_by(|x, y| key_order(&x.0, &y.0).is_lt()) {
            crate::util::ghost_stats::count("shape.keys.reordered");
            keys.sort_by(|x, y| key_order(&x.0, &y.0));
        }
        for (_, v) in &mut keys {
            if v.as_ref().is_some_and(untyped) {
                *v = None;
            }
        }
        debug_assert!(keys.windows(2).all(|w| w[0].0 != w[1].0), "a key named twice");
        v::SharedKeys::new(keys)
    }

    /// What `key` holds, where the shape names it.
    pub fn held(&self, key: &str) -> Option<&Option<v::Held<K>>> {
        self.get(key).map(|(_, v)| v)
    }

    /// Each key holding what `f` says of it; whether any changed.
    pub fn each(&mut self, mut f: impl FnMut(&Option<v::Held<K>>) -> Option<v::Held<K>>) -> bool {
        self.each_named(|_, v| f(v))
    }

    pub fn each_named(&mut self, mut f: impl FnMut(&str, &Option<v::Held<K>>) -> Option<v::Held<K>>) -> bool {
        let new = self.mapped(&mut |(k, v)| {
            let new = f(k, v).filter(|v| !untyped(v));
            (new != *v).then(|| (k.clone(), new))
        });
        let changed = new.is_some();
        *self = new.unwrap_or_else(|| self.clone());
        changed
    }

    /// Every key maybe missing.
    pub(super) fn hoped_all(&self) -> v::SharedKeys<K> {
        self.mapped_marked(NodeMark::Sure, &mut |(k, v)| {
            let held = v.clone().unwrap_or_else(|| v::Held::raw(Value::Unknown));
            (k.clone(), Some(held.hoped(true)))
        })
    }

    /// Every key met by `rest`, a hash that names none and holds others.
    /// `None` where some key's meeting has no such answer.
    pub(super) fn met_by_rest(&self, rest: &Value<K>, order: &dyn TypeOrder) -> Option<v::SharedKeys<K>> {
        let meet = |keys: &[(String, Option<v::Held<K>>)], all: &Value<K>, order: &dyn TypeOrder| {
            let mut met: crate::solver::HashMap<&Option<v::Held<K>>, Option<v::Held<K>>> = Default::default();
            let mut out = Met { list: None, stays: true };
            for (i, (_, slot)) in keys.iter().enumerate() {
                let now = match met.entry(slot) {
                    std::collections::hash_map::Entry::Occupied(now) => now.into_mut(),
                    std::collections::hash_map::Entry::Vacant(new) => {
                        let now = super::focus::met_by_rest(slot, rest, order)?;
                        out.stays = out.stays && super::focus::met_by_rest(&now, all, order).as_ref() == Some(&now);
                        new.insert(now)
                    }
                };
                if now != slot {
                    out.list.get_or_insert_with(|| keys.to_vec())[i].1 = now.clone();
                }
            }
            Some(out)
        };
        Some(self.met_once(rest, order, &|a, b, order| join(a, b, order), &meet)?.unwrap_or_else(|| self.clone()))
    }

    /// `key` holding `value`, in place of what it held.
    pub fn set(&mut self, key: String, value: Option<v::Held<K>>) {
        self.put((key, value.filter(|v| !untyped(v))));
    }
}

impl<K: Kinds> HoldsMark for Value<K> {
    fn holds_mark_below(&self, m: NodeMark) -> bool {
        self.holds_mark(m)
    }

    fn name_passes(&self, out: &mut Vec<u32>) {
        use Value as T;
        with_stack_headroom(|| match self {
            T::HashWithKeys { keys, rest, .. } => {
                if let Some(r) = rest {
                    r.key.name_passes(out);
                    r.value.name_passes(out);
                }
                keys.name_passes(out);
            }
            T::Sequence(seq) => seq.slots().name_passes(out),
            T::Parametric(v::ParametricType::Instance { args, .. }) => args.iter().for_each(|t| t.name_passes(out)),
            T::Union(arms) => arms.iter().for_each(|t| t.name_passes(out)),
            T::Pending { pass, so_far, .. } => {
                if !out.contains(pass) {
                    out.push(*pass);
                }
                if let Some(t) = so_far {
                    t.name_passes(out);
                }
            }
            T::Optional(t) | T::Open(t) | T::Hopefully(t) | T::TypeConstraintOf(Some(t)) => t.name_passes(out),
            T::Branded { base, .. } => base.name_passes(out),
            T::Rec(r) => r.defs().name_passes(out),
            _ => {}
        })
    }
}

impl<K: Kinds> HoldsMark for v::Held<K> {
    fn holds_mark_below(&self, m: NodeMark) -> bool {
        match m {
            NodeMark::Sure => !self.is_hoped(),
            NodeMark::Loops => super::focus::holds_itself(self.term()),
            m => self.holds_mark(m),
        }
    }

    fn name_passes(&self, out: &mut Vec<u32>) {
        self.term().name_passes(out)
    }
}

impl<K: Kinds> HoldsMark for (String, Option<v::Held<K>>) {
    fn holds_mark_below(&self, m: NodeMark) -> bool {
        match m {
            NodeMark::Sure => self.1.as_ref().is_none_or(|h| h.holds_mark_below(m)),
            m => self.1.as_ref().is_some_and(|h| h.holds_mark_below(m)),
        }
    }

    fn name_passes(&self, out: &mut Vec<u32>) {
        if let Some(h) = &self.1 {
            h.name_passes(out);
        }
    }
}




impl<K: Kinds> v::UnionArms<K> {
    /// Rewrite every arm and re-join, so a rewrite that makes two arms
    /// equal still yields a canonical type.
    pub fn map(&self, f: impl FnMut(&Value<K>) -> Value<K>) -> Value<K> {
        let arms: Vec<Value<K>> = self.0.iter().map(f).collect();
        join_all(&arms, &Unordered).unwrap_or(Value::Unknown)
    }

    /// Every arm, mutably, for rewrites that keep each arm's identity
    /// (span remaps, attachment rewrites).
    pub fn arms_mut(&mut self) -> impl Iterator<Item = &mut Value<K>> {
        self.0.iter_mut()
    }
}


impl RowSource {
    /// The type a row of this source is: the class itself, or a `Row`
    /// that resolves its moniker at dispatch.
    pub fn row_type<K: Kinds>(&self) -> Value<K> {
        match self {
            RowSource::Class(c) => Value::ClassName(c.clone()),
            RowSource::Moniker { moniker, schema } => Value::Parametric(v::ParametricType::Row {
                moniker: moniker.clone(),
                schema: schema.clone(),
            }),
        }
    }

    /// The row class when the source names one; a moniker names none
    /// until the index resolves it.
    pub fn class(&self) -> Option<&str> {
        match self {
            RowSource::Class(c) => Some(c.as_str()),
            RowSource::Moniker { .. } => None,
        }
    }

}

/// The source as written: a label shows the moniker the code spelled.
impl std::fmt::Display for RowSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RowSource::Class(c) => f.write_str(c),
            RowSource::Moniker { moniker, .. } => f.write_str(moniker),
        }
    }
}

impl<K: Kinds> v::ParametricType<K> {
    /// Class to consult for method dispatch on this value.
    /// `$rs->all` resolves against `class_name()`'s answer.
    pub fn class_name(&self) -> Option<&str> {
        match self {
            v::ParametricType::ResultSet { base, .. } => Some(base.as_str()),
            v::ParametricType::Instance { base, .. } => Some(base.as_str()),
            // A moniker is a class only once the index says which.
            v::ParametricType::Row { .. } => None,
        }
    }

    /// The row whose columns key this value's verb arguments
    /// (`$rs->search({ col => … })`): a ResultSet's. Which verbs take
    /// column keys is the plugin's (`column_keyed_verbs()`); which class
    /// the row is, the index's (`FileAnalysis::key_class_of`).
    pub fn column_row(&self) -> Option<&RowSource> {
        match self {
            v::ParametricType::ResultSet { row, .. } => Some(row),
            v::ParametricType::Instance { .. } | v::ParametricType::Row { .. } => None,
        }
    }

    /// What `method` returns on a value of this flavor, when the flavor
    /// itself says: a ResultSet's row-taking verbs answer its row. Read at
    /// the call with the receiver's full type, after the receiver's class
    /// declared nothing, so a file needs no `resultset('X')` of its own for
    /// `$rs->first` to type, and a subclass's own `find` still answers first.
    pub fn method_returns(&self, method: &str) -> Option<Value<K>> {
        match self {
            v::ParametricType::ResultSet { row, .. } => matches!(
                method,
                "find" | "first" | "single" | "next" | "create" | "find_or_new" | "find_or_create"
                    | "update_or_create" | "new_result"
            )
            .then(|| row.row_type()),
            // Members come from the base class's own defs; return
            // projection (arg substitution) is instantiation-aware
            // typing's job, not a declaration table.
            v::ParametricType::Instance { .. } | v::ParametricType::Row { .. } => None,
        }
    }


    /// Structurally peel a `Base<Args>` type spelling into
    /// `Instance { base, args }` — the ONE peel every consumer routes
    /// through (cpp `annot_type`, the `TypeName` alias-chase terminal).
    /// `None` when the text isn't a well-formed template spelling
    /// (no `<…>`, unbalanced brackets, non-identifier base) — callers
    /// fall through to their existing non-template handling.
    ///
    /// The base keeps its LAST `::` segment (matching how `annot_type`
    /// keys classes unqualified); arg spellings are carried VERBATIM
    /// (namespace-qualified, uninterpreted — `int` stays
    /// `ClassName("int")`, not `Numeric`) so the exact-spelling dispatch
    /// key reconstructs and substitution stays a later pass's decision.
    /// Whitespace canonicalizes per `canonical_template_spelling`; a
    /// template-shaped arg recurses into its own `Instance`.
    pub fn instance_from_spelling(text: &str) -> Option<v::ParametricType<K>> {
        let t = text.trim();
        let lt = t.find('<')?;
        if !t.ends_with('>') || t.len() < lt + 2 {
            return None;
        }
        let base_full = t[..lt].trim_end();
        let ident_ok = !base_full.is_empty()
            && base_full.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_')
            && base_full.chars().all(|c| c.is_alphanumeric() || c == '_' || c == ':');
        if !ident_ok {
            return None;
        }
        let inner = &t[lt + 1..t.len() - 1];
        // Split on top-level commas only — nested `<…>` / `(…)` / `[…]`
        // keep their commas.
        let mut raw_args: Vec<&str> = Vec::new();
        let mut depth = 0i32;
        let mut start = 0usize;
        for (i, c) in inner.char_indices() {
            match c {
                '<' | '(' | '[' => depth += 1,
                '>' | ')' | ']' => {
                    depth -= 1;
                    if depth < 0 {
                        return None;
                    }
                }
                ',' if depth == 0 => {
                    raw_args.push(&inner[start..i]);
                    start = i + 1;
                }
                _ => {}
            }
        }
        if depth != 0 {
            return None;
        }
        raw_args.push(&inner[start..]);
        let base = base_full.rsplit("::").next().unwrap_or(base_full).to_string();
        let mut args = Vec::with_capacity(raw_args.len());
        for raw in raw_args {
            let spelling = canonical_template_spelling(raw.trim());
            if spelling.is_empty() {
                return None;
            }
            args.push(match v::ParametricType::instance_from_spelling(&spelling) {
                Some(p) => Value::Parametric(p),
                None => Value::ClassName(spelling),
            });
        }
        Some(v::ParametricType::Instance { base, args })
    }
}

/// The ONE whitespace-canonical form for a C++ template spelling — the
/// identity key a specialization/instantiation is filed under
/// (`formatter<int, char>`), however the source spaced or wrapped it. Rules:
/// every whitespace RUN collapses; a space survives only between two word
/// characters (`[A-Za-z0-9_]`), where it is lexically load-bearing
/// (`unsigned long`); a comma is followed by exactly one space when more
/// text follows. Ordinary identifiers (no whitespace, no comma) pass
/// through unchanged. Lives in the Model layer so the `Instance` peel and
/// the Build-layer pack `shape_name` share one rule.
pub fn canonical_template_spelling(raw: &str) -> String {
    if !raw.contains(|c: char| c.is_whitespace() || c == ',') {
        return raw.to_string();
    }
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c.is_whitespace() {
            while chars.peek().is_some_and(|c| c.is_whitespace()) {
                chars.next();
            }
            let prev_word = out.chars().next_back().is_some_and(is_word);
            let next_word = chars.peek().copied().is_some_and(is_word);
            if prev_word && next_word {
                out.push(' ');
            }
        } else if c == ',' {
            out.push(',');
            while chars.peek().is_some_and(|c| c.is_whitespace()) {
                chars.next();
            }
            if chars.peek().is_some() {
                out.push(' ');
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Substitute a class's template parameters with a receiver instance's
/// type arguments, structurally: a `ClassName` leaf naming `params[i]`
/// becomes `args[i]`; a nested `Instance` recurses so a param one hop
/// under a template spelling (`vector<T>`) substitutes; everything else
/// passes through. The value-side twin of `ParametricOp::ParamOf` —
/// fields substitute here at query time, methods through the reducer.
pub fn substitute_type_params<K: Kinds>(
    ty: &Value<K>,
    params: &[String],
    args: &[Value<K>],
) -> Value<K> {
    match ty {
        Value::ClassName(n) => {
            if let Some(a) = params.iter().position(|p| p == n).and_then(|i| args.get(i)) {
                return a.clone();
            }
            ty.clone()
        }
        Value::Parametric(p) => match p {
            // A ResultSet's row/base are Perl package names — no C++
            // template params can occur inside them.
            v::ParametricType::ResultSet { .. } | v::ParametricType::Row { .. } => ty.clone(),
            v::ParametricType::Instance { base, args: inner } => {
                Value::Parametric(v::ParametricType::Instance {
                    base: base.clone(),
                    args: inner
                        .iter()
                        .map(|a| substitute_type_params(a, params, args))
                        .collect(),
                })
            }
        },
        other => other.clone(),
    }
}

/// Structural match of a concrete template instance against a partial
/// specialization's PATTERN (`formatter<vector<int>>` vs the spec
/// `formatter<vector<T>>`, `params = ["T"]`). On success returns the
/// bindings in PARAM ORDER (`T → int`) — the receiver args a member query
/// on the spec's class substitutes — plus a specificity score (count of
/// literal structure the pattern pinned; more literal = more specific,
/// the tie-break when several partial patterns match). `None` when the
/// shapes differ or a param stays unbound / binds inconsistently.
///
/// A general walk, never per-name: a pattern leaf that IS a param binds
/// the whole concrete arg; a leaf with one param embedded at a word
/// boundary (`T*`, `const T`) binds the middle against the literal
/// prefix/suffix; nested instances recurse. Template-template patterns
/// (a param in base position) are out of scope — parked with the
/// deduction rungs.
pub fn match_template_pattern<K: Kinds>(
    pattern: &v::ParametricType<K>,
    params: &[String],
    concrete: &v::ParametricType<K>,
) -> Option<(Vec<Value<K>>, u32)> {
    let (
        v::ParametricType::Instance { base: pb, args: pa },
        v::ParametricType::Instance { base: cb, args: ca },
    ) = (pattern, concrete)
    else {
        return None;
    };
    if pb != cb || pa.len() != ca.len() {
        return None;
    }
    let mut bound: Vec<Option<Value<K>>> = vec![None; params.len()];
    let mut score = 1u32; // the base literal itself
    for (p, c) in pa.iter().zip(ca.iter()) {
        match_pattern_arg(p, c, params, &mut bound, &mut score)?;
    }
    let bindings: Option<Vec<Value<K>>> = bound.into_iter().collect();
    bindings.map(|b| (b, score))
}

/// One pattern-arg vs concrete-arg step of `match_template_pattern`.
/// `Some(())` = matched (bindings/score updated); `None` = mismatch.
fn match_pattern_arg<K: Kinds>(
    pattern: &Value<K>,
    concrete: &Value<K>,
    params: &[String],
    bound: &mut [Option<Value<K>>],
    score: &mut u32,
) -> Option<()> {
    let bind = |i: usize, val: Value<K>, bound: &mut [Option<Value<K>>]| -> Option<()> {
        match &bound[i] {
            Some(prev) if *prev != val => None, // inconsistent re-binding
            _ => {
                bound[i] = Some(val);
                Some(())
            }
        }
    };
    match pattern {
        Value::ClassName(p) => {
            // The leaf IS a param → binds the whole concrete arg.
            if let Some(i) = params.iter().position(|q| q == p) {
                return bind(i, concrete.clone(), bound);
            }
            // One param embedded at a word boundary (`T*`, `const T&`):
            // the literal prefix/suffix anchors, the middle binds.
            let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';
            for (i, q) in params.iter().enumerate() {
                let Some(pos) = p.match_indices(q.as_str()).find_map(|(pos, _)| {
                    let before_ok =
                        pos == 0 || !p[..pos].chars().next_back().is_some_and(is_word);
                    let after_ok = p[pos + q.len()..].chars().next().is_none_or(|c| !is_word(c));
                    (before_ok && after_ok).then_some(pos)
                }) else {
                    continue;
                };
                let (prefix, suffix) = (&p[..pos], &p[pos + q.len()..]);
                let Value::ClassName(cs) = concrete else { return None };
                let mid = cs.strip_prefix(prefix)?.strip_suffix(suffix)?;
                if mid.is_empty() {
                    return None;
                }
                *score += 1; // the literal structure around the hole
                return bind(i, Value::ClassName(mid.to_string()), bound);
            }
            // Pure literal: spellings must agree.
            let Value::ClassName(cs) = concrete else { return None };
            (cs == p).then(|| *score += 1)
        }
        Value::Parametric(pp) => {
            // Recurse with the SAME binding table: an inner pattern
            // (`vector<T>`) shares the spec's params.
            let Value::Parametric(cp) = concrete else { return None };
            let (
                v::ParametricType::Instance { base: pb, args: pa },
                v::ParametricType::Instance { base: cb, args: ca },
            ) = (pp, cp)
            else {
                return None;
            };
            if pb != cb || pa.len() != ca.len() {
                return None;
            }
            *score += 1; // the nested base literal
            for (p, c) in pa.iter().zip(ca.iter()) {
                match_pattern_arg(p, c, params, bound, score)?;
            }
            Some(())
        }
        // Peel-minted patterns only carry ClassName / Instance leaves.
        _ => None,
    }
}

/// How many values a value gives where a list is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListValues {
    Exactly(u32),
    /// Some even number: a hash's pairs.
    Even,
    /// Any number.
    Any,
}

pub use crate::solver::graph::EntryGives;

impl<K: Kinds> Value<K> {
    /// Rewrite every class name the type carries through `f`, recursing
    /// into the shapes that nest one (sequence elements, optionals, keyed
    /// values, parametric bases and arguments). The extractor's identity
    /// pass maps a written spelling to the FQN it names with this, so a
    /// class name never reaches the bag unresolved whatever shape wraps it.
    pub fn map_class_names(self, f: &mut dyn FnMut(&str) -> String) -> Self {
        use crate::solver::value::Value::*;
        let mapped = self.rewrite(&Unordered, &mut |_| None, &mut |t| match t {
            ClassName(c) => Some(ClassName(f(c))),
            FirstParam { package } => Some(FirstParam { package: f(package) }),
            Parametric(v::ParametricType::ResultSet { base, row }) => Some(Parametric(v::ParametricType::ResultSet {
                base: f(base),
                row: match row {
                    RowSource::Class(c) => RowSource::Class(f(c)),
                    RowSource::Moniker { moniker, schema } => {
                        RowSource::Moniker { moniker: moniker.clone(), schema: schema.as_deref().map(&mut *f) }
                    }
                },
            })),
            Parametric(v::ParametricType::Row { moniker, schema }) => {
                Some(Parametric(v::ParametricType::Row { moniker: moniker.clone(), schema: schema.as_deref().map(&mut *f) }))
            }
            Parametric(v::ParametricType::Instance { base, args }) => {
                Some(Parametric(v::ParametricType::Instance { base: f(base), args: args.clone() }))
            }
            _ => None,
        });
        mapped.unwrap_or(self)
    }

    /// Every class name the type carries: the shapes `map_class_names`
    /// rewrites, and the class a `ref` string names.
    pub fn for_each_class_name(&self, f: &mut dyn FnMut(&str)) {
        use crate::solver::value::Value::*;
        self.any_node(&mut |t| {
            match t {
                ClassName(c) => f(c),
                FirstParam { package } => f(package),
                Parametric(v::ParametricType::ResultSet { base, row }) => {
                    f(base);
                    match row {
                        RowSource::Class(c) => f(c),
                        RowSource::Moniker { schema, .. } => schema.iter().for_each(|s| f(s)),
                    }
                }
                Parametric(v::ParametricType::Row { schema, .. }) => schema.iter().for_each(|s| f(s)),
                Parametric(v::ParametricType::Instance { base, .. }) => f(base),
                // the class a string names: one of its ancestors takes it in
                RefTagOf { names: Some(c), .. } => c.class_name().into_iter().for_each(&mut *f),
                _ => {}
            }
            false
        });
    }

    /// Extract the class name if this is an object type
    /// (ClassName, FirstParam, or Parametric — the latter
    /// delegates to the flavor's `class_name()`). For the row
    /// class a value's keys belong to, see `FileAnalysis::key_class_of`.
    pub fn class_name(&self) -> Option<&str> {
        match self {
            Value::ClassName(name) => Some(name.as_str()),
            Value::FirstParam { package } => Some(package.as_str()),
            Value::Parametric(p) => p.class_name(),
            Value::Branded { base, .. } => base.class_name(),
            Value::Hopefully(inner) => inner.class_name(),
            _ => None,
        }
    }

    /// The values a RECEIVER may be: the arms of its defined part (a
    /// union's arms, else the defined part alone); none for `Undef`. Every
    /// consumer that asks a receiver for a member reads this, so a union
    /// and an `Optional` of one distribute the same way everywhere.
    pub fn receiver_arms(&self) -> &[Value<K>] {
        match self.defined_part() {
            Some(Value::Open(known)) => known.receiver_arms(),
            Some(Value::Union(arms)) => arms,
            Some(t) => std::slice::from_ref(t),
            None => &[],
        }
    }

    /// Whether a receiver holding this may be a value nothing types: open,
    /// or with an arm that is.
    pub fn receiver_is_open(&self) -> bool {
        match self.defined_part() {
            Some(Value::Open(_) | Value::Unknown) => true,
            Some(Value::Union(arms)) => arms.iter().any(|a| matches!(a, Value::Open(_) | Value::Unknown)),
            Some(_) | None => false,
        }
    }

    /// Whether a method called on this may dispatch to a class nothing
    /// here names: the receiver may be untyped, or a value whose class it
    /// does not say. A shape or a `HashRef` says what the referent is, never
    /// that nothing blessed it since, and a string may name any class. A
    /// call on `undef` raises, so an undef arm opens nothing.
    ///
    /// One rule per arm, whatever stands beside it, so a receiver with more
    /// arms never answers less (`Guard::Uncased`, the solver's half).
    pub fn dispatches_open(&self) -> bool {
        self.is_open() || self.receiver_is_open() || self.receiver_arms().iter().any(|a| !a.says_its_class())
    }

    /// Whether one arm of a receiver says which class a call on it runs
    /// in, or that none runs at all.
    pub(crate) fn says_its_class(&self) -> bool {
        match self.without_hope() {
            Value::RefTagOf { names, .. } => names.as_ref().is_some_and(|c| !c.receiver_is_open()),
            Value::Undef | Value::Never | Value::Parametric(_) | Value::Pending { .. } | Value::Lazy(_) => true,
            t => t.class_name().is_some(),
        }
    }

    /// Whether this is a reference to a hash or an array that may hold parts
    /// it does not name: a bare one, or a shape with a rest, which is what a
    /// bare one joined with a shape is. What a reader allows a bare one it
    /// allows these, or joining a shape in would take an answer away. The
    /// rest's type is not asked: a rest still to be typed may prove any.
    pub fn is_open_container(&self) -> bool {
        match self.without_hope() {
            Value::HashRef | Value::ArrayRef => true,
            Value::HashWithKeys { rest, form, .. } => *form == ListForm::Ref && rest.is_some(),
            Value::Sequence(s) => s.form == ListForm::Ref && !s.is_exact(),
            _ => false,
        }
    }

    /// The value once it is defined: an `Optional<T>`'s `T` (however
    /// nested), nothing for `Undef`, else the value itself. A receiver is
    /// read through this — the author may not have written the `defined`
    /// guard yet, and the "might be undef" warning belongs to a deref
    /// diagnostic, not to the silence of a dead receiver.
    pub fn defined_part(&self) -> Option<&Value<K>> {
        let mut t = self;
        while let Value::Optional(inner) | Value::Hopefully(inner) = t {
            t = inner;
        }
        (!t.is_undef()).then_some(t)
    }

    /// The value once a guard or an exit has ruled out undef: the
    /// [`Self::defined_part`], and an open value keeps its `…` — its undef
    /// arm is as real as its known ones, while the path nothing names may
    /// be anything once set (`Maybe<Foo>|…` is `Foo|…`).
    pub fn without_undef(&self) -> Option<Value<K>> {
        match self {
            Value::Open(known) => known.defined_part().map(|t| Value::Open(Box::new(t.clone()))),
            t => t.defined_part().cloned(),
        }
    }

    /// Whether this is the type of an expression that does not complete.
    pub fn is_never(&self) -> bool {
        matches!(self, Value::Never)
    }

    /// A container that needs a part which never has a value: a key proven
    /// present, or a list slot outside its repeated group, holding `Never`
    /// or such a container. None is ever built (composites are strict, as
    /// the solver's are, `graph.rs` `Arm::strict_slots`), so a join drops
    /// it as it drops `Never`. A slot that may be missing, a key past the
    /// named ones and a repeated group may hold nothing.
    pub fn holds_never_part(&self) -> bool {
        self.never_part_in(&mut Default::default())
    }

    /// [`Self::holds_never_part`], each shared list's answer found once per
    /// walk: a shape that holds one list under two keys would otherwise be
    /// walked once per path, twice per level. A list is its slots under a
    /// layout, so a list's answer is kept under the layout it was read
    /// through.
    fn never_part_in(&self, seen: &mut NeverParts) -> bool {
        fn strict<K: Kinds>(h: &v::Held<K>, seen: &mut NeverParts) -> bool {
            !h.is_hoped() && (h.term().is_never() || h.term().never_part_in(seen))
        }
        fn once(nests: bool, list: (usize, u32, u32), seen: &mut NeverParts, find: impl FnOnce(&mut NeverParts) -> bool) -> bool {
            if !nests {
                return find(seen);
            }
            if let Some(&known) = seen.get(&list) {
                return known;
            }
            let found = find(seen);
            seen.insert(list, found);
            found
        }
        with_stack_headroom(|| match self {
            Value::HashWithKeys { keys, .. } => once(keys.nests(), (keys.addr(), 0, 0), seen, |seen| {
                keys.iter().any(|(_, v)| v.as_ref().is_some_and(|v| strict(v, seen)))
            }),
            Value::Sequence(s) => once(s.slots().nests(), (s.slots().addr(), s.rest, s.suffix), seen, |seen| {
                s.prefix().iter().chain(s.suffix()).any(|v| strict(v, seen))
            }),
            Value::Union(arms) => arms.iter().all(|a| a.never_part_in(seen)),
            _ => false,
        })
    }

    /// Whether the value is known to be possibly undef: an `Optional` or
    /// `Undef` itself. `Unknown` says nothing either way, and neither does an
    /// open union: an undef arm beside one nothing names says only that the
    /// value may be absent, never what it is.
    pub fn may_be_undef(&self) -> bool {
        matches!(self.without_hope(), Value::Optional(_) | Value::Undef)
    }

    /// Whether a `defined` test says something of this value: it may be
    /// undef, or it is only hoped for (`Hopefully`), which the test proves.
    pub fn may_be_absent(&self) -> bool {
        self.may_be_undef() || matches!(self, Value::Hopefully(_))
    }

    /// `t` as a slot not proven present holds it ([`InferredType::Hopefully`]).
    /// Absence is its own fact beside every other (`docs/adr/order-free-solver.md`
    /// §The lattice): the mark goes outermost, over an open value, an undef
    /// one and `Unknown` alike, so neither `…` nor `Optional` swallows it.
    pub fn hoped(t: Value<K>) -> Value<K> {
        match t {
            Value::Never | Value::Hopefully(_) => t,
            t => Value::Hopefully(Box::new(t)),
        }
    }

    /// The value as a slot it is laid in holds it (`$h{k} = $o->{x}`,
    /// `{ k => $o->{x} }`): storing makes the key, so a value that may be
    /// missing is one that may be undef there.
    pub fn stored(self) -> Value<K> {
        match self {
            Value::Hopefully(t) => match *t {
                Value::Never => Value::Undef,
                t @ (Value::Unknown | Value::Open(_) | Value::Optional(_) | Value::Undef) => t,
                t => Value::Optional(Box::new(t)),
            },
            t => t,
        }
    }

    /// The value with its absence mark taken off, and whether it had one:
    /// the one place the join reads absence, so it joins the rest and puts
    /// the mark back once.
    fn split_absence(&self) -> (bool, &Value<K>) {
        match self {
            Value::Hopefully(inner) => (true, inner),
            t => (false, t),
        }
    }

    /// The value a slot not proven present holds, its mark removed; the
    /// value itself for any other.
    pub fn without_hope(&self) -> &Value<K> {
        match self {
            Value::Hopefully(inner) => inner,
            t => t,
        }
    }

    /// Whether some path holds a value nothing could name (`X | …`): the
    /// known arms are possibilities, never the whole story.
    pub fn is_open(&self) -> bool {
        match self {
            Value::Open(_) => true,
            Value::Hopefully(inner) => inner.is_open(),
            _ => false,
        }
    }

    /// `f` over each value a receiver may be (`receiver_arms`), joined
    /// under `order`. An arm `f` answers nothing for adds no evidence —
    /// whether its member is untyped or absent there: the value is what
    /// the access yields where it does not die, and an arm lacking the
    /// member is the missing-member diagnostic's to report.
    pub fn join_over_arms(
        &self,
        order: &dyn TypeOrder,
        f: impl FnMut(&Value<K>) -> Option<Value<K>>,
    ) -> Option<Value<K>> {
        let answers: Vec<Value<K>> = self.receiver_arms().iter().filter_map(f).collect();
        join_all(&answers, order)
    }

    /// [`Self::join_over_arms`] where an arm `f` answers nothing for voids
    /// the whole answer: the join of proofs, where a value that proves
    /// nothing leaves nothing proven.
    pub fn join_over_every_arm(
        &self,
        order: &dyn TypeOrder,
        f: impl FnMut(&Value<K>) -> Option<Value<K>>,
    ) -> Option<Value<K>> {
        let answers: Option<Vec<Value<K>>> = self.receiver_arms().iter().map(f).collect();
        join_all(&answers?, order)
    }

    /// The wrapped type of an `Optional<T>`, else `None`. The `defined` /
    /// `blessed` guards strip an optional to its inner via this.
    pub fn optional_inner(&self) -> Option<&Value<K>> {
        match self {
            Value::Optional(inner) => Some(inner),
            _ => None,
        }
    }

    /// The class this value **dispatches / navigates to**, leniently
    /// peeling `Optional<...>` layers. Distinct from `class_name()` (which
    /// the fold's return-type math relies on staying strict — a sub that
    /// returns `Optional<Foo>` must keep *typing* as `Optional<Foo>`):
    /// this is the consumer-side projection for receiver resolution, where
    /// an `Optional<Foo>` should still resolve methods/goto/hover on `Foo`.
    /// The author may simply not have written the `defined` guard yet; a
    /// future deref diagnostic owns the "might be undef" warning, not the
    /// silence of a dead receiver. `Undef` peels to nothing — it is
    /// definitely not an object.
    pub fn class_name_lenient(&self) -> Option<&str> {
        self.defined_part()?.class_name()
    }

    /// `->{key}` narrowing on a structurally-typed hash (rule #10: ask
    /// the value). `Some(Some(t))` = key present with a known value
    /// type; `Some(None)` = key present, value type unknown; `None` =
    /// not a key of this value (or not a keyed hash at all). Closed
    /// shapes answer `None` for unknown keys; open shapes (spread)
    /// also answer `None` — the caller can't claim a miss either way,
    /// the distinction is for future diagnostics.
    /// Hash-shaped rep, regardless of key knowledge — the predicate
    /// every "is this a hashref" gate asks instead of `== HashRef`.
    /// A hash nothing is known of: `HashRef`, or a shape with no keys whose
    /// rest takes any key to any value.
    pub fn is_any_hash(&self) -> bool {
        match self {
            Value::HashRef => true,
            Value::HashWithKeys { keys, rest: Some(r), .. } => {
                keys.is_empty() && !r.key.is_hoped() && !r.value.is_hoped() && *r.key.term() == Value::Unknown && *r.value.term() == Value::Unknown
            }
            _ => false,
        }
    }

    pub fn is_hash_shaped(&self) -> bool {
        matches!(
            self,
            Value::HashRef | Value::HashWithKeys { .. }
        )
    }

    /// A structure a write can grow: a keyed hash or a tuple
    /// (`docs/adr/structural-shapes.md`).
    pub fn is_shape(&self) -> bool {
        matches!(self, Value::HashWithKeys { .. } | Value::Sequence(_))
    }

    /// A shape code out of sight may write to: its rest is one nothing
    /// types, as an escape or a read out of a stored place leaves it. What
    /// is read out of it may have been written the same way.
    pub fn open_to_unseen_writes(&self) -> bool {
        let unseen = |h: &v::Held<K>| matches!(*h.term(), Value::Unknown);
        match self {
            Value::HashWithKeys { rest: Some(r), .. } => unseen(&r.key) && unseen(&r.value),
            Value::Sequence(seq) => matches!(seq.rest(), [one] if unseen(one)),
            Value::Hopefully(inner) => inner.open_to_unseen_writes(),
            _ => false,
        }
    }

    /// Some value this may be is a shape: the arms of its defined part
    /// (`receiver_arms`). A guard can narrow such a value to the shape, so a
    /// write under the guard may still grow it.
    pub fn may_be_shape(&self) -> bool {
        self.receiver_arms().iter().any(Value::is_shape)
    }

    /// Array-shaped rep, regardless of element knowledge — the
    /// `is_hash_shaped` twin for `== ArrayRef` gates.
    pub fn is_array_shaped(&self) -> bool {
        matches!(self, Value::ArrayRef | Value::Sequence(_))
    }

    /// What `->{key}` reads off this value: `None` for a value that is no
    /// keyed shape, `Some(None)` for a key nothing types. A key the shape
    /// does not name reads its rest's value, hoped for; a key a closed shape
    /// lacks is absent, which reads `undef` (as the solver reads it); a key
    /// read through a shape that may be absent is hoped for too.
    pub fn key_value(&self, key: &str) -> Option<Option<Value<K>>> {
        match self {
            Value::HashWithKeys { keys, rest, .. } => match keys.iter().find(|(k, _)| k == key) {
                Some((_, t)) => Some(t.as_ref().map(|s| s.open().into_owned())),
                None => match rest {
                    None => Some(Some(Value::Undef)),
                    // A rest nothing types holds the key untyped.
                    Some(r) => Some((!matches!(*r.value.open(), Value::Unknown))
                        .then(|| Value::hoped(r.value.open().into_owned()))),
                },
            },
            Value::Hopefully(inner) => inner.key_value(key).map(|v| v.map(Value::hoped)),
            _ => None,
        }
    }

    /// Brand `base` with `marks`: a branded base contributes its own marks
    /// underneath (the new ones win per `(ns, key)`), and no marks at all is
    /// the plain base. The one constructor, so `Branded` stays canonical.
    /// The marks on this value that describe its class.
    pub fn class_marks(&self) -> Vec<Mark> {
        match self {
            Value::Branded { marks, .. } => marks.iter().filter(|m| m.scope == MarkScope::Class).cloned().collect(),
            _ => Vec::new(),
        }
    }

    /// A new value of this value's class: the class and its class marks,
    /// none of this value's own. A `ref`/`blessed` string's class is the
    /// one it names (`bless {}, ref $x`), each class it names building its
    /// own; a value naming no class builds nothing.
    pub fn constructed(self) -> Option<Value<K>> {
        let class = self.class_marks();
        match self {
            Value::Branded { base, .. } => Some(Value::branded(*base, class)),
            Value::RefTagOf { names, .. } => names.and_then(|c| c.constructed()),
            Value::Union(arms) => {
                let made: Option<Vec<Value<K>>> = arms.iter().cloned().map(Value::constructed).collect();
                join_all(&made?, &Unordered)
            }
            Value::Open(known) => known.constructed().map(|made| join(&made, &Value::Unknown, &Unordered)),
            other if other.class_name().is_some() || other.as_parametric().is_some() => Some(other),
            _ => None,
        }
    }

    /// The object a constructor makes when handed this one value as the
    /// class to make it in (`bless {}, ref $self`): a class name string or
    /// an object stands for its class ([`Self::into_invocant`]); any other
    /// string names a class nothing here knows, so builds no value named.
    /// The string `ref` / `reftype` / `blessed` makes of this value at
    /// `site`: on each arm of the defined part, the class that arm is (its
    /// marks ride along, so `(ref $self)->new` builds on the class the call
    /// was made on), and the string names them all (`Fixed|Percent`). An
    /// arm that says no class (a shape may still be blessed) leaves the
    /// others named and the string open (`Fixed|…`), as an open value does:
    /// one more arm never takes a name away. An operand with no value makes
    /// none.
    pub fn ref_tag(&self, via: RefTagFn, site: K::Site, subject: Option<String>, order: &dyn TypeOrder) -> Value<K> {
        if matches!(self, Value::Never) {
            return self.clone();
        }
        let value = self.so_far(order);
        let arms = value.receiver_arms();
        let spelled: Vec<Value<K>> = arms
            .iter()
            .filter_map(|arm| match arm.without_hope() {
                // The invocant's class is still the invocant's: `ref $self`
                // names whatever class the call was made on.
                Value::FirstParam { package } => Some(Value::FirstParam { package: package.clone() }),
                one => one.class_name().map(|c| Value::branded(Value::ClassName(c.to_string()), one.class_marks())),
            })
            .collect();
        // The arms come from one canonical value, so no class is beside an
        // ancestor of its own: the join only dedups two arms of one class.
        let unnamed = spelled.len() < arms.len();
        let names = join_all(&spelled, order).map(|named| match unnamed || value.receiver_is_open() {
            true => join(&named, &Value::Unknown, order),
            false => named,
        });
        Value::RefTagOf { subject, site, via, of: None, names: names.map(Box::new) }
    }

    pub fn new_object(self) -> Option<Value<K>> {
        Some(self.into_invocant()).filter(|t| !t.is_string()).and_then(Value::constructed)
    }

    pub fn branded(base: Value<K>, marks: Vec<Mark>) -> Value<K> {
        let (base, mut all) = match base {
            Value::Branded { base, marks } => (*base, marks),
            other => (other, Vec::new()),
        };
        for m in marks {
            all.retain(|e| e.ns != m.ns || e.key != m.key);
            all.push(m);
        }
        if all.is_empty() {
            return base;
        }
        all.sort();
        Value::Branded { base: Box::new(base), marks: all }
    }

    /// The value without its marks.
    pub fn unbranded(&self) -> &Value<K> {
        match self {
            Value::Branded { base, .. } => base,
            other => other,
        }
    }

    /// Owned [`unbranded`](Self::unbranded).
    pub fn into_unbranded(self) -> Value<K> {
        match self {
            Value::Branded { base, .. } => *base,
            other => other,
        }
    }

    /// Every mark the value carries; empty when it is not branded.
    pub fn marks(&self) -> &[Mark] {
        match self {
            Value::Branded { marks, .. } => marks,
            // a value that may also be one nothing types carries the marks
            // of the instance it names (`Route<controller=x>|…`)
            Value::Open(known) => known.marks(),
            _ => &[],
        }
    }

    /// Lay `set` over the marks in namespace `ns` and remove the `drop`
    /// keys, keeping every other namespace's marks.
    pub fn overlay(self, ns: &str, set: &[(String, String)], drop: &[String]) -> Value<K> {
        let (base, mut marks) = match self {
            Value::Branded { base, marks } => (*base, marks),
            other => (other, Vec::new()),
        };
        marks.retain(|m| m.ns != ns || !drop.contains(&m.key));
        let set = set
            .iter()
            .map(|(k, v)| Mark { ns: ns.to_string(), key: k.clone(), value: v.clone(), scope: MarkScope::Value })
            .collect();
        Value::branded(Value::branded(base, marks), set)
    }


    /// Project a `TypeConstraintOf(inner)` to its constrained inner type —
    /// the type a value satisfying this constraint has. `None` for any
    /// non-constraint type. This is the rule-#10 "ask the value" entry
    /// point: `has`'s isa→accessor projection calls it without ever
    /// matching on the constraint's shape itself.
    pub fn constrained_inner(&self) -> Option<&Value<K>> {
        match self {
            Value::TypeConstraintOf(inner) => inner.as_deref(),
            _ => None,
        }
    }

    /// Is this a constraint VALUE, whatever it constrains?
    ///
    /// Distinct from `constrained_inner().is_some()`: a constraint whose
    /// inner is unknown is still a constraint, and a consumer asking
    /// "should I treat this as a Type::Tiny object" wants this, not the
    /// projection.
    pub fn is_type_constraint(&self) -> bool {
        matches!(self, Value::TypeConstraintOf(_))
    }

    /// Is this the definitive bottom (`Undef`)?
    ///
    /// Consumers deciding whether a value can back a CONTRACT ask the value
    /// rather than matching the variant (rule #10).
    pub fn is_undef(&self) -> bool {
        matches!(self, Value::Undef)
    }

    /// True if this is any object-shaped variant (ClassName,
    /// FirstParam, or a Parametric flavor that has a class_name).
    pub fn is_object(&self) -> bool {
        self.class_name().is_some()
    }

    /// Direct accessor to the parametric flavor, when this type
    /// is `Parametric(_)`. Lets consumers route to flavor-specific
    /// methods (`column_row`, etc.) without re-matching.
    pub fn as_parametric(&self) -> Option<&v::ParametricType<K>> {
        match self {
            Value::Parametric(p) => Some(p),
            _ => None,
        }
    }

    /// Every witness attachment this value carries, mutably. Exhaustive so a
    /// variant that grows an attachment can't be skipped by a span rewrite.
    #[cfg(feature = "pack-langs")]
    pub fn for_each_attachment_mut(&mut self, f: &mut dyn FnMut(&mut K::Attachment)) {
        let rewritten = self.rewrite(
            &Unordered,
            &mut |t| match t {
                Value::CodeRef { return_edge: Some(a) } => {
                    let mut a = a.clone();
                    f(&mut a);
                    Some(Value::CodeRef { return_edge: Some(a) })
                }
                Value::RefTagOf { subject, site, via, of: Some(a), names } => {
                    let mut a = a.clone();
                    f(&mut a);
                    Some(Value::RefTagOf {
                        subject: subject.clone(),
                        site: *site,
                        via: *via,
                        of: Some(a),
                        names: names.clone(),
                    })
                }
                _ => None,
            },
            &mut |_| None,
        );
        if let Some(t) = rewritten {
            *self = t;
        }
    }

    /// Whether the value is, or holds, a method's own invocant: a value
    /// that stands for whatever object the method is called on.
    pub fn names_invocant(&self) -> bool {
        self.holds_mark(NodeMark::Invocant)
    }

    /// Whether the value is a method's own invocant, of its class or any
    /// below.
    pub fn is_invocant(&self) -> bool {
        matches!(self.defined_part(), Some(Value::FirstParam { .. }))
    }

    /// Whether the value is, or holds, an invocant of `class`.
    pub fn names_invocant_of(&self, class: &str) -> bool {
        let mut named = false;
        if self.names_invocant() {
            self.rewrite(
                &Unordered,
                &mut |t| {
                    named |= matches!(t, Value::FirstParam { package } if package == class);
                    None
                },
                &mut |_| None,
            );
        }
        named
    }

    /// The value with each invocant it holds the object `f` says a method of
    /// that package was called on.
    pub fn settle_invocant(self, order: &dyn TypeOrder, f: &mut dyn FnMut(&str) -> Value<K>) -> Value<K> {
        if !self.names_invocant() {
            return self;
        }
        let settled = self.rewrite(
            order,
            &mut |t| match t {
                Value::FirstParam { package } => Some(f(package)).filter(|object| object != t),
                _ => None,
            },
            &mut |_| None,
        );
        settled.unwrap_or(self)
    }

    /// The value with each invocant it holds an object of its class.
    pub fn name_invocants(self, order: &dyn TypeOrder) -> Value<K> {
        self.settle_invocant(order, &mut |package| Value::ClassName(package.to_string()))
    }

    /// An answer solved for the Self of `receiver`'s class, that Self the
    /// receiver again. An invocant of another class stands: it is some other
    /// call's. So does every one under a receiver that says more than its
    /// class, which is no Self (`registry::self_receiver`), and every one of
    /// an answer to a call whose `args` name an invocant of the same class:
    /// it may be that object, which may be of a child.
    pub fn settle_self(self, order: &dyn TypeOrder, receiver: &Value<K>, args: &[Value<K>]) -> Value<K> {
        let Value::ClassName(own) = receiver else { return self };
        if !self.names_invocant() || args.iter().any(|a| a.names_invocant_of(own)) {
            return self;
        }
        self.settle_invocant(order, &mut |package| match package == own {
            true => receiver.clone(),
            false => Value::FirstParam { package: package.to_string() },
        })
    }

    /// This value as the receiver a method called on it runs with: a
    /// string naming a class calls the class's method (`(ref $self)->new`),
    /// whose `$class` is that class, and one naming several dispatches on
    /// each. One rule per arm, whatever stands beside it (`ref($i) || $i` is
    /// a class's name or the object). Every reader that splits a receiver
    /// into the classes it dispatches on reads it through this.
    pub fn into_invocant(self) -> Value<K> {
        let names = |t: &Value<K>| matches!(t, Value::RefTagOf { names: Some(_), .. });
        match self {
            Value::RefTagOf { names: Some(c), .. } => *c,
            Value::Union(arms) if arms.iter().any(names) => {
                let called_on: Vec<Value<K>> = arms.iter().cloned().map(Value::into_invocant).collect();
                join_all(&called_on, &Unordered).unwrap_or(Value::Unknown)
            }
            Value::Open(known) if !known.is_string() || names(&known) => join(&known.into_invocant(), &Value::Unknown, &Unordered),
            Value::Optional(inner) => join(&inner.into_invocant(), &Value::Undef, &Unordered),
            Value::Hopefully(inner) => Value::hoped(inner.into_invocant()),
            t => t,
        }
    }

    /// A string value: `String`, or a [`InferredType::RefTagOf`] — which is
    /// one to everything but the guard that reads its subject.
    pub fn is_string(&self) -> bool {
        matches!(self, Value::String | Value::RefTagOf { .. })
    }

    /// Witness-bag attachment whose type IS this callable's return
    /// when invoked. `Expr(span)` for anon-sub literals (resolves
    /// at query time via the body's last-expression witnesses);
    /// `Member{owner, name}` for named-sub references
    /// (`\&foo`, `\&Foo::bar` — resolves via the bag's existing
    /// MRO + cross-file machinery, same shape used by method
    /// dispatch). Returns `None` for opaque coderef sources.
    ///
    /// Survives variable rebinding: chain typing propagates the
    /// `InferredType` through `my $cb = ...` via the bag's TC
    /// machinery, so consumers see the same attachment whether
    /// the callable arrives as a literal or a rebound scalar.
    pub fn callable_return_edge(&self) -> Option<&K::Attachment> {
        match self {
            Value::CodeRef { return_edge } => return_edge.as_ref(),
            _ => None,
        }
    }

    /// True when `self` is at least as informative as `narrowing`
    /// — adding the narrowing's TC would not refine `self` further.
    /// "Informativeness" is defined per-variant: same discriminant
    /// AND, where the variant carries refinable payload, `self`'s
    /// payload is at least as specific as `narrowing`'s.
    ///
    /// Used by `infer_deref_type` to suppress the
    /// `$cb->()`-shaped narrowing TC when the operand was already
    /// typed with a richer attachment (e.g. an anon-sub literal's
    /// `CodeRef { return_edge: Some(_) }` should NOT be clobbered
    /// by the deref's `CodeRef { return_edge: None }` under
    /// latest-wins reduction).
    ///
    /// Conservative: returns false on different discriminants
    /// (let the reducer-stack decide the conflict). Variants
    /// without refinable payload (HashRef/ArrayRef/Regexp/Numeric/
    /// String) subsume themselves trivially.
    /// `false` for `Unknown` — the answer that says a value flowed here but
    /// nothing could name it. Display surfaces (hover, inlay, signature) and
    /// verdicts that need a CONFIDENT type ask this instead of matching the
    /// variant, so "no information" is spelled once.
    pub fn is_known(&self) -> bool {
        !matches!(self.without_hope(), Value::Unknown)
    }

    /// Whether this is a hash that holds no key but the ones it names.
    pub fn is_closed_hash(&self) -> bool {
        matches!(self, Value::HashWithKeys { rest: None, .. })
    }

    /// A closed hash shape that has no `key`: its known keys, which a read
    /// of `key` must have misspelled. An empty shape qualifies — nothing
    /// was written, so any read is of a key it lacks.
    pub fn closed_keys_lacking(&self, key: &str) -> Option<Vec<String>> {
        match self {
            Value::HashWithKeys { keys, rest: None, .. }
                if !keys.iter().any(|(k, _)| k == key) =>
            {
                Some(keys.iter().map(|(k, _)| k.clone()).collect())
            }
            _ => None,
        }
    }

    /// The keys this value is known to hold, each once in the order its
    /// arms state them: what a reader of an unnamed hash can offer.
    pub fn stated_keys(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for arm in self.receiver_arms() {
            let Value::HashWithKeys { keys, .. } = arm.without_hope() else { continue };
            for (key, _) in keys.iter() {
                if !out.contains(&key.as_str()) {
                    out.push(key);
                }
            }
        }
        out
    }
}

/// Past this many arms a union widens: its class arms collapse to their
/// common class, and if that leaves it still too wide, to `Unknown`. Bounds
/// the lattice's height, which a fixpoint over cycles needs.
pub const UNION_WIDTH_CAP: usize = 4;


/// The least upper bound of two types: the one value-flow join every fold
/// reads (return arms, ternary and `||` arms, slot writes, hash-key values).
/// Total: where no single type sits above both, the answer is their union.
///
/// - equal → that type; `Unknown` absorbs (an arm nothing can name makes the
///   join something nothing can name)
/// - an `Optional` or `Undef` arm makes the join `Optional<the rest>`
/// - otherwise each arm folds into an arm it joins precisely with
///   ([`join_precise`]) and the rest stay side by side as a union, widened
///   past [`UNION_WIDTH_CAP`]
pub fn join<K: Kinds>(a: &Value<K>, b: &Value<K>, order: &dyn TypeOrder) -> Value<K> {
    join_traced(a, b, order, &mut |_| {})
}

/// Does a value sit within a bound? Three answers, because the class order
/// a query holds may not see every edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    /// Joining the value in leaves the bound where it was.
    Yes,
    /// It does not, and no edge the order cannot see could change that.
    No,
    /// The order cannot place it: the value's ancestry runs past what the
    /// order sees, so an edge it does not hold could put it under the
    /// bound. An `Unknown` value is undecided too, and so is an open one.
    Undecided,
}

/// How `value` fits `bound`, read off the same lattice [`join`] folds by, so
/// a bound and a fold never disagree about what is above what. A class
/// whose whole ancestry the order sees (`TypeOrder::ancestry_closed`) is
/// decided; one with an ancestor the order cannot see is not. A value is
/// its arms (`receiver_arms`, so `?Iface` and `A|B` bound like `Iface`):
/// one arm decidedly outside puts it outside, and it is undecided only
/// when every arm outside is a class the order cannot place.
pub fn fit<K: Kinds>(value: &Value<K>, bound: &Value<K>, order: &dyn TypeOrder) -> Fit {
    // An open union's `…` may sit anywhere, so nothing it holds decides.
    if !value.is_known() || value.is_open() {
        return Fit::Undecided;
    }
    let top = join(bound, bound, order);
    let within = |v: &Value<K>| join(v, bound, order) == top || refines(v, bound, order);
    if within(value) || refines(value, bound, order) {
        return Fit::Yes;
    }
    if value.defined_part() != Some(value) && !within(&Value::Undef) {
        return Fit::No;
    }
    // TODO(callable-classes): no class sits under `CodeRef`, so `Closure`
    // (or any class with `__invoke`) decidedly misfits a `callable` bound.
    let classes = bound.receiver_arms().iter().any(|a| a.class_name().is_some());
    let mut fit = Fit::Yes;
    for arm in value.receiver_arms().iter().filter(|a| !within(a)) {
        match arm.class_name() {
            Some(c) if classes && !order.ancestry_closed(c) => fit = Fit::Undecided,
            _ => return Fit::No,
        }
    }
    fit
}

/// A container whose every value fits what a declared container holds in
/// that place: a shape's keys under a map's value, a tuple's slots under a
/// list's element. The join cannot say so, since a key one side names and
/// the other does not is a hoped-for key of the join.
fn refines<K: Kinds>(value: &Value<K>, bound: &Value<K>, order: &dyn TypeOrder) -> bool {
    // Every key or index of a declared container is one it may lack.
    let fits = |v: &Value<K>, b: &Value<K>| fit(v.without_hope(), b.without_hope(), order) == Fit::Yes;
    match (value, bound) {
        // Absence is its own fact: a hoped value under a hoped bound fits
        // as what each holds.
        (Value::Hopefully(v), Value::Hopefully(b)) => refines(v, b, order) || fits(v, b),
        (Value::HashWithKeys { keys, rest, form }, Value::HashWithKeys { keys: bk, rest: Some(br), form: bf })
            if bk.is_empty() && form == bf =>
        {
            let (bkey, bval) = (br.key.open(), br.value.open());
            keys.iter().all(|(_, v)| v.as_ref().is_none_or(|v| fits(&v.open(), &bval)))
                && rest.as_ref().is_none_or(|r| fits(&r.key.open(), &bkey) && fits(&r.value.open(), &bval))
        }
        (Value::Sequence(s), Value::Sequence(b))
            if b.prefix().is_empty() && b.suffix().is_empty() && b.rest().len() == 1 && s.form == b.form =>
        {
            let elem = b.rest()[0].open();
            s.slots().iter().all(|v| fits(&v.open(), &elem))
        }
        // What is known of a reference's inside keeps it under the bare kind
        // of reference, though the join leaves the two apart (its keys, slots
        // or return stay readable). The values of a hash or a list spread
        // out (`%h`, `@a`) are no reference to it.
        (Value::HashWithKeys { form, .. }, Value::HashRef) => *form == ListForm::Ref,
        (Value::Sequence(s), Value::ArrayRef) => s.form == ListForm::Ref,
        (Value::CodeRef { .. }, Value::CodeRef { return_edge: None }) => true,
        // Where every list is a map, so is a list.
        (Value::Sequence(s), Value::HashRef) => s.form == ListForm::Ref && order.holds(Subsumption::ListIntoMap),
        (Value::ArrayRef, Value::HashRef) => order.holds(Subsumption::ListIntoMap),
        // An instance of the class a generic bound names, its arguments
        // unwritten, is one of the bound's.
        (v, Value::Parametric(v::ParametricType::Instance { base, .. }))
            if !matches!(v, Value::Parametric(_)) && v.class_name() == Some(base.as_str()) =>
        {
            true
        }
        _ => false,
    }
}

/// What a place declared `bound` holds when the writes in sight leave
/// `value`: at least that, and whatever else the declaration allows, since
/// a write out of sight puts it there. So a write sharpens the arm of the
/// bound it lands on and says nothing of the others (`?Foo` holding `null`
/// is still `?Foo`, `int|Foo` holding `3` still `int|Foo`). A value that
/// does not decidedly fit is no write the declaration knows: the bound.
pub fn written_under<K: Kinds>(value: &Value<K>, bound: &Value<K>, order: &dyn TypeOrder) -> Value<K> {
    if fit(value, bound, order) != Fit::Yes {
        return bound.clone();
    }
    let mut sharper = false;
    let mut held: Vec<Value<K>> = Vec::new();
    for b in bound.receiver_arms() {
        let landed: Vec<&Value<K>> = value.receiver_arms().iter().filter(|a| fit(a, b, order) == Fit::Yes).collect();
        if landed.is_empty() || landed.contains(&b) {
            held.push(b.clone());
            continue;
        }
        for a in landed {
            let holds = match (a, b) {
                // The declaration types what any other write puts inside, so
                // the parts in sight stand beside it.
                (_, Value::HashWithKeys { .. } | Value::Sequence(_)) => join(a, b, order),
                // The class a generic bound names, its arguments unwritten.
                (_, Value::Parametric(v::ParametricType::Instance { base, .. }))
                    if !matches!(a, Value::Parametric(_)) && a.class_name() == Some(base.as_str()) =>
                {
                    b.clone()
                }
                _ => join(a, &Value::Unknown, order),
            };
            sharper |= holds != *b;
            held.push(holds);
        }
    }
    if !sharper {
        return bound.clone();
    }
    if bound.defined_part() != Some(bound) {
        held.push(Value::Undef);
    }
    held.iter().skip(1).fold(held[0].clone(), |all, h| join(&all, h, order))
}

/// How a join lost precision: the closed set of widening steps, reported to
/// the `trace` of [`join_traced`] / [`join_all_traced`]. Never stored —
/// widening is a pure function of the arms and the class order, so
/// `--dump-package` re-derives it on demand instead of the blob carrying it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Widening<K: Kinds> {
    /// Too many arms and no single common class: the join is `Unknown`.
    Top { members: Vec<Value<K>> },
    /// Too many arms of one kind (lists of a form, strings naming a
    /// subject), made one.
    Merged {
        members: Vec<Value<K>>,
        to: Value<K>,
    },
}

/// [`join`], reporting every widening step (nested key-value joins
/// included) to `trace`. A step is handed over as a thunk, so a trace that
/// ignores it (plain [`join`]) never builds the report.
pub fn join_traced<K: Kinds>(
    a: &Value<K>,
    b: &Value<K>,
    order: &dyn TypeOrder,
    trace: &mut dyn FnMut(&dyn Fn() -> Widening<K>),
) -> Value<K> {
    if a == b {
        return joined_alone(a, order);
    }
    if let Some(v) = in_store(&[a, b], order) {
        return v;
    }
    as_one_join(order, trace, |trace| join_exact(a, b, order, trace))
}

/// The join of one value: the value as any join spells it, each container in
/// it built from what its parts hold (Lean `Built.lean`). Only a part that has
/// no value makes the two differ, so a value holding none is itself.
fn joined_alone<K: Kinds>(t: &Value<K>, order: &dyn TypeOrder) -> Value<K> {
    if t.is_never() || !t.holds_mark(NodeMark::Never) {
        return t.clone();
    }
    in_store(&[t], order).unwrap_or_else(|| if t.holds_never_part() { Value::Never } else { t.clone() })
}

thread_local! {
    /// A store join is under way on this thread: a join its lowering or
    /// readback asks for runs on the values themselves.
    static IN_STORE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// `f` with every join in it made on the values themselves, as one a store
/// question asks for is.
#[cfg(test)]
pub(crate) fn on_the_values<R>(f: impl FnOnce() -> R) -> R {
    struct Out(bool);
    impl Drop for Out {
        fn drop(&mut self) {
            IN_STORE.with(|g| g.set(self.0));
        }
    }
    let _out = Out(IN_STORE.with(|g| g.replace(true)));
    f()
}

/// `f` on the asker's value stores, unless a store question is under way
/// on this thread already (its lowering or readback asking): `None` then.
pub(super) fn in_value_stores<K: Kinds, R>(f: impl FnOnce(&mut super::store::ValueStores<K>) -> Option<R>) -> Option<R> {
    if IN_STORE.with(|g| g.get()) {
        crate::util::ghost_stats::count("join.nested");
        return None;
    }
    IN_STORE.with(|g| g.set(true));
    struct Out;
    impl Drop for Out {
        fn drop(&mut self) {
            IN_STORE.with(|g| g.set(false));
        }
    }
    let _out = Out;
    K::with_value_stores(f)
}

fn lists_are_maps(order: &dyn TypeOrder) -> bool {
    crate::solver::graph::LangRules::of(order).list_into_map
}

/// What `path` reads off `base`, a value no unknown names, by the solver's
/// read; `None` where the store cannot hold or print it.
pub(crate) fn part_in_store<K: Kinds>(base: &Value<K>, path: &[crate::solver::graph::Step], order: &dyn TypeOrder) -> Option<Value<K>> {
    super::focus::read(base, path, lists_are_maps(order), &mut |base, path| {
        let budget = crate::solver::graph::print_room(super::lower::printed_size(base), crate::solver::graph::runs_list_op(path));
        let v = in_value_stores(|stores| stores.part(base, path, order, budget));
        super::store::charge(&[base], v.as_ref());
        v
    })
}

/// `base`, a value no unknown names, opened by the writes through `paths` in
/// turn (`ValueStore::opened`); `None` where the store cannot hold or print
/// it, or a write looks into a right side put off.
pub(crate) fn opened_in_store<K: Kinds>(base: &Value<K>, paths: &[Vec<crate::solver::graph::Step>], order: &dyn TypeOrder) -> Option<Value<K>> {
    let room: usize = paths.iter().map(Vec::len).sum();
    super::focus::opened(base, paths, lists_are_maps(order), &mut |base, paths| {
        let budget = super::lower::printed_size(base) + room + crate::solver::graph::PRINT_BUDGET;
        let v = in_value_stores(|stores| stores.opened(base, paths, order, budget));
        super::store::charge(&[base], v.as_ref());
        v
    })
}

/// TMP(one-join): the join in the asker's value store, or `None` where
/// the store cannot hold or print it, or a join under way on this thread
/// takes the answer as its own part: the store widens what it answers, and
/// that join widens once, at its end ([`Exact`]).
fn in_store<K: Kinds>(values: &[&Value<K>], order: &dyn TypeOrder) -> Option<Value<K>> {
    if ONE_JOIN.with(|(depth, _)| depth.get() > 0) {
        crate::util::ghost_stats::count("join.exact");
        return None;
    }
    if IN_STORE.with(|g| g.get()) {
        crate::util::ghost_stats::count("join.nested");
        return None;
    }
    if super::recursion::in_skeleton_join::<K>() {
        crate::util::ghost_stats::count("join.skeleton");
        return None;
    }
    IN_STORE.with(|g| g.set(true));
    struct Out;
    impl Drop for Out {
        fn drop(&mut self) {
            IN_STORE.with(|g| g.set(false));
        }
    }
    let _out = Out;
    // A step of a join under way is exact, like every other of its steps:
    // what it answers is widened once, with the whole (`as_one_join`).
    let step = ONE_JOIN.with(|(depth, wide)| {
        let step = depth.get() > 0;
        wide.set(wide.get() || step);
        step
    });
    let width_cap = if step { usize::MAX } else { UNION_WIDTH_CAP };
    let v = super::focus::joined(values, order, lists_are_maps(order), &mut |values| {
        let budget = values.iter().map(|v| super::lower::printed_size(*v)).fold(crate::solver::graph::PRINT_BUDGET, usize::saturating_add);
        let v = K::with_value_stores(|stores| stores.join_within(values, order, budget, width_cap));
        // charged as the question it is, whatever the store held already
        super::store::charge(values, v.as_ref());
        v
    });
    if v.is_none() {
        crate::util::ghost_stats::count("join.store_declined");
    }
    v
}

/// The join itself, never widened: a least upper bound, so it answers the
/// same in whatever order and grouping values meet. Past
/// [`UNION_WIDTH_CAP`] it only notes that some union ran wide
/// ([`as_one_join`]).
fn join_exact<K: Kinds>(
    a: &Value<K>,
    b: &Value<K>,
    order: &dyn TypeOrder,
    trace: &mut dyn FnMut(&dyn Fn() -> Widening<K>),
) -> Value<K> {
    // A container holding a never part is never (`holds_never_part`).
    match (a.holds_never_part(), b.holds_never_part()) {
        (true, true) => return Value::Never,
        (true, false) => return b.clone(),
        (false, true) => return a.clone(),
        (false, false) => {}
    }
    if a == b {
        return a.clone();
    }
    if a.is_never() {
        return b.clone();
    }
    if b.is_never() {
        return a.clone();
    }
    let ((ha, a), (hb, b)) = (a.split_absence(), b.split_absence());
    if ha || hb {
        return Value::hoped(join_exact(a, b, order, trace));
    }
    join_arms(a, b, order, trace)
}

thread_local! {
    /// How many joins deep this thread is, and whether a union made since
    /// the outermost began is wider than the cap.
    static ONE_JOIN: (std::cell::Cell<u32>, std::cell::Cell<bool>) = const { (std::cell::Cell::new(0), std::cell::Cell::new(false)) };
}

/// A join under way on this thread: every join begun while it stands is
/// exact.
pub(crate) struct Exact;

impl Exact {
    pub(crate) fn enter() -> Exact {
        ONE_JOIN.with(|(depth, _)| depth.set(depth.get() + 1));
        Exact
    }
}

impl Drop for Exact {
    fn drop(&mut self) {
        ONE_JOIN.with(|(depth, wide)| {
            depth.set(depth.get() - 1);
            if depth.get() == 0 {
                wide.set(false);
            }
        });
    }
}

/// [`join`] of two parts of a join still to be finished, never widened: its
/// caller widens the whole ([`joined_whole`]). For parts kept apart, where
/// [`as_one_join`] has no one call to run them all in.
pub fn join_step<K: Kinds>(a: &Value<K>, b: &Value<K>, order: &dyn TypeOrder) -> Value<K> {
    let _exact = Exact::enter();
    join(a, b, order)
}

/// What [`join_step`]s came to, widened as a join's answer is.
pub fn joined_whole<K: Kinds>(v: Value<K>, order: &dyn TypeOrder) -> Value<K> {
    v.widened(order, &mut |_| {})
}

/// `f` as one join: every join it makes is exact, at every depth, and what
/// it answers is widened once, when the outermost returns
/// ([`InferredType::widened`]). The cap is no part of the join: a union
/// cut to `Unknown` half way through a fold forgets arms a later value
/// would have absorbed, so a join that capped as it went would answer by
/// the order its values came in. Anything that joins more than two values
/// to one answer (a fold over arms, a list's slots merged, a graph node's
/// members) runs as one join for that reason.
pub(super) fn as_one_join<K: Kinds>(
    order: &dyn TypeOrder,
    trace: &mut dyn FnMut(&dyn Fn() -> Widening<K>),
    f: impl FnOnce(&mut dyn FnMut(&dyn Fn() -> Widening<K>)) -> Value<K>,
) -> Value<K> {
    let _exact = Exact::enter();
    let joined = f(trace);
    let (outermost, wide) = ONE_JOIN.with(|(depth, wide)| (depth.get() == 1, wide.get()));
    if !outermost {
        return joined;
    }
    crate::util::ghost_stats::count("join.outermost");
    if !wide {
        return joined;
    }
    crate::util::ghost_stats::count("join.widened");
    joined.widened(order, trace)
}

/// [`join`] of two unlike values, neither `Never`.
fn join_arms<K: Kinds>(
    a: &Value<K>,
    b: &Value<K>,
    order: &dyn TypeOrder,
    trace: &mut dyn FnMut(&dyn Fn() -> Widening<K>),
) -> Value<K> {
    arms_joined(&[a, b], None, order, trace)
}

/// The arms of `types` (none `Never`, none marked hoped-for) as one value.
/// `settled` names the one whose arms no two join precisely under `order`:
/// the others fold into them, and they are not weighed against each other
/// again.
fn arms_joined<K: Kinds>(
    types: &[&Value<K>],
    settled: Option<usize>,
    order: &dyn TypeOrder,
    trace: &mut dyn FnMut(&dyn Fn() -> Widening<K>),
) -> Value<K> {
    let (mut held, mut arms, mut absent, mut open) = (Vec::new(), Vec::new(), Absence::Proven, false);
    for (i, t) in types.iter().enumerate() {
        let into = if settled == Some(i) { &mut held } else { &mut arms };
        t.collect_arms(into, &mut absent, &mut open);
    }
    if !open {
        return from_arms(held, arms, absent, order, trace);
    }
    // An arm nothing names leaves the known arms standing as possibilities
    // (`X | …`), and may itself be undef or missing: what the known arms
    // say of the value's presence says nothing of the whole, so an open
    // value carries no such mark. Kept, the mark would be there or not by
    // whether the unnamed arm met the undef one before any known arm did.
    if held.is_empty() && arms.is_empty() {
        return Value::Unknown;
    }
    match from_arms(held, arms, Absence::Proven, order, trace) {
        Value::Unknown => Value::Unknown,
        known => Value::Open(Box::new(known)),
    }
}

/// The key lists one outermost [`join`] has joined, by the pair of lists.
struct SharedJoins<K: Kinds>(std::marker::PhantomData<K>);

type JoinedKeys<K> = crate::solver::HashMap<
    (usize, usize),
    Vec<(
        v::SharedKeys<K>,
        v::SharedKeys<K>,
        Option<v::KeyRest<K>>,
        Option<v::KeyRest<K>>,
        v::SharedKeys<K>,
    )>,
>;

/// The lists one outermost [`join`] has merged, by the pair of slot lists:
/// each entry holds both sides (so neither address is reused while it
/// stands), whether the order merged lists of two lengths, and the merge.
type JoinedSeqs<K> = crate::solver::HashMap<
    (usize, usize),
    Vec<(v::Seq<K>, v::Seq<K>, Value<K>)>,
>;

thread_local! {
    static SHARED_JOINS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// The tables one outermost join fills, one pair per kinds.
struct JoinTables<K: Kinds> {
    keys: std::cell::RefCell<JoinedKeys<K>>,
    seqs: std::cell::RefCell<JoinedSeqs<K>>,
}

impl<K: Kinds> Default for JoinTables<K> {
    fn default() -> Self {
        JoinTables { keys: Default::default(), seqs: Default::default() }
    }
}

impl<K: Kinds> SharedJoins<K> {
    fn enter() -> SharedJoins<K> {
        SHARED_JOINS.with(|depth| depth.set(depth.get() + 1));
        SharedJoins(std::marker::PhantomData)
    }

    /// The keys a pair of lists joined to under these rests: a key one side
    /// lacks reads the other side's rest, so the rests are part of the ask.
    fn get(pair: (usize, usize), ra: &Option<v::KeyRest<K>>, rb: &Option<v::KeyRest<K>>) -> Option<v::SharedKeys<K>> {
        let tables = crate::solver::value::thread_scratch::<JoinTables<K>>();
        let found = tables.keys
                .borrow()
                .get(&pair)?
                .iter()
                .find(|e| &e.2 == ra && &e.3 == rb)
                .map(|e| e.4.clone());
        found
    }

    fn put(
        pair: (usize, usize),
        entry: (
            v::SharedKeys<K>,
            v::SharedKeys<K>,
            Option<v::KeyRest<K>>,
            Option<v::KeyRest<K>>,
            v::SharedKeys<K>,
        ),
    ) {
        crate::solver::value::thread_scratch::<JoinTables<K>>().keys.borrow_mut().entry(pair).or_default().push(entry);
    }

    /// What a pair of lists merged to, where the layouts are the ones asked
    /// about: two lists over one slot list differ by their layout alone.
    fn get_seq(pair: (usize, usize), a: &v::Seq<K>, b: &v::Seq<K>) -> Option<Value<K>> {
        let same = |x: &v::Seq<K>, y: &v::Seq<K>| x.rest == y.rest && x.suffix == y.suffix && x.form == y.form;
        let tables = crate::solver::value::thread_scratch::<JoinTables<K>>();
        let found = tables.seqs
                .borrow()
                .get(&pair)?
                .iter()
                .find(|e| same(&e.0, a) && same(&e.1, b))
                .map(|e| e.2.clone());
        found
    }

    fn put_seq(pair: (usize, usize), entry: (v::Seq<K>, v::Seq<K>, Value<K>)) {
        crate::solver::value::thread_scratch::<JoinTables<K>>().seqs.borrow_mut().entry(pair).or_default().push(entry);
    }
}

impl<K: Kinds> Drop for SharedJoins<K> {
    fn drop(&mut self) {
        let depth = SHARED_JOINS.with(|depth| {
            depth.set(depth.get() - 1);
            depth.get()
        });
        if depth == 0 {
            // Taken out before they drop: dropping a list can run no join,
            // but the borrow must not outlive the table's contents.
            let tables = crate::solver::value::thread_scratch::<JoinTables<K>>();
            let keys = std::mem::take(&mut *tables.keys.borrow_mut());
            drop(keys);
            let seqs = std::mem::take(&mut *tables.seqs.borrow_mut());
            drop(seqs);
        }
    }
}

impl<K: Kinds> Value<K> {
    /// Split `self` into union arms and what it says of the value's
    /// presence; `open` when some part is a value nothing names (`Unknown`,
    /// or an open union's `…`).
    fn collect_arms(&self, arms: &mut Vec<Value<K>>, absent: &mut Absence, open: &mut bool) {
        match self {
            Value::Unknown => *open = true,
            Value::Open(known) => {
                *open = true;
                known.collect_arms(arms, absent, open);
            }
            Value::Undef => *absent = Absence::MaybeUndef,
            Value::Optional(inner) => {
                *absent = Absence::MaybeUndef;
                inner.collect_arms(arms, absent, open);
            }
            Value::Hopefully(inner) => {
                *absent = (*absent).max(Absence::Unproven);
                inner.collect_arms(arms, absent, open);
            }
            Value::Union(us) => arms.extend(us.iter().filter(|a| !a.holds_never_part()).cloned()),
            t if t.holds_never_part() => {}
            t => arms.push(t.clone()),
        }
    }
}

/// What a join's arms say of the value's presence, weakest claim last: a
/// join is as present as its least present arm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Absence {
    Proven,
    /// Some arm is a slot not proven present (`Hopefully`).
    Unproven,
    /// Some arm may be undef (`Optional`, `Undef`).
    MaybeUndef,
}

impl<K: Kinds> Value<K> {
    /// This value where a map is spelled as a join spells one
    /// ([`keys_beside_rest`]): what a producer that changes a map's keys in
    /// place ends with.
    pub(crate) fn settle_keys(&mut self, order: &dyn TypeOrder) {
        if let Value::HashWithKeys { keys, rest: rest @ Some(_), .. } = self {
            if order.holds(Subsumption::ListIntoMap) {
                (*keys, *rest) = keys_beside_rest(keys.clone(), rest.take(), order, &mut |_| {});
            }
        }
    }
}

/// The arms of a join under way, no two of which join precisely.
///
/// Each arm is held where what it joins is found by looking it up
/// ([`Place`]). Only the shapes are met one by one, and those are few: they
/// join each other, or are exact lists of as many lengths as there are arms.
struct Arms<K: Kinds> {
    shapes: Vec<Value<K>>,
    alone: crate::solver::HashMap<Value<K>, Value<K>>,
    /// The objects, by class: one class spelled several ways is several
    /// arms. TODO(brand-join): until the join agrees on the base and keeps
    /// the shared marks (docs/adr/brands.md).
    objects: crate::solver::HashMap<String, crate::solver::HashSet<Value<K>>>,
    /// The strings that name a subject, by the class they spell where a
    /// class's name is that class ([`Subsumption::ClassNameIsClass`]).
    tags: crate::solver::HashMap<Option<String>, crate::solver::HashSet<Value<K>>>,
    kin: Kin,
}

/// Where [`Arms`] holds a value, by what it joins.
enum Place<K: Kinds> {
    /// Nothing but the arm this finds: another copy of it, or of the same
    /// part of the same pass.
    Alone(Value<K>),
    /// Another object, where one's class inherits from the other's, and the
    /// strings that name its class or one below.
    Object(String),
    /// `String`, and an object of the class it names or one above.
    Tag(Option<String>),
    /// A shape or a scalar, weighed by [`join_precise`].
    Shape,
}

impl<K: Kinds> Place<K> {
    fn of(t: &Value<K>, order: &dyn TypeOrder) -> Place<K> {
        if let Some(class) = t.class_name() {
            return Place::Object(class.to_string());
        }
        match t {
            // two nodes of a skeleton join, whichever they are
            _ if super::recursion::is_placeholder(t) => Place::Shape,
            Value::Pending { pass, so_far: Some(_), part } if !part.is_empty() => {
                Place::Alone(Value::Pending { pass: *pass, so_far: Some(Box::new(Value::Unknown)), part: part.clone() })
            }
            Value::RefTagOf { names, .. } => Place::Tag(
                names.as_ref().filter(|_| order.holds(Subsumption::ClassNameIsClass)).and_then(|c| c.class_name()).map(String::from),
            ),
            Value::HashRef | Value::ArrayRef | Value::Sequence(_) | Value::HashWithKeys { .. } | Value::Numeric | Value::Bool => Place::Shape,
            Value::String
            | Value::CodeRef { .. }
            | Value::Regexp
            | Value::ClassName(_)
            | Value::FirstParam { .. }
            | Value::Parametric(_)
            | Value::TypeConstraintOf(_)
            | Value::Branded { .. }
            | Value::Pending { .. }
            | Value::Lazy(_)
            | Value::Rec(_)
            | Value::RecVar(_)
            // no arm of a join (`collect_arms`)
            | Value::Optional(_)
            | Value::Hopefully(_)
            | Value::Undef
            | Value::Unknown
            | Value::Union(_)
            | Value::Never
            | Value::Open(_) => Place::Alone(t.clone()),
        }
    }
}

/// The classes the arms of one join name, each asked of the order once.
#[derive(Default)]
struct Kin {
    /// `None`: nothing has asked yet. Arms no object is joined into need no
    /// order, and their classes are never asked about.
    told: crate::solver::HashMap<String, Option<Ancestry>>,
    /// The classes told of that inherit from each class.
    below: crate::solver::HashMap<String, Vec<String>>,
}

impl Kin {
    fn name(&mut self, class: &str) {
        if !self.told.contains_key(class) {
            self.told.insert(class.to_string(), None);
        }
    }

    fn tell(&mut self, order: &dyn TypeOrder) {
        for (class, told) in self.told.iter_mut().filter(|(_, told)| told.is_none()) {
            let ancestry = order.ancestry(class);
            for up in ancestry.above() {
                self.below.entry(up.clone()).or_default().push(class.clone());
            }
            *told = Some(ancestry);
        }
    }

    fn under(&self, child: &str, ancestor: &str) -> bool {
        match (self.told.get(child), self.told.get(ancestor)) {
            (Some(Some(c)), Some(Some(a))) => c.is_under(a),
            _ => false,
        }
    }

    /// The classes named here that take in an object of `class`.
    fn over<'a>(&'a self, class: &'a str) -> impl Iterator<Item = &'a String> + 'a {
        let above = self.told.get(class).and_then(Option::as_ref).map_or(&[][..], Ancestry::above);
        above.iter().filter(move |up| self.under(class, up))
    }

    /// The classes named here that `class` takes in, each handed out once:
    /// an arm that stands for them is in from now on.
    fn take_under(&mut self, class: &str) -> Vec<String> {
        let (taken, kept) = self.below.remove(class).unwrap_or_default().into_iter().partition(|c| self.under(c, class));
        self.below.insert(class.to_string(), kept);
        taken
    }
}

impl<K: Kinds> Arms<K> {
    /// `arms`, no two of which join precisely.
    fn settled(arms: Vec<Value<K>>, order: &dyn TypeOrder) -> Arms<K> {
        let mut out = Arms { shapes: Vec::new(), alone: Default::default(), objects: Default::default(), tags: Default::default(), kin: Kin::default() };
        for t in arms {
            match Place::of(&t, order) {
                Place::Alone(by) => drop(out.alone.insert(by, t)),
                Place::Object(class) => out.put_object(class, t),
                Place::Tag(class) => out.put_tag(class, t),
                Place::Shape => out.shapes.push(t),
            }
        }
        out
    }

    fn put_object(&mut self, class: String, t: Value<K>) {
        self.kin.name(&class);
        self.objects.entry(class).or_default().insert(t);
    }

    fn put_tag(&mut self, class: Option<String>, t: Value<K>) {
        class.iter().for_each(|c| self.kin.name(c));
        self.tags.entry(class).or_default().insert(t);
    }

    /// `t` folded in: it joins each arm it joins precisely with until none
    /// is left.
    fn insert(&mut self, t: Value<K>, order: &dyn TypeOrder, trace: &mut dyn FnMut(&dyn Fn() -> Widening<K>)) {
        match Place::of(&t, order) {
            Place::Alone(by) => {
                if matches!(t, Value::String) {
                    self.tags.clear();
                }
                let joined = self.alone.get(&by).and_then(|u| join_precise(u, &t, order, trace));
                self.alone.insert(by, joined.unwrap_or(t));
            }
            Place::Object(class) => self.insert_object(class, t, order),
            Place::Tag(class) => self.insert_tag(class, t, order),
            Place::Shape => self.insert_shape(t, order, trace),
        }
    }

    fn insert_object(&mut self, class: String, t: Value<K>, order: &dyn TypeOrder) {
        // an object of its class has settled what joins it
        if !self.objects.contains_key(&class) {
            self.kin.name(&class);
            self.kin.tell(order);
            if self.kin.over(&class).any(|up| self.objects.contains_key(up)) {
                return;
            }
            for under in self.kin.take_under(&class).into_iter() {
                self.objects.remove(&under);
                self.tags.remove(&Some(under));
            }
            self.tags.remove(&Some(class.clone()));
        }
        self.put_object(class, t);
    }

    fn insert_tag(&mut self, class: Option<String>, t: Value<K>, order: &dyn TypeOrder) {
        if self.alone.contains_key(&Value::String) {
            return;
        }
        // without an object here no class it names can matter yet
        if let Some(class) = class.as_ref().filter(|_| !self.objects.is_empty()) {
            self.kin.name(class);
            self.kin.tell(order);
            if self.objects.contains_key(class) || self.kin.over(class).any(|up| self.objects.contains_key(up)) {
                return;
            }
        }
        self.put_tag(class, t);
    }

    fn insert_shape(&mut self, mut t: Value<K>, order: &dyn TypeOrder, trace: &mut dyn FnMut(&dyn Fn() -> Widening<K>)) {
        while let Some((i, joined)) =
            self.shapes.iter().enumerate().find_map(|(i, u)| join_precise(u, &t, order, trace).map(|j| (i, j)))
        {
            self.shapes.swap_remove(i);
            t = joined;
        }
        self.shapes.push(t);
    }

    fn into_vec(self) -> Vec<Value<K>> {
        let named = self.objects.into_values().chain(self.tags.into_values()).flatten();
        self.shapes.into_iter().chain(self.alone.into_values()).chain(named).collect()
    }
}

/// How many arms count against [`UNION_WIDTH_CAP`]: one that stands for a
/// value still to come adds none (`Value::is_to_come`).
/// Each list form counts once (its lists merge only past the cap, L8), and
/// so do the strings that name a subject.
fn width<K: Kinds>(arms: &[Value<K>]) -> usize {
    let forms = [ListForm::Ref, ListForm::Values]
        .iter()
        .filter(|f| arms.iter().any(|t| matches!(t, Value::Sequence(s) if s.form == **f)))
        .count();
    let tag = |t: &Value<K>| matches!(t, Value::RefTagOf { .. });
    forms + arms.iter().any(tag) as usize + arms.iter().filter(|t| !t.is_to_come() && !tag(t) && !matches!(t, Value::Sequence(_))).count()
}

/// The canonical type over `arms` (none a union, `Optional`, `Hopefully`,
/// `Undef` or `Unknown`), `Optional` or `Hopefully` as `absent` says. Each arm folds into one it
/// joins precisely with, until no two do; the result depends only on the
/// set of arms, not their order, so a join folded in any order (callers in
/// path order, arms in source order) answers the same everywhere. `held` is
/// what they fold into: arms no two of which join precisely already.
fn from_arms<K: Kinds>(
    held: Vec<Value<K>>,
    arms: Vec<Value<K>>,
    absent: Absence,
    order: &dyn TypeOrder,
    trace: &mut dyn FnMut(&dyn Fn() -> Widening<K>),
) -> Value<K> {
    let mut out = Arms::settled(held, order);
    for t in arms {
        out.insert(t, order, trace);
    }
    let mut out = out.into_vec();
    if over_cap(&out) {
        ONE_JOIN.with(|(_, wide)| wide.set(true));
    }
    let value = match out.len() {
        0 => None,
        1 => out.pop(),
        _ => Some(Value::union_of(out)),
    };
    match (value, absent) {
        (Some(t), Absence::MaybeUndef) => Value::Optional(Box::new(t)),
        (Some(t), Absence::Unproven) => Value::Hopefully(Box::new(t)),
        (Some(t), Absence::Proven) => t,
        (None, _) => Value::Undef,
    }
}

/// Tells `order` where [`capped`] cuts `arms` before every class they name is
/// ordered (`TypeOrder::note_early_cut`): a class takes in the classes below
/// it and, where the language says so, the strings that name it.
fn note_early_cut<K: Kinds>(arms: &[Value<K>], order: &dyn TypeOrder) {
    if !order.withholds() {
        return;
    }
    let classes = arms.iter().filter(|t| t.class_name().is_some()).count();
    let tags = arms.iter().filter(|t| matches!(t, Value::RefTagOf { .. })).count();
    let named = match classes > 0 && order.holds(Subsumption::ClassNameIsClass) {
        true => arms.iter().filter(|t| matches!(t, Value::RefTagOf { names: Some(_), .. })).count(),
        false => 0,
    };
    let tags_go = named > 0 && named == tags;
    if crate::solver::order::cut_early(width(arms), classes + tags_go as usize, UNION_WIDTH_CAP) || (tags > UNION_WIDTH_CAP && tags - named <= UNION_WIDTH_CAP) {
        order.note_early_cut();
    }
}

/// Arms past [`UNION_WIDTH_CAP`], widened: the lists of a form merged once there are more than the
/// cap of them, and only those; `Unknown` once the kinds (each list form
/// counting once, [`width`]) pass the cap. Exact lists of two lengths sit
/// under nothing but lists of their length or an open list, so a bigger
/// value has at least as many or is already merged: monotone (L8). No
/// class widens to an ancestor: the pick is monotone only where the class
/// graph is a tree, and it arrives late from the index.
fn capped<K: Kinds>(
    mut out: Vec<Value<K>>,
    order: &dyn TypeOrder,
    trace: &mut dyn FnMut(&dyn Fn() -> Widening<K>),
) -> Value<K> {
    note_early_cut(&out, order);
    if width(&out) > UNION_WIDTH_CAP {
        out.sort();
        trace(&|| Widening::Top { members: out.clone() });
        return Value::Unknown;
    }
    merge_sequence_arms(&mut out, order, trace);
    let tag = |t: &Value<K>| matches!(t, Value::RefTagOf { .. });
    if out.iter().filter(|t| tag(t)).count() > UNION_WIDTH_CAP {
        let (members, others) = out.into_iter().partition(tag);
        trace(&|| Widening::Merged { members: Vec::clone(&members), to: Value::String });
        out = others;
        out.push(Value::String);
    }
    match out.len() {
        1 => out.pop().expect("one arm"),
        _ => Value::union_of(out),
    }
}

/// More arms than [`UNION_WIDTH_CAP`], counting each list: a value
/// [`capped`] has work to do on.
fn over_cap<K: Kinds>(arms: &[Value<K>]) -> bool {
    arms.iter().filter(|t| !t.is_to_come()).count() > UNION_WIDTH_CAP
}

/// The merged values [`Value::widened`] is widening on this thread,
/// outermost first.
struct BeingWidened<K: Kinds>(std::cell::RefCell<Vec<Value<K>>>);

impl<K: Kinds> Default for BeingWidened<K> {
    fn default() -> Self {
        BeingWidened(Default::default())
    }
}

impl<K: Kinds> Value<K> {
    /// This value with every union in it within [`UNION_WIDTH_CAP`]: the
    /// widening a join's answer takes once, on the way out
    /// ([`as_one_join`]). A function of the value alone, so it is the same
    /// however the join reached the value.
    fn widened(self, order: &dyn TypeOrder, trace: &mut dyn FnMut(&dyn Fn() -> Widening<K>)) -> Value<K> {
        use Value as T;
        let trace = std::cell::RefCell::new(trace);
        let narrow = self.rewrite(order, &mut |_| None, &mut |t| match t {
            T::Union(arms) if over_cap(arms) => {
                let capped = capped(arms.to_vec(), order, &mut **trace.borrow_mut());
                // Within the cap as it stands (more lists than kinds, none
                // past the cap of its form): its arms widen on their own.
                if matches!(&capped, T::Union(c) if c.0 == arms.0) {
                    return None;
                }
                // Lists merged here hold joins of their own. Widening them
                // can meet this very value again (a recursion read back over
                // the union it was merged from), and from there it would
                // widen into itself until the budget ran out: a value already
                // being widened is the top.
                let widening = crate::solver::value::thread_scratch::<BeingWidened<K>>();
                if widening.0.borrow().contains(&capped) {
                    trace.borrow_mut()(&|| Widening::Top { members: vec![capped.clone()] });
                    return Some(T::Unknown);
                }
                widening.0.borrow_mut().push(capped.clone());
                struct Pop<K: Kinds>(std::rc::Rc<BeingWidened<K>>);
                impl<K: Kinds> Drop for Pop<K> {
                    fn drop(&mut self) {
                        drop(self.0 .0.borrow_mut().pop());
                    }
                }
                let _pop = Pop(widening);
                Some(capped.widened(order, &mut **trace.borrow_mut()))
            }
            // `Unknown` swallows undef and `…`, never absence: a value
            // nothing names may still be missing (`hoped`).
            T::Optional(t) | T::Open(t) if **t == T::Unknown => Some(T::Unknown),
            // A list whose every slot was cut to `Unknown` is an array
            // nothing is known of.
            T::Sequence(seq) if seq.is_any_array() => Some(T::ArrayRef),
            // A key whose value was cut to `Unknown` is a key nothing
            // types, spelled the one way a join spells it.
            T::HashWithKeys { keys, rest, form } if keys.iter().any(|(_, v)| v.as_ref().is_some_and(untyped)) => {
                Some(T::HashWithKeys { keys: v::SharedKeys::in_order(keys.to_vec()), rest: rest.clone(), form: *form })
            }
            _ => None,
        });
        narrow.unwrap_or(self)
    }
}

/// Past the union cap, sequence arms of one form widen to their structural
/// merge ([`merge_seqs`]) instead of to `Unknown`: the answer stays a typed
/// sequence, and a list that grows a slot per pass stops at a prefix and a
/// rest.
fn merge_sequence_arms<K: Kinds>(
    out: &mut Vec<Value<K>>,
    order: &dyn TypeOrder,
    trace: &mut dyn FnMut(&dyn Fn() -> Widening<K>),
) {
    for form in [ListForm::Ref, ListForm::Values] {
        let mut seqs: Vec<Value<K>> = Vec::new();
        out.retain(|t| match t {
            Value::Sequence(s) if s.form == form => {
                seqs.push(t.clone());
                false
            }
            _ => true,
        });
        match seqs.len() {
            n if n <= UNION_WIDTH_CAP => out.extend(seqs),
            _ => {
                seqs.sort();
                let refs: Vec<&v::Seq<K>> = seqs
                    .iter()
                    .map(|t| match t {
                        Value::Sequence(s) => s,
                        _ => unreachable!("kept only sequences"),
                    })
                    .collect();
                let to = merge_seqs(&refs, order, trace);
                trace(&|| Widening::Merged {
                    members: seqs.clone(),
                    to: to.clone(),
                });
                out.push(to);
            }
        }
    }
}

/// The one type above two union-free arms short of a union, if the lattice
/// has one. An object of a class and a string that names what it is are
/// never asked about here: [`Arms`] finds what they join.
/// - equal → that type
/// - two keyed hashes → every key either holds, sorted by key so the join
///   is commutative and its bytes don't depend on arm order; each key's
///   values [`join`]ed. Other hash shapes → `HashRef`
/// - `Bool` ⊔ `Numeric` → `Numeric`, where the language declares
///   [`Subsumption::BoolIntoNumeric`]
fn join_precise<K: Kinds>(
    a: &Value<K>,
    b: &Value<K>,
    order: &dyn TypeOrder,
    trace: &mut dyn FnMut(&dyn Fn() -> Widening<K>),
) -> Option<Value<K>> {
    use Value as T;
    crate::util::query_budget::charge_work(1);
    if a == b {
        return Some(a.clone());
    }
    if let Some(node) = super::recursion::join_placeholders(a, b, order) {
        return Some(node);
    }
    if order.holds(Subsumption::ListIntoMap) {
        // Every list is a map there, the one nothing is known of as much
        // as a measured one, and it meets every map as one: a list that
        // joined some maps and stood beside others would land in whichever
        // arm it met first.
        let as_map = |t: &Value<K>| match t {
            T::Sequence(seq) => Some(seq.as_keyed(order)),
            T::ArrayRef => Some(Value::map_of(T::Numeric, T::Unknown, ListForm::Ref)),
            _ => None,
        };
        // A map nothing is known of takes in either form, as it does of
        // a keyed shape.
        let form = |t: &Value<K>| match t {
            T::HashWithKeys { form, .. } => *form,
            _ => ListForm::Ref,
        };
        for (list, map) in [(a, b), (b, a)] {
            if let Some(keyed) = as_map(list).filter(|keyed| *map == T::HashRef || (map.is_hash_shaped() && form(keyed) == form(map))) {
                return join_precise(&keyed, map, order, trace);
            }
        }
    }
    match (a, b) {
        // A list's values and a reference to one are two values a read
        // tells apart (a list read counts one, the other many): two arms.
        (T::HashWithKeys { form: fa, .. }, T::HashWithKeys { form: fb, .. }) if fa != fb => None,
        (T::Sequence(sa), T::Sequence(sb)) if sa.form != sb.form => None,
        (
            T::HashWithKeys {
                keys: ka,
                rest: ra,
                form,
            },
            T::HashWithKeys {
                keys: kb, rest: rb, ..
            },
        ) => {
            let rest = join_key_rests(ra.as_ref(), rb.as_ref(), order, trace);
            // Two shapes that each share their parts meet the same pair of
            // lists once per path to it: joined once, remembered for the
            // rest of the outermost join. The entry holds both lists and
            // both rests, so neither address is reused while it stands.
            let pair = (ka.nests() && kb.nests()).then(|| (ka.addr(), kb.addr()));
            let _scope = SharedJoins::<K>::enter();
            if let Some(keys) = pair.and_then(|p| SharedJoins::get(p, ra, rb)) {
                let (keys, rest) = keys_beside_rest(keys, rest, order, trace);
                return Some(T::HashWithKeys {
                    keys,
                    rest,
                    form: *form,
                });
            }
            let keys = join_keys(ka, ra.as_ref(), kb, rb.as_ref(), order, trace);
            if let Some(pair) = pair {
                SharedJoins::put(
                    pair,
                    (ka.clone(), kb.clone(), ra.clone(), rb.clone(), keys.clone()),
                );
            }
            let (keys, rest) = keys_beside_rest(keys, rest, order, trace);
            Some(T::HashWithKeys {
                keys,
                rest,
                form: *form,
            })
        }
        // `HashRef` is the shape with no keys whose rest takes anything:
        // it joins a hash as that shape does (the solver's `precise`), or a
        // join would hang on which spelling a shape met first
        (T::HashRef, h @ T::HashWithKeys { form: ListForm::Ref, .. }) | (h @ T::HashWithKeys { form: ListForm::Ref, .. }, T::HashRef) => {
            let joined = join_precise(&Value::map_of(T::Unknown, T::Unknown, ListForm::Ref), h, order, trace)?;
            Some(if joined.is_any_hash() { T::HashRef } else { joined })
        }
        (T::HashRef, T::HashWithKeys { .. }) | (T::HashWithKeys { .. }, T::HashRef) => None,
        // Tuples of two lengths stay arms with their lengths intact
        // (`(A, B) | (A, B, C)`); past the union cap [`from_arms`] merges
        // them. A list of no known length takes in every list it meets,
        // slot by slot. It cannot pick the ones whose layout sits inside
        // its own: a list two others each admit would join whichever it
        // met first, and the arms left would say the order. By the layouts
        // alone, never by what the slots hold: a recursion's join is made
        // on the heads before any slot is solved
        // (`recursion::Graph::join_skels`), so a head that waited on its
        // slots would be one head there and another once they are known.
        // Two lists of one layout lose which value went with which slot:
        // `(Int, Str) | (Str, Int)` is `(Int|Str, Int|Str)`; no read tells
        // them apart.
        // TODO(tuple-arm-pairing): when a guard narrows on one slot's value
        // (`if ($t->[0] eq 'ok') { $t->[1] }`), same-layout arms must survive
        // the join: re-split them once the slots are solved, or give slots
        // literal types. Owner: the array-types design thread.
        (T::Sequence(sa), T::Sequence(sb)) => join_seqs(sa, sb, order, trace),
        // An array nothing is known of is a list of any length of values
        // nothing names, and joins as that list does: what the other list
        // holds stays as what a slot may hold (`X | …`). Taking the list
        // in whole would drop those arms, or keep them, by whether the
        // list met this array before or after a list that kept them. A
        // list's values are no reference, so they stay an arm beside it.
        (T::ArrayRef, T::Sequence(seq)) | (T::Sequence(seq), T::ArrayRef) => (seq.form == ListForm::Ref).then(|| {
            let any = v::Seq::new(Vec::new(), vec![v::Held::raw(T::Unknown)], Vec::new(), ListForm::Ref);
            merge_seqs(&[&any, seq], order, trace)
        }),
        (T::Bool, T::Numeric) | (T::Numeric, T::Bool) if order.holds(Subsumption::BoolIntoNumeric) => {
            Some(T::Numeric)
        }
        _ => None,
    }
}

/// Two lists of one form: merged, or `None` for exact tuples of two
/// lengths. Its own function so the memo's locals stay
/// out of [`join_precise`]'s frame, which every nested join recurses
/// through.
fn join_seqs<K: Kinds>(
    sa: &v::Seq<K>,
    sb: &v::Seq<K>,
    order: &dyn TypeOrder,
    trace: &mut dyn FnMut(&dyn Fn() -> Widening<K>),
) -> Option<Value<K>> {
    let tuples_apart = sa.is_exact() && sb.is_exact() && sa.slots().len() != sb.slots().len();
    if tuples_apart {
        return None;
    }
    // Two lists that share their parts meet the same pair of slot lists once
    // per path to it, as keyed shapes do: merged once, remembered for the
    // rest of the outermost join. Unremembered, a recursion's lists are
    // merged once per path through it.
    let pair = (sa.slots.nests() && sb.slots.nests()).then(|| (sa.slots.addr(), sb.slots.addr()));
    let _scope = SharedJoins::<K>::enter();
    if let Some(merged) = pair.and_then(|p| SharedJoins::get_seq(p, sa, sb)) {
        return Some(merged);
    }
    let merged = merge_seqs(&[sa, sb], order, trace);
    if let Some(p) = pair {
        SharedJoins::put_seq(p, (sa.clone(), sb.clone(), merged.clone()));
    }
    Some(merged)
}

/// Every key either shape names. A key both name joins its values; a key
/// one names is not proven present after the join, so its slot is hoped
/// for, joined with what the other side's rest holds.
///
/// A key nothing types holds a value nothing names, and joins as one: the
/// typed side stays as what the key may hold (`X | …`), the way an untyped
/// arm leaves any join. Were it to add nothing instead, it could not carry
/// the mark of a key one side lacks, and the mark would be there or not by
/// the order the shapes met.
fn join_keys<K: Kinds>(
    ka: &v::SharedKeys<K>,
    ra: Option<&v::KeyRest<K>>,
    kb: &v::SharedKeys<K>,
    rb: Option<&v::KeyRest<K>>,
    order: &dyn TypeOrder,
    trace: &mut dyn FnMut(&dyn Fn() -> Widening<K>),
) -> v::SharedKeys<K> {
    // Borrowed, never copied: a slot's term is boxed, and a copy per key
    // per join was most of a join's cost.
    let unknown = v::Held::raw(Value::Unknown);
    fn slot_or<'a, K: Kinds>(v: &'a Option<v::Held<K>>, unknown: &'a v::Held<K>) -> &'a v::Held<K> {
        v.as_ref().unwrap_or(unknown)
    }
    // On the slot, so a placeholder of the graph settling a recursion
    // carries the mark too.
    let one_sided = |v: &Option<v::Held<K>>,
                     other_rest: Option<&v::KeyRest<K>>,
                     trace: &mut dyn FnMut(&dyn Fn() -> Widening<K>)| {
        let v = slot_or(v, &unknown);
        match other_rest {
            // a rest that takes numbers alone holds no named key, and takes a
            // numbered one whole (`keys_beside_rest`)
            Some(r) if !order.holds(Subsumption::ListIntoMap) || rest_takes(r).1 => super::recursion::join_slots(v, &r.value, order, trace),
            _ => v.clone(),
        }
        .hoped(true)
    };
    // A key that is the same on both sides joins to itself.
    let joined = ka.apart(kb).into_iter().map(|(a, b)| match (a, b) {
        (Some((k, va)), Some((_, vb))) => (k.clone(), Some(super::recursion::join_slots(slot_or(va, &unknown), slot_or(vb, &unknown), order, trace))),
        (Some((k, va)), None) => (k.clone(), Some(one_sided(va, rb, trace))),
        (None, Some((k, vb))) => (k.clone(), Some(one_sided(vb, ra, trace))),
        (None, None) => unreachable!("a key one of them has"),
    });
    let joined = joined.map(|(k, v)| (k, v.filter(|v| !untyped(v)))).collect();
    let mut keys = ka.clone();
    keys.put_all(joined);
    keys
}

/// A slot proven present that holds a value nothing names: what a key
/// with no value says.
fn untyped<K: Kinds>(slot: &v::Held<K>) -> bool {
    !slot.is_hoped() && *slot.term() == Value::Unknown
}

/// Sequences merged into one: what a single container's own slots use, and
/// what a join widens sequence arms to past the union cap. The result is
/// order-free in its inputs, so a fold over arms answers the same in any
/// order.
///
/// Exact tuples of one length merge slot by slot. Otherwise the merge is the
/// least list of the open family holding every side (the solver's L7, Lean
/// Lists5.lean `lj_least`): the prefix is the shortest prefix; the repeated
/// group's length is the gcd of every side's group length and every side's
/// overhang past that prefix; group slot `k` joins every position `i` past
/// the prefix with `(i - p) mod g = k`, an open side's taken over its
/// overhang and one lap of its group, which covers it. A rest of one unknown
/// slot and nothing else is `ArrayRef`, the one spelling of an array nothing
/// is known about.
///
/// The sides share one [`ListForm`]; the join never merges two forms.
pub(super) fn merge_seqs<K: Kinds>(
    seqs: &[&v::Seq<K>],
    order: &dyn TypeOrder,
    trace: &mut dyn FnMut(&dyn Fn() -> Widening<K>),
) -> Value<K> {
    let form = seqs[0].form;
    let fold = |slots: &mut dyn Iterator<Item = &v::Held<K>>,
                trace: &mut dyn FnMut(&dyn Fn() -> Widening<K>)|
     -> v::Held<K> {
        let first = slots.next().expect("a slot to fold").clone();
        slots.fold(first, |acc, s| {
            super::recursion::join_slots(&acc, s, order, trace)
        })
    };
    // (slots, prefix length, group length); an open list holds no suffix
    // (`Seq::new`), so its slots are its prefix and one lap of its group.
    let sides: Vec<(&[v::Held<K>], usize, usize)> = seqs
        .iter()
        .map(|s| {
            let slots: &[v::Held<K>] = &s.slots()[..];
            if s.is_exact() { (slots, slots.len(), 0) } else { (slots, s.prefix().len(), slots.len() - s.prefix().len()) }
        })
        .collect();
    use crate::solver::graph::gcd;
    let p = sides.iter().map(|s| s.1).min().unwrap_or(0);
    let g = sides.iter().fold(0, |acc, s| gcd(gcd(acc, s.2), s.1 - p));
    let prefix: Vec<v::Held<K>> = (0..p).map(|i| fold(&mut sides.iter().map(|s| &s.0[i]), trace)).collect();
    if g == 0 {
        return Value::Sequence(v::Seq::tuple(v::SharedSeq::new(prefix), form));
    }
    let rest: Vec<v::Held<K>> = (0..g)
        .map(|k| {
            let mut parts = sides.iter().flat_map(|&(slots, _, _)| (p..slots.len()).filter(move |i| (i - p) % g == k).map(move |i| &slots[i]));
            fold(&mut parts, trace)
        })
        .collect();
    v::Seq::new(prefix, rest, Vec::new(), form).into_value()
}

/// The rest of two keyed shapes joined: either side's when only one has
/// one, each half joined when both do.
fn join_key_rests<K: Kinds>(
    a: Option<&v::KeyRest<K>>,
    b: Option<&v::KeyRest<K>>,
    order: &dyn TypeOrder,
    trace: &mut dyn FnMut(&dyn Fn() -> Widening<K>),
) -> Option<v::KeyRest<K>> {
    match (a, b) {
        (Some(a), Some(b)) => Some(v::KeyRest {
            key: super::recursion::join_slots(&a.key, &b.key, order, trace),
            value: super::recursion::join_slots(&a.value, &b.value, order, trace),
        }),
        (a, b) => a.or(b).cloned(),
    }
}

/// Whether a rest takes numbered keys, and any others.
fn rest_takes<K: Kinds>(rest: &v::KeyRest<K>) -> (bool, bool) {
    let (mut taken, mut absent, mut open) = (Vec::new(), Absence::Proven, false);
    rest.key.term().collect_arms(&mut taken, &mut absent, &mut open);
    (taken.contains(&Value::Numeric), open || absent == Absence::MaybeUndef || taken.iter().any(|t| *t != Value::Numeric))
}

/// A map where a list is one, its keys that may be missing settled against
/// a rest that takes numbers, by the solver's rule (`Core::keys_beside_rest`
/// says why): a position goes into the rest, and any other key the rest
/// takes may hold what the rest does.
fn keys_beside_rest<K: Kinds>(
    keys: v::SharedKeys<K>,
    rest: Option<v::KeyRest<K>>,
    order: &dyn TypeOrder,
    trace: &mut dyn FnMut(&dyn Fn() -> Widening<K>),
) -> (v::SharedKeys<K>, Option<v::KeyRest<K>>) {
    use crate::solver::graph::{place_in_list, COMPUTED_SLOTS};
    let Some(mut rest) = rest.clone().filter(|_| order.holds(Subsumption::ListIntoMap)) else {
        return (keys, rest);
    };
    let (numbers, others) = rest_takes(&rest);
    if !numbers {
        return (keys, Some(rest));
    }
    let hoped = |v: &Option<v::Held<K>>| v.as_ref().is_some_and(|v| v.is_hoped());
    let loose = |k: &str, v: &Option<v::Held<K>>| place_in_list(k).is_some_and(|at| at >= COMPUTED_SLOTS as u64 || hoped(v));
    if !keys.iter().any(|(k, v)| hoped(v) || loose(k, v)) {
        return (keys, Some(rest));
    }
    let unknown = v::Held::raw(Value::Unknown);
    for (_, v) in keys.iter().filter(|(k, v)| loose(k, v)) {
        let v = v.as_ref().unwrap_or(&unknown).clone().hoped(false);
        rest.value = super::recursion::join_slots(&rest.value, &v, order, trace);
    }
    let kept = keys.iter().filter(|(k, v)| !loose(k, v)).map(|(k, v)| {
        let v = match v {
            Some(v) if others && v.is_hoped() => Some(super::recursion::join_slots(v, &rest.value, order, trace)),
            v => v.clone(),
        };
        (k.clone(), v)
    });
    (v::SharedKeys::in_order(kept.collect()), Some(rest))
}

/// One rewrite over a value: `pre` replaces a node without descending,
/// `post` a node whose parts are already rewritten; both answer values,
/// never a recursion. A shared list is rewritten once per rewrite however
/// many times the value holds it, and a part nothing changed keeps its
/// allocation, so a rewrite is linear in the DAG and leaves it one.
struct Rewrite<'f, K: Kinds> {
    order: &'f dyn TypeOrder,
    /// The nodes it can change, where they are of one mark: a part holding
    /// none is passed over whole.
    only: Option<NodeMark>,
    pre: &'f mut dyn FnMut(&Value<K>) -> Option<Value<K>>,
    post: &'f mut dyn FnMut(&Value<K>) -> Option<Value<K>>,
    /// By the shared list a node holds: each node met holding it (a node is
    /// more than its list, so the node is the key's second half) and what it
    /// rewrote to.
    done: crate::solver::HashMap<usize, Vec<(Value<K>, Option<Value<K>>)>>,
    /// Each recursion rewritten, by its defs: what each def is now.
    recursions: crate::solver::HashMap<usize, Option<Vec<Value<K>>>>,
}

impl<K: Kinds> v::Held<K> {
    fn rewrite_in(&self, rw: &mut Rewrite<K>) -> Option<v::Held<K>> {
        if rw.only.is_some_and(|m| !self.holds_mark(m)) {
            return None;
        }
        match self.term() {
            Value::Rec(r) => {
                let defs = r.defs();
                if !rw.recursions.contains_key(&defs.addr()) {
                    // Shapes the rewrite made alike are one shape, so the
                    // recursion is settled again.
                    let now = rewrite_all(defs, rw);
                    let now = now.map(|defs| super::recursion::recanon(&Shared::new(defs), r, rw.order));
                    rw.recursions.insert(defs.addr(), now);
                }
                let hoped = self.hoped;
                rw.recursions[&defs.addr()]
                    .as_ref()
                    .map(|now| v::Held::raw(now[r.root() as usize].clone()).hoped(hoped))
            }
            Value::RecVar(_) => None,
            // A slot proven present holds undef where its value turns out to
            // be missing, as the solver lays one (`PStep::Stored`).
            t => t.rewrite_in(rw).map(|t| match self.hoped {
                true => v::Held::new(t).hoped(true),
                false => v::Held::new(t.stored()),
            }),
        }
    }

    fn any_node_in(
        &self,
        f: &mut dyn FnMut(&Value<K>) -> bool,
        seen: &mut crate::solver::HashSet<usize>,
    ) -> bool {
        match self.term() {
            t @ Value::Rec(r) => {
                f(t) || (seen.insert(r.defs().addr()) && r.defs().iter().any(|d| d.any_node_in(f, seen)))
            }
            t => t.any_node_in(f, seen),
        }
    }

    fn holds_mark(&self, m: NodeMark) -> bool {
        match self.term() {
            t => t.holds_mark(m),
        }
    }
}

impl<K: Kinds> Value<K> {
    /// This value rewritten by `pre` and `post` (`Rewrite`), or `None`
    /// where neither changed anything.
    ///
    /// Arms the rewrite made alike, or made one a kind of another, are
    /// joined again under `order`: the order the value was made under, so
    /// a part put in later folds as one there from the start would have.
    pub fn rewrite(
        &self,
        order: &dyn TypeOrder,
        pre: &mut dyn FnMut(&Value<K>) -> Option<Value<K>>,
        post: &mut dyn FnMut(&Value<K>) -> Option<Value<K>>,
    ) -> Option<Value<K>> {
        self.rewrite_in(&mut Rewrite { order, only: None, pre, post, done: Default::default(), recursions: Default::default() })
    }

    /// `rewrite` where only a node of mark `m` starts a change: a value grown
    /// a part at a time is rewritten at the parts that hold one, and not
    /// walked whole at each.
    pub fn rewrite_marked(
        &self,
        m: NodeMark,
        order: &dyn TypeOrder,
        pre: &mut dyn FnMut(&Value<K>) -> Option<Value<K>>,
        post: &mut dyn FnMut(&Value<K>) -> Option<Value<K>>,
    ) -> Option<Value<K>> {
        self.rewrite_in(&mut Rewrite { order, only: Some(m), pre, post, done: Default::default(), recursions: Default::default() })
    }

    fn rewrite_in(&self, rw: &mut Rewrite<K>) -> Option<Value<K>> {
        with_stack_headroom(|| self.rewrite_node(rw))
    }

    fn rewrite_node(&self, rw: &mut Rewrite<K>) -> Option<Value<K>> {
        // A rewrite of one large value is where a single join can run on
        // without end: a spent query rewrites nothing further.
        if crate::util::query_budget::spent().is_some() {
            return None;
        }
        if rw.only.is_some_and(|m| !self.holds_mark(m)) {
            return None;
        }
        let out = self.rewrite_node_parts(rw);
        if out.is_some() {
            crate::util::query_budget::charge_bytes(REWRITTEN_NODE_BYTES);
        }
        out
    }

    fn rewrite_node_parts(&self, rw: &mut Rewrite<K>) -> Option<Value<K>> {
        use Value as T;
        if let Some(t) = (rw.pre)(self) {
            return Some(t);
        }
        let shared = match self {
            T::HashWithKeys { keys, .. } if keys.nests() => Some(keys.addr()),
            T::Sequence(seq) if seq.slots().nests() => Some(seq.slots().addr()),
            _ => None,
        };
        if let Some(done) = shared.and_then(|k| rw.done.get(&k)).and_then(|met| met.iter().find(|(node, _)| node == self)) {
            return done.1.clone();
        }
        let parts: Option<Value<K>> = match self {
            T::HashWithKeys { keys, rest, form } => {
                let only = rw.only;
                // A slot rewritten to a value nothing names is a key nothing
                // types, spelled the one way (`SharedKeys::in_order`).
                let new = keys.mapped_in(&|n| only.is_none_or(|m| n.holds_mark_below(m)), &mut |(k, v)| {
                    v.as_ref().and_then(|s| s.rewrite_in(rw)).map(|n| (k.clone(), (!untyped(&n)).then_some(n)))
                });
                let new_rest = rest.as_ref().map(|r| (r.key.rewrite_in(rw), r.value.rewrite_in(rw)));
                let rest_changed = new_rest.as_ref().is_some_and(|(k, v)| k.is_some() || v.is_some());
                (rest_changed || new.is_some()).then(|| T::HashWithKeys {
                    keys: new.unwrap_or_else(|| keys.clone()),
                    rest: rest.as_ref().zip(new_rest).map(|(r, (k, v))| v::KeyRest {
                        key: k.unwrap_or_else(|| r.key.clone()),
                        value: v.unwrap_or_else(|| r.value.clone()),
                    }),
                    form: *form,
                })
            }
            T::Sequence(seq) => {
                let elems = seq.slots();
                let new: Vec<Option<v::Held<K>>> = elems.iter().map(|s| s.rewrite_in(rw)).collect();
                new.iter().any(Option::is_some).then(|| {
                    seq.with_slots(elems.iter().zip(new).map(|(s, n)| n.unwrap_or_else(|| s.clone())).collect())
                })
            }
            T::Parametric(v::ParametricType::Instance { base, args }) => {
                rewrite_all(args, rw).map(|args| T::Parametric(v::ParametricType::Instance { base: base.clone(), args }))
            }
            // Two arms the rewrite made alike are one arm.
            T::Union(arms) => rewrite_all(arms, rw).map(|arms| match arms.iter().any(refers_back) {
                true => gathered_arms(arms),
                false => join_all(&arms, rw.order).unwrap_or(Value::Unknown),
            }),
            // A wrapper over what the rewrite made a wrapped value is one
            // wrapper, spelled as the join spells it (`Open(Open(T))` is
            // `Open(T)`), as a union's alike arms are one arm.
            T::Optional(t) => t.rewrite_in(rw).map(|t| match refers_back(&t) {
                true => T::Optional(Box::new(t)),
                false => join(&t, &T::Undef, rw.order),
            }),
            T::Open(t) => t.rewrite_in(rw).map(|t| match refers_back(&t) {
                true => T::Open(Box::new(t)),
                false => join(&t, &T::Unknown, rw.order),
            }),
            // Absence is a fact beside the value (`hoped`): a held value the
            // rewrite found untyped is still a part that may be missing.
            T::Hopefully(t) => t.rewrite_in(rw).map(Value::hoped),
            T::TypeConstraintOf(Some(t)) => t
                .rewrite_in(rw)
                .map(|t| T::TypeConstraintOf(Some(Box::new(t)))),
            T::Branded { base, marks } => base.rewrite_in(rw).map(|base| T::Branded {
                base: Box::new(base),
                marks: marks.clone(),
            }),
            T::Pending {
                pass,
                so_far: Some(t),
                part,
            } => t.rewrite_in(rw).map(|t| T::Pending {
                pass: *pass,
                so_far: Some(Box::new(t)),
                part: part.clone(),
            }),
            T::ClassName(_)
            | T::FirstParam { .. }
            | T::HashRef
            | T::ArrayRef
            | T::CodeRef { .. }
            | T::Regexp
            | T::Numeric
            | T::String
            | T::Parametric(v::ParametricType::ResultSet { .. })
            | T::Parametric(v::ParametricType::Row { .. })
            | T::TypeConstraintOf(None)
            | T::Undef
            | T::Bool
            | T::Unknown
            | T::RefTagOf { .. }
            | T::Never
            | T::Rec(_)
            | T::RecVar(_)
            // A term names no pass (none is laid over a pending binder), so
            // nothing settles inside it.
            | T::Lazy(_)
            | T::Pending { so_far: None, .. } => None,
        };
        let out = match (rw.post)(parts.as_ref().unwrap_or(self)) {
            Some(t) => Some(t),
            None => parts,
        };
        if let Some(k) = shared {
            // The memo holds an entry per node met, which a rewrite nested in
            // a `post` (a widening's merged lists) keeps alive under the one
            // that called it: charged as it is kept, or a deep one outgrows
            // the query's bytes uncounted.
            crate::util::query_budget::charge_bytes(rewrite_memo_entry_bytes::<K>());
            // Most lists are met as one node: a list that grew by the default
            // step would hold room for four.
            rw.done.entry(k).or_insert_with(|| Vec::with_capacity(1)).push((self.clone(), out.clone()));
        }
        out
    }

    /// `f` over every node of this value, a shared list's once however
    /// many times the value holds it; stops at the first `true`, which it
    /// returns.
    pub fn any_node(&self, f: &mut dyn FnMut(&Value<K>) -> bool) -> bool {
        self.any_node_in(f, &mut Default::default())
    }

    /// `any_node` past the shared lists `seen` already names: a list met
    /// there is passed over, and every list met here is added to it.
    pub(crate) fn any_node_beyond(
        &self,
        seen: &mut crate::solver::HashSet<usize>,
        f: &mut dyn FnMut(&Value<K>) -> bool,
    ) -> bool {
        self.any_node_in(f, seen)
    }

    /// Whether any node of this value is of mark `m` (`any_node_marked` with
    /// that test), each shared list below answered by what it remembers and
    /// never walked again: a value `n` deep whose every level is asked
    /// costs `n`.
    pub(crate) fn holds_mark(&self, m: NodeMark) -> bool {
        use Value as T;
        if self.is_mark(m) {
            return true;
        }
        with_stack_headroom(|| match self {
            T::HashWithKeys { keys, rest, .. } => {
                rest.as_ref().is_some_and(|r| r.key.holds_mark(m) || r.value.holds_mark(m)) || keys.holds_mark(m)
            }
            T::Sequence(seq) => seq.slots().holds_mark(m),
            T::Parametric(v::ParametricType::Instance { args, .. }) => args.iter().any(|t| t.holds_mark(m)),
            T::Union(arms) => arms.iter().any(|t| t.holds_mark(m)),
            T::Optional(t) | T::Open(t) | T::Hopefully(t) | T::TypeConstraintOf(Some(t)) | T::Pending { so_far: Some(t), .. } => t.holds_mark(m),
            T::Branded { base, .. } => base.holds_mark(m),
            // A reference back is the recursion's own; a hold in one is there
            // for whoever reads it (a slot's lazy right side answers later,
            // and may answer a name).
            T::Rec(r) if !matches!(m, NodeMark::Back) => r.defs().holds_mark(m),
            _ => false,
        })
    }

    fn is_mark(&self, m: NodeMark) -> bool {
        match m {
            NodeMark::Pass => matches!(self, Value::Pending { .. }),
            NodeMark::Invocant => matches!(self, Value::FirstParam { .. }),
            NodeMark::Nests => self.holds_shared(),
            NodeMark::Lazy => matches!(self, Value::Lazy(_)),
            NodeMark::Never => self.is_never(),
            NodeMark::Back => matches!(self, Value::RecVar(_)),
            NodeMark::Wide => super::focus::is_wide(self),
            NodeMark::PassPart => matches!(self, Value::Pending { so_far, part, .. } if so_far.is_some() || !part.is_empty()),
            NodeMark::Sure | NodeMark::Loops => unreachable!("asked of a container's own parts alone"),
        }
    }

    /// Does any part of this value hold a lazy right side? No answer that
    /// leaves the registry does.
    pub fn holds_lazy(&self) -> bool {
        self.holds_mark(NodeMark::Lazy)
    }

    /// Nodes this value holds, a shared list counted once.
    pub fn held_nodes(&self) -> usize {
        super::lower::held_size(self)
    }

    fn any_node_in(
        &self,
        f: &mut dyn FnMut(&Value<K>) -> bool,
        seen: &mut crate::solver::HashSet<usize>,
    ) -> bool {
        use Value as T;
        if f(self) {
            return true;
        }
        with_stack_headroom(|| match self {
            T::HashWithKeys { keys, rest, .. } => {
                rest.as_ref().is_some_and(|r| r.key.any_node_in(f, seen) || r.value.any_node_in(f, seen))
                    || keys.any_unseen(seen, &mut |(_, v), seen| v.as_ref().is_some_and(|s| s.any_node_in(f, seen)))
            }
            T::Sequence(seq) => {
                let elems = seq.slots();
                (!elems.nests() || seen.insert(elems.addr())) && elems.iter().any(|s| s.any_node_in(f, seen))
            }
            T::Parametric(v::ParametricType::Instance { args, .. }) => args.iter().any(|t| t.any_node_in(f, seen)),
            T::Union(arms) => arms.iter().any(|t| t.any_node_in(f, seen)),
            T::Optional(t)
            | T::Open(t)
            | T::Hopefully(t)
            | T::TypeConstraintOf(Some(t))
            | T::Pending {
                so_far: Some(t), ..
            } => t.any_node_in(f, seen),
            T::Branded { base, .. } => base.any_node_in(f, seen),
            _ => false,
        })
    }
}

/// The bytes a rewrite charges the query for each node it builds anew.
const REWRITTEN_NODE_BYTES: u64 = 64;
/// The bytes a rewrite's memo keeps per node it remembers: the node, what
/// it rewrote to, and the list's slot in the map.
const fn rewrite_memo_entry_bytes<K: Kinds>() -> u64 {
    (std::mem::size_of::<(Value<K>, Option<Value<K>>)>() + std::mem::size_of::<(usize, Vec<(Value<K>, Option<Value<K>>)>)>()) as u64
}

/// Whether `t`, a part of a recursion's def, holds a reference back to the
/// recursion, free there: only the recursion's graph can join such a value,
/// so a rewrite gathers its arms as they are and the defs are settled again
/// whole (`recanon`). Read off the value, never told by who rewrites it: a
/// rewrite's own `pre` may rewrite a part again, and stands in no recursion
/// it knows of.
fn refers_back<K: Kinds>(t: &Value<K>) -> bool {
    t.holds_mark(NodeMark::Back)
}

/// Arms gathered into one union without joining them: nested unions
/// flattened, equal arms once. Only for a recursion's def, whose arms
/// `recanon` joins (`Graph::gathered`).
fn gathered_arms<K: Kinds>(arms: Vec<Value<K>>) -> Value<K> {
    let mut out: Vec<Value<K>> = Vec::new();
    for a in arms {
        match a {
            Value::Union(inner) => out.extend(inner.0),
            a => out.push(a),
        }
    }
    out.sort();
    out.dedup();
    match out.len() {
        0 => Value::Unknown,
        1 => out.pop().expect("one arm"),
        _ => Value::union_of(out),
    }
}

fn rewrite_all<K: Kinds>(ts: &[Value<K>], rw: &mut Rewrite<K>) -> Option<Vec<Value<K>>> {
    let new: Vec<Option<Value<K>>> = ts.iter().map(|t| t.rewrite_in(rw)).collect();
    new.iter().any(Option::is_some).then(|| ts.iter().zip(new).map(|(t, n)| n.unwrap_or_else(|| t.clone())).collect())
}

/// `join` over every type in `types`, as one join ([`as_one_join`]): the
/// same answer in whatever order they stand. `None` for an empty list.
pub fn join_all<K: Kinds>(types: &[Value<K>], order: &dyn TypeOrder) -> Option<Value<K>> {
    join_all_traced_by(types, order, &mut |_| {})
}

/// [`join_all`], with every widening step it took.
pub fn join_all_traced<K: Kinds>(types: &[Value<K>], order: &dyn TypeOrder) -> Option<(Value<K>, Vec<Widening<K>>)> {
    if types.len() > 1 && !IN_STORE.with(|g| g.get()) {
        if let Some(traced) = super::store::join_traced(&types.iter().collect::<Vec<_>>(), order) {
            return Some(traced);
        }
    }
    let mut steps = Vec::new();
    let t = join_all_traced_by(types, order, &mut |w| steps.push(w()))?;
    Some((t, steps))
}

pub(super) fn join_all_traced_by<K: Kinds>(
    types: &[Value<K>],
    order: &dyn TypeOrder,
    trace: &mut dyn FnMut(&dyn Fn() -> Widening<K>),
) -> Option<Value<K>> {
    let (first, rest) = types.split_first()?;
    if rest.is_empty() {
        return Some(joined_alone(first, order));
    }
    if let Some(v) = in_store(&types.iter().collect::<Vec<_>>(), order) {
        return Some(v);
    }
    Some(as_one_join(order, trace, |trace| rest.iter().fold(first.clone(), |acc, t| join_exact(&acc, t, order, trace))))
}

/// `join` over `types` for a join that reads the answer as one of its own
/// arms ([`join_with_part`]): never widened, since the cap is the asking
/// join's to take, once, over all it joins. Cut here, the part would read
/// `Unknown` there, and the few arms beside it would be all the answer
/// names. `None` for an empty list.
pub fn join_part<K: Kinds>(types: &[Value<K>], order: &dyn TypeOrder) -> Option<Value<K>> {
    let _exact = Exact::enter();
    let joined = gathered_join(types, widest_part(types), order, &mut |_| {})?;
    super::store::charge(&types.iter().collect::<Vec<_>>(), Some(&joined));
    Some(joined)
}

/// [`join_all`] where some of `types` may be parts ([`join_part`]) answered
/// under the same `order`. A part past the cap holds one arm for each value
/// its run stores, and every body that shares it asks this, so its arms are
/// taken as they stand: weighing them against each other is what the part
/// did, once.
pub fn join_with_part<K: Kinds>(types: &[Value<K>], order: &dyn TypeOrder) -> Option<Value<K>> {
    if !types.iter().any(|t| over_cap(union_arms(t))) {
        return match types {
            [one] => Some(spelled(one.clone(), order)),
            types => join_all(types, order),
        };
    }
    let joined = as_one_join(order, &mut |_| {}, |trace| gathered_join(types, widest_part(types), order, trace).expect("a part"));
    super::store::charge(&types.iter().collect::<Vec<_>>(), None);
    Some(spelled(joined, order))
}

/// `t` as the store spells it. The store prints a union's arms in an order
/// of its own, so an answer it did not make goes through it to equal the
/// same answer from every other join.
fn spelled<K: Kinds>(t: Value<K>, order: &dyn TypeOrder) -> Value<K> {
    in_store(&[&t], order).unwrap_or(t)
}

/// The arms of a union, whatever it says of its presence; none for any
/// other value.
fn union_arms<K: Kinds>(t: &Value<K>) -> &[Value<K>] {
    match t {
        Value::Union(arms) => &arms.0,
        Value::Open(t) | Value::Optional(t) | Value::Hopefully(t) => union_arms(t),
        _ => &[],
    }
}

/// Which of `types` is the widest part of more kinds than the cap: only a
/// join never widened answers one.
fn widest_part<K: Kinds>(types: &[Value<K>]) -> Option<usize> {
    let arms = |i: &usize| union_arms(&types[*i]);
    (0..types.len()).filter(|i| width(arms(i)) > UNION_WIDTH_CAP).max_by_key(|i| arms(i).len())
}

/// [`join_exact`] over all of `types` at once, `settled` as [`arms_joined`]
/// reads it: one pass over their arms, where a fold weighs what it has
/// joined so far again at every step.
fn gathered_join<K: Kinds>(
    types: &[Value<K>],
    settled: Option<usize>,
    order: &dyn TypeOrder,
    trace: &mut dyn FnMut(&dyn Fn() -> Widening<K>),
) -> Option<Value<K>> {
    if types.is_empty() {
        return None;
    }
    let split: Vec<(bool, &Value<K>)> = types.iter().map(|t| if t.holds_never_part() { (false, &Value::Never) } else { t.split_absence() }).collect();
    let settled = settled.map(|i| split[..i].iter().filter(|(_, t)| !t.is_never()).count());
    let live: Vec<&Value<K>> = split.iter().map(|(_, t)| *t).filter(|t| !t.is_never()).collect();
    let joined = match live.is_empty() {
        true => Value::Never,
        false => arms_joined(&live, settled, order, trace),
    };
    Some(if split.iter().any(|(hoped, _)| *hoped) { Value::hoped(joined) } else { joined })
}

/// Join return/branch arms where some arm may be `undef` (a bare
/// `return;`, `return undef`, or an `undef` branch): the value arms'
/// [`join_all`], joined with `Undef` when an undef arm exists —
/// `{Foo, undef} → Optional<Foo>`, `{Foo, Bar, undef} → Optional<Bar|Foo>`.
/// Only-undef arms stay `None` (no useful value type). See
/// `docs/adr/optional-types.md`.
pub fn join_return_arms<K: Kinds>(
    value_types: &[Value<K>],
    has_undef_arm: bool,
    order: &dyn TypeOrder,
) -> Option<Value<K>> {
    let base = join_all(value_types, order)?;
    // Arms that all leave beside an undef arm: only undef comes back.
    if base.is_never() && has_undef_arm {
        return None;
    }
    Some(if has_undef_arm { join(&base, &Value::Undef, order) } else { base })
}


impl<K: Kinds> From<Vec<Value<K>>> for Shared<v::Held<K>> {
    fn from(v: Vec<Value<K>>) -> Self {
        v.into_iter().collect()
    }
}

impl<K: Kinds> FromIterator<Value<K>> for Shared<v::Held<K>> {
    fn from_iter<I: IntoIterator<Item = Value<K>>>(i: I) -> Self {
        Shared::new(i.into_iter().map(v::Held::new).collect())
    }
}

/// Tests read a slot as it is written, a recursion unopened.
#[cfg(test)]
impl<K: Kinds> std::ops::Deref for v::Held<K> {
    type Target = Value<K>;
    fn deref(&self) -> &Value<K> {
        &self.term
    }
}

#[cfg(test)]
impl<K: Kinds> PartialEq<Value<K>> for v::Held<K> {
    fn eq(&self, other: &Value<K>) -> bool {
        *self.open() == *other
    }
}

#[cfg(test)]
#[path = "arms_tests.rs"]
mod arms_tests;
