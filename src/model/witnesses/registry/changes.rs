//! SPIKE (whole program): does a call change what it was handed? One fact
//! per (callable, argument place): what its body does to the value there,
//! and where it hands it on. The answer is the union over every place the
//! value can reach, so it is the least fixed point of
//! `C(f, i) = own(f, i) ∪ ⋃ C(g, j)` over the calls that hand it on.

use super::callers::{calls_named, runs_on};
use super::*;
use crate::model::file_analysis::{Binding, CrossFileLookup, FileAnalysis, ParamPass, SymKind, Symbol, SymbolDetail, SymbolId, WriteKey};
use std::collections::BTreeMap;

pub const WRITES: u16 = 1; // writes a key or an element of it
pub const INNER: u16 = 2; // writes below its first level, or hands on a value it holds
pub const KEPT: u16 = 4; // stored, copied to another name, captured
pub const UNTYPED: u16 = 8; // handed to a method of a receiver nothing types
pub const CODE: u16 = 16; // handed to a code value
pub const NO_BODY_INDEXED: u16 = 32; // the callee is known by name and nothing indexed defines it
pub const SYNTHESIZED: u16 = 64; // the callee is a plugin's, with no body
pub const ARGS_ALIASED: u16 = 128; // the whole `@_` goes on, or an element is written
pub const TOO_FAR: u16 = 256;
pub const CONSTRUCTS: u16 = 512;
pub const RETURNED: u16 = 1024; // given back, so the caller has a second name for it
pub const NAMES: [&str; 11] = ["writes", "inner", "kept", "untyped", "code", "unindexed", "synthesized", "args_aliased", "too_far", "constructs", "returned"];

#[derive(Default)]
pub struct Told {
    pub bits: u16,
    /// Who is missing, for the bits that name one.
    pub who: BTreeMap<String, u16>,
    seen: std::collections::HashSet<(BagId, SymbolId, usize)>,
}

impl Told {
    fn say(&mut self, bit: u16, who: impl FnOnce() -> String) {
        self.bits |= bit;
        if self.who.len() < 8 {
            *self.who.entry(who()).or_default() |= bit;
        }
    }
}

fn params_of(sub: &Symbol) -> &[crate::model::file_analysis::ParamInfo] {
    match &sub.detail {
        SymbolDetail::Sub { params, .. } => params,
        _ => &[],
    }
}

impl ReducerRegistry {
    /// What the callable `sid` of `bag` does to the value at place `at` of
    /// its argument list, its receiver counted.
    fn changes(&self, bag: &WitnessBag, ctx: &BagContext, state: &mut QueryState, sid: SymbolId, at: usize, told: &mut Told) {
        type Done = std::collections::HashMap<(std::path::PathBuf, SymbolId, usize), (u16, BTreeMap<String, u16>)>;
        static DONE: std::sync::Mutex<Option<Done>> = std::sync::Mutex::new(None);
        let key = (ctx.file.map(std::path::Path::to_path_buf).unwrap_or_default(), sid, at);
        if let Some((bits, who)) = DONE.lock().unwrap().get_or_insert_default().get(&key).cloned() {
            told.bits |= bits;
            who.into_iter().take(8usize.saturating_sub(told.who.len())).for_each(|(w, b)| *told.who.entry(w).or_default() |= b);
            return;
        }
        if !told.seen.is_empty() {
            return self.changes_afresh(bag, ctx, state, sid, at, told);
        }
        // The walk from here is whole, so what it says is this place's answer.
        let mut own = Told::default();
        self.changes_afresh(bag, ctx, state, sid, at, &mut own);
        told.bits |= own.bits;
        own.who.iter().take(8).for_each(|(w, b)| *told.who.entry(w.clone()).or_default() |= b);
        DONE.lock().unwrap().get_or_insert_default().insert(key, (own.bits, own.who));
    }

