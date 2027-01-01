//! The lattice's join and the canonical forms it keeps: the one total join
//! every fold reads (`docs/adr/union-types.md`), the widening past
//! [`UNION_WIDTH_CAP`], the rewrite every walk over a value shares, and the
//! constructors that keep a slot, a list and a recursion canonical.

use super::*;
use crate::solver::order::{TypeOrder, Unordered};
use crate::solver::shared::{HoldsMark, HoldsShared, Met, NodeMark, Shared};
use crate::solver::value as v;
use crate::util::stack::with_stack_headroom;

/// What [`Value::holds_never_part`] found of each shared list it walked, by
/// the list and the layout it was read through.
type NeverParts = crate::solver::HashMap<(usize, u32), bool>;

/// Where a list ends early: its first slot that may be missing and holds
/// nothing (`Seq::new`).
fn absent_at<K: Kinds>(slots: &[v::Held<K>]) -> Option<usize> {
    slots.iter().position(|h| h.is_hoped() && h.term().is_never())
}

impl<K: Kinds> v::Seq<K> {
    /// Whether this is a reference to a list of any length of values
    /// nothing names, which may be blessed: what `ArrayRef` spells. A slot only hoped for is not
    /// one: the mark is something known of it, and `ArrayRef` has no place
    /// to keep it.
    fn is_any_array(&self) -> bool {
        self.form == ListForm::Ref && !self.made && self.rest == 1 && self.slots.len() == 1 && untyped(&self.slots[0])
    }

    /// This list as a value, in its one spelling: a reference to a list of
    /// anything is `ArrayRef`, whoever builds it.
    pub fn into_value(self) -> Value<K> {
        match self.is_any_array() {
            true => Value::ArrayRef,
            false => Value::Sequence(self),
        }
    }

    /// An exact tuple of `slots` the code made.
    pub fn tuple(slots: v::SharedSeq<K>, form: ListForm) -> v::Seq<K> {
        match absent_at(&slots) {
            Some(i) => v::Seq { slots: v::SharedSeq::new(slots[..i].to_vec()), rest: 0, form, made: true },
            None => v::Seq { slots, rest: 0, form, made: true },
        }
    }

    /// A prefix and a rest group (empty for none).
    ///
    /// A slot that may be missing and holds nothing is missing, and a list
    /// is contiguous, so the list ends there: in the prefix, it and every
    /// slot after it go; in the rest group, no lap is whole, so the list is
    /// the prefix and at most the group's slots before it (each maybe
    /// missing).
    pub fn new(mut prefix: Vec<v::Held<K>>, rest: Vec<v::Held<K>>, form: ListForm, made: bool) -> v::Seq<K> {
        if let Some(i) = absent_at(&prefix) {
            prefix.truncate(i);
            return v::Seq { slots: v::SharedSeq::new(prefix), rest: 0, form, made };
        }
        if let Some(j) = absent_at(&rest) {
            let lap = rest.into_iter().take(j).map(|h| h.hoped(true));
            // hoped for, a slot of the lap that holds nothing is missing too
            return v::Seq::new(prefix.into_iter().chain(lap).collect(), Vec::new(), form, made);
        }
        let r = rest.len() as u32;
        prefix.extend(rest);
        v::Seq { slots: v::SharedSeq::new(prefix), rest: r, form, made }
    }

    /// `slots` laid out as a prefix and a group of `rest` slots: for a walker
    /// that made the slots of a layout it knows (an escape's opening, kept
    /// once per allocation).
    pub fn laid_out(slots: v::SharedSeq<K>, rest: u32, form: ListForm, made: bool) -> v::Seq<K> {
        debug_assert!(rest as usize <= slots.len());
        if absent_at(&slots).is_some() {
            let (prefix, group) = slots.split_at(slots.len() - rest as usize);
            return v::Seq::new(prefix.to_vec(), group.to_vec(), form, made);
        }
        v::Seq { slots, rest, form, made }
    }

    /// The value this sequence's rest group over other slots is, in the same
    /// order. The group is counted from the end, so what more or less there is
    /// stands in the prefix.
    pub fn with_slots(&self, slots: v::SharedSeq<K>) -> Value<K> {
        v::Seq::laid_out(slots, self.rest, self.form, self.made).into_value()
    }

    /// Every slot: prefix, then rest group.
    pub fn slots(&self) -> &v::SharedSeq<K> {
        &self.slots
    }

    pub fn slots_mut(&mut self) -> &mut v::SharedSeq<K> {
        &mut self.slots
    }

    pub fn prefix(&self) -> &[v::Held<K>] {
        &self.slots[..self.slots.len() - self.rest as usize]
    }

    /// The group the rest repeats; empty when the length is exact.
    pub fn rest(&self) -> &[v::Held<K>] {
        &self.slots[self.slots.len() - self.rest as usize..]
    }

