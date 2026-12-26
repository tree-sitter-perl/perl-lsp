//! SPIKE (whole program): a parameter read with no call is what the calls
//! that reach its callable pass, joined, and open beside them.

use super::*;
use crate::model::file_analysis::{Binding, EntryGives, FileAnalysis, ListForm, SymKind};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

/// Past this many files or calls a callable's callers are not read: its
/// parameters stay what they are with none.
const FILES: usize = 64;
const SITES: usize = 64;

struct Deeper;

impl Deeper {
    const MOST: u32 = 3;
    fn enter() -> Option<Deeper> {
        DEPTH.with(|d| (d.get() < Self::MOST).then(|| d.set(d.get() + 1)))?;
        Some(Deeper)
    }
}

impl Drop for Deeper {
    fn drop(&mut self) {
        DEPTH.with(|d| d.set(d.get() - 1));
    }
}

thread_local! {
    static DEPTH: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

type Calls = Rc<HashMap<String, Vec<usize>>>;

thread_local! {
    static CALLS: RefCell<HashMap<BagId, Calls>> = RefCell::new(HashMap::new());
}

/// The bag's calls by the name they call.
pub(super) fn calls_named(bag: &WitnessBag) -> Calls {
    CALLS.with(|c| {
        let mut c = c.borrow_mut();
        if c.len() > 512 {
            c.clear();
        }
        Rc::clone(c.entry(bag.id()).or_insert_with(|| {
            let mut by: HashMap<String, Vec<usize>> = HashMap::new();
            for (i, w) in bag.all().iter().enumerate() {
                let WitnessPayload::Invoke { callee, .. } = &w.payload else { continue };
                if let Callee::Method { name, .. } | Callee::Function { name, .. } | Callee::Package { name, .. } = callee {
                    let leaf = name.rsplit("::").next().unwrap_or(name);
                    by.entry(leaf.to_string()).or_default().push(i);
                }
            }
            Rc::new(by)
        }))
    })
}

/// The package whose `name` a call on `class` runs: the first in its method
/// order that declares it.
pub(super) fn runs_on(bag: &WitnessBag, ctx: &BagContext, class: &str, name: &str) -> Option<String> {
    let mut seen: Vec<String> = Vec::new();
    let mut todo = vec![class.to_string()];
    while let Some(c) = todo.pop() {
        if seen.contains(&c) || seen.len() > 40 {
            continue;
        }
        if defines_member_here(bag, &c, crate::model::file_analysis::NamespaceId::CALLABLES, name)
            || ctx.index.lookup().is_some_and(|idx| idx.module_declaring_method_in_package(name, &c).is_some())
        {
            return Some(c);
        }
        let mut up = crate::model::file_analysis::parents_of(&c, ctx.package_parents, ctx.index.lookup(), ctx.app_surface_consumers);
        up.reverse();
        todo.extend(up);
        seen.push(c);
    }
    None
}

/// The sub whose parameters are asked, as its callers name it.
pub(super) struct Asked<'a> {
    pub name: &'a str,
    pub package: &'a str,
    pub at: (BagId, crate::model::file_analysis::SymbolId),
}

impl ReducerRegistry {
    pub(super) fn callers_window(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, att: &WitnessAttachment) -> Option<ReturnExpr> {
        let ctx = q.context?;
        let idx = ctx.index.answering()?;
        if super::changes::off("WP_NO_CALLERS") {
            return None;
        }
        // A dependency's answers are the same whoever uses it, so its
        // parameters never read its callers; the project's do, from the
        // project's own calls.
        if !ours(idx, ctx.file) {
            return None;
        }
        let WitnessAttachment::Place(place) = att else { return None };
        let Binding::Arguments(scope) = place.root else { return None };
        if !place.path.is_empty() {
            return None;
        }
        let owner = ctx.scopes.get(scope.0 as usize)?.owner?;
        // A call entered it: what that call passes is the answer.
        if q.args().binds(bag, owner) {
            return None;
        }
        let sub = ctx.symbols.get(owner.0 as usize)?;
        if !matches!(sub.kind, SymKind::Sub | SymKind::Method) {
            return None;
        }
        let package = sub.package.as_deref().unwrap_or("main");
        crate::util::ghost_stats::count("callers.asked");
        // SPIKE: a chase holds every file it is in the middle of, so callers
        // of callers of callers are cut.
        thread_local! {
            static SAID: RefCell<HashMap<(BagId, crate::model::file_analysis::SymbolId), Option<ReturnExpr>>> = RefCell::new(HashMap::new());
        }
        if let Some(said) = SAID.with(|m| m.borrow().get(&(bag.id(), owner)).cloned()) {
            crate::util::ghost_stats::count("callers.remembered");
            return said;
        }
        let answer = self.callers_window_afresh(bag, q, state, ctx, idx, owner, sub, package);
        if DEPTH.with(|d| d.get()) == 0 {
            SAID.with(|m| m.borrow_mut().insert((bag.id(), owner), answer.clone()));
        }
        answer
    }

