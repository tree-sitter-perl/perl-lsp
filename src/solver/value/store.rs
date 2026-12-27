//! The value store: one solver store that outlives a single question, for
//! the closed values its holder lowers, writes and reads back. A shared list
//! is lowered once, a write laid once (`Store::extend`'s memo) and a node
//! read back once, for as long as the holder keeps the store.
//!
//! What it charges the asker's query is a function of what it was asked
//! (`Charge`), never of the cells it made: those depend on what earlier
//! questions left in it, and where a query is cut must not.

use super::lower::{Lower, LowerMemo};
use super::lower::{held_size, printed_size};
use super::{Kinds, Value};
use crate::solver::arms::Arms;
use crate::solver::graph::{SolveConfig, Step, Store, N};
use crate::solver::shared::Shared;
use crate::solver::HashMap;

/// Bytes a store may hold past what its first question left in it before it
/// starts afresh: a store is a memo, so starting afresh costs time, never an
/// answer. Every worker holds one, so a process holds this many times its
/// workers.
pub const VALUE_STORE_BYTES: u64 = 4 << 20;

pub struct ValueStore<K: Kinds> {
    store: Store,
    memo: LowerMemo<K>,
    /// Each node read back whole, with the least budget it was and the
    /// names it was read by. A read is served again under that budget or
    /// more: the walk that cuts costs more than what it prints, so what was
    /// printed does not say which smaller ones would (Lean:
    /// `Afresh.least_exact`, `printed_wrong`).
    read: HashMap<N, Kept<K>>,
    /// Each node whose read was cut, with the largest budget that cut it:
    /// a read under no more is cut again, without printing it again.
    cut: HashMap<N, usize>,
    /// Each value opened, by its base and the writes through it (`opened`).
    opens: HashMap<(N, Vec<Vec<Step>>), N>,
    /// Bytes `read`, `cut` and `opens` hold, an estimate: a value by the nodes it
    /// holds, so a list two reads share is counted at both.
    read_bytes: u64,
    /// What the store held once its first question was answered.
    opened_at: Option<u64>,
}

/// A value read back (`ValueStore::read`).
struct Kept<K: Kinds> {
    value: Option<Value<K>>,
    budget: usize,
    names: super::lower::CellNames<K>,
}

/// A closed write's answer (`ValueStore::write`).
pub enum Written<K: Kinds> {
    Value(Option<Value<K>>),
    /// A value had no spelling: the store does not hold what was asked.
    Refused,
    /// The answer prints past the budget.
    Cut,
    /// The write looked into right sides nobody has typed yet (by their
    /// spelling, `opaque_text`): exact only once they are typed.
    Lazy(Vec<String>),
}

impl<K: Kinds> ValueStore<K> {
    /// A store under `cfg`; it charges by what it is asked, never per cell.
    pub fn new(cfg: SolveConfig) -> ValueStore<K> {
        ValueStore {
            store: Store::with_config(SolveConfig { metered: false, ..cfg }),
            memo: LowerMemo::default(),
            read: HashMap::default(),
            cut: HashMap::default(),
            read_bytes: 0,
            opened_at: None,
            opens: HashMap::default(),
        }
    }

    /// Bytes the store holds: its cells, the lowered lists its memo keeps
    /// alive, and the values and cuts it has read back.
    pub fn held(&self) -> u64 {
        self.store.held.saturating_add(self.memo.bytes()).saturating_add(self.read_bytes)
    }

    /// `base` with `value` written at `path` (`None`: a write nothing
    /// typed), read back within `budget` printed nodes.
    pub fn write(&mut self, base: &Value<K>, path: Vec<Step>, value: Option<&Value<K>>, budget: usize) -> Written<K> {
        let mut lower = Lower::with_memo(&mut self.store, std::mem::take(&mut self.memo));
        let bn = lower.closed(base);
        let vn = match value {
            Some(v) => lower.closed(v),
            None => lower.store.novalue,
        };
        let refused = lower.refused;
        self.memo = lower.into_memo();
        if refused {
            return Written::Refused;
        }
        let n = self.store.extend(bn, path, vn);
        self.store.settle();
        let lazy = self.store.lazy_written(n);
        if !lazy.is_empty() {
            return Written::Lazy(lazy);
        }
        match self.read(n, budget) {
            Some(v) => Written::Value(v),
            None => Written::Cut,
        }
    }

