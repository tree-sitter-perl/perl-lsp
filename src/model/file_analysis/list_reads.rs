//! Reading a list: an index, any element, the keys, a tail, how many values
//! it gives where a list is read, and what a list of entries measures to
//! (`docs/adr/sequence-types.md` §Reads).

use super::types::merge_seqs;
use super::{join, join_all, Held, InferredType, KeyRest, ListForm, ListValues, Seq, SharedKeys, SharedSeq, TypeOrder, Unordered};

fn value(h: &Held) -> InferredType {
    h.open().into_owned()
}

/// A slot's value as an element of a list someone holds: the list is there,
/// so a slot it may lack is no question for the one reading what it holds.
fn present(h: &Held) -> InferredType {
    h.open().without_hope().clone()
}

impl Seq {
    /// What index `i` reads. A prefix slot is proven, an index the rest may
    /// hold is hoped for, and an index past an exact tuple's end is undef.
    /// A negative index counts from the end: a suffix slot is proven, and
    /// past the suffix the read reaches the rest group and every prefix slot
    /// that end could land on.
    pub fn element_at(&self, i: i32, order: &dyn TypeOrder) -> InferredType {
        if self.is_exact() {
            let n = self.slots().len() as i64;
            let idx = if i < 0 { n + i as i64 } else { i as i64 };
            return if idx < 0 || idx >= n { InferredType::Undef } else { value(&self.slots()[idx as usize]) };
        }
        let (p, r, x) = (self.prefix(), self.rest(), self.suffix());
        let (pl, rl, xl) = (p.len() as i64, r.len() as i64, x.len() as i64);
        let mut reach: Vec<InferredType> = Vec::new();
        if i >= 0 {
            let i = i as i64;
            if i < pl {
                return value(&p[i as usize]);
            }
            let off = i - pl;
            reach.push(present(&r[(off % rl) as usize]));
            // Suffix slot `j` sits `j` past some whole number of groups.
            reach.extend(x.iter().enumerate().filter(|(j, _)| (off - *j as i64) >= 0 && (off - *j as i64) % rl == 0).map(|(_, h)| present(h)));
        } else {
            let k = -(i as i64);
            if k <= xl {
                return value(&x[(xl - k) as usize]);
            }
            let back = k - xl;
            reach.push(present(&r[(rl - 1 - (back - 1) % rl) as usize]));
            // Prefix slot `j` sits `pl - j` before the rest, past some whole
            // number of groups.
            reach.extend(
                p.iter()
                    .enumerate()
                    .filter(|(j, _)| {
                        let d = back - (pl - *j as i64);
                        d >= 0 && d % rl == 0
                    })
                    .map(|(_, h)| present(h)),
            );
        }
        InferredType::hoped(join_all(&reach, order).unwrap_or(InferredType::Unknown))
    }

    /// Any of the values it holds: the join of every slot.
    pub fn any_element(&self, order: &dyn TypeOrder) -> Option<InferredType> {
        let values: Vec<InferredType> = self.slots().iter().map(present).collect();
        join_all(&values, order)
    }

    /// The list from index `n` on (`my ($a, @rest) = …`). Past the prefix
    /// the tail starts somewhere in the rest, how far in unknown, so one
    /// slot holds anything the rest or the suffix may.
    pub fn tail(&self, n: usize, order: &dyn TypeOrder) -> Seq {
        if self.is_exact() {
            let slots: Vec<Held> = self.slots().iter().skip(n).cloned().collect();
            return Seq::tuple(SharedSeq::new(slots), self.form);
        }
        let p = self.prefix();
        if n <= p.len() {
            return Seq::new(p[n..].to_vec(), self.rest().to_vec(), self.suffix().to_vec(), self.form);
        }
        let all: Vec<InferredType> = self.rest().iter().chain(self.suffix()).map(present).collect();
        Seq::new(Vec::new(), vec![Held::new(join_all(&all, order).unwrap_or(InferredType::Unknown))], Vec::new(), self.form)
    }