    #[allow(clippy::too_many_arguments)]
    fn callers_window_afresh(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, ctx: &BagContext, idx: &dyn crate::model::file_analysis::CrossFileLookup, owner: crate::model::file_analysis::SymbolId, sub: &crate::model::file_analysis::Symbol, package: &str) -> Option<ReturnExpr> {
        let asked = Asked { name: &sub.name, package, at: (bag.id(), owner) };
        let Some(_deeper) = Deeper::enter() else {
            crate::util::ghost_stats::count("callers.too_deep");
            return None;
        };
        let head = InferredType::FirstParam { package: package.to_string() };
        let mut lists: Vec<InferredType> = Vec::new();
        self.lists_from(bag, ctx, state, &asked, &head, &mut lists)?;
        let paths: Vec<_> = idx.ref_candidate_paths(&[sub.name.clone()]).into_iter().filter(|p| ours(idx, Some(p))).collect();
        if paths.len() > FILES {
            crate::util::ghost_stats::count("callers.too_many_files");
            return None;
        }
        for path in paths {
            if ctx.file.is_some_and(|f| f == &*path) {
                continue;
            }
            let Some(cached) = idx.cached_by_path(&path) else { continue };
            let full: Arc<FileAnalysis> = idx.bag_present(&cached);
            let there = full.bag_context_reading(super::super::IndexReads::new(Some(idx)));
            if self.lists_from(&full.witnesses, &there, state, &asked, &head, &mut lists).is_none() {
                return None;
            }
        }
        self.framework_lists(bag, ctx, state, idx, sub, &mut lists);
        if lists.is_empty() {
            return None;
        }
        crate::util::ghost_stats::count("callers.answered");
        let order = class_order(q);
        let mut lists = lists.into_iter();
        let first = lists.next()?;
        let joined = lists.fold(first, |a, b| crate::model::file_analysis::join(&a, &b, order));
        // Calls nothing here sees may pass anything.
        let open = match &joined {
            InferredType::Sequence(s) => InferredType::Sequence(crate::model::file_analysis::Seq::new(
                s.prefix().iter().enumerate().map(|(i, h)| {
                    let t = h.open().into_owned();
                    crate::model::file_analysis::Held::new(match i {
                        0 if t == head => t,
                        _ => crate::model::file_analysis::join(&t, &InferredType::Unknown, order),
                    })
                }).collect(),
                // Even past the longest list seen: a caller that passes one
                // argument says nothing about the second.
                vec![crate::model::file_analysis::Held::new(InferredType::Unknown)],
                Vec::new(),
                ListForm::Values,
            )),
            _ => joined,
        };
        if std::env::var_os("WPT").is_some() { eprintln!("CALLERS {}", format!("{}::{} <- {open:?}", asked.package, asked.name)); }
        Some(ReturnExpr::Concrete(BagType(open)))
    }

    /// The argument list of each call in `bag` that runs `asked`; `None`
    /// past the cap.
    fn lists_from(&self, bag: &WitnessBag, ctx: &BagContext, state: &mut QueryState, asked: &Asked, head: &InferredType, out: &mut Vec<InferredType>) -> Option<()> {
        let calls = calls_named(bag);
        let Some(at) = calls.get(asked.name) else { return Some(()) };
        for &i in at {
            let w = &bag.all()[i];
            let WitnessPayload::Invoke { callee, receiver, args, .. } = &w.payload else { continue };
            let site = w.span.start;
            let q = ReducerQuery::new(&w.attachment, Some(ctx)).at(Some(ReadPoint::position(site)));
            let Some(passes_receiver) = self.reaches(bag, &q, state, site, callee, receiver.as_ref(), asked) else { continue };
            if out.len() >= SITES {
                crate::util::ghost_stats::count("callers.too_many_calls");
                return None;
            }
            let (passed, _) = self.passed_args(bag, &q, state, site, args.as_deref());
            let gives: Vec<EntryGives> = passed.gives().to_vec();
            let mut entries: Vec<(InferredType, EntryGives)> = Vec::new();
            if passes_receiver {
                entries.push((head.clone(), EntryGives::One));
            }
            let counted = args.as_deref().unwrap_or_default().iter().all(|a| matches!(a, CallArg::One(_)));
            let n = passed.len();
            for (i, t) in passed.iter().enumerate() {
                let t = self.arg_leaving(bag, Some(ctx), state, t.clone());
                let t = self.force_crossing(bag, Some(ctx), state, t);
                entries.push((t, gives.get(i).copied().unwrap_or(EntryGives::One)));
            }
            if !counted && n == 0 {
                entries.push((InferredType::Unknown, EntryGives::List));
            }
            out.push(InferredType::listed(entries, ListForm::Values, class_order(&q)));
        }
        Some(())
    }

