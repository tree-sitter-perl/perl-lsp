//! How a value fits a bound: the one question a declared type, a guard's
//! proof and an expected type ask of a value (`docs/adr/declared-bounds.md`).

use super::join::{join, rest_takes};
use super::*;
use crate::solver::graph::place_in_list;
use crate::solver::order::{Subsumption, TypeOrder};
use crate::solver::value as v;
use crate::util::stack::with_stack_headroom;

/// Does a value sit within a bound? Three answers, because neither the
/// value nor the class order a query holds need be all known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit {
    /// Every value it may be is one of the bound's.
    Yes,
    /// Some value it may be is none of the bound's, and nothing left to
    /// learn could change that.
    No,
    /// What is not known decides it: a class whose ancestry runs past what
    /// the order sees, or a value or a part of one that nothing types.
    Undecided,
}

impl Fit {
    /// Both must fit.
    fn and(self, other: impl FnOnce() -> Fit) -> Fit {
        match self {
            Fit::No => Fit::No,
            Fit::Yes => other(),
            Fit::Undecided => match other() {
                Fit::No => Fit::No,
                Fit::Yes | Fit::Undecided => Fit::Undecided,
            },
        }
    }

    fn all(fits: impl IntoIterator<Item = Fit>) -> Fit {
        fits.into_iter().try_fold(Fit::Yes, |all, f| match all.and(|| f) {
            Fit::No => Err(Fit::No),
            all => Ok(all),
        })
        .unwrap_or(Fit::No)
    }

    /// One of them is enough.
    fn any(fits: impl IntoIterator<Item = Fit>) -> Fit {
        let mut any = Fit::No;
        for f in fits {
            match f {
                Fit::Yes => return Fit::Yes,
                Fit::Undecided => any = Fit::Undecided,
                Fit::No => {}
            }
        }
        any
    }
}

/// How `value` fits `bound`. Both are read as their choices: the arms of a
/// union, and undef for a value that may be. One choice of the value fits
/// when it fits some choice of the bound and is out when it is out of every
/// one, so a bound that gains a choice never refuses what it took (Lean:
/// `BoundFit.whole_yes_mono`). The value fits when all its choices do, and is
/// out as soon as one is.
pub fn fit<K: Kinds>(value: &Value<K>, bound: &Value<K>, order: &dyn TypeOrder) -> Fit {
    Fitting::under(order).whole(value, bound)
}

/// What a binding declared twice holds: `says`, the comment's type, and
/// `under`, the one the language holds it to. The comment is the more exact
/// of the two, so it is read unless it contradicts the code: a value it
/// allows is decidedly none of `under`'s. Undef the code allows stays where
/// the comment leaves it out.
pub fn refined<K: Kinds>(says: &Value<K>, under: &Value<K>, order: &dyn TypeOrder) -> Value<K> {
    let read = sharper(says, under, order).clone();
    match under.may_be_undef() {
        true => read.or_undef(),
        false => read,
    }
}

/// What a member holds where the class itself leaves it `own`, a value and
/// more, and what the class inherits says `found`. `found` stands for the
/// rest, so it is read alone unless `own` already holds a value it leaves out
/// (a child's `public $rows = []` over a parent's `''`): then it may be either.
pub fn beside<K: Kinds>(own: &Value<K>, found: &Value<K>, order: &dyn TypeOrder) -> Value<K> {
    fn known<K: Kinds>(t: &Value<K>) -> &Value<K> {
        match t {
            Value::Open(held, _) => held,
            t => t,
        }
    }
    match found {
        Value::Unknown => own.clone(),
        found if own.is_open() && fit(known(own), known(found), order) == Fit::No => join(own, found, order),
        found => found.clone(),
    }
}