    /// No rest group: the length is the slot count.
    pub fn is_exact(&self) -> bool {
        self.rest == 0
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
            Value::Open(known, by) if matches!(*known, Value::Hopefully(_)) => {
                let Value::Hopefully(inner) = *known else {
                    unreachable!("matched above")
                };
                super::recursion::fold(Value::Open(inner, by)).hoped(true)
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
            *v = v.take().and_then(typed_part);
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
            T::CodeRef { return_edge: Some(v::Returns::Stated(sig)) } => sig.parts.iter().for_each(|t| t.name_passes(out)),
            T::Union(arms) => arms.iter().for_each(|t| t.name_passes(out)),
            T::AllOf(facts) => facts.iter().for_each(|t| t.name_passes(out)),
            T::Pending { pass } => {
                if !out.contains(pass) {
                    out.push(*pass);
                }
            }
            T::Optional(t) | T::Open(t, _) | T::Hopefully(t) | T::TypeConstraintOf(Some(t)) => t.name_passes(out),
            T::Branded { base, .. } => base.name_passes(out),
            T::Object { on, inside } => {
                on.name_passes(out);
                inside.name_passes(out);
            }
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


impl<K: Kinds> v::ParametricType<K> {
    /// Class to consult for method dispatch on this value.
    /// `$rs->all` resolves against `class_name()`'s answer.
    pub fn class_name(&self) -> Option<&str> {
        match self {
            v::ParametricType::Instance { base, .. } => Some(base.as_str()),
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
                None => Value::ClassName(spelling.into()),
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
            if let Some(a) = params.iter().position(|p| *p == n.class).and_then(|i| args.get(i)) {
                return a.clone();
            }
            ty.clone()
        }
        Value::Parametric(p) => match p {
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
    ) = (pattern, concrete);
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
        Value::ClassName(ObjectOf { class: p, .. }) => {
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
                let Value::ClassName(ObjectOf { class: cs, .. }) = concrete else { return None };
                let mid = cs.strip_prefix(prefix)?.strip_suffix(suffix)?;
                if mid.is_empty() {
                    return None;
                }
                *score += 1; // the literal structure around the hole
                return bind(i, Value::ClassName(mid.into()), bound);
            }
            // Pure literal: spellings must agree.
            let Value::ClassName(ObjectOf { class: cs, .. }) = concrete else { return None };
            (cs == p).then(|| *score += 1)
        }
        Value::Parametric(pp) => {
            // Recurse with the SAME binding table: an inner pattern
            // (`vector<T>`) shares the spec's params.
            let Value::Parametric(cp) = concrete else { return None };
            let (
                v::ParametricType::Instance { base: pb, args: pa },
                v::ParametricType::Instance { base: cb, args: ca },
            ) = (pp, cp);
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

/// The lengths a test of a list's length lets through (`@_ == 1`,
/// `unless (@rest > 2)`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub enum Lengths {
    AtMost(u32),
    AtLeast(u32),
    Exactly(u32),
    Except(u32),
}

impl Lengths {
    /// The length it compares with.
    pub fn bound(self) -> u32 {
        match self {
            Lengths::AtMost(n) | Lengths::AtLeast(n) | Lengths::Exactly(n) | Lengths::Except(n) => n,
        }
    }

    /// Whether every list of `least` values or more passes.
    pub fn admits_from(self, least: u32) -> bool {
        match self {
            Lengths::AtMost(_) | Lengths::Exactly(_) => false,
            Lengths::AtLeast(n) => least >= n,
            Lengths::Except(n) => least > n,
        }
    }

    /// How many values known to stand there are all a test can tell from.
    pub fn told_by(self) -> usize {
        match self {
            Lengths::AtLeast(n) => n as usize,
            Lengths::AtMost(n) | Lengths::Exactly(n) | Lengths::Except(n) => n as usize + 1,
        }
    }

    /// Whether a list of `fixed` values passes, or, where `open`, one of
    /// that many or more.
    pub fn may_admit(self, fixed: u32, open: bool) -> bool {
        match self {
            Lengths::AtMost(n) => fixed <= n,
            Lengths::AtLeast(n) => open || fixed >= n,
            Lengths::Exactly(n) => fixed == n || open && fixed < n,
            Lengths::Except(n) => open || fixed != n,
        }
    }
}

/// The most texts one test names. Each operator of a chain (`$m eq 'a' ||
/// $m eq 'b' || …`) names those of the chain before it, so without an end N
/// operators would name N²/2; past it each states its own side alone.
const MOST_TEXTS: usize = 16;

/// The texts a test of a string lets through: those of `said`, or, `others`,
/// every one but those.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct Texts {
    said: Vec<String>,
    others: bool,
}

impl Texts {
    /// `text` alone where the test holds, else every other one.
    pub fn compared(text: impl Into<String>, equal: bool) -> Texts {
        Texts { said: vec![text.into()], others: !equal }
    }

    pub fn admits(&self, text: &str) -> bool {
        self.said.iter().any(|s| s == text) != self.others
    }

    /// Each text let through, where the test names them all.
    pub fn named(&self) -> Option<&[String]> {
        (!self.others).then_some(self.said.as_slice())
    }

    /// What the test lets through where it comes out the other way.
    pub fn refused(self) -> Texts {
        Texts { others: !self.others, ..self }
    }

    /// Whether some class's name may be let through.
    pub fn admits_a_class(&self) -> bool {
        self.others || self.said.iter().any(|s| !s.is_empty() && !RefTagFn::is_reftype(s))
    }

    /// Those either lets through; `None` where that is every text, which says
    /// nothing, or more than `MOST_TEXTS` to name.
    pub fn or(self, other: Texts) -> Option<Texts> {
        let kept = |of: Vec<String>, keep: &dyn Fn(&str) -> bool| of.into_iter().filter(|s| keep(s)).collect::<Vec<_>>();
        let either = match (self.others, other.others) {
            (false, false) => {
                let more = kept(other.said, &|s| !self.said.iter().any(|x| x == s));
                Texts { said: self.said.into_iter().chain(more).collect(), others: false }
            }
            (true, _) => Texts { said: kept(self.said, &|s| !other.admits(s)), others: true },
            (false, true) => Texts { said: kept(other.said, &|s| !self.admits(s)), others: true },
        };
        (either.said.len() <= MOST_TEXTS && !(either.others && either.said.is_empty())).then_some(either)
    }

    /// Those both let through; `None` where that is none, or more than
    /// `MOST_TEXTS` to name.
    pub fn and(self, other: Texts) -> Option<Texts> {
        self.refused().or(other.refused()).map(Texts::refused)
    }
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
            ClassName(c) => Some(ClassName(c.named(|c| f(c)))),
            FirstParam { package } => Some(FirstParam { package: f(package) }),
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
                ClassName(c) => f(&c.class),
                FirstParam { package } => f(package),
                Parametric(v::ParametricType::Instance { base, .. }) => f(base),
                RefTagOf { names: Some(c), .. } => c.class_name().into_iter().for_each(&mut *f),
                _ => {}
            }
            false
        });
    }

    /// An object of `on` that holds `inside`, in its one spelling: an object
    /// nothing is known of inside is its class alone, one blessed out of
    /// another object holds what that one held, and one that may be of several
    /// classes is one of each.
    pub fn object_with(on: Value<K>, inside: v::Held<K>) -> Value<K> {
        let inside = match inside.term() {
            Value::Object { inside: held, .. } => held.clone(),
            _ => inside.hoped(false),
        };
        if untyped(&inside) || inside.term().is_never() {
            return on;
        }
        match on {
            Value::Branded { base, marks } => Value::branded(Value::object_with(*base, inside), marks),
            Value::Union(arms) => {
                let each: Vec<Value<K>> = arms.0.into_iter().map(|on| Value::object_with(on, inside.clone())).collect();
                join_all(&each, &Unordered).unwrap_or(Value::Unknown)
            }
            Value::Open(on, by) => Value::Open(Box::new(Value::object_with(*on, inside)), by),
            Value::Optional(on) => Value::Optional(Box::new(Value::object_with(*on, inside))),
            Value::Hopefully(on) => Value::Hopefully(Box::new(Value::object_with(*on, inside))),
            Value::Object { on, .. } => Value::Object { on, inside },
            on if on.class_name().is_some() => Value::Object { on: Box::new(on), inside },
            on => on,
        }
    }

    /// The object without what it holds: its class; the value itself for any
    /// other.
    pub fn bare(&self) -> &Value<K> {
        match self {
            Value::Object { on, .. } => on,
            t => t,
        }
    }

    /// `bare`, of a value given up.
    pub fn into_bare(self) -> Value<K> {
        match self {
            Value::Object { on, .. } => *on,
            Value::Branded { base, marks } if base.inside().is_some() => Value::Branded { base: Box::new(base.into_bare()), marks },
            t => t,
        }
    }

    /// What the object holds, where anything is known of it.
    pub fn inside(&self) -> Option<&v::Held<K>> {
        match self {
            Value::Object { inside, .. } => Some(inside),
            Value::Branded { base, .. } => base.inside(),
            _ => None,
        }
    }

    /// The value with each object it holds its class alone: for a reader that
    /// asks what class a value is of, to which `Foo` holding one thing and
    /// `Foo` holding another are one.
    pub fn classes_alone(self, order: &dyn TypeOrder) -> Value<K> {
        self.rewrite(order, &mut |_| None, &mut |t| matches!(t, Value::Object { .. }).then(|| t.bare().clone())).unwrap_or(self)
    }

    /// The class the value is an object of, with whether it is one of that
    /// class exactly. An invocant and a parametric value may be of a child.
    pub fn object_of(&self) -> Option<ObjectOf> {
        match self {
            Value::ClassName(of) => Some(of.clone()),
            Value::Branded { base, .. } => base.object_of(),
            Value::Object { on, .. } => on.object_of(),
            Value::Hopefully(inner) => inner.object_of(),
            t => t.class_name().map(ObjectOf::or_below),
        }
    }

    /// The value as the class a constructor was called on, put beside an
    /// answer nothing types the rest of (`ObjectOf::supposed`).
    pub fn supposed(&self, order: &dyn TypeOrder) -> Value<K> {
        let mark = |t: &Value<K>| match t {
            Value::ClassName(of) => Some(Value::ClassName(ObjectOf { supposed: true, ..of.clone() })),
            _ => None,
        };
        self.rewrite(order, &mut |t| mark(t), &mut |_| None).unwrap_or_else(|| self.clone())
    }

    /// Whether every method a call on the plain object `other` may run is one
    /// a call on this may run too: an object of this one's class or any below
    /// it, beside one of a class it stands above, or of its class exactly
    /// (Lean: `drop_same`). A value that says more than its class answers by
    /// that too, and stands for none.
    pub fn stands_for(&self, other: &Value<K>, order: &dyn TypeOrder) -> bool {
        let (Value::ClassName(ObjectOf { class: up, exact: false, .. }) | Value::FirstParam { package: up }, Value::ClassName(of)) = (self, other) else {
            return false;
        };
        match *up == of.class {
            true => of.exact,
            false => order.ancestry(&of.class).isa(up),
        }
    }

    /// The value with each class it names that another it names stands for
    /// left out, for whoever reads the answer: `exactly Kid` beside `Lib or a
    /// child` says nothing more, and neither does the string `ref $x` beside
    /// `$x`'s own class. Every call asks the same classes of it (Lean:
    /// `drop_same`). A join keeps them all: what is left out depends on the
    /// asker's class order, and a stored value must not. What the value holds
    /// is read as the value is: which entries a part met turns on the order
    /// its calls were asked in, and only the ones left say anything.
    pub fn uncovered(self, order: &dyn TypeOrder) -> Value<K> {
        self.all_of_told(order).without_arms(order, &|arms| {
            // A class put in only as supposed covers none the code states, and
            // is covered by the same class stated alone: beside a stated
            // `Lib or a child` a supposed `Kid` is what tells a reader that
            // the answer may be one (Lean `CalledOn.lean`: `warn_drop_wrong`).
            let wide_beside = |supposed: bool| -> Vec<&str> {
                arms.iter()
                    .filter_map(|a| match a {
                        Value::ClassName(of) if !of.exact && of.supposed == supposed => Some(of.class.as_str()),
                        Value::FirstParam { package } if !supposed => Some(package.as_str()),
                        _ => None,
                    })
                    .collect()
            };
            let (stated, supposed) = (wide_beside(false), wide_beside(true));
            let named = |a: &Value<K>| match a {
                Value::ClassName(of) => Some(of.clone()),
                Value::RefTagOf { names: Some(c), .. } => c.object_of(),
                _ => None,
            };
            let held = |of: &ObjectOf| arms.iter().any(|b| b.object_of().as_ref() == Some(of));
            // An arm that is several classes at once is one of each: a wide
            // class above any of them covers it, and it covers a class below
            // all of them.
            let under = |facts: &Value<K>, up: &Value<K>| {
                let (facts, ups) = (facts.facts(), up.facts());
                let told: Vec<_> = facts.iter().filter_map(Value::class_name).map(|c| order.ancestry(c)).collect();
                ups.iter().all(|up| up.object_of().is_some_and(|of| !of.exact && told.iter().any(|t| t.isa(&of.class))))
            };
            let both = |a: &Value<K>| matches!(a, Value::AllOf(_));
            arms.iter()
                .map(|a| {
                    if arms.iter().any(|up| (both(a) || both(up)) && under(a, up) && !under(up, a)) {
                        return true;
                    }
                    let Some(of) = named(a) else { return false };
                    if a.is_string() && held(&of) {
                        return true;
                    }
                    let wide = if of.supposed { &supposed } else { &stated };
                    if of.supposed && (held(&ObjectOf { supposed: false, ..of.clone() }) || stated.contains(&&*of.class)) {
                        return true;
                    }
                    let own = |up: &&str| **up == *of.class;
                    if wide.iter().any(own) && (of.exact || a.is_string()) {
                        return true;
                    }
                    !wide.iter().all(own) && {
                        let told = order.ancestry(&of.class);
                        wide.iter().any(|up| told.isa(up) && !order.ancestry(up).isa(&of.class))
                    }
                })
                .collect()
        })
    }

    /// The answer for a reader outside the solve: each invocant an object of
    /// its class, and each class once ([`Self::uncovered`]).
    pub fn for_reader(self, order: &dyn TypeOrder) -> Value<K> {
        self.name_invocants(order).uncovered(order)
    }

    /// [`Self::uncovered`], and of the classes left only those none of the
    /// others stands above: what a person is shown (`Kid|Lib` reads `Lib`).
    pub fn topmost(self, order: &dyn TypeOrder) -> Value<K> {
        self.uncovered(order).without_arms(order, &|arms| {
            let plain = |a: &Value<K>| match a {
                Value::ClassName(of) => Some(order.ancestry(&of.class)),
                _ => None,
            };
            let told: Vec<_> = arms.iter().map(plain).collect();
            told.iter().map(|a| a.as_ref().is_some_and(|a| told.iter().flatten().any(|b| a.is_under(b)))).collect()
        })
    }

    /// The value without the arms `gone` marks of each union in it, the rest
    /// in their order.
    fn without_arms(self, order: &dyn TypeOrder, gone: &dyn Fn(&[Value<K>]) -> Vec<bool>) -> Value<K> {
        let left = |t: &Value<K>| {
            let Value::Union(arms) = t else { return None };
            let gone = gone(arms);
            gone.contains(&true).then(|| Value::union_of(arms.iter().zip(gone).filter(|(_, gone)| !gone).map(|(a, _)| a.clone()).collect()))
        };
        self.rewrite(order, &mut |_| None, &mut |t| left(t)).unwrap_or(self)
    }

    /// Extract the class name if this is an object type
    /// (ClassName, FirstParam, or Parametric — the latter
    /// delegates to the flavor's `class_name()`). For the row
    /// class a value's keys belong to, see `FileAnalysis::key_class_of`.
    pub fn class_name(&self) -> Option<&str> {
        match self {
            Value::ClassName(of) => Some(of.class.as_str()),
            Value::FirstParam { package } => Some(package.as_str()),
            Value::Parametric(p) => p.class_name(),
            Value::CodeRef { return_edge: Some(v::Returns::Stated(sig)) } => sig.form.on.as_deref(),
            Value::Branded { base, .. } => base.class_name(),
            Value::Object { on, .. } => on.class_name(),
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
            Some(Value::Open(known, _)) => known.receiver_arms(),
            Some(Value::Union(arms)) => arms,
            Some(t) => std::slice::from_ref(t),
            None => &[],
        }
    }

    /// Whether a receiver holding this may be a value nothing types: open,
    /// or with an arm that is.
    pub fn receiver_is_open(&self) -> bool {
        match self.defined_part() {
            Some(Value::Open(_, _) | Value::Unknown) => true,
            Some(Value::Union(arms)) => arms.iter().any(|a| matches!(a, Value::Open(_, _) | Value::Unknown)),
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
            t @ Value::RefTagOf { .. } => t.spelled_class().is_some_and(|c| !c.receiver_is_open()),
            Value::Text(_) | Value::Undef | Value::Never | Value::Parametric(_) | Value::Pending { .. } | Value::Lazy(_) => true,
            t => t.is_object(),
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
        match self.defined_part()? {
            Value::Open(known, by) => known.defined_part().map(|t| Value::Open(Box::new(t.clone()), *by)),
            t => Some(t.clone()),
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
        fn once(nests: bool, list: (usize, u32), seen: &mut NeverParts, find: impl FnOnce(&mut NeverParts) -> bool) -> bool {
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
            Value::HashWithKeys { keys, .. } => once(keys.nests(), (keys.addr(), 0), seen, |seen| {
                keys.iter().any(|(_, v)| v.as_ref().is_some_and(|v| strict(v, seen)))
            }),
            Value::Sequence(s) => once(s.slots().nests(), (s.slots().addr(), s.rest), seen, |seen| {
                s.prefix().iter().any(|v| strict(v, seen))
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
    ///
    /// Over `Never` it is a value missing in every case, which reads as
    /// undef: a test that failed drops each value it passes on, and nothing
    /// was there for it to drop.
    pub fn hoped(t: Value<K>) -> Value<K> {
        match t {
            Value::Hopefully(_) => t,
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
                t @ (Value::Unknown | Value::Open(_, Beside::Anything) | Value::Optional(_) | Value::Undef) => t,
                t @ Value::Open(_, Beside::Overload) => join(&t, &Value::Undef, &Unordered),
                t => Value::Optional(Box::new(t)),
            },
            t => t,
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
            Value::Open(_, _) => true,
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

    /// An object of the class this names (`Dog::class`), or one below it, and
    /// an object as it is; no answer for what is neither.
    pub fn named_object(&self, order: &dyn TypeOrder) -> Option<Value<K>> {
        self.join_over_arms(order, |arm| match arm.bare() {
            Value::ClassName(of) => Some(Value::ClassName(ObjectOf::or_below(of.class.clone()))),
            other => other.is_object().then(|| arm.clone()),
        })
    }

    /// [`Self::join_over_arms`] for a call: open beside what the known arms
    /// answer where one of the values may run anything
    /// ([`Self::dispatches_open`]).
    pub fn dispatch_over_arms(
        &self,
        order: &dyn TypeOrder,
        f: impl FnMut(&Value<K>) -> Option<Value<K>>,
    ) -> Option<Value<K>> {
        let known = self.join_over_arms(order, f);
        match self.dispatches_open() {
            true => Some(join(&known.unwrap_or(Value::Unknown), &Value::Unknown, order)),
            false => known,
        }
    }

    /// [`Self::join_over_arms`] for calling the value itself (`$cb->()`):
    /// `f` answers what running an arm gives. Where some arm answers, one
    /// that does not may give anything.
    pub fn run_over_arms(
        &self,
        order: &dyn TypeOrder,
        f: impl FnMut(&Value<K>) -> Option<Value<K>>,
    ) -> Option<Value<K>> {
        let mut answers: Vec<Option<Value<K>>> = self.receiver_arms().iter().map(f).collect();
        if self.receiver_is_open() {
            answers.push(None);
        }
        Value::joined_answers(answers, order)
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
    pub fn or_undef(self) -> Value<K> {
        match self {
            t @ Value::Optional(_) => t,
            Value::Hopefully(inner) => Value::Optional(inner),
            t => Value::Optional(Box::new(t)),
        }
    }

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
            Value::HashWithKeys { keys, rest: Some(r), made: false, .. } => {
                keys.is_empty() && !r.key.is_hoped() && !r.value.is_hoped() && *r.key.term() == Value::Unknown && *r.value.term() == Value::Unknown
            }
            _ => false,
        }
    }

    /// The bare spelling (`HashRef`, `ArrayRef`) of a reference to a
    /// container nothing is known of but that the code made it, which a
    /// label writes nothing of.
    pub fn made_of_anything(&self) -> Option<Value<K>> {
        let mut bare = self.clone();
        match &mut bare {
            Value::HashWithKeys { made, form: ListForm::Ref, .. } => *made = false,
            Value::Sequence(s) if s.form == ListForm::Ref => s.made = false,
            _ => return None,
        }
        match bare {
            Value::Sequence(s) => Some(s.into_value()).filter(|t| *t == Value::ArrayRef),
            hash => hash.is_any_hash().then_some(Value::HashRef),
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
            Value::Branded { base, .. } => base.constructed().map(|made| Value::branded(made, class)),
            Value::Object { on, .. } => on.constructed(),
            t @ Value::RefTagOf { .. } => t.spelled_class().cloned().and_then(Value::constructed),
            Value::Text(class) => Some(Value::ClassName(ObjectOf::exactly(class))),
            Value::Union(arms) => {
                let made: Option<Vec<Value<K>>> = arms.iter().cloned().map(Value::constructed).collect();
                join_all(&made?, &Unordered)
            }
            Value::Open(known, by) => known.constructed().map(|made| Value::with_beside(made, by, Value::Unknown, &Unordered)),
            other if other.is_object() || other.as_parametric().is_some() => Some(other),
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
    pub fn ref_tag(&self, via: RefTagFn, site: K::LocalSite, subject: Option<String>, order: &dyn TypeOrder) -> Value<K> {
        if matches!(self, Value::Never) {
            return self.clone();
        }
        let names = match self.classes_named(order) {
            None if !self.receiver_is_open() => {
                let kinds = self.receiver_arms().iter().map(Value::unblessed_kind);
                if let Some(tag) = Value::unblessed_tag(via, site.clone(), subject.clone(), kinds, self.may_be_undef() || self.may_be_absent()) {
                    return tag;
                }
                None
            }
            names => names,
        };
        Value::RefTagOf { subject, site, via, of: None, names: names.map(Box::new) }
    }

    /// The string `via` gives of a value of the arms `kinds`, by the texts it
    /// may be, where each arm is known to be no object
    /// ([`Self::unblessed_kind`]); `undef`: the value may be that too.
    pub fn unblessed_tag(
        via: RefTagFn,
        site: K::LocalSite,
        subject: Option<String>,
        kinds: impl Iterator<Item = Option<Option<&'static str>>>,
        undef: bool,
    ) -> Option<Value<K>> {
        let texts: Option<Vec<Value<K>>> = kinds.chain(undef.then_some(Some(None))).map(|kind| Some(Value::Text(via.of_unblessed(kind?).into()))).collect();
        Some(Value::RefTagOf { subject, site, via, of: None, names: Some(Box::new(join_all(&texts?, &Unordered)?)) })
    }

    /// Two strings `ref` made at one place, as the one it makes of a value
    /// that may be either's operand ([`Self::ref_tag`]): the classes of both
    /// or the texts of both; classes beside a text are open, as they are
    /// beside an arm that says no class, save beside `''`, which is what
    /// `undef` gives and no class's string leaves out.
    pub fn tags_joined(&self, other: &Value<K>) -> Option<Value<K>> {
        let (Value::RefTagOf { names, .. }, Value::RefTagOf { names: more, .. }) = (self, other) else { return None };
        let names = match (names.as_deref(), more.as_deref(), self.spelled_class().is_some(), other.spelled_class().is_some()) {
            // Past what a value may hold they are too many to be one.
            (Some(a), Some(b), one, two) if one == two => Some(join_all(&[a.clone(), b.clone()], &Unordered).filter(Value::is_known)?),
            (Some(class), text, true, _) | (text, Some(class), _, true) => match text {
                Some(Value::Text(said)) if said.is_empty() => Some(class.clone()),
                _ => Some(join(class, &Value::Unknown, &Unordered)),
            },
            _ => None,
        };
        let mut one = self.clone();
        if let Value::RefTagOf { names: said, of, .. } = &mut one {
            (*said, *of) = (names.map(Box::new), None);
        }
        Some(one)
    }

    /// The function and the call that made a `ref` string.
    pub fn tag_made(&self) -> Option<(RefTagFn, &K::LocalSite)> {
        let Value::RefTagOf { via, site, .. } = self else { return None };
        Some((*via, site))
    }

    /// How much a `ref` string says it may be: texts, then any string, then
    /// classes and any string, each more for what it names
    /// (`TagFacts::rank`; [`Self::tags_joined`] only climbs).
    pub fn tag_rank(&self) -> u64 {
        const ANY: u64 = 16;
        let Value::RefTagOf { names, .. } = self else { return 0 };
        match (names, self.spelled_class()) {
            (_, Some(c)) => (ANY + 1 + 2 * c.receiver_arms().len() as u64 + c.receiver_is_open() as u64).min(crate::solver::graph::TAG_RANKS - 1),
            (Some(texts), None) => (texts.receiver_arms().len() as u64).min(ANY - 1),
            (None, None) => ANY,
        }
    }

    /// What this is a reference to, where it is known to be blessed into
    /// nothing: `Some(None)` is a value that is no reference. A hash or a
    /// list the code made is known to be so (`Value::HashWithKeys`'s `made`).
    /// A use (`$x->{k}`) says what the referent is, never whose.
    pub fn unblessed_kind(&self) -> Option<Option<&'static str>> {
        match self.without_hope() {
            Value::HashWithKeys { form: ListForm::Ref, made: true, .. } => Some(Some("HASH")),
            Value::Sequence(s) if s.form == ListForm::Ref && s.made => Some(Some("ARRAY")),
            Value::Undef | Value::String | Value::Numeric | Value::Bool | Value::Text(_) | Value::RefTagOf { .. } => Some(None),
            _ => None,
        }
    }

    /// The class a `ref` string spells.
    pub fn spelled_class(&self) -> Option<&Value<K>> {
        match self {
            Value::RefTagOf { names: Some(c), .. } if !c.receiver_arms().iter().any(|a| a.is_string()) => Some(c),
            _ => None,
        }
    }

    /// The classes the string `ref` gives of this value spells, as a class
    /// value ([`Value::ref_tag`]).
    pub fn classes_named(&self, order: &dyn TypeOrder) -> Option<Value<K>> {
        let value = self.top_where_unsolved(order);
        let arms = value.receiver_arms();
        let spelled: Vec<Value<K>> = arms
            .iter()
            .filter_map(|arm| match arm.without_hope().bare() {
                // The invocant's class is still the invocant's: `ref $self`
                // names whatever class the call was made on.
                Value::FirstParam { package } => Some(Value::FirstParam { package: package.clone() }),
                one @ Value::AllOf(_) => Some(one.clone()),
                one => one.object_of().map(|of| Value::branded(Value::ClassName(of), one.class_marks())),
            })
            .collect();
        let unnamed = spelled.len() < arms.len();
        join_all(&spelled, order).map(|named| match unnamed || value.receiver_is_open() {
            true => join(&named, &Value::Unknown, order),
            false => named,
        })
    }

    /// This object, `args` in place of its class's type arguments. What of it
    /// is no object of one class stays as it is.
    pub fn with_type_args(&self, args: &[Value<K>], order: &dyn TypeOrder) -> Option<Value<K>> {
        let arms: Vec<Value<K>> = self
            .receiver_arms()
            .iter()
            .map(|arm| match arm.without_hope().bare() {
                Value::AllOf(_) => (*arm).clone(),
                one => one.object_of().map_or_else(|| (*arm).clone(), |of| Value::Parametric(v::ParametricType::Instance { base: of.class, args: args.to_vec() })),
            })
            .collect();
        join_all(&arms, order).map(|t| match self.receiver_is_open() {
            true => join(&t, &Value::Unknown, order),
            false => t,
        })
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
            Value::Open(known, _) => known.marks(),
            // a value that may be several carries what every one of them does
            // (exactly a `Route` or one of its children, on one controller)
            Value::Union(arms) => match arms.split_first() {
                Some((first, rest)) if rest.iter().all(|a| a.marks() == first.marks()) => first.marks(),
                _ => &[],
            },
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

    /// Direct accessor to the parametric flavor, when this type
    /// is `Parametric(_)`.
    pub fn as_parametric(&self) -> Option<&v::ParametricType<K>> {
        match self {
            Value::Parametric(p) => Some(p),
            Value::Object { on, .. } => on.as_parametric(),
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
                Value::CodeRef { return_edge: Some(v::Returns::At(a)) } => {
                    let mut a = a.clone();
                    f(&mut a);
                    Some(Value::CodeRef { return_edge: Some(v::Returns::At(a)) })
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
        matches!(self.defined_part().map(Value::bare), Some(Value::FirstParam { .. }))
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
        self.settle_invocant(order, &mut |package| Value::ClassName(ObjectOf::or_below(package)))
    }

    /// An answer solved for the Self of `receiver`'s class, that Self the
    /// receiver again. An invocant of another class stands: it is some other
    /// call's. So does every one under a receiver that says more than its
    /// class, which is no Self (`registry::self_receiver`). Where the call's
    /// `args` name an invocant of the same class, it may be that object,
    /// which may be of a child.
    ///
    /// The Self comes back as `object`: the receiver, or a wider one it was
    /// asked for.
    pub fn settle_self(self, order: &dyn TypeOrder, receiver: &Value<K>, object: &Value<K>, args: &[Value<K>]) -> Value<K> {
        let Value::ClassName(ObjectOf { class: own, .. }) = receiver.bare() else { return self };
        if !self.names_invocant() {
            return self;
        }
        let object = match args.iter().any(|a| a.names_invocant_of(own)) {
            true => join(object, &Value::ClassName(ObjectOf::or_below(own)), order),
            false => object.clone(),
        };
        self.settle_invocant(order, &mut |package| match package == own {
            true => object.clone(),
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
        let names = |t: &Value<K>| matches!(t, Value::Text(_)) || t.spelled_class().is_some();
        match self {
            Value::Text(class) => Value::ClassName(ObjectOf::exactly(class)),
            ref t if let Some(c) = t.spelled_class() => c.clone(),
            Value::Union(arms) if arms.iter().any(names) => {
                let called_on: Vec<Value<K>> = arms.iter().cloned().map(Value::into_invocant).collect();
                join_all(&called_on, &Unordered).unwrap_or(Value::Unknown)
            }
            Value::Open(known, by) if !known.is_string() || names(&known) => Value::with_beside(known.into_invocant(), by, Value::Unknown, &Unordered),
            Value::Optional(inner) => join(&inner.into_invocant(), &Value::Undef, &Unordered),
            Value::Hopefully(inner) => Value::hoped(inner.into_invocant()),
            t => t,
        }
    }

    /// A string value: `String`, or one that says which
    /// ([`Self::is_text`]).
    pub fn is_string(&self) -> bool {
        matches!(self, Value::String) || self.is_text()
    }

    /// Whether every value of this is text, a number, a boolean or undef: no
    /// reference among them, which might be an object.
    pub fn is_text_or_number(&self) -> bool {
        !self.receiver_is_open() && self.receiver_arms().iter().all(|a| a.is_string() || matches!(a, Value::Numeric | Value::Bool))
    }

    /// The string `said`, for a test to state an answer with.
    #[cfg(test)]
    pub fn text(said: &str) -> Self {
        Value::Text(said.into())
    }

    /// The text of a string written out in full.
    pub fn written_text(&self) -> Option<&str> {
        match self.without_hope() {
            Value::Text(said) => Some(said),
            _ => None,
        }
    }

    /// Every text the value may be, where it is known by them: `undef`, and a
    /// value that may be missing, is `''`.
    pub fn texts(&self) -> Option<Vec<&str>> {
        match self {
            Value::Text(said) => Some(vec![said]),
            Value::Undef => Some(vec![""]),
            Value::Optional(t) | Value::Hopefully(t) => {
                let mut texts = t.texts()?;
                texts.push("");
                Some(texts)
            }
            Value::Union(arms) => Some(arms.iter().map(|a| a.texts()).collect::<Option<Vec<_>>>()?.concat()),
            _ => None,
        }
    }

    /// What a read by a key that is a value is asked of: this container and
    /// the key (`PStep::Lookup`). `key` is asked for only where the parts are
    /// told apart by it.
    pub fn at_key(self, key: impl FnOnce() -> Option<Value<K>>) -> Value<K> {
        let key = match self.is_read_by_key() {
            true => key().unwrap_or(Value::Unknown),
            false => Value::Unknown,
        };
        Value::Sequence(v::Seq::tuple(v::SharedSeq::new(vec![v::Held::new(self), v::Held::new(key)]), ListForm::Ref))
    }

    /// The container of an [`Self::at_key`], with every text its key may be.
    pub fn container_and_texts(&self) -> Option<(Value<K>, Option<Vec<String>>)> {
        let Value::Sequence(pair) = self else { return None };
        let [held, key] = &pair.slots()[..] else { return None };
        let key = key.open();
        let texts = key.texts().map(|texts| texts.into_iter().map(str::to_string).collect());
        Some((held.open().into_owned(), texts))
    }

    /// The join of what several reads answer, one that says nothing open
    /// among those that do; `None` where none does.
    pub fn joined_answers(answers: Vec<Option<Value<K>>>, order: &dyn TypeOrder) -> Option<Value<K>> {
        if answers.iter().all(Option::is_none) {
            return None;
        }
        join_all(&answers.into_iter().map(|a| a.unwrap_or(Value::Unknown)).collect::<Vec<_>>(), order)
    }

    /// Whether a read of a part goes by which part it names: of a container
    /// that says what it holds, an object, or a value still being solved. Of
    /// a bare reference, a string or an untyped value every part reads alike,
    /// and so it does of a hash that names no key and may hold any.
    pub fn is_read_by_key(&self) -> bool {
        match self {
            Value::HashWithKeys { keys, rest: Some(rest), .. } if keys.is_empty() => *rest.key.open() != Value::Unknown,
            Value::HashRef | Value::ArrayRef | Value::Unknown | Value::Undef | Value::Never | Value::String | Value::Text(_) | Value::Numeric => false,
            Value::Optional(t) | Value::Hopefully(t) | Value::Open(t, _) => t.is_read_by_key(),
            Value::Union(arms) => arms.iter().any(|a| a.is_read_by_key()),
            _ => true,
        }
    }

    /// A string that says which it is, short of `String`: a written text, or
    /// the class a `ref` string names.
    pub fn is_text(&self) -> bool {
        matches!(self, Value::Text(_) | Value::RefTagOf { .. })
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
            Value::CodeRef { return_edge: Some(v::Returns::At(at)) } => Some(at),
            _ => None,
        }
    }

    /// The callable that takes all but the last of `parts` and returns that.
    pub fn callable_type(parts: Vec<Value<K>>, form: v::CallableForm) -> Value<K> {
        Value::CodeRef { return_edge: Some(v::Returns::Stated(v::Signature { parts, form })) }
    }

    /// What the type of this callable says it takes and returns.
    pub fn signature(&self) -> Option<&v::Signature<K>> {
        match self {
            Value::CodeRef { return_edge: Some(v::Returns::Stated(signature)) } => Some(signature),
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

    /// The type arguments the object is given (`Box<Dog>`).
    pub fn type_arguments(&self) -> &[Self] {
        match self {
            Value::Parametric(v::ParametricType::Instance { args, .. }) => args,
            _ => &[],
        }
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
/// The solver's join (`Core::join`), asked of the asker's value store.
///
/// - equal → that type; `Unknown` absorbs (an arm nothing can name makes the
///   join something nothing can name)
/// - an `Optional` or `Undef` arm makes the join `Optional<the rest>`
/// - otherwise each arm folds into an arm it joins precisely with and the
///   rest stay side by side as a union, widened past [`UNION_WIDTH_CAP`]
pub fn join<K: Kinds>(a: &Value<K>, b: &Value<K>, order: &dyn TypeOrder) -> Value<K> {
    match a == b {
        true => joined_alone(a, order, UNION_WIDTH_CAP),
        false => joined(&[a, b], order, UNION_WIDTH_CAP),
    }
}

impl Beside {
    /// What a scalar use or a test that passed says of the open part,
    /// `says` where it may be anything. What an overload gives is an object
    /// the class chose, and a number or a string only in the arms already
    /// known, so the use names nothing more.
    pub(crate) fn told<K: Kinds>(self, says: Value<K>) -> Value<K> {
        match self {
            Beside::Overload => Value::Unknown,
            Beside::Anything => says,
        }
    }
}

impl<K: Kinds> Value<K> {
    /// An open value made again from its parts: `known`, the arms it names,
    /// beside `rest`, what its open part comes to. A part still untyped is
    /// what `by` says it was.
    pub(crate) fn with_beside(known: Self, by: Beside, rest: Self, order: &dyn TypeOrder) -> Self {
        let known = match rest {
            Value::Unknown => known,
            Value::Open(more, _) => join(&known, &more, order),
            typed => return join(&known, &typed, order),
        };
        joined(&[&Value::Open(Box::new(known), by)], order, UNION_WIDTH_CAP)
    }
}

/// How a join lost precision: the closed set of widening steps, reported to
/// [`join_all_traced`]'s caller. Never stored —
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

/// The join of one value: the value as any join spells it, each container in
/// it built from what its parts hold (Lean `Built.lean`). Only a part that has
/// no value makes the two differ, so a value holding none is itself.
fn joined_alone<K: Kinds>(t: &Value<K>, order: &dyn TypeOrder, cap: usize) -> Value<K> {
    if t.is_never() || !t.holds_mark(NodeMark::Never) {
        return t.clone();
    }
    joined(&[t], order, cap)
}

fn lists_are_maps(order: &dyn TypeOrder) -> bool {
    crate::solver::graph::LangRules::of(order).list_into_map
}

/// What `path` reads off `base`, a value no unknown names, by the solver's
/// read; `None` where the store cannot hold or print it.
pub(crate) fn part_in_store<K: Kinds>(base: &Value<K>, path: &[crate::solver::graph::Step], order: &dyn TypeOrder) -> Option<Value<K>> {
    super::focus::read(base, path, lists_are_maps(order), &mut |base, path| {
        let budget = crate::solver::graph::print_room(super::lower::printed_size(base), crate::solver::graph::runs_list_op(path));
        let v = K::with_value_stores(|stores| stores.part(base, path, order, budget));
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
        let v = K::with_value_stores(|stores| stores.opened(base, paths, order, budget));
        super::store::charge(&[base], v.as_ref());
        v
    })
}

/// The join of `values` in the asker's value store, widened past `cap` kinds.
/// A union cut to `Unknown` half way through a fold forgets arms a later
/// value would have absorbed, so a join whose answer another join takes as
/// its own part asks with no cap, and the whole is widened once.
///
/// An answer that would print past the inputs and [`JOIN_ROOM`] is the top.
fn joined<K: Kinds>(values: &[&Value<K>], order: &dyn TypeOrder, cap: usize) -> Value<K> {
    in_store(values, order, cap, &mut |stores, values, budget| stores.join_within(values, order, budget, cap))
}

/// Nodes a join's answer may print as past what its inputs do.
pub(super) const JOIN_ROOM: usize = 1 << 14;

/// `ask` of `values` in the asker's value store, given only the parts it
/// joins (`focus`), and charged as the question it is, whatever the store
/// held already.
fn in_store<K: Kinds>(
    values: &[&Value<K>],
    order: &dyn TypeOrder,
    cap: usize,
    ask: &mut dyn FnMut(&mut super::store::ValueStores<K>, &[&Value<K>], usize) -> Option<Value<K>>,
) -> Value<K> {
    let v = super::focus::joined(values, order, lists_are_maps(order), cap, &mut |values| {
        let budget = values.iter().map(|v| super::lower::printed_size(*v)).fold(JOIN_ROOM, usize::saturating_add);
        let v = K::with_value_stores(|stores| ask(stores, values, budget));
        super::store::charge(values, v.as_ref());
        v
    });
    v.unwrap_or_else(|| {
        crate::util::ghost_stats::count("join.untold");
        Value::Unknown
    })
}

/// [`join`] of two parts of a join still to be finished, never widened: its
/// caller widens the whole ([`joined_whole`]).
pub fn join_step<K: Kinds>(a: &Value<K>, b: &Value<K>, order: &dyn TypeOrder) -> Value<K> {
    match a == b {
        true => joined_alone(a, order, usize::MAX),
        false => joined(&[a, b], order, usize::MAX),
    }
}

/// What [`join_step`]s came to, widened as a join's answer is.
pub fn joined_whole<K: Kinds>(v: Value<K>, order: &dyn TypeOrder) -> Value<K> {
    joined(&[&v], order, UNION_WIDTH_CAP)
}

/// `lists` as one list that holds each of them, where their join keeps lists
/// of several lengths side by side.
pub(super) fn one_list<K: Kinds>(lists: Vec<v::Seq<K>>, order: &dyn TypeOrder) -> v::Seq<K> {
    let lists: Vec<Value<K>> = lists.into_iter().map(Value::Sequence).collect();
    let budget = lists.iter().map(super::lower::printed_size).fold(JOIN_ROOM, usize::saturating_add);
    let asked: Vec<&Value<K>> = lists.iter().collect();
    let one = K::with_value_stores(|stores| stores.one_list(&asked, order, budget));
    super::store::charge(&asked, one.as_ref());
    match one {
        Some(Value::Sequence(one)) => one,
        _ => v::Seq::new(Vec::new(), vec![v::Held::new(Value::Unknown)], ListForm::Values, true),
    }
}

/// A slot proven present that holds a value nothing names: what a key
/// with no value says.
/// What a key holds, spelled the one way: a proven key holding a value
/// nothing names is a key nothing types.
pub(super) fn typed_part<K: Kinds>(slot: v::Held<K>) -> Option<v::Held<K>> {
    (!untyped(&slot)).then_some(slot)
}

fn untyped<K: Kinds>(slot: &v::Held<K>) -> bool {
    !slot.is_hoped() && *slot.term() == Value::Unknown
}

/// Whether a rest takes numbered keys, and any others.
pub(super) fn rest_takes<K: Kinds>(rest: &v::KeyRest<K>) -> (bool, bool) {
    fn takes<K: Kinds>(t: &Value<K>) -> (bool, bool) {
        match t {
            Value::Numeric => (true, false),
            Value::Never => (false, false),
            Value::Hopefully(t) => takes(t),
            Value::Open(t, _) | Value::Optional(t) => (takes(t).0, true),
            Value::Union(arms) => arms.iter().map(takes).fold((false, false), |a, b| (a.0 || b.0, a.1 || b.1)),
            _ => (false, true),
        }
    }
    takes(rest.key.term())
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
    recursions: crate::solver::HashMap<usize, Option<Vec<v::Held<K>>>>,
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
                    let now = now.map(|defs| super::recursion::resettled(&Shared::new(defs), r, rw.order));
                    rw.recursions.insert(defs.addr(), now);
                }
                rw.recursions[&defs.addr()].as_ref().map(|now| {
                    let slot = now[r.root() as usize].clone();
                    let hoped = self.hoped || slot.is_hoped();
                    slot.hoped(hoped)
                })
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
            T::HashWithKeys { keys, rest, form, made } => {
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
                    made: *made,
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
            T::CodeRef { return_edge: Some(v::Returns::Stated(sig)) } => {
                rewrite_all(&sig.parts, rw).map(|parts| T::callable_type(parts, sig.form.clone()))
            }
            // Two arms the rewrite made alike are one arm.
            T::Union(arms) => rewrite_all(arms, rw).map(|arms| match arms.iter().any(refers_back) {
                true => gathered_arms(arms),
                false => join_all(&arms, rw.order).unwrap_or(Value::Unknown),
            }),
            T::AllOf(facts) => rewrite_all(facts, rw).and_then(|facts| Value::all_of_rewritten(facts, rw.order)),
            // A wrapper over what the rewrite made a wrapped value is one
            // wrapper, spelled as the join spells it (`Open(Open(T))` is
            // `Open(T)`), as a union's alike arms are one arm. It adds no
            // kind, so it cuts nothing: a part past the cap is its asker's
            // to widen.
            T::Optional(t) => t.rewrite_in(rw).map(|t| match refers_back(&t) {
                true => T::Optional(Box::new(t)),
                false => join_step(&t, &T::Undef, rw.order),
            }),
            T::Open(t, by) => t.rewrite_in(rw).map(|t| match refers_back(&t) {
                true => T::Open(Box::new(t), *by),
                false => T::with_beside(t, *by, T::Unknown, rw.order),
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
            T::Object { on, inside } => {
                let (new_on, new_inside) = (on.rewrite_in(rw), inside.rewrite_in(rw));
                (new_on.is_some() || new_inside.is_some()).then(|| {
                    Value::object_with(new_on.unwrap_or_else(|| (**on).clone()), new_inside.unwrap_or_else(|| inside.clone()))
                })
            }
            T::RefTagOf { subject, site, via, of, names: Some(c) } => c.rewrite_in(rw).map(|c| T::RefTagOf {
                subject: subject.clone(),
                site: *site,
                via: *via,
                of: of.clone(),
                names: Some(Box::new(c)),
            }),
            T::ClassName(_)
            | T::FirstParam { .. }
            | T::HashRef
            | T::ArrayRef
            | T::CodeRef { return_edge: None | Some(v::Returns::At(_)) }
            | T::Regexp
            | T::Numeric
            | T::String
            | T::TypeConstraintOf(None)
            | T::Undef
            | T::Bool
            | T::Unknown
            | T::RefTagOf { names: None, .. }
            | T::Text(_)
            | T::Never
            | T::Rec(_)
            | T::RecVar(_)
            // A term names no pass (none is laid over a pending binder), so
            // nothing settles inside it.
            | T::Lazy(_)
            | T::Pending { .. } => None,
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
            T::CodeRef { return_edge: Some(v::Returns::Stated(sig)) } => sig.parts.iter().any(|t| t.holds_mark(m)),
            T::Union(arms) => arms.iter().any(|t| t.holds_mark(m)),
            T::AllOf(facts) => facts.iter().any(|t| t.holds_mark(m)),
            T::Optional(t) | T::Open(t, _) | T::Hopefully(t) | T::TypeConstraintOf(Some(t)) => t.holds_mark(m),
            T::Branded { base, .. } => base.holds_mark(m),
            T::Object { on, inside } => on.holds_mark(m) || inside.holds_mark(m),
            T::RefTagOf { names: Some(c), .. } => c.holds_mark(m),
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
        super::lower::held_size([self])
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
            T::CodeRef { return_edge: Some(v::Returns::Stated(sig)) } => sig.parts.iter().any(|t| t.any_node_in(f, seen)),
            T::Union(arms) => arms.iter().any(|t| t.any_node_in(f, seen)),
            T::AllOf(facts) => facts.iter().any(|t| t.any_node_in(f, seen)),
            T::Optional(t)
            | T::Open(t, _)
            | T::Hopefully(t)
            | T::TypeConstraintOf(Some(t)) => t.any_node_in(f, seen),
            T::Branded { base, .. } => base.any_node_in(f, seen),
            T::Object { on, inside } => on.any_node_in(f, seen) || inside.any_node_in(f, seen),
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
/// recursion, free there: only the recursion's equations can join such a value,
/// so a rewrite gathers its arms as they are and the defs are settled again
/// whole (`resettled`). Read off the value, never told by who rewrites it: a
/// rewrite's own `pre` may rewrite a part again, and stands in no recursion
/// it knows of.
fn refers_back<K: Kinds>(t: &Value<K>) -> bool {
    t.holds_mark(NodeMark::Back)
}

/// Arms gathered into one union without joining them: nested unions
/// flattened, equal arms once. Only for a recursion's def, whose arms
/// `resettled` joins.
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

/// `join` over every type in `types`, as one join: the same answer in
/// whatever order they stand. `None` for an empty list.
pub fn join_all<K: Kinds>(types: &[Value<K>], order: &dyn TypeOrder) -> Option<Value<K>> {
    match types {
        [] => None,
        [one] => Some(joined_alone(one, order, UNION_WIDTH_CAP)),
        types => Some(joined(&types.iter().collect::<Vec<_>>(), order, UNION_WIDTH_CAP)),
    }
}

/// [`join_all`], with every widening step it took.
pub fn join_all_traced<K: Kinds>(types: &[Value<K>], order: &dyn TypeOrder) -> Option<(Value<K>, Vec<Widening<K>>)> {
    if types.len() > 1 {
        if let Some(traced) = super::store::join_traced(&types.iter().collect::<Vec<_>>(), order) {
            return Some(traced);
        }
    }
    Some((join_all(types, order)?, Vec::new()))
}

/// `join` over `types` for a join that reads the answer as one of its own
/// arms ([`join_with_part`]): never widened, since the cap is the asking
/// join's to take, once, over all it joins. Cut here, the part would read
/// `Unknown` there, and the few arms beside it would be all the answer
/// names. `None` for an empty list.
pub fn join_part<K: Kinds>(types: &[Value<K>], order: &dyn TypeOrder) -> Option<Value<K>> {
    (!types.is_empty()).then(|| joined(&types.iter().collect::<Vec<_>>(), order, usize::MAX))
}

/// [`join_all`] where some of `types` may be parts ([`join_part`]) answered
/// under the same `order`. One past the cap is joined with the rest before
/// the whole is widened.
pub fn join_with_part<K: Kinds>(types: &[Value<K>], order: &dyn TypeOrder) -> Option<Value<K>> {
    match types.iter().any(|t| union_arms(t).len() > UNION_WIDTH_CAP) {
        true => Some(joined_whole(join_part(types, order)?, order)),
        false => join_all(types, order),
    }
}

/// The arms of a union, whatever it says of its presence; none for any
/// other value.
fn union_arms<K: Kinds>(t: &Value<K>) -> &[Value<K>] {
    match t {
        Value::Union(arms) => &arms.0,
        Value::Open(t, _) | Value::Optional(t) | Value::Hopefully(t) => union_arms(t),
        _ => &[],
    }
}

/// Join return/branch arms where some arm may be `undef` (a bare
/// `return;`, `return undef`, or an `undef` branch): the value arms'
/// [`join_all`], joined with `Undef` when an undef arm exists —
/// `{Foo, undef} → Optional<Foo>`, `{Foo, Bar, undef} → Optional<Bar|Foo>`.
/// `Never` is the join's identity here too, so arms that all leave beside an
/// undef arm are `Undef`, as the solver reads them. See
/// `docs/adr/optional-types.md`.
pub fn join_return_arms<K: Kinds>(
    value_types: &[Value<K>],
    has_undef_arm: bool,
    order: &dyn TypeOrder,
) -> Option<Value<K>> {
    let base = join_all(value_types, order)?;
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