    /// The value of `n`, or `None` where it prints past `budget` nodes.
    fn read(&mut self, n: N, budget: usize) -> Option<Option<Value<K>>> {
        let n = self.store.resolve(n);
        if let Some(kept) = self.read.get(&n) {
            if kept.budget <= budget && kept.names == *self.memo.names() {
                crate::util::ghost_stats::count("value_store.read_hit");
                return Some(kept.value.clone());
            }
        }
        if self.cut.get(&n).is_some_and(|b| budget <= *b) {
            crate::util::ghost_stats::count("value_store.cut_hit");
            return None;
        }
        crate::util::ghost_stats::count("value_store.read_miss");
        self.store.cfg.print_budget = budget;
        let cut_before = self.store.stats.print_cut;
        let names = self.memo.names();
        let cell_tags: Vec<(N, u32)> = names.iter().enumerate().map(|(i, (c, _))| (*c, i as u32)).collect();
        let name = |tags: &[u32]| super::DefName::agreed(tags.iter().filter_map(|&t| names.get(t as usize).map(|(_, n)| n.clone())));
        let v = self.store.read_back::<K>(&[n], &[None], &cell_tags, Some(&name)).pop().flatten();
        if self.store.stats.print_cut > cut_before {
            let cuts = self.cut.len();
            let b = self.cut.entry(n).or_insert(budget);
            *b = (*b).max(budget);
            if self.cut.len() > cuts {
                self.read_bytes = self.read_bytes.saturating_add(std::mem::size_of::<(N, usize)>() as u64);
            }
            return None;
        }
        let kept = Kept { value: v.clone(), budget, names: names.clone() };
        let holds = |k: &Kept<K>| {
            use std::mem::size_of;
            (size_of::<(N, Kept<K>)>() + size_of_val(&k.names[..]) + k.value.as_ref().map_or(0, held_size) * size_of::<Value<K>>()) as u64
        };
        self.read_bytes = self.read_bytes.saturating_add(holds(&kept));
        if let Some(old) = self.read.insert(n, kept) {
            self.read_bytes = self.read_bytes.saturating_sub(holds(&old));
        }
        Some(v)
    }
}

/// A join's answer (`ValueStore::join`).
pub enum Joined<K: Kinds> {
    Value(Value<K>),
    /// A value had no spelling.
    Refused,
    /// The answer prints past the budget.
    Cut,
    /// The asker's class order answers a pair otherwise than the one the
    /// store joined by: its memos hold joins of another order.
    Reordered,
}

impl<K: Kinds> ValueStore<K> {
    /// The join of `values` under `order`, read back within `budget`
    /// printed nodes. The classes the values name are ordered first
    /// (`Core::order_classes`), so the store's join absorbs a class under
    /// its ancestor as the order says.
    pub fn join(&mut self, values: &[&Value<K>], order: &dyn crate::solver::order::TypeOrder, budget: usize) -> Joined<K> {
        if !self.orders(values, order) {
            return Joined::Reordered;
        }
        let mut lower = Lower::with_memo(&mut self.store, std::mem::take(&mut self.memo));
        let ns: Vec<N> = values.iter().map(|v| lower.closed(v)).collect();
        let refused = lower.refused;
        self.memo = lower.into_memo();
        if refused {
            return Joined::Refused;
        }
        let n = self.store.join(&ns);
        self.store.settle();
        match self.read(n, budget) {
            Some(Some(v)) => Joined::Value(v),
            Some(None) => Joined::Value(Value::Never),
            None => Joined::Cut,
        }
    }
}