    fn changes_afresh(&self, bag: &WitnessBag, ctx: &BagContext, state: &mut QueryState, sid: SymbolId, at: usize, told: &mut Told) {
        if !told.seen.insert((bag.id(), sid, at)) {
            return;
        }
        if told.seen.len() > 300 {
            return told.say(TOO_FAR, String::new);
        }
        let Some(sub) = ctx.symbols.get(sid.0 as usize) else { return };
        if sub.namespace.is_framework() {
            let crate::model::file_analysis::Namespace::Framework { id } = &sub.namespace else { return };
            return told.say(SYNTHESIZED, || format!("{id}:{}", sub.name));
        }
        if sub.flags.contains(crate::model::file_analysis::SymbolFlags::WRITES_ARGS) {
            told.say(ARGS_ALIASED, || format!("@_ in {}", sub.name));
        }
        // `$_[n]` written through, `@_`'s own places.
        for scope in ctx.scopes.iter().filter(|s| s.owner == Some(sid)) {
            let window = WitnessAttachment::PlaceWrites(Box::new(crate::model::file_analysis::Place::variable(Binding::Arguments(scope.id))));
            for w in bag.iter_attachment(&window) {
                if let WitnessPayload::Extend(x) = &w.payload {
                    if matches!(x.hops.first(), Some(WriteKey::Index(n)) if *n as usize == at) {
                        self.one_write(bag, ctx, state, w, &x.hops[1..], told);
                    }
                }
            }
        }
        let params = params_of(sub);
        let (p, inside) = match params.get(at) {
            Some(p) if !p.pass.is_rest() => (p, false),
            _ => match params.iter().find(|p| p.pass.is_rest()) {
                Some(p) => (p, true),
                None => return,
            },
        };
        let _ = ParamPass::Positional;
        let Some(site) = p.binding_site else { return };
        let Some(bound) = ctx.symbols.declared_at(site).find(|s| s.name == p.name).or_else(|| {
            ctx.symbols.named(&p.name).find(|s| s.selection_span.start.row == site.row)
        }) else { return told.say(TOO_FAR, || format!("unbound {}", p.name)) };
        let whole = WitnessAttachment::Place(Box::new(crate::model::file_analysis::Place::variable(Binding::Lexical(bound.id))));
        if !inside && gives_back(bag, &WitnessAttachment::Symbol(sid), &whole, &mut Vec::new()) {
            told.say(RETURNED, String::new);
        }
        let place = WitnessAttachment::PlaceWrites(Box::new(crate::model::file_analysis::Place::variable(Binding::Lexical(bound.id))));
        for w in bag.iter_attachment(&place) {
            let WitnessPayload::Extend(x) = &w.payload else { continue };
            let hops = match inside {
                false => &x.hops[..],
                // The collected list is the callable's own; what it holds is the caller's.
                true if x.hops.len() > 1 => &x.hops[1..],
                true => continue,
            };
            self.one_write(bag, ctx, state, w, hops, told);
        }
    }

    fn one_write(&self, bag: &WitnessBag, ctx: &BagContext, state: &mut QueryState, w: &Witness, hops: &[WriteKey], told: &mut Told) {
        match hops {
            [] | [WriteKey::Admits(_)] | [.., WriteKey::Admits(_)] => {}
            [WriteKey::Unknown] => self.handed_on(bag, ctx, state, w.span.start, told),
            [_, .., WriteKey::Unknown] => told.bits |= INNER,
            [_] => told.say(WRITES, String::new),
            _ => told.bits |= INNER,
        }
    }

    /// The value is handed on at `site`: to a call's place, or kept.
    fn handed_on(&self, bag: &WitnessBag, ctx: &BagContext, state: &mut QueryState, site: Point, told: &mut Told) {
        match self.call_taking(bag, site) {
            Some((w, at)) => self.call_changes(bag, ctx, state, w, at, told),
            None => told.say(KEPT, || format!("{}:{}", ctx.file.map(|f| f.display().to_string()).unwrap_or_default(), site.row + 1)),
        }
    }