/// What a comment `says` a value is, where the code reads it as `held`: the
/// comment's, unless that says no more than the code does (what the code
/// reads fits it) or contradicts it. `Box<Dog>` says more than `Box`.
pub fn sharper<'v, K: Kinds>(says: &'v Value<K>, held: &'v Value<K>, order: &dyn TypeOrder) -> &'v Value<K> {
    let mut fitting = Fitting::under(order);
    match fitting.whole(held, says) {
        Fit::Yes if fitting.bare => says,
        Fit::Yes => held,
        Fit::No | Fit::Undecided if fit(says, held, order) == Fit::No => held,
        Fit::No | Fit::Undecided => says,
    }
}

/// What a variable a comment `says` the type of holds, where the code reads
/// it as `held`. An empty list or null is what it starts from, and the
/// comment what it is for.
pub fn claimed<K: Kinds>(says: &Value<K>, held: &Value<K>, order: &dyn TypeOrder) -> Value<K> {
    let starts = held.is_undef() || held.holds_no_entry() && fit(held, says, order) != Fit::No;
    match starts {
        true if held.is_undef() => says.clone().or_undef(),
        true => says.clone(),
        false => sharper(says, held, order).clone(),
    }
}

/// How a test goes for `value`, `one` saying how it goes for each value it
/// may be. Where they differ the test may go either way: unlike a bound
/// ([`fit`]), which is broken as soon as one is out of it.
pub fn passes<K: Kinds>(value: &Value<K>, one: impl Fn(&Value<K>) -> Fit) -> Fit {
    if !value.is_known() || value.is_open() {
        return Fit::Undecided;
    }
    let undef = holds_undef(value).then_some(&Value::Undef);
    let mut each = value.receiver_arms().iter().chain(undef).map(one);
    let first = each.next().unwrap_or(Fit::Undecided);
    if each.all(|f| f == first) { first } else { Fit::Undecided }
}

/// Whether `value`, one a value may be ([`passes`]), names a class
/// (`Dog::class`), as a comment's `class-string` asks. A string nothing says
/// the text of may.
pub fn names_class<K: Kinds>(value: &Value<K>) -> Fit {
    match value.without_hope().bare() {
        Value::Undef | Value::Text(_) => Fit::No,
        t if t.is_string() || t.is_pending() => Fit::Undecided,
        t => yes_if(t.is_object()),
    }
}

/// One [`fit`] under way.
struct Fitting<'o, K: Kinds> {
    order: &'o dyn TypeOrder,
    /// The recursions being weighed, each with the bound's it is weighed
    /// against. Met again inside itself a pair fits unless something else in
    /// it does not: two recursions agree as far as they are opened.
    opened: Vec<(Value<K>, Value<K>)>,
    /// Whether an answer rested on a pair in `opened`, so it stands only
    /// while that pair does.
    leaned: bool,
    /// Containers already weighed, by their shared lists: a value that holds
    /// one list on many paths is weighed once per list, not once per path.
    done: crate::solver::HashMap<(usize, usize), Vec<(Value<K>, Value<K>, Fit)>>,
    /// Whether a class with its arguments unwritten was taken for the same
    /// class in a bound that writes them.
    bare: bool,
}

impl<'o, K: Kinds> Fitting<'o, K> {
    fn under(order: &'o dyn TypeOrder) -> Self {
        Fitting { order, opened: Vec::new(), leaned: false, done: Default::default(), bare: false }
    }

    fn whole(&mut self, value: &Value<K>, bound: &Value<K>) -> Fit {
        // Nothing is outside a bound that takes a value nothing names.
        if !bound.is_known() || bound.is_open() {
            return Fit::Yes;
        }
        // An open union's `…` may sit anywhere, so nothing it holds decides.
        if !value.is_known() || value.is_open() {
            return Fit::Undecided;
        }
        let (undef, takes_undef) = (holds_undef(value), holds_undef(bound));
        if undef && !takes_undef {
            return Fit::No;
        }
        let choices = bound.receiver_arms();
        Fit::all(value.receiver_arms().iter().map(|a| Fit::any(choices.iter().map(|b| self.one(a, b)))))
    }