impl<K: Kinds> ValueStore<K> {
    /// `base` after writes through `paths`, no value written, each any
    /// number of times and in any order: the least value that holds `base`
    /// and what each write leaves on it. `None` where a write
    /// looks into a right side put off, which only the asker can type.
    pub fn opened(&mut self, base: &Value<K>, paths: &[Vec<Step>], order: &dyn crate::solver::order::TypeOrder, budget: usize) -> Option<Joined<K>> {
        if !self.orders(&[base], order) {
            return Some(Joined::Reordered);
        }
        let mut lower = Lower::with_memo(&mut self.store, std::mem::take(&mut self.memo));
        let bn = lower.closed(base);
        let refused = lower.refused;
        self.memo = lower.into_memo();
        if refused {
            return Some(Joined::Refused);
        }
        let nothing = self.store.novalue;
        let mut opened = Vec::with_capacity(paths.len());
        let key = (bn, paths.to_vec());
        let n = match self.opens.get(&key) {
            Some(&n) => n,
            None => {
                let n = self.store.least(|store, n| {
                    opened.extend(paths.iter().map(|path| store.extend(n, path.clone(), nothing)));
                    let arms: Vec<_> = std::iter::once(bn).chain(opened.iter().copied()).collect();
                    store.join(&arms)
                });
                if opened.iter().any(|w| !self.store.lazy_written(*w).is_empty()) {
                    return None;
                }
                let steps: usize = paths.iter().map(Vec::len).sum();
                self.read_bytes = self.read_bytes.saturating_add((std::mem::size_of_val(&key) + steps * std::mem::size_of::<Step>()) as u64);
                self.opens.insert(key, n);
                n
            }
        };
        Some(match self.read(n, budget) {
            Some(Some(v)) => Joined::Value(v),
            Some(None) => Joined::Value(Value::Never),
            None => Joined::Cut,
        })
    }

    /// What `path` reads off `base`, read back within `budget` printed
    /// nodes. Joins under `order`, as `join` does.
    pub fn part(&mut self, base: &Value<K>, path: &[Step], order: &dyn crate::solver::order::TypeOrder, budget: usize) -> Joined<K> {
        if !self.orders(&[base], order) {
            return Joined::Reordered;
        }
        let mut lower = Lower::with_memo(&mut self.store, std::mem::take(&mut self.memo));
        let bn = lower.closed(base);
        let refused = lower.refused;
        self.memo = lower.into_memo();
        if refused {
            return Joined::Refused;
        }
        let n = self.store.read(bn, path);
        self.store.settle();
        match self.read(n, budget) {
            Some(Some(v)) => Joined::Value(v),
            Some(None) => Joined::Value(Value::Never),
            None => Joined::Cut,
        }
    }

    /// Orders the classes `values` name as `order` says; `false` where the
    /// store already holds joins of another order.
    fn orders(&mut self, values: &[&Value<K>], order: &dyn crate::solver::order::TypeOrder) -> bool {
        let mut classes = std::collections::BTreeSet::new();
        for v in values {
            v.for_each_class_name(&mut |c| {
                if !classes.contains(c) {
                    classes.insert(c.to_string());
                }
            });
        }
        classes.len() <= 1 || self.store.order_classes(classes.iter().map(|c| order.ancestry(c)).collect())
    }
}

/// What a system solved to (`ValueStore::solved`), as `Closed`.
enum Solved<K: Kinds> {
    Values(Vec<Option<Value<K>>>),
    Refused,
    Cut,
}

/// A close's answer (`ValueStore::close`).
pub enum Closed<K: Kinds> {
    /// Each pass's value, then each holder's; `None` for one that is
    /// nothing at all (a pass that answered nothing but itself).
    Values(Vec<Option<Value<K>>>, Vec<Option<Value<K>>>),
    /// A value had no spelling, or a hold the system cannot read (a
    /// reader's copy of a pass it closes).
    Refused,
    /// The answer prints past the budget.
    Cut,
    /// As `Joined::Reordered`.
    Reordered,
}