    /// This list as the keyed shape its positions make, where a list is a
    /// map (`Subsumption::ListIntoMap`): each prefix slot under its index,
    /// and the rest and the suffix, whose positions are not known, a rest
    /// of (integer, any of their values).
    pub fn as_keyed(&self, order: &dyn TypeOrder) -> InferredType {
        let keys = self.prefix().iter().enumerate().map(|(i, h)| (i.to_string(), Some(h.clone()))).collect::<Vec<_>>();
        let rest = (!self.is_exact()).then(|| {
            let values: Vec<InferredType> = self.rest().iter().chain(self.suffix()).map(present).collect();
            KeyRest { key: Held::new(InferredType::Numeric), value: Held::new(join_all(&values, order).unwrap_or(InferredType::Unknown)) }
        });
        InferredType::HashWithKeys { keys: SharedKeys::new(keys), rest, form: self.form }
    }

    /// How many values this gives where a list is read: a reference is one.
    fn values_given(&self) -> ListValues {
        if self.form == ListForm::Ref {
            return ListValues::Exactly(1);
        }
        if self.is_exact() {
            return ListValues::Exactly(self.slots().len() as u32);
        }
        let fixed = self.prefix().len() + self.suffix().len();
        if fixed % 2 == 0 && self.rest().len() % 2 == 0 {
            ListValues::Even
        } else {
            ListValues::Any
        }
    }

    /// The list `entries` give where each is read as the values it gives
    /// (`return (1, @rows)`, `[$x, f()]`): a list of values splices in, a
    /// hash its pairs, anything else is one value. After a list of unknown
    /// length the entries are a suffix; after two, one rest slot holds
    /// anything between them.
    // TODO(unmeasured-call-entries): an entry whose type says nothing counts
    // as one value, so the positions after a call nothing types are taken as
    // known. Rule: such an entry, when it is a call, opens every position
    // after it (`T|…`) instead.
    pub fn measured(entries: Vec<InferredType>, form: ListForm, order: &dyn TypeOrder) -> Seq {
        let mut prefix: Vec<Held> = Vec::new();
        let mut rest: Vec<Held> = Vec::new();
        let mut suffix: Vec<Held> = Vec::new();
        for t in entries {
            let Some(s) = t.spread(order) else {
                (if rest.is_empty() { &mut prefix } else { &mut suffix }).push(Held::new(t));
                continue;
            };
            (if rest.is_empty() { &mut prefix } else { &mut suffix }).extend(s.prefix().iter().cloned());
            if s.is_exact() {
                continue;
            }
            if rest.is_empty() {
                rest = s.rest().to_vec();
            } else {
                let all: Vec<InferredType> = rest.iter().chain(&suffix).chain(s.rest()).map(present).collect();
                rest = vec![Held::new(join_all(&all, order).unwrap_or(InferredType::Unknown))];
                suffix.clear();
            }
            suffix.extend(s.suffix().iter().cloned());
        }
        Seq::new(prefix, rest, suffix, form)
    }
}

impl InferredType {
    /// The values this gives where a list is read, when it gives other than
    /// one: a list of values, or a hash's pairs (a key and any of its
    /// values, as many pairs as it has keys when every key is proven, else
    /// a rest of pairs).
    pub(crate) fn spread(&self, order: &dyn TypeOrder) -> Option<Seq> {
        match self {
            InferredType::Sequence(s) if s.form == ListForm::Values => Some(s.clone()),
            InferredType::HashWithKeys { keys, rest, form: ListForm::Values } => {
                let values: Vec<InferredType> = keys
                    .iter()
                    .map(|(_, v)| v.as_ref().map_or(InferredType::Unknown, present))
                    .chain(rest.iter().map(|r| present(&r.value)))
                    .collect();
                let key = rest.as_ref().map_or(InferredType::String, |r| join(&InferredType::String, &present(&r.key), order));
                let pair = [Held::new(key), Held::new(join_all(&values, order).unwrap_or(InferredType::Unknown))];
                let proven = rest.is_none() && keys.iter().all(|(_, v)| !v.as_ref().is_some_and(Held::is_hoped));
                Some(if proven {
                    Seq::tuple(SharedSeq::new(keys.iter().flat_map(|_| pair.iter().cloned()).collect()), ListForm::Values)
                } else {
                    Seq::new(Vec::new(), pair.to_vec(), Vec::new(), ListForm::Values)
                })
            }
            // A spread reads the list, and a read into a pass still being
            // solved reads it as far as it is solved: a pass among the
            // values this may be gives the values it has so far, and one
            // not solved at all gives none yet. Taken for one value, the
            // list's values would be held in a slot by the pass's name.
            InferredType::Pending { so_far: Some(t), .. } => t.spread(order),
            InferredType::Union(arms) => {
                let unsolved = |a: &&InferredType| matches!(a, InferredType::Pending { so_far: None, .. });
                let spreads: Vec<Seq> = arms.iter().filter(|a| !unsolved(a)).map(|a| a.spread(order)).collect::<Option<_>>()?;
                if spreads.is_empty() {
                    return None;
                }
                let refs: Vec<&Seq> = spreads.iter().collect();
                Some(match merge_seqs(&refs, order, &mut |_| {}) {
                    InferredType::Sequence(s) => s,
                    _ => Seq::new(Vec::new(), vec![Held::new(InferredType::Unknown)], Vec::new(), ListForm::Values),
                })
            }
            _ => None,
        }
    }