    /// Does the call run `asked`? `Some(true)`: with a receiver as its
    /// first value.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn reaches(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, site: Point, callee: &Callee, receiver: Option<&WitnessAttachment>, asked: &Asked) -> Option<bool> {
        let ctx = q.context?;
        match callee {
            Callee::Function { local: Some(sid), .. } => ((bag.id(), *sid) == asked.at).then_some(false),
            Callee::Function { local: None, name, .. } => {
                let idx = ctx.index.lookup()?;
                match name.rsplit_once("::") {
                    Some((p, _)) => p == asked.package,
                    None => idx.find_exporters(name).iter().any(|m| m == asked.package),
                }.then_some(false)
            }
            Callee::Package { package, .. } => (package == asked.package).then_some(false),
            Callee::Method { name, lookup, .. } => {
                let starts: Vec<String> = match lookup {
                    Lookup::Receiver => {
                        let t = self.operand_type(bag, q, state, site, receiver?)?;
                        let t = self.arg_leaving(bag, Some(ctx), state, t);
                        let own = matches!(t.defined_part(), Some(InferredType::FirstParam { .. }));
                        let t = t.into_so_far(class_order(q));
                        let mut on: Vec<String> = Vec::new();
                        t.join_over_arms(class_order(q), |arm| {
                            on.extend(looks_in(q, arm).into_iter().map(|t| t.class));
                            Some(InferredType::Unknown)
                        });
                        // An invocant may be an object of any class below.
                        if own {
                            let below: Vec<String> = on.iter().filter_map(|c| class_family(ctx, c)).flatten().collect();
                            on.extend(below);
                        }
                        on
                    }
                    Lookup::Named(c) => vec![c.clone()],
                    Lookup::Super { writer } | Lookup::Next { writer } => {
                        crate::model::file_analysis::parents_of(writer, ctx.package_parents, ctx.index.lookup(), ctx.app_surface_consumers)
                    }
                };
                starts.iter().any(|c| runs_on(bag, ctx, c, name).as_deref() == Some(asked.package)).then_some(true)
            }
            Callee::Value(_) | Callee::Construct { .. } => None,
        }
    }
}

impl ReducerRegistry {
    /// How many calls name `sub`, and how many of them are seen to run it.
    pub(super) fn callers_counted(&self, bag: &WitnessBag, ctx: &BagContext, state: &mut QueryState, idx: &dyn crate::model::file_analysis::CrossFileLookup, sub: &crate::model::file_analysis::Symbol) -> (usize, usize) {
        let asked = Asked { name: &sub.name, package: sub.package.as_deref().unwrap_or("main"), at: (bag.id(), sub.id) };
        let mut n = (0, 0);
        let mut count = |bag: &WitnessBag, ctx: &BagContext| {
            let calls = calls_named(bag);
            for &i in calls.get(asked.name).into_iter().flatten() {
                n.0 += 1;
                if n.0 > 300 {
                    break;
                }
                let w = &bag.all()[i];
                let WitnessPayload::Invoke { callee, receiver, .. } = &w.payload else { continue };
                let q = ReducerQuery::new(&w.attachment, Some(ctx)).at(Some(ReadPoint::position(w.span.start)));
                n.1 += usize::from(self.reaches(bag, &q, state, w.span.start, callee, receiver.as_ref(), &asked).is_some());
            }
        };
        count(bag, ctx);
        for path in idx.ref_candidate_paths(&[sub.name.clone()]).into_iter().filter(|p| ours(idx, Some(p))).take(FILES) {
            if ctx.file.is_some_and(|f| f == &*path) {
                continue;
            }
            let Some(cached) = idx.cached_by_path(&path) else { continue };
            let full = idx.bag_present(&cached);
            let there = full.bag_context_reading(super::super::IndexReads::new(Some(idx)));
            count(&full.witnesses, &there);
        }
        n
    }
}

