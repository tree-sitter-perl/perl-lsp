//! TERM per lab/IR.md, over closed values held in a [`Store`].

use super::graph::{Guard, On, Step, Store, N};
use std::collections::BTreeSet;
use super::HashMap;
use std::rc::Rc;

pub type T = Rc<Term>;

#[derive(Debug)]
pub enum Term {
    /// A closed value.
    Val(N),
    /// An unknown of the system.
    X(u32),
    Join(Vec<T>),
    Hash { form: u8, keys: Vec<(String, T)>, rest: Option<(T, T)>, made: bool },
    Seq { form: u8, slots: Vec<T>, rest: u32, made: bool },
    /// An object of the class `On` says, holding the term.
    Object(On, T),
    Read(T, Vec<Step>),
    Extend(T, Vec<Step>, T),
    /// `then` where the guard may hold on `subject`, else bottom.
    When(T, Guard, T),
    /// The first, each invocant of the class it holds replaced by the last.
    Settled(T, String, T),
}

/// A term is as deep as the value it was lowered from: each level hands
/// its children to a stack with room for them, so dropping a deep term
/// never recurses on one stack.
impl Drop for Term {
    fn drop(&mut self) {
        let mut kids: Vec<T> = Vec::new();
        match self {
            Term::Val(_) | Term::X(_) => return,
            Term::Join(ts) => kids = std::mem::take(ts),
            Term::Hash { keys, rest, .. } => {
                kids.extend(std::mem::take(keys).into_iter().map(|(_, t)| t));
                if let Some((a, b)) = rest.take() {
                    kids.push(a);
                    kids.push(b);
                }
            }
            Term::Seq { slots, .. } => kids = std::mem::take(slots),
            Term::Read(b, _) | Term::Object(_, b) => kids.push(std::mem::replace(b, leaf())),
            Term::Extend(b, _, v) | Term::When(b, _, v) | Term::Settled(b, _, v) => {
                kids.push(std::mem::replace(b, leaf()));
                kids.push(std::mem::replace(v, leaf()));
            }
        }
        crate::util::stack::with_stack_headroom(|| drop(kids));
    }
}

/// A shared term with no children, left where a dropped term's child was.
fn leaf() -> T {
    thread_local! {
        static LEAF: T = Rc::new(Term::X(0));
    }
    LEAF.with(Rc::clone)
}

pub fn ptr(t: &T) -> usize {
    Rc::as_ptr(t) as *const () as usize
}

pub fn val(n: N) -> T {
    Rc::new(Term::Val(n))
}

pub fn x(i: u32) -> T {
    Rc::new(Term::X(i))
}

pub fn join(ts: Vec<T>) -> T {
    Rc::new(Term::Join(ts))
}

/// Free unknowns, memoised by node.
#[derive(Default)]
pub struct Fv {
    memo: HashMap<usize, Rc<BTreeSet<u32>>>,
    keep: Vec<T>,
}

impl Fv {
    pub fn of(&mut self, t: &T) -> Rc<BTreeSet<u32>> {
        crate::util::stack::with_stack_headroom(|| self.of_node(t))
    }

    fn of_node(&mut self, t: &T) -> Rc<BTreeSet<u32>> {
        if let Some(s) = self.memo.get(&ptr(t)) {
            return s.clone();
        }
        let mut s = BTreeSet::new();
        match &**t {
            Term::Val(_) => {}
            Term::X(i) => {
                s.insert(*i);
            }
            Term::Join(ts) => {
                for c in ts {
                    s.extend(self.of(c).iter());
                }
            }
            Term::Hash { keys, rest, .. } => {
                for (_, c) in keys {
                    s.extend(self.of(c).iter());
                }
                if let Some((a, b)) = rest {
                    s.extend(self.of(a).iter());
                    s.extend(self.of(b).iter());
                }
            }
            Term::Seq { slots, .. } => {
                for c in slots {
                    s.extend(self.of(c).iter());
                }
            }
            Term::Read(b, _) | Term::Object(_, b) => s.extend(self.of(b).iter()),
            Term::Extend(b, _, v) | Term::When(b, _, v) | Term::Settled(b, _, v) => {
                s.extend(self.of(b).iter());
                s.extend(self.of(v).iter());
            }
        }
        let s = Rc::new(s);
        self.memo.insert(ptr(t), s.clone());
        self.keep.push(t.clone());
        s
    }
}