impl<K: Kinds> ValueStore<K> {
    /// Close `passes` (each over its body; `None`: it answered nothing) and
    /// read every holder with them closed: one system, each pass an
    /// unknown equal to its body and each holder an unknown equal to
    /// itself, solved to its least fixed point. A pass a value holds and
    /// the system does not close stays a name, the value's own atom.
    /// `names` name what a pass's value and a holder's are the values of,
    /// in that order.
    pub fn close(
        &mut self,
        passes: &[(u32, Option<&Value<K>>)],
        holders: &[&Value<K>],
        names: &[Option<super::DefName<K>>],
        order: &dyn crate::solver::order::TypeOrder,
        budget: usize,
    ) -> Closed<K> {
        let named: Vec<&Value<K>> = passes.iter().filter_map(|p| p.1).chain(holders.iter().copied()).collect();
        if !self.orders(&named, order) {
            return Closed::Reordered;
        }
        let unknowns: HashMap<u32, u32> = passes.iter().enumerate().map(|(i, (p, _))| (*p, i as u32)).collect();
        let mut keyer = super::lower::Keyer::<K>::leaving_free(&unknowns, (passes.len() + holders.len()) as u32);
        keyer.count_lists(&passes.iter().filter_map(|p| p.1).chain(holders.iter().copied()).collect::<Vec<_>>());
        let mut terms = Vec::with_capacity(passes.len() + holders.len());
        for v in passes.iter().map(|p| p.1).chain(holders.iter().map(|h| Some(*h))) {
            terms.push(match v {
                Some(v) => match keyer.term(v) {
                    Ok(t) => Some(t),
                    Err(_) => return Closed::Refused,
                },
                None => None,
            });
        }
        let roots = terms.len();
        terms.extend(keyer.shared_eqs().into_iter().map(Some));
        let mut read = match self.solved(&terms, roots, names, budget) {
            Solved::Values(read) => read,
            Solved::Refused => return Closed::Refused,
            Solved::Cut => return Closed::Cut,
        };
        let holders = read.split_off(passes.len());
        Closed::Values(read, holders)
    }

    /// Each shape of a recursion as it stands after `defs` was rewritten:
    /// two of its shapes may now be the same value, and a union may hold
    /// arms nobody joined. Each shape is an unknown and each reference back
    /// the shape's, solved to the least fixed point.
    pub fn resettled(&mut self, defs: &Shared<Value<K>>, names: &[Option<super::DefName<K>>], order: &dyn crate::solver::order::TypeOrder, budget: usize) -> Closed<K> {
        if !self.orders(&defs.iter().collect::<Vec<_>>(), order) {
            return Closed::Reordered;
        }
        let none = HashMap::default();
        let Ok(terms) = super::lower::Keyer::<K>::leaving_free(&none, 0).shapes(defs) else { return Closed::Refused };
        let terms: Vec<Option<super::lower::KTerm<K>>> = terms.into_iter().map(Some).collect();
        match self.solved(&terms, defs.len(), names, budget) {
            Solved::Values(read) => Closed::Values(read, Vec::new()),
            Solved::Refused => Closed::Refused,
            Solved::Cut => Closed::Cut,
        }
    }