impl ReducerRegistry {
    /// The calls that run `sub` because a framework was handed it: a helper's
    /// (the method the plugin made of it), a handler's (each dispatch that
    /// says which of its arguments the handler receives).
    fn framework_lists(&self, bag: &WitnessBag, ctx: &BagContext, state: &mut QueryState, idx: &dyn crate::model::file_analysis::CrossFileLookup, sub: &crate::model::file_analysis::Symbol, out: &mut Vec<InferredType>) {
        use crate::model::file_analysis::{HandlerRegion, SymbolDetail};
        // SPIKE: a load is a call of the loaded plugin's `register`, its config
        // the last argument. A real build reads both off the load's own fact.
        if sub.name == "register" {
            let package = sub.package.clone().unwrap_or_default();
            idx.for_each_loader_shape(&mut |name, t| {
                if name == package || package.strip_suffix(name).is_some_and(|ns| ns == "Mojolicious::Plugin::") {
                    let list = vec![(InferredType::FirstParam { package: package.clone() }, EntryGives::One), (InferredType::Unknown, EntryGives::One), (t.clone(), EntryGives::One)];
                    out.push(InferredType::listed(list, ListForm::Values, &crate::model::file_analysis::Unordered));
                }
            });
        }
        let inside = |s: &crate::model::file_analysis::Symbol| s.namespace.is_framework() && s.span.start <= sub.span.start && sub.span.end <= s.span.end;
        for made in ctx.symbols.every().filter(|s| inside(s)) {
            let mut each = |f: &mut dyn FnMut(&FileAnalysis, &WitnessBag, &BagContext)| {
                for path in idx.ref_candidate_paths(&[made.name.clone()]).into_iter().filter(|p| ours(idx, Some(p))).take(FILES) {
                    let Some(cached) = idx.cached_by_path(&path) else { continue };
                    let full = idx.whole_present(&cached);
                    let there = full.bag_context_reading(super::super::IndexReads::new(Some(idx)));
                    f(&full, &full.witnesses, &there);
                }
            };
            match &made.detail {
                SymbolDetail::Sub { .. } => {
                    let asked = Asked { name: &made.name, package: made.package.as_deref().unwrap_or("main"), at: (bag.id(), made.id) };
                    each(&mut |_, bag, ctx| {
                        let _ = self.lists_from(bag, ctx, state, &asked, &InferredType::Unknown, out);
                    });
                }
                SymbolDetail::Handler { params, .. } => {
                    let heads = params.iter().take_while(|p| p.is_invocant()).count();
                    each(&mut |full, bag, ctx| {
                        for (r, region) in full.handler_regions().filter(|(r, _)| r.target_name == made.name) {
                            let site = r.span.start;
                            let att = WitnessAttachment::Expr(r.span);
                            let q = ReducerQuery::new(&att, Some(ctx)).at(Some(ReadPoint::position(site)));
                            let mut entries = vec![(InferredType::Unknown, EntryGives::One); heads];
                            match region {
                                HandlerRegion::Elements(span) => {
                                    let list = self.operand_type(bag, &q, state, site, &WitnessAttachment::Expr(span));
                                    let Some(InferredType::Sequence(s)) = list.map(|t| self.force_crossing(bag, Some(ctx), state, t)) else { continue };
                                    entries.extend(s.prefix().iter().map(|h| (h.open().into_owned(), EntryGives::One)));
                                }
                                HandlerRegion::After(span) => {
                                    let Some(w) = bag.all().iter().find(|w| matches!(&w.payload, WitnessPayload::Invoke { args: Some(a), .. } if a.iter().any(|a| matches!(a, CallArg::One(WitnessAttachment::Expr(s)) if *s == span)))) else { continue };
                                    let WitnessPayload::Invoke { args: Some(args), .. } = &w.payload else { continue };
                                    let at = args.iter().position(|a| matches!(a, CallArg::One(WitnessAttachment::Expr(s)) if *s == span)).map_or(0, |i| i + 1);
                                    let (passed, _) = self.passed_args(bag, &q, state, site, Some(&args[at..]));
                                    entries.extend(passed.iter().map(|t| (t.clone(), EntryGives::One)));
                                }
                            }
                            let entries = entries.into_iter().map(|(t, g)| (self.arg_leaving(bag, Some(ctx), state, t), g)).collect();
                            out.push(InferredType::listed(entries, ListForm::Values, class_order(&q)));
                        }
                    });
                }
                _ => {}
            }
        }
    }