    /// The call an operand starting at `site` is a whole argument of, and
    /// which place it takes with the receiver counted.
    fn call_taking<'b>(&self, bag: &'b WitnessBag, site: Point) -> Option<(&'b Witness, Option<usize>)> {
        let starts = |att: &WitnessAttachment| matches!(att, WitnessAttachment::Expr(s) if s.start == site);
        let by_site = operand_sites(bag);
        by_site.get(&(site.row, site.column)).and_then(|at| {
            at.iter().find_map(|&i| {
                let w = &bag.all()[i];
                let WitnessPayload::Invoke { receiver, args, .. } = &w.payload else { return None };
                if receiver.as_ref().is_some_and(starts) {
                    return Some((w, Some(0)));
                }
                let first = usize::from(receiver.is_some());
                let args = args.as_deref().unwrap_or_default();
                let mut counted = true;
                for (n, a) in args.iter().enumerate() {
                    match a {
                        CallArg::One(att) if starts(att) => return Some((w, counted.then_some(first + n))),
                        CallArg::MayGiveList(e) if starts(&e.value) => return Some((w, counted.then_some(first + n))),
                        CallArg::One(_) => {}
                        _ => counted = false,
                    }
                }
                None
            })
        })
    }

    /// What the call `w` does to the value at place `at`.
    pub(super) fn call_changes(&self, bag: &WitnessBag, ctx: &BagContext, state: &mut QueryState, w: &Witness, at: Option<usize>, told: &mut Told) {
        let WitnessPayload::Invoke { callee, receiver, .. } = &w.payload else { return };
        let Some(at) = at else { return told.say(TOO_FAR, || "past a spread".into()) };
        let site = w.span.start;
        let q = ReducerQuery::new(&w.attachment, Some(ctx)).at(Some(ReadPoint::position(site)));
        let Some(idx) = ctx.index.lookup() else { return };
        match callee {
            Callee::Function { local: Some(sid), .. } => self.changes(bag, ctx, state, *sid, at, told),
            Callee::Value(_) => told.say(CODE, String::new),
            Callee::Construct { .. } => told.say(CONSTRUCTS, String::new),
            Callee::Package { package, name } => self.defined_changes(bag, ctx, state, idx, package, name, at, told),
            Callee::Function { local: None, name, .. } => {
                let from = match name.rsplit_once("::") {
                    Some((p, _)) => vec![p.to_string()],
                    None => idx.find_exporters(name),
                };
                let leaf = name.rsplit("::").next().unwrap_or(name);
                match from.is_empty() {
                    true => told.say(NO_BODY_INDEXED, || format!("{name}()")),
                    false => from.iter().for_each(|p| self.defined_changes(bag, ctx, state, idx, p, leaf, at, told)),
                }
            }
            Callee::Method { name, lookup, .. } => {
                let starts: Vec<String> = match lookup {
                    Lookup::Receiver => {
                        let t = receiver.as_ref().and_then(|r| self.operand_type(bag, &q, state, site, r));
                        let Some(t) = t else { return told.say(UNTYPED, || format!("->{name}")) };
                        let t = self.arg_leaving(bag, Some(ctx), state, t);
                        let open = t.dispatches_open();
                        let t = t.into_so_far(class_order(&q));
                        let mut on: Vec<String> = Vec::new();
                        t.join_over_arms(class_order(&q), |arm| {
                            on.extend(looks_in(&q, arm).into_iter().map(|t| t.class));
                            Some(InferredType::Unknown)
                        });
                        if open || on.is_empty() {
                            told.say(UNTYPED, || format!("->{name}"));
                        }
                        on
                    }
                    Lookup::Named(c) => vec![c.clone()],
                    Lookup::Super { writer } | Lookup::Next { writer } => {
                        crate::model::file_analysis::parents_of(writer, ctx.package_parents, ctx.index.lookup(), ctx.app_surface_consumers)
                    }
                };
                let mut on: std::collections::BTreeSet<String> = Default::default();
                for c in &starts {
                    // Any class below may run its own.
                    for d in class_family(ctx, c).unwrap_or_default().iter().chain([c]) {
                        match runs_on(bag, ctx, d, name) {
                            Some(p) => { on.insert(p); }
                            None if d == c => told.say(NO_BODY_INDEXED, || format!("{c}->{name}")),
                            None => {}
                        }
                    }
                }
                for p in on {
                    self.defined_changes(bag, ctx, state, idx, &p, name, at, told);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn defined_changes(&self, bag: &WitnessBag, ctx: &BagContext, state: &mut QueryState, idx: &dyn CrossFileLookup, package: &str, name: &str, at: usize, told: &mut Told) {
        let subs = |fa_symbols: &crate::model::file_analysis::SymbolTable| -> Vec<SymbolId> {
            fa_symbols.named_in(name, Some(package)).filter(|s| matches!(s.kind, SymKind::Sub | SymKind::Method)).map(|s| s.id).collect()
        };
        let mut found = false;
        for sid in subs(ctx.symbols) {
            found = true;
            self.changes(bag, ctx, state, sid, at, told);
        }
        for cached in idx.def_candidates(package, Acquire::Held) {
            if ctx.file.is_some_and(|f| f == &*cached.path) {
                continue;
            }
            let full: std::sync::Arc<FileAnalysis> = idx.whole_present(&cached);
            let there = full.bag_context_reading(super::super::IndexReads::new(Some(idx)));
            for sid in subs(full.symbols()) {
                found = true;
                self.changes(&full.witnesses, &there, state, sid, at, told);
            }
        }
        if !found {
            told.say(NO_BODY_INDEXED, || format!("{package}::{name}"));
        }
    }

    /// Does the escape `w` hand the place to a call that leaves it alone?
    pub(super) fn leaves_it_alone(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, w: &Witness) -> bool {
        let Some(ctx) = q.context else { return false };
        if ctx.index.answering().is_none() || off("WP_NO_DROP") {
            return false;
        }
        let Some((call, at)) = self.call_taking(bag, w.span.start) else { return false };
        // SPIKE: remembered per site. A site asked while it is being answered
        // (its receiver's type reads the place it hands on) may change it.
        thread_local! {
            static SAID: std::cell::RefCell<std::collections::HashMap<(BagId, usize, usize), Option<bool>>> = Default::default();
        }
        let key = (bag.id(), w.span.start.row, w.span.start.column);
        if let Some(said) = SAID.with(|m| m.borrow().get(&key).copied()) {
            return said.unwrap_or(false);
        }
        SAID.with(|m| m.borrow_mut().insert(key, None));
        let mut told = Told::default();
        self.call_changes(bag, ctx, state, call, at, &mut told);
        // What changes below the first level leaves its keys as they were.
        let alone = told.bits & !INNER == 0;
        crate::util::ghost_stats::count(if alone { "changes.left_alone" } else { "changes.may_change" });
        SAID.with(|m| m.borrow_mut().insert(key, Some(alone)));
        alone
    }
}

/// Does what `from` answers, followed through its edges in this file, reach
/// the place `whole`?
fn gives_back(bag: &WitnessBag, from: &WitnessAttachment, whole: &WitnessAttachment, met: &mut Vec<WitnessAttachment>) -> bool {
    if from == whole {
        return true;
    }
    if met.contains(from) || met.len() > 60 || matches!(from, WitnessAttachment::Place(_)) {
        return false;
    }
    met.push(from.clone());
    bag.iter_attachment(from).any(|w| match &w.payload {
        WitnessPayload::Edge(to) => gives_back(bag, to, whole, met),
        _ => false,
    })
}

type Sites = std::rc::Rc<std::collections::HashMap<(usize, usize), Vec<usize>>>;

/// The bag's calls by where each operand starts.
fn operand_sites(bag: &WitnessBag) -> Sites {
    thread_local! {
        static SITES: std::cell::RefCell<std::collections::HashMap<BagId, Sites>> = Default::default();
    }
    SITES.with(|c| {
        let mut c = c.borrow_mut();
        if c.len() > 512 {
            c.clear();
        }
        std::rc::Rc::clone(c.entry(bag.id()).or_insert_with(|| {
            let mut by: std::collections::HashMap<(usize, usize), Vec<usize>> = Default::default();
            for (i, w) in bag.all().iter().enumerate() {
                let WitnessPayload::Invoke { receiver, args, .. } = &w.payload else { continue };
                let mut at = |att: &WitnessAttachment| if let WitnessAttachment::Expr(s) = att { by.entry((s.start.row, s.start.column)).or_default().push(i) };
                receiver.iter().for_each(&mut at);
                for a in args.as_deref().unwrap_or_default() {
                    match a {
                        CallArg::One(att) => at(att),
                        CallArg::MayGiveList(e) => at(&e.value),
                        _ => {}
                    }
                }
            }
            std::rc::Rc::new(by)
        }))
    })
}

/// Every place of every call in `fa` whose operand is a name's value handed
/// on (an escape), with what the call may do to it; and every named sub
/// with parameters, with how many calls reach it.
pub fn census(fa: &FileAnalysis, idx: &dyn CrossFileLookup, say: &mut dyn FnMut(String)) {
    let reg = ReducerRegistry::with_defaults();
    let _scope = FoldMemoScope::enter_unless_open();
    let ctx = fa.bag_context_reading(super::super::IndexReads::new(Some(idx)));
    let bag = &fa.witnesses;
    let file = ctx.file.map(|f| f.display().to_string()).unwrap_or_default();
    let mut met: std::collections::HashSet<(usize, usize)> = Default::default();
    for w in bag.all() {
        if !matches!(w.attachment, WitnessAttachment::PlaceWrites(_)) || !matches!(&w.payload, WitnessPayload::Extend(x) if matches!(x.hops[..], [WriteKey::Unknown])) {
            continue;
        }
        let site = w.span.start;
        if !met.insert((site.row, site.column)) {
            continue;
        }
        let _budget = crate::util::query_budget::enter();
        let mut state = QueryState::new();
        let Some((call, at)) = reg.call_taking(bag, site) else {
            say(format!("KEEP\t{file}:{}:{}", site.row + 1, site.column + 1));
            continue;
        };
        let WitnessPayload::Invoke { callee, receiver, .. } = &call.payload else { continue };
        let mut told = Told::default();
        reg.call_changes(bag, &ctx, &mut state, call, at, &mut told);
        let q = ReducerQuery::new(&call.attachment, Some(&ctx)).at(Some(ReadPoint::position(site)));
        let WitnessAttachment::PlaceWrites(place) = &w.attachment else { continue };
        let kind = match reg.operand_type(bag, &q, &mut state, site, &WitnessAttachment::Place(place.clone())) {
            None => "untyped",
            Some(t) if !t.is_known() => "untyped",
            Some(t) if t.class_name().is_some() => "object",
            Some(InferredType::String | InferredType::Numeric) => "scalar",
            Some(_) => "other",
        };
        let name = match callee {
            Callee::Method { name, .. } | Callee::Function { name, .. } | Callee::Package { name, .. } => name.as_str(),
            _ => "?",
        };
        let as_receiver = receiver.is_some() && at == Some(0);
        let bits: Vec<&str> = (0..NAMES.len()).filter(|i| told.bits & (1 << i) != 0).map(|i| NAMES[i]).collect();
        let who: Vec<&str> = told.who.keys().filter(|k| !k.is_empty()).map(|k| k.as_str()).collect();
        say(format!("PASS\t{file}:{}\t{name}\t{}\t{kind}\t{}\t{}", site.row + 1, if as_receiver { "recv" } else { "arg" }, bits.join(","), who.join(" ")));
    }
    for sub in fa.symbols().every().filter(|s| matches!(s.kind, SymKind::Sub | SymKind::Method)) {
        let params = params_of(sub);
        let own = params.iter().filter(|p| !p.is_invocant()).count();
        if own == 0 {
            continue;
        }
        let _budget = crate::util::query_budget::enter();
        let mut state = QueryState::new();
        let (sites, reached) = reg.callers_counted(bag, &ctx, &mut state, idx, sub);
        let typed = params.iter().filter(|p| !p.is_invocant()).filter(|p| {
            let Some(at) = p.binding_site else { return false };
            fa.variable_type_whole(&p.name, crate::model::witnesses::ReadPoint::position(Point { row: at.row, column: at.column + p.name.len() }), Some(idx)).is_some_and(|t| t.is_known())
        }).count();
        let plugin = match &sub.namespace {
            crate::model::file_analysis::Namespace::Framework { id } => id.as_str(),
            _ => "-",
        };
        say(format!("SUB\t{file}:{}\t{}::{}\t{plugin}\tparams={own}\ttyped={typed}\tsites={sites}\treached={reached}", sub.span.start.row + 1, sub.package.as_deref().unwrap_or("main"), sub.name));
    }
    let _ = calls_named(bag);
}

pub(super) fn off(name: &'static str) -> bool {
    thread_local! {
        static OFF: std::cell::RefCell<std::collections::HashMap<&'static str, bool>> = Default::default();
    }
    OFF.with(|o| *o.borrow_mut().entry(name).or_insert_with(|| std::env::var_os(name).is_some()))
}
