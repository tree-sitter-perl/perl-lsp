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
use crate::solver::graph::{SolveConfig, Step, Store, N};
use std::collections::HashMap;

/// Bytes a store's cells may hold before it starts afresh: a store is a
/// memo, so starting afresh costs time, never an answer.
pub const VALUE_STORE_BYTES: u64 = 64 << 20;

pub struct ValueStore<K: Kinds> {
    store: Store,
    memo: LowerMemo<K>,
    /// Each node read back, with the nodes it printed: a read is served
    /// again only under a budget it fits.
    read: HashMap<N, (Option<Value<K>>, usize)>,
}

/// A closed write's answer (`ValueStore::write`).
pub enum Written<K: Kinds> {
    Value(Option<Value<K>>),
    /// A value had no spelling: the store does not hold what was asked.
    Refused,
    /// The answer prints past the budget.
    Cut,
}

impl<K: Kinds> ValueStore<K> {
    /// A store under `cfg`; it charges by what it is asked, never per cell.
    pub fn new(cfg: SolveConfig) -> ValueStore<K> {
        ValueStore {
            store: Store::with_config(SolveConfig { metered: false, ..cfg }),
            memo: LowerMemo::default(),
            read: HashMap::default(),
        }
    }

    /// Bytes the store's cells hold.
    pub fn held(&self) -> u64 {
        self.store.held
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
        match self.read(n, budget) {
            Some(v) => Written::Value(v),
            None => Written::Cut,
        }
    }

    /// The value of `n`, or `None` where it prints past `budget` nodes.
    fn read(&mut self, n: N, budget: usize) -> Option<Option<Value<K>>> {
        let n = self.store.resolve(n);
        if let Some((v, printed)) = self.read.get(&n) {
            if *printed <= budget {
                crate::util::ghost_stats::count("value_store.read_hit");
                return Some(v.clone());
            }
        }
        crate::util::ghost_stats::count("value_store.read_miss");
        self.store.cfg.print_budget = budget;
        let cut_before = self.store.stats.print_cut;
        let names = &self.memo.names;
        let cell_tags: Vec<(N, u32)> = names.iter().enumerate().map(|(i, (c, _))| (*c, i as u32)).collect();
        let name = |tags: &[u32]| tags.first().and_then(|t| names.get(*t as usize)).map(|(_, n)| n.clone());
        let v = self.store.read_back::<K>(&[n], &[None], &cell_tags, Some(&name)).pop().flatten();
        if self.store.stats.print_cut > cut_before {
            return None;
        }
        let printed = v.as_ref().map_or(0, printed_size);
        self.read.insert(n, (v.clone(), printed));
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
        let mut classes: Vec<String> = Vec::new();
        for v in values {
            v.for_each_class_name(&mut |c| {
                if !classes.iter().any(|x| x == c) {
                    classes.push(c.to_string());
                }
            });
        }
        if classes.len() > 1 && !self.store.order_classes(&classes, &mut |x, y| order.isa(x, y)) {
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
                let n = vs.store.done(Val { arms: vec![a], ..Val::default() });
                vs.read(n, usize::MAX).flatten()
            })
            .collect()
    };
    let mut steps = Vec::with_capacity(log.len());
    for w in log {
        steps.push(match w {
            Widened::Top(arms) => super::join::Widening::Top { members: read(arms)? },
            Widened::Seqs(arms, to) => super::join::Widening::Sequences { members: read(arms)?, to: read(vec![to])?.pop()? },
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

/// The value stores a holder keeps, one per lattice its writes run under
/// (`SolveConfig::rules` and the width cap): a store's cells are laid under
/// one lattice, so a write under another never reads them.
pub struct ValueStores<K: Kinds> {
    by: HashMap<(crate::solver::graph::LangRules, usize), ValueStore<K>>,
}

impl<K: Kinds> Default for ValueStores<K> {
    fn default() -> Self {
        ValueStores { by: HashMap::default() }
    }
}

impl<K: Kinds> ValueStores<K> {
    /// `f` on the store for `cfg`'s lattice. A store past
    /// `VALUE_STORE_BYTES` starts afresh.
    /// The join of `values` under `order`, in the store for its lattice; a
    /// store whose class order the asker contradicts starts afresh.
    /// `None` where the store cannot hold or print the answer.
    pub fn join(&mut self, values: &[&Value<K>], order: &dyn crate::solver::order::TypeOrder, budget: usize) -> Option<Value<K>> {
        let cfg = SolveConfig { rules: crate::solver::graph::LangRules::of(order), ..SolveConfig::new(K::engine()) };
        for _ in 0..2 {
            match self.with(cfg.clone(), |store| store.join(values, order, budget)) {
                Joined::Value(v) => return Some(v),
                Joined::Refused | Joined::Cut => return None,
                Joined::Reordered => {
                    crate::util::ghost_stats::count("value_store.order_reset");
                    self.by.remove(&(cfg.rules, cfg.width_cap));
                }
            }
        }
        None
    }

    pub fn with<R>(&mut self, cfg: SolveConfig, f: impl FnOnce(&mut ValueStore<K>) -> R) -> R {
        let key = (cfg.rules, cfg.width_cap);
        let store = self.by.entry(key).or_insert_with(|| ValueStore::new(cfg));
        let r = f(store);
        if store.held() > VALUE_STORE_BYTES {
            crate::util::ghost_stats::count("value_store.reset");
            self.by.remove(&key);
        }
        r
    }
}