    /// What the constructor calls of `class` pass under the key the class
    /// declares for its slot `name`.
    pub(super) fn constructed_slot(&self, bag: &WitnessBag, q: &ReducerQuery, state: &mut QueryState, class: &str, name: &str) -> Option<InferredType> {
        use crate::model::file_analysis::{HashKeyOwner, InputSlot};
        let ctx = q.context?;
        let idx = ctx.index.answering()?;
        if super::changes::off("WP_NO_CALLERS") {
            return None;
        }
        if !ours(idx, ctx.file) {
            return None;
        }
        let _deeper = Deeper::enter()?;
        let owner = HashKeyOwner::Input { package: Some(class.into()), name: "new".into(), slot: InputSlot::Named };
        ctx.symbols.keys_of(&owner).find(|s| s.name == name)?;
        let mut out: Option<InferredType> = None;
        let mut n = 0;
        let mut read = |bag: &WitnessBag, ctx: &BagContext, state: &mut QueryState| {
            for &i in calls_named(bag).get("new").into_iter().flatten() {
                let w = &bag.all()[i];
                let WitnessPayload::Invoke { callee: Callee::Method { lookup: Lookup::Receiver, .. }, receiver: Some(r), args, .. } = &w.payload else { continue };
                let site = w.span.start;
                let q = ReducerQuery::new(&w.attachment, Some(ctx)).at(Some(ReadPoint::position(site)));
                let Some(t) = self.operand_type(bag, &q, state, site, r) else { continue };
                if !t.class_name().is_some_and(|c| c == class || is_subclass_of(c, class, ctx)) || n > SITES {
                    continue;
                }
                n += 1;
                let (passed, _) = self.passed_args(bag, &q, state, site, args.as_deref());
                // SPIKE: the key's text is read off the source, since a string's
                // type does not say which string it is.
                let texts = args.as_deref().unwrap_or_default();
                let at = texts.iter().step_by(2).position(|a| matches!(a, CallArg::One(WitnessAttachment::Expr(s)) if text_at(ctx, s).as_deref() == Some(name)));
                let keyed = at.and_then(|i| passed.get(2 * i + 1)).cloned();
                if let Some(t) = keyed {
                    let t = self.arg_leaving(bag, Some(ctx), state, t);
                    let t = self.force_crossing(bag, Some(ctx), state, t);
                    out = Some(match out.take() {
                        Some(o) => crate::model::file_analysis::join(&o, &t, class_order(&q)),
                        None => t,
                    });
                }
            }
        };
        read(bag, ctx, state);
        for path in idx.ref_candidate_paths(&["new".to_string()]).into_iter().filter(|p| ours(idx, Some(p))).take(FILES) {
            if ctx.file.is_some_and(|f| f == &*path) {
                continue;
            }
            let Some(cached) = idx.cached_by_path(&path) else { continue };
            let full = idx.bag_present(&cached);
            let there = full.bag_context_reading(super::super::IndexReads::new(Some(idx)));
            read(&full.witnesses, &there, state);
        }
        out.map(|t| crate::model::file_analysis::join(&t, &InferredType::Unknown, class_order(q)))
    }
}

fn text_at(ctx: &BagContext, s: &crate::model::file_analysis::Span) -> Option<String> {
    thread_local! {
        static LAST: RefCell<(std::path::PathBuf, Vec<String>)> = Default::default();
    }
    let file = ctx.file?;
    LAST.with(|l| {
        let mut l = l.borrow_mut();
        if l.0 != file {
            *l = (file.to_path_buf(), std::fs::read(file).ok().map(|b| String::from_utf8_lossy(&b).lines().map(str::to_string).collect()).unwrap_or_default());
        }
        let line = l.1.get(s.start.row)?;
        (s.start.row == s.end.row).then(|| line.get(s.start.column..s.end.column).map(|t| t.trim_matches(|c| c == '"' || c == '\'').to_string()))?
    })
}

fn ours(idx: &dyn crate::model::file_analysis::CrossFileLookup, file: Option<&std::path::Path>) -> bool {
    file.is_none_or(|f| idx.file_role(&crate::util::canonical_path::CanonicalPath::from_stored(f.to_path_buf())) == Some(crate::model::file_analysis::FileRole::Workspace))
}