    /// How many values this gives where a list is read (a call among a
    /// call's arguments): a list of values its length, a hash twice its
    /// keys, a list or hash of unknown length some number (an even one for
    /// pairs), and anything else one value.
    pub fn list_values(&self) -> ListValues {
        match self {
            InferredType::Union(arms) => {
                let mut counts = arms.iter().map(InferredType::list_values);
                let first = counts.next().unwrap_or(ListValues::Exactly(1));
                counts.fold(first, |a, b| match (a, b) {
                    _ if a == b => a,
                    (ListValues::Any, _) | (_, ListValues::Any) => ListValues::Any,
                    _ if [a, b].iter().all(|c| matches!(c, ListValues::Even) || matches!(c, ListValues::Exactly(n) if n % 2 == 0)) => {
                        ListValues::Even
                    }
                    _ => ListValues::Any,
                })
            }
            InferredType::Hopefully(inner) => inner.list_values(),
            other => other.spread(&Unordered).map_or(ListValues::Exactly(1), |s| s.values_given()),
        }
    }

    /// What `->[i]` reads off this value (`Seq::element_at`); through a list
    /// that may be absent, a value that may be. `None` for a value that is
    /// no list, or a slot nothing types.
    pub fn element(&self, i: i32, order: &dyn TypeOrder) -> Option<InferredType> {
        match self {
            InferredType::Sequence(seq) => Some(seq.element_at(i, order)).filter(|t| !matches!(t, InferredType::Unknown)),
            InferredType::Hopefully(inner) => inner.element(i, order).map(InferredType::hoped),
            _ => None,
        }
    }

    /// The list from index `n` on, for a value that is a list.
    pub fn tail(&self, n: usize, order: &dyn TypeOrder) -> Option<InferredType> {
        match self {
            InferredType::Sequence(seq) => Some(InferredType::Sequence(seq.tail(n, order))),
            InferredType::ArrayRef => Some(InferredType::ArrayRef),
            InferredType::Hopefully(inner) => inner.tail(n, order).map(InferredType::hoped),
            _ => None,
        }
    }
}

impl InferredType {
    /// Any of the values a collection holds, as an iteration reads them: a
    /// list's slots, a keyed shape's values. A class value answers by its
    /// language's iteration protocol, which the registry reads.
    pub fn any_element(&self, order: &dyn TypeOrder) -> Option<InferredType> {
        match self {
            InferredType::Sequence(seq) => seq.any_element(order),
            InferredType::HashWithKeys { keys, rest, .. } => {
                let values: Vec<InferredType> = keys
                    .iter()
                    .map(|(_, v)| v.as_ref().map_or(InferredType::Unknown, present))
                    .chain(rest.iter().map(|r| present(&r.value)))
                    .collect();
                join_all(&values, order)
            }
            InferredType::Hopefully(inner) => inner.any_element(order),
            _ => None,
        }
    }

    /// Any of a collection's keys: a list's are its positions, a keyed
    /// shape's are strings or its rest's key.
    pub fn any_key(&self, order: &dyn TypeOrder) -> Option<InferredType> {
        match self {
            InferredType::Sequence(_) => Some(InferredType::Numeric),
            InferredType::HashWithKeys { rest, .. } => {
                Some(rest.as_ref().map_or(InferredType::String, |r| join(&InferredType::String, &present(&r.key), order)))
            }
            InferredType::Hopefully(inner) => inner.any_key(order),
            _ => None,
        }
    }
}