    /// The least fixed point of `terms`, each the equation of the unknown it
    /// stands at (`None`: nothing), read back for the first `roots_len` of
    /// them. `names` name what those are the values of.
    fn solved(&mut self, terms: &[Option<super::lower::KTerm<K>>], roots_len: usize, names: &[Option<super::DefName<K>>], budget: usize) -> Solved<K> {
        use crate::solver::solve::{solve_system, Solver, System};
        let mut sys = System::default();
        let mut lower = Lower::with_memo(&mut self.store, std::mem::take(&mut self.memo));
        for (i, t) in terms.iter().enumerate() {
            let i = i as u32;
            sys.unknowns.push(i);
            sys.rank.insert(i, i as usize);
            sys.eqs.insert(i, match t {
                Some(t) => lower.term(t),
                None => crate::solver::term::val(lower.store.bottom),
            });
        }
        let refused = lower.refused;
        self.memo = lower.into_memo();
        if refused {
            return Solved::Refused;
        }
        let sol = solve_system(&mut Solver::new(&mut self.store), &sys, None);
        let roots: Vec<N> = (0..roots_len as u32).map(|i| sol.get(&i).copied().unwrap_or(self.store.unknown)).collect();
        self.store.cfg.print_budget = budget;
        let cut_before = self.store.stats.print_cut;
        let base = self.memo.names().len() as u32;
        let mut cell_tags: Vec<(N, u32)> = self.memo.names().iter().enumerate().map(|(i, (c, _))| (*c, i as u32)).collect();
        let mut tags = vec![None; roots.len()];
        for (i, name) in names.iter().enumerate().take(roots.len()) {
            if name.is_some() {
                tags[i] = Some(base + i as u32);
                cell_tags.push((roots[i], base + i as u32));
            }
        }
        let held = self.memo.names();
        let name = |t: &[u32]| {
            super::DefName::agreed(t.iter().filter_map(|&t| match t.checked_sub(base) {
                None => held.get(t as usize).map(|(_, n)| n.clone()),
                Some(i) => names.get(i as usize).cloned().flatten(),
            }))
        };
        let read = self.store.read_back::<K>(&roots, &tags, &cell_tags, Some(&name));
        if self.store.stats.print_cut > cut_before {
            return Solved::Cut;
        }
        Solved::Values(read)
    }

    /// `lists`, each a list of one form, as one list that holds each of them
    /// (`Store::one_list`).
    pub fn one_list(&mut self, lists: &[&Value<K>], order: &dyn crate::solver::order::TypeOrder, budget: usize) -> Joined<K> {
        if !self.orders(lists, order) {
            return Joined::Reordered;
        }
        let mut lower = Lower::with_memo(&mut self.store, std::mem::take(&mut self.memo));
        let ns: Vec<N> = lists.iter().map(|v| lower.closed(v)).collect();
        let refused = lower.refused;
        self.memo = lower.into_memo();
        if refused {
            return Joined::Refused;
        }
        let n = self.store.one_list(&ns);
        self.store.settle();
        match self.read(n, budget) {
            Some(Some(v)) => Joined::Value(v),
            Some(None) => Joined::Value(Value::Never),
            None => Joined::Cut,
        }
    }
}

/// The join of `values` in a store of its own, with every widening its
/// rounds made (`Core::widen_log`): a memo would answer a join it held
/// without widening again, so a trace never reads a shared store.
pub fn join_traced<K: Kinds>(values: &[&Value<K>], order: &dyn crate::solver::order::TypeOrder) -> Option<(Value<K>, Vec<super::join::Widening<K>>)> {
    use crate::solver::graph::{Val, Widened};
    let cfg = SolveConfig { rules: crate::solver::graph::LangRules::of(order), ..SolveConfig::new(K::engine()) };
    let mut vs = ValueStore::<K>::new(cfg);
    vs.store.widen_log = Some(Vec::new());
    let budget = values.iter().map(|v| printed_size(*v)).fold(crate::solver::graph::PRINT_BUDGET, usize::saturating_add);
    let v = match vs.join(values, order, budget) {
        Joined::Value(v) => v,
        Joined::Refused | Joined::Cut | Joined::Reordered => return None,
    };
    let log = vs.store.widen_log.take().unwrap_or_default();
    let mut read = |arms: Vec<crate::solver::graph::Arm>| -> Option<Vec<Value<K>>> {
        arms.into_iter()
            .map(|a| {
                let n = vs.store.done(Val { arms: Arms::one(a), ..Val::default() });
                vs.read(n, usize::MAX).flatten()
            })
            .collect()
    };
    let mut steps = Vec::with_capacity(log.len());
    for w in log {
        steps.push(match w {
            Widened::Top(arms) => super::join::Widening::Top { members: read(arms)? },
            Widened::Merged(arms, to) => super::join::Widening::Merged { members: read(arms)?, to: read(vec![to])?.pop()? },
        });
    }
    Some((v, steps))
}