    /// One choice of the value against one of the bound's.
    fn one(&mut self, a: &Value<K>, b: &Value<K>) -> Fit {
        crate::util::query_budget::charge_work(1);
        if a == b {
            return Fit::Yes;
        }
        with_stack_headroom(|| match (a, b) {
            (Value::Pending { .. } | Value::Lazy(_), _) | (_, Value::Pending { .. } | Value::Lazy(_)) => Fit::Undecided,
            // `HashRef` is the hash, and `ArrayRef` the list, nothing is
            // known of.
            (Value::HashRef, _) => self.one(&Value::map_of(Value::Unknown, Value::Unknown, ListForm::Ref), b),
            (Value::ArrayRef, Value::HashRef | Value::HashWithKeys { .. }) if self.order.holds(Subsumption::ListIntoMap) => {
                self.one(&Value::map_of(Value::Numeric, Value::Unknown, ListForm::Ref), b)
            }
            (Value::ArrayRef, Value::Sequence(_)) => {
                let any = v::Seq::new(Vec::new(), vec![v::Held::raw(Value::Unknown)], ListForm::Ref, false);
                self.lists(&any, b)
            }
            // The values of a hash or a list spread out (`%h`, `@a`) are no
            // reference to it.
            (Value::HashWithKeys { form, .. }, Value::HashRef) => yes_if(*form == ListForm::Ref),
            (Value::Sequence(s), Value::ArrayRef) => yes_if(s.form == ListForm::Ref),
            (Value::HashWithKeys { keys, .. }, Value::HashWithKeys { keys: of, .. }) => {
                self.shared(keys.nests() && of.nests(), (keys.addr(), of.addr()), a, b, |f| f.maps(a, b))
            }
            (Value::Sequence(s), Value::Sequence(of)) => {
                self.shared(s.slots().nests() && of.slots().nests(), (s.slots().addr(), of.slots().addr()), a, b, |f| f.lists(s, b))
            }
            // Where every list is a map, so is a list, and a map nothing is
            // known of may be one.
            (Value::Sequence(s), Value::HashRef | Value::HashWithKeys { .. }) if self.order.holds(Subsumption::ListIntoMap) => {
                self.one(&s.as_keyed(self.order), b)
            }
            (Value::HashWithKeys { keys, rest, form, .. }, Value::Sequence(_) | Value::ArrayRef)
                if self.order.holds(Subsumption::ListIntoMap) && *form == ListForm::Ref =>
            {
                match rest {
                    Some(r) if keys.is_empty() && untold(&r.key) => Fit::Undecided,
                    _ => Fit::No,
                }
            }
            // What is known of a callable's return keeps it a callable.
            (Value::CodeRef { .. }, Value::CodeRef { return_edge: None }) => Fit::Yes,
            (Value::CodeRef { .. }, Value::CodeRef { .. }) => Fit::Undecided,
            (Value::Parametric(v::ParametricType::Instance { base, args }), Value::Parametric(v::ParametricType::Instance { base: of, args: takes }))
                if base == of && args.len() == takes.len() =>
            {
                // `Box<Dog>` is no `Box<Animal>`: each argument is the
                // bound's, not one below it.
                Fit::all(args.iter().zip(takes).map(|(a, t)| self.whole(a, t).and(|| self.whole(t, a))))
            }
            // What the arguments of a class below the bound's make of the
            // bound's is not said here.
            (Value::Parametric(v::ParametricType::Instance { base, .. }), Value::Parametric(v::ParametricType::Instance { base: of, .. }))
                if base != of && self.order.ancestry(base).isa(of) =>
            {
                Fit::Undecided
            }
            // `Box<Dog>` is a `Box`, and whatever a `Box` is.
            (Value::Parametric(v::ParametricType::Instance { base, .. }), b) if !matches!(b, Value::Parametric(_)) && b.is_object() => {
                self.one(&questions::receivers::object_of(base.as_str()), b)
            }
            // An instance of the class a generic bound names, or of one below
            // it, its arguments unwritten, is one of the bound's.
            (_, Value::Parametric(v::ParametricType::Instance { base, .. }))
                if !matches!(a, Value::Parametric(_)) && a.facts().iter().filter_map(Value::class_name).any(|c| self.order.ancestry(c).isa(base)) =>
            {
                self.bare |= a.facts().iter().any(|f| f.class_name() == Some(base.as_str()));
                Fit::Yes
            }
            // Read off the lattice every fold joins by, so a bound and a
            // fold never disagree about what is above what: the bound takes
            // the value in when joining it in tells a reader nothing more.
            _ if join(a, b, self.order).for_reader(self.order) == join(b, b, self.order).for_reader(self.order) => Fit::Yes,
            // An object may be called and a callable is an object, of what
            // class no order says (`TODO(callable-classes)`).
            _ if matches!(a, Value::CodeRef { .. }) && b.is_object() || a.is_object() && matches!(b, Value::CodeRef { .. }) => Fit::Undecided,
            _ if a.is_object() && b.is_object() && a.facts().iter().filter_map(Value::class_name).any(|c| !self.order.ancestry_closed(c)) => {
                Fit::Undecided
            }
            _ => Fit::No,
        })
    }