impl InferredType {
    /// The values a spread gives where it stands in a literal: a list's
    /// slots as written, a map's values at no known position, any other
    /// value (a class a protocol iterates) values nothing counts.
    pub fn splice(&self, order: &dyn TypeOrder) -> InferredType {
        let values = |rest: Vec<InferredType>| {
            let one = join_all(&rest, order).unwrap_or(InferredType::Unknown);
            InferredType::Sequence(Seq::new(Vec::new(), vec![Held::new(one)], Vec::new(), ListForm::Values))
        };
        match self.without_hope() {
            InferredType::Sequence(seq) => {
                let mut seq = seq.clone();
                seq.form = ListForm::Values;
                InferredType::Sequence(seq)
            }
            InferredType::HashWithKeys { .. } => values(self.any_element(order).into_iter().collect()),
            _ => values(Vec::new()),
        }
    }

    /// What a pass of a loop binds where a map iterates its keys: a map's
    /// key, any other container's element.
    pub fn any_entry(&self, order: &dyn TypeOrder) -> Option<InferredType> {
        match self.without_hope() {
            InferredType::HashWithKeys { .. } | InferredType::HashRef => self.any_key(order),
            _ => self.any_element(order),
        }
    }
}

/// The containers a declaration states (`ArrayRef[Int]`, `list[int]`,
/// `tuple[int, str]`, `dict[str, int]`, `Dict[a => Int]`).
impl InferredType {
    /// A list of any length, each value `elem`.
    pub fn list_of(elem: InferredType, form: ListForm) -> InferredType {
        InferredType::Sequence(Seq::new(vec![], vec![Held::new(elem)], vec![], form))
    }

    /// A list of exactly these values, in order, then (with `rest`) any
    /// number of `rest`.
    pub fn tuple_of(slots: Vec<InferredType>, rest: Option<InferredType>, form: ListForm) -> InferredType {
        let rest = rest.into_iter().map(Held::new).collect();
        InferredType::Sequence(Seq::new(slots.into_iter().map(Held::new).collect(), rest, vec![], form))
    }

    /// A tuple as a declaration spells it, entry by entry: a list of
    /// values among them splices in (`Tuple[Int, Slurpy[ArrayRef[Str]]]`),
    /// and from the first entry that may be absent (`Optional[Str]`) on, the
    /// entries are one rest — a slot that may be missing is a rest's.
    pub fn declared_tuple(entries: Vec<InferredType>, form: ListForm) -> InferredType {
        let order = &Unordered;
        let Some(first_hoped) = entries.iter().position(|t| matches!(t, InferredType::Hopefully(_))) else {
            return InferredType::Sequence(Seq::measured(entries, form, order));
        };
        let mut entries = entries;
        let optional: Vec<InferredType> = entries
            .split_off(first_hoped)
            .into_iter()
            .map(|t| match t {
                InferredType::Hopefully(inner) => *inner,
                t => match t.spread(order) {
                    Some(s) => s.any_element(order).unwrap_or(InferredType::Unknown),
                    None => t,
                },
            })
            .collect();
        let rest = join_all(&optional, order).unwrap_or(InferredType::Unknown);
        entries.push(InferredType::Sequence(Seq::new(vec![], vec![Held::new(rest)], vec![], ListForm::Values)));
        InferredType::Sequence(Seq::measured(entries, form, order))
    }

    /// A map from `key` to `value`, no key named.
    pub fn map_of(key: InferredType, value: InferredType, form: ListForm) -> InferredType {
        InferredType::HashWithKeys {
            keys: SharedKeys::new(vec![]),
            rest: Some(KeyRest { key: Held::new(key), value: Held::new(value) }),
            form,
        }
    }

    /// A shape of these keys (a key whose value may be absent states
    /// `Hopefully<T>`), then (with `rest`) any other key of that value.
    pub fn shape_of(keys: Vec<(String, InferredType)>, rest: Option<(InferredType, InferredType)>, form: ListForm) -> InferredType {
        let mut keys: Vec<_> = keys.into_iter().map(|(k, v)| (k, Some(Held::new(v)))).collect();
        keys.sort_by(|x, y| x.0.cmp(&y.0));
        InferredType::HashWithKeys {
            keys: SharedKeys::new(keys),
            rest: rest.map(|(k, v)| KeyRest { key: Held::new(k), value: Held::new(v) }),
            form,
        }
    }
}