/// What a value store's question charges its query: the nodes it was
/// handed and the nodes it answered, a shared list once, so a memo hit
/// and a cold run charge alike.
pub fn charge<K: Kinds>(inputs: &[&Value<K>], answer: Option<&Value<K>>) {
    let work = inputs.iter().map(|v| held_size(*v) as u64).sum::<u64>() + answer.map_or(0, |v| held_size(v) as u64);
    crate::util::query_budget::charge(crate::util::query_budget::Cost { work, bytes: 0 });
}

/// The lattice a store's cells are laid under: the language's rules, the
/// width cap, and whether the class order withholds what other files declare
/// (`TypeOrder::withholds`).
type StoreKey = (crate::solver::graph::LangRules, usize, bool);

/// The value stores a holder keeps, one per lattice its writes run under
/// ([`StoreKey`]), so a write under another never reads its cells.
pub struct ValueStores<K: Kinds> {
    by: HashMap<StoreKey, ValueStore<K>>,
    cap: u64,
}

impl<K: Kinds> Default for ValueStores<K> {
    fn default() -> Self {
        ValueStores { by: HashMap::default(), cap: VALUE_STORE_BYTES }
    }
}

impl<K: Kinds> ValueStores<K> {
    /// `f` on the store for `cfg`'s lattice. A store past
    /// `VALUE_STORE_BYTES` starts afresh.
    /// The join of `values` under `order`, in the store for its lattice; a
    /// store whose class order the asker contradicts starts afresh.
    /// `None` where the store cannot hold or print the answer.
    pub fn join(&mut self, values: &[&Value<K>], order: &dyn crate::solver::order::TypeOrder, budget: usize) -> Option<Value<K>> {
        self.join_within(values, order, budget, crate::solver::graph::UNION_WIDTH_CAP)
    }

    /// [`Self::join`] under another cap on kinds: a step of a join its
    /// caller widens once, at the end, takes none.
    pub fn join_within(&mut self, values: &[&Value<K>], order: &dyn crate::solver::order::TypeOrder, budget: usize, width_cap: usize) -> Option<Value<K>> {
        self.joined(order, width_cap, &mut |store| store.join(values, order, budget))
    }

    /// `ValueStore::one_list`, as `join`.
    pub fn one_list(&mut self, lists: &[&Value<K>], order: &dyn crate::solver::order::TypeOrder, budget: usize) -> Option<Value<K>> {
        self.joined(order, crate::solver::graph::UNION_WIDTH_CAP, &mut |store| store.one_list(lists, order, budget))
    }

    /// `ValueStore::part`, as `join`.
    pub fn part(&mut self, base: &Value<K>, path: &[Step], order: &dyn crate::solver::order::TypeOrder, budget: usize) -> Option<Value<K>> {
        self.joined(order, crate::solver::graph::UNION_WIDTH_CAP, &mut |store| store.part(base, path, order, budget))
    }

    /// `ValueStore::opened`, as `join`; `None` also where a write looks into
    /// a right side put off.
    pub fn opened(&mut self, base: &Value<K>, paths: &[Vec<Step>], order: &dyn crate::solver::order::TypeOrder, budget: usize) -> Option<Value<K>> {
        self.joined(order, crate::solver::graph::UNION_WIDTH_CAP, &mut |store| store.opened(base, paths, order, budget).unwrap_or(Joined::Refused))
    }

    fn joined(&mut self, order: &dyn crate::solver::order::TypeOrder, width_cap: usize, ask: &mut dyn FnMut(&mut ValueStore<K>) -> Joined<K>) -> Option<Value<K>> {
        let cfg = SolveConfig { width_cap, rules: crate::solver::graph::LangRules::of(order), ..SolveConfig::new(K::engine()) };
        for _ in 0..2 {
            match self.under(cfg.clone(), order, &mut *ask) {
                Joined::Value(v) => return Some(v),
                Joined::Refused | Joined::Cut => return None,
                Joined::Reordered => {
                    crate::util::ghost_stats::count("value_store.order_reset");
                    self.by.remove(&(cfg.rules, cfg.width_cap, order.withholds()));
                }
            }
        }
        None
    }