    /// What a slot holds against what the bound holds there. Whether either
    /// may be missing is its container's question.
    fn held(&mut self, a: &v::Held<K>, b: &v::Held<K>) -> Fit {
        if !matches!((a.term(), b.term()), (Value::Rec(_), Value::Rec(_))) {
            return self.whole(a.open().without_hope(), b.open().without_hope());
        }
        if self.opened.iter().any(|(x, y)| x == a.term() && y == b.term()) {
            self.leaned = true;
            return Fit::Yes;
        }
        self.opened.push((a.term().clone(), b.term().clone()));
        let fit = self.whole(a.open().without_hope(), b.open().without_hope());
        self.opened.pop();
        fit
    }

    fn shared(&mut self, both_nest: bool, lists: (usize, usize), a: &Value<K>, b: &Value<K>, weigh: impl FnOnce(&mut Self) -> Fit) -> Fit {
        if !both_nest {
            return weigh(self);
        }
        if let Some((.., fit)) = self.done.get(&lists).and_then(|met| met.iter().find(|(x, y, _)| x == a && y == b)) {
            return *fit;
        }
        let leaned = std::mem::take(&mut self.leaned);
        let fit = weigh(self);
        // The clones hold both lists, so no other takes their addresses.
        if !self.leaned {
            self.done.entry(lists).or_default().push((a.clone(), b.clone(), fit));
        }
        self.leaned |= leaned;
        fit
    }

    /// A map against a map: each key against the bound's of that name, or
    /// what the bound holds at any other. A join of maps names a key one of
    /// them had beside a rest that takes any, so a bound's named keys and its
    /// rest are read together.
    fn maps(&mut self, a: &Value<K>, b: &Value<K>) -> Fit {
        let (Value::HashWithKeys { keys, rest, form, .. }, Value::HashWithKeys { keys: named, rest: others, form: of, .. }) = (a, b) else {
            unreachable!("two maps")
        };
        if form != of {
            return Fit::No;
        }
        let unknown = v::Held::raw(Value::Unknown);
        let own = |f: &mut Self, (key, slot): &(String, Option<v::Held<K>>)| {
            let slot = slot.as_ref().unwrap_or(&unknown);
            match (named.held(key), others) {
                (Some(b), _) => {
                    let b = b.as_ref().unwrap_or(&unknown);
                    yes_if(b.is_hoped() || !slot.is_hoped()).and(|| f.held(slot, b))
                }
                (None, Some(others)) => f.held(slot, &others.value),
                (None, None) => Fit::No,
            }
        };
        let unnamed = |f: &mut Self, (key, b): &(String, Option<v::Held<K>>)| {
            let b = b.as_ref().unwrap_or(&unknown);
            match rest.as_ref().filter(|r| may_name(r, key)) {
                Some(r) => f.held(&r.value, b).and(|| match b.is_hoped() {
                    true => Fit::Yes,
                    false => beyond(r),
                }),
                None => yes_if(b.is_hoped()),
            }
        };
        Fit::all(keys.iter().map(|k| own(self, k)))
            .and(|| Fit::all(named.iter().filter(|(k, _)| keys.held(k).is_none()).map(|k| unnamed(self, k))))
            .and(|| match (rest, others) {
                (None, _) => Fit::Yes,
                (Some(r), Some(o)) => self.held(&r.key, &o.key).and(|| self.held(&r.value, &o.value)),
                (Some(r), None) => beyond(r),
            })
    }