/// Simultaneous substitution of unknowns.
pub fn subst(t: &T, map: &HashMap<u32, T>, fv: &mut Fv, count: &mut u64) -> T {
    fn go(t: &T, map: &HashMap<u32, T>, fv: &mut Fv, memo: &mut HashMap<usize, T>, count: &mut u64) -> T {
        crate::util::stack::with_stack_headroom(|| go_node(t, map, fv, memo, count))
    }
    fn go_node(t: &T, map: &HashMap<u32, T>, fv: &mut Fv, memo: &mut HashMap<usize, T>, count: &mut u64) -> T {
        if fv.of(t).iter().all(|v| !map.contains_key(v)) {
            return t.clone();
        }
        if let Some(r) = memo.get(&ptr(t)) {
            return r.clone();
        }
        *count += 1;
        let mut g = |c: &T, fv: &mut Fv, memo: &mut HashMap<usize, T>| go(c, map, fv, memo, count);
        let r = match &**t {
            Term::Val(_) => t.clone(),
            Term::X(i) => map[i].clone(),
            Term::Join(ts) => join(ts.iter().map(|c| g(c, fv, memo)).collect()),
            Term::Hash { form, keys, rest, made } => Rc::new(Term::Hash {
                form: *form,
                keys: keys.iter().map(|(k, c)| (k.clone(), g(c, fv, memo))).collect(),
                rest: rest.as_ref().map(|(a, b)| (g(a, fv, memo), g(b, fv, memo))),
                made: *made,
            }),
            Term::Seq { form, slots, rest, made } => Rc::new(Term::Seq { form: *form, slots: slots.iter().map(|c| g(c, fv, memo)).collect(), rest: *rest, made: *made }),
            Term::Read(b, p) => Rc::new(Term::Read(g(b, fv, memo), p.clone())),
            Term::Object(on, b) => Rc::new(Term::Object(on.clone(), g(b, fv, memo))),
            Term::Extend(b, p, v) => Rc::new(Term::Extend(g(b, fv, memo), p.clone(), g(v, fv, memo))),
            Term::When(s, gd, v) => Rc::new(Term::When(g(s, fv, memo), gd.clone(), g(v, fv, memo))),
            Term::Settled(b, own, v) => Rc::new(Term::Settled(g(b, fv, memo), own.clone(), g(v, fv, memo))),
        };
        memo.insert(ptr(t), r.clone());
        r
    }
    let mut memo = HashMap::default();
    go(t, map, fv, &mut memo, count)
}

/// [`build`] with unknowns bound to nodes (an SCC's holes). One node per
/// term node, so a recursion is a cycle through a hole.
pub fn build_in(t: &T, bound: &HashMap<u32, N>, store: &mut Store, fv: &mut Fv) -> N {
    fn go(t: &T, env: &HashMap<u32, N>, store: &mut Store, fv: &mut Fv, memo: &mut HashMap<usize, N>) -> N {
        crate::util::stack::with_stack_headroom(|| go_node(t, env, store, fv, memo))
    }
    fn go_node(t: &T, env: &HashMap<u32, N>, store: &mut Store, fv: &mut Fv, memo: &mut HashMap<usize, N>) -> N {
        if let Some(n) = memo.get(&ptr(t)) {
            return *n;
        }
        let slot = |n: N| super::graph::Slot { n };
        let n = match &**t {
            Term::Val(n) => *n,
            Term::X(i) => match env.get(i) {
                Some(n) => *n,
                None => {
                    store.stats.resist.push(format!("build: free unknown x{i} in a closed term"));
                    store.unknown
                }
            },
            Term::Join(ts) => {
                let ns: Vec<N> = ts.iter().map(|c| go(c, env, store, fv, memo)).collect();
                store.join(&ns)
            }
            Term::Hash { form, keys, rest, made } => {
                let ks = keys.iter().map(|(k, c)| (k.clone(), slot(go(c, env, store, fv, memo)))).collect();
                let r = rest.as_ref().map(|(a, b)| (slot(go(a, env, store, fv, memo)), slot(go(b, env, store, fv, memo))));
                store.lit_hash(*form, ks, r, *made)
            }
            Term::Seq { form, slots, rest, made } => {
                let ss = slots.iter().map(|c| slot(go(c, env, store, fv, memo))).collect();
                store.lit_seq(*form, ss, *rest, *made)
            }
            Term::Read(b, p) => {
                let b = go(b, env, store, fv, memo);
                store.read(b, p)
            }
            Term::Object(on, inside) => {
                let inside = slot(go(inside, env, store, fv, memo));
                store.lit_object(on.clone(), inside)
            }
            Term::Extend(b, p, v) => {
                let b = go(b, env, store, fv, memo);
                let v = go(v, env, store, fv, memo);
                store.extend(b, p.clone(), v)
            }
            Term::When(s, g, v) => {
                let s = go(s, env, store, fv, memo);
                let v = go(v, env, store, fv, memo);
                store.when(s, g.clone(), v)
            }
            Term::Settled(b, own, v) => {
                let b = go(b, env, store, fv, memo);
                let v = go(v, env, store, fv, memo);
                store.settle_invocants(b, &own.as_str().into(), v)
            }
        };
        memo.insert(ptr(t), n);
        n
    }
    let mut memo = HashMap::default();
    let _ = fv;
    go(t, bound, store, fv, &mut memo)
}