    /// `ValueStore::close` in the store for the asker's lattice; `None`
    /// where the store cannot hold, read or print the answer.
    pub fn close(
        &mut self,
        passes: &[(u32, Option<&Value<K>>)],
        holders: &[&Value<K>],
        names: &[Option<super::DefName<K>>],
        order: &dyn crate::solver::order::TypeOrder,
        budget: usize,
    ) -> Option<(Vec<Option<Value<K>>>, Vec<Option<Value<K>>>)> {
        self.closed(order, &mut |store| store.close(passes, holders, names, order, budget))
    }

    /// `ValueStore::resettled`, as `close`.
    pub fn resettled(&mut self, defs: &Shared<Value<K>>, names: &[Option<super::DefName<K>>], order: &dyn crate::solver::order::TypeOrder, budget: usize) -> Option<Vec<Option<Value<K>>>> {
        self.closed(order, &mut |store| store.resettled(defs, names, order, budget)).map(|(shapes, _)| shapes)
    }

    fn closed(&mut self, order: &dyn crate::solver::order::TypeOrder, ask: &mut dyn FnMut(&mut ValueStore<K>) -> Closed<K>) -> Option<(Vec<Option<Value<K>>>, Vec<Option<Value<K>>>)> {
        let cfg = SolveConfig { rules: crate::solver::graph::LangRules::of(order), ..SolveConfig::new(K::engine()) };
        for _ in 0..2 {
            match self.under(cfg.clone(), order, &mut *ask) {
                Closed::Values(b, h) => return Some((b, h)),
                Closed::Refused | Closed::Cut => return None,
                Closed::Reordered => {
                    crate::util::ghost_stats::count("value_store.order_reset");
                    self.by.remove(&(cfg.rules, cfg.width_cap, order.withholds()));
                }
            }
        }
        None
    }

    #[cfg(test)]
    pub fn capped_at(cap: u64) -> Self {
        ValueStores { by: HashMap::default(), cap }
    }

    /// Bytes the stores hold between questions.
    pub fn held(&self) -> u64 {
        self.by.values().map(ValueStore::held).sum()
    }

    /// `f` on the store for `cfg`'s lattice under `order`. An order that
    /// withholds classes has a store of its own, and one that cut a union
    /// early (`TypeOrder::note_early_cut`) is not kept: a later question
    /// that met the cut cell would not hear of it.
    fn under<R>(&mut self, cfg: SolveConfig, order: &dyn crate::solver::order::TypeOrder, f: impl FnOnce(&mut ValueStore<K>) -> R) -> R {
        let key = (cfg.rules, cfg.width_cap, order.withholds());
        let (r, cut_early) = self.keyed(key, cfg, f);
        if order.withholds() && cut_early {
            self.by.remove(&key);
            order.note_early_cut();
        }
        r
    }

    /// `f` on the store for `cfg`'s lattice, for what no class order
    /// decides.
    pub fn with<R>(&mut self, cfg: SolveConfig, f: impl FnOnce(&mut ValueStore<K>) -> R) -> R {
        self.keyed((cfg.rules, cfg.width_cap, false), cfg, f).0
    }

    /// `f` on the store kept under `key`, and whether that store ever cut a
    /// union early.
    fn keyed<R>(&mut self, key: StoreKey, cfg: SolveConfig, f: impl FnOnce(&mut ValueStore<K>) -> R) -> (R, bool) {
        let store = self.by.entry(key).or_insert_with(|| ValueStore::new(cfg));
        let r = f(store);
        let cut_early = store.store.stats.cut_early > 0;
        // What one question lays it had to: the cap is on what a store keeps
        // past the one that opened it, so a run of questions about one value
        // larger than the cap still shares it.
        let held = store.held();
        if held - *store.opened_at.get_or_insert(held) > self.cap {
            crate::util::ghost_stats::count("value_store.reset");
            self.by.remove(&key);
        }
        (r, cut_early)
    }
}

#[cfg(test)]
#[path = "send_tests.rs"]
mod send_tests;