    /// A list against a list, place by place, then by length.
    fn lists(&mut self, s: &v::Seq<K>, b: &Value<K>) -> Fit {
        let Value::Sequence(of) = b else { unreachable!("two lists") };
        if s.form != of.form {
            return Fit::No;
        }
        use crate::solver::graph::gcd;
        let (n, m) = (s.slots().len(), of.slots().len());
        // Past both prefixes the pairs of places come round again.
        let places = match (s.is_exact(), of.is_exact()) {
            (true, true) => n.min(m),
            (true, false) => n,
            (false, true) => m,
            (false, false) => {
                let (r, q) = (s.rest().len(), of.rest().len());
                s.prefix().len().max(of.prefix().len()) + r / gcd(r, q) * q
            }
        };
        let at = |s: &v::Seq<K>, i: usize| match i.checked_sub(s.slots().len()) {
            None => i,
            Some(past) => s.prefix().len() + past % s.rest().len(),
        };
        let fits = Fit::all((0..places).map(|i| self.held(&s.slots()[at(s, i)], &of.slots()[at(of, i)])));
        let sure = |s: &v::Seq<K>| s.prefix().iter().filter(|h| !h.is_hoped()).count();
        let too_short = sure(s) < sure(of);
        let too_long = of.is_exact() && (!s.is_exact() || n > m);
        fits.and(|| match too_short || too_long {
            false => Fit::Yes,
            // How many a list nothing is known of holds is not known either.
            true if s.rest().iter().any(untold) && s.prefix().len() <= m => Fit::Undecided,
            true => Fit::No,
        })
    }
}

fn yes_if(fits: bool) -> Fit {
    match fits {
        true => Fit::Yes,
        false => Fit::No,
    }
}

/// Whether undef is one of the values it may be.
fn holds_undef<K: Kinds>(t: &Value<K>) -> bool {
    t.defined_part() != Some(t)
}

/// Whether what the slot holds is not all known.
fn untold<K: Kinds>(slot: &v::Held<K>) -> bool {
    !slot.term().is_known() || slot.term().is_open()
}

/// Whether a key of this name may be among those the rest stands for.
fn may_name<K: Kinds>(rest: &v::KeyRest<K>, key: &str) -> bool {
    let (numbers, others) = rest_takes(rest);
    others || (numbers && place_in_list(key).is_some())
}

/// A map with keys it does not name, where the bound takes only the keys it
/// does: nothing says which a rest nothing types stands for.
fn beyond<K: Kinds>(rest: &v::KeyRest<K>) -> Fit {
    match untold(&rest.key) || untold(&rest.value) {
        true => Fit::Undecided,
        false => Fit::No,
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
        // A new object of the declared class itself says no more than the
        // declaration: a write out of sight may put a child there.
        let as_declared = |a: &&Value<K>| match (a, b) {
            (Value::ClassName(a), Value::ClassName(b)) => a.class == b.class,
            (a, b) => *a == b,
        };
        if landed.is_empty() || landed.iter().any(as_declared) {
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
                    if !matches!(a, Value::Parametric(_)) && a.facts().iter().any(|f| f.class_name() == Some(base.as_str())) =>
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
    if holds_undef(bound) {
        held.push(Value::Undef);
    }
    // What the declaration leaves open, a write out of sight may fill.
    if bound.is_open() {
        held.push(Value::Unknown);
    }
    held.iter().skip(1).fold(held[0].clone(), |all, h| join(&all, h, order))
}


#[cfg(test)]
#[path = "fit_tests.rs"]
mod fit_tests;
