//! What a class's own code needs of `$self->m`, held against the class below
//! that answers the call (`docs/adr/child-contracts.md`).
//!
//! The needs are never extracted: the parent's method is read again with the
//! child as its object, so its guards, its rebinds and its lexical hints all
//! apply to the child's value as they do to its own.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::*;
use crate::model::witnesses::{
    Callee, Lookup, tags, ProjectionStep, ReadPoint, Reads, RefRep, ReducedValue, ReducerQuery, ReducerRegistry, UndefAtUse,
    UseNeeds, WitnessAttachment, WitnessPayload,
};

/// A use in a parent's code that dies on what a class below hands it.
#[derive(Debug, Clone, PartialEq)]
pub struct ContractBreach {
    /// Where the finding lands: each `return` that gives the value, the
    /// method's name where none is told apart, or the class's own name where
    /// the class only inherits both sides ([`Self::provider`]).
    pub at: Vec<Span>,
    pub class: String,
    pub method: String,
    /// The method whose code uses the result.
    pub caller: ContractCaller,
    /// The value as the caller spells it (`$out`, `$out->{items}`).
    pub value: String,
    pub needs: ContractNeed,
    pub gives: ContractGives,
    /// The class that defines the method, where it is not `class`: neither
    /// side is wrong alone, the parent list puts them together.
    pub provider: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ContractCaller {
    pub class: String,
    pub method: String,
    /// `None`: this file.
    pub path: Option<std::path::PathBuf>,
    pub site: Span,
}

/// How the caller uses the value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContractNeed {
    Reference(RefRep),
    /// It calls a method on it.
    Object,
}

/// What the class hands the caller that the use dies on.
#[derive(Debug, Clone, PartialEq)]
pub enum ContractGives {
    /// These arms; `all`: it hands nothing else.
    Arms { arms: Vec<InferredType>, all: bool },
    Undef { always: bool },
}

/// A call a method makes on the object it runs on.
struct OwnCall<'a> {
    object: &'a str,
    method: &'a str,
}

/// One use of what an own call returned.
struct OwnUse {
    method: String,
    /// The expression the use reads.
    subject: Span,
    /// The whole use.
    site: Span,
    needs: ContractNeed,
    value: String,
}

/// The file a class is written in, as the check reads it.
enum ClassFile<'a> {
    Here(&'a FileAnalysis),
    There { path: std::path::PathBuf, analysis: Arc<FileAnalysis> },
}

impl ClassFile<'_> {
    fn analysis(&self) -> &FileAnalysis {
        match self {
            ClassFile::Here(fa) => fa,
            ClassFile::There { analysis, .. } => analysis,
        }
    }

    fn path(&self) -> Option<std::path::PathBuf> {
        match self {
            ClassFile::Here(_) => None,
            ClassFile::There { path, .. } => Some(path.clone()),
        }
    }
}

impl FileAnalysis {
    /// Every use in an ancestor's own code that dies on what a class of this
    /// file hands it. A class inheriting both sides from one parent repeats
    /// that parent's finding, so it is the parent's to report.
    pub fn child_contract_breaches(&self, idx: Option<&dyn CrossFileLookup>) -> Vec<ContractBreach> {
        let mut classes: Vec<&String> = self.package_parent_edges().filter(|(_, p)| !p.is_empty()).map(|(c, _)| c).collect();
        classes.sort();
        let mut files: HashMap<String, Arc<Vec<ClassFile>>> = HashMap::new();
        let mut defined_by: HashMap<(String, String), Option<String>> = HashMap::new();
        let mut out = Vec::new();
        for class in classes {
            let mut above: Vec<String> = Vec::new();
            self.for_each_ancestor_class(class, idx, |c| {
                if c != class && c != APP_SURFACE_CLASS && !above.iter().any(|a| a == c) {
                    above.push(c.to_string());
                }
                std::ops::ControlFlow::Continue(())
            });
            let mut definer = |on: &str, method: &str| {
                defined_by
                    .entry((on.to_string(), method.to_string()))
                    .or_insert_with(|| self.resolve_method_in_ancestors(on, method, idx).map(|r| r.class().to_string()))
                    .clone()
            };
            for parent in &above {
                let files = files.entry(parent.clone()).or_insert_with(|| Arc::new(self.files_of(parent, idx))).clone();
                for file in files.iter() {
                    self.breaches_of(class, parent, file, &mut definer, idx, &mut out);
                }
            }
        }
        out
    }

    /// The files that write `class`.
    fn files_of<'a>(&'a self, class: &str, idx: Option<&dyn CrossFileLookup>) -> Vec<ClassFile<'a>> {
        if self.packages.contains_key(class) {
            return vec![ClassFile::Here(self)];
        }
        let Some(idx) = idx else { return Vec::new() };
        idx.visible_def_candidates(class, Acquire::Land)
            .iter()
            .map(|cached| ClassFile::There { path: cached.path.to_path_buf(), analysis: idx.whole_present(cached) })
            .collect()
    }

    fn breaches_of(
        &self,
        class: &str,
        parent: &str,
        file: &ClassFile,
        definer: &mut dyn FnMut(&str, &str) -> Option<String>,
        idx: Option<&dyn CrossFileLookup>,
        out: &mut Vec<ContractBreach>,
    ) {
        let theirs = file.analysis();
        // Most of what a parent calls is what every class below it gets too,
        // so the methods this one answers itself pick the uses to look at.
        let mut answers_itself = |method: &str| definer(class, method).is_some_and(|p| definer(parent, method).as_deref() != Some(&p));
        let uses = theirs.own_uses(parent, &mut answers_itself);
        // The same value read at several uses is one finding, at the first.
        let mut said: HashSet<(String, String)> = HashSet::new();
        for u in &uses {
            let Some(provider) = definer(class, &u.method) else { continue };
            let Some(caller) = theirs.enclosing_callable_at(u.site.start).map(|s| s.name.clone()) else { continue };
            // A class that replaced the caller runs none of its uses.
            if definer(class, &caller).as_deref() != Some(parent) {
                continue;
            }
            let mut pairs_up = |c: &str| definer(c, &caller).as_deref() == Some(parent) && definer(c, &u.method).as_deref() == Some(&provider);
            if provider != class && (pairs_up(&provider) || self.declared_parents(class).iter().any(|p| pairs_up(p))) {
                continue;
            }
            crate::util::ghost_stats::count("child_contract.asked");
            let Some(gives) = theirs.dies_on(u, class, parent, idx) else { continue };
            if !said.insert((u.method.clone(), u.value.clone())) {
                continue;
            }
            out.push(ContractBreach {
                at: self.where_given(class, &provider, u, &gives, idx),
                class: class.to_string(),
                method: u.method.clone(),
                caller: ContractCaller { class: parent.to_string(), method: caller, path: file.path(), site: u.site },
                value: u.value.clone(),
                needs: u.needs,
                gives,
                provider: (provider != class).then_some(provider),
            });
        }
    }

    /// What the use dies on when the method around it runs on a `class`
    /// object and does not when it runs on a `parent` one, whose own trouble
    /// is no child's.
    // TODO(own-question-guards) (owner: the receivers thread): a use that runs
    // only where `$self->has_x` held is no breach for a class whose `has_x`
    // answers no. Needs, per use, the conditions it runs under as a stored
    // fact; a use guarded by a method the class answers itself then says
    // nothing.
    fn dies_on(&self, u: &OwnUse, class: &str, parent: &str, idx: Option<&dyn CrossFileLookup>) -> Option<ContractGives> {
        let theirs = self.breaks_on(u, class, idx)?;
        match (self.breaks_on(u, parent, idx), &theirs) {
            (Some(ContractGives::Undef { .. }), ContractGives::Undef { .. }) => None,
            (Some(ContractGives::Arms { arms: own, .. }), ContractGives::Arms { arms, .. }) if arms.iter().all(|a| own.contains(a)) => None,
            _ => Some(theirs),
        }
    }

    fn breaks_on(&self, u: &OwnUse, class: &str, idx: Option<&dyn CrossFileLookup>) -> Option<ContractGives> {
        use crate::solver::value::questions::verdicts::Undefness;
        let held = self.value_run_on(u.subject, class, idx)?;
        if held.is_never() || !held.is_known() {
            return None;
        }
        let dies_on_undef = matches!(u.needs, ContractNeed::Object | ContractNeed::Reference(RefRep::Code));
        match held.undefness() {
            Undefness::Undef if dies_on_undef => return Some(ContractGives::Undef { always: true }),
            Undefness::MayBeUndef if dies_on_undef => return Some(ContractGives::Undef { always: false }),
            _ => {}
        }
        let ContractNeed::Reference(rep) = u.needs else { return None };
        if held.receiver_is_open() {
            return None;
        }
        let at = u.subject.start;
        let strings = self.hint_at(self.scope_at(at).unwrap_or(ScopeId(0)), at, LexicalHint::SymbolicRefs);
        let needs = UseNeeds { rep, strings, undef: UndefAtUse::Vivifies, objects: true };
        let all = held.receiver_arms();
        let arms: Vec<InferredType> = all.iter().filter(|a| a.admitted(needs, &Unordered).is_never()).cloned().collect();
        let all = arms.len() == all.len();
        (!arms.is_empty()).then_some(ContractGives::Arms { arms, all })
    }

    /// The value of the expression at `span` when the method around it runs
    /// on an object of `class`.
    fn value_run_on(&self, span: Span, class: &str, idx: Option<&dyn CrossFileLookup>) -> Option<InferredType> {
        let att = WitnessAttachment::Expr(span);
        let ctx = self.bag_context(idx);
        let q = ReducerQuery::new(&att, Some(&ctx))
            .at(Some(ReadPoint::position(span.start)))
            .with_receiver(Some(InferredType::ClassName(class.to_string())));
        match ReducerRegistry::with_defaults().query_reading(&self.witnesses, &q, Reads::Whole) {
            ReducedValue::Type(t) => Some(t),
            ReducedValue::FactMap(_) | ReducedValue::Effects(_) | ReducedValue::None => None,
        }
    }

    /// The spans of this file that hand the caller what it dies on.
    fn where_given(&self, class: &str, provider: &str, u: &OwnUse, gives: &ContractGives, idx: Option<&dyn CrossFileLookup>) -> Vec<Span> {
        use crate::solver::value::questions::verdicts::Undefness;
        let named = |name: &str, callable: bool| {
            self.symbols().iter().find(|s| {
                s.name == name
                    && match callable {
                        true => matches!(s.kind, SymKind::Sub | SymKind::Method) && s.package.as_deref() == Some(class),
                        false => matches!(s.kind, SymKind::Package | SymKind::Class),
                    }
            })
        };
        if provider != class {
            return named(class, false).map(|s| s.selection_span).into_iter().collect();
        }
        let Some(sym) = named(&u.method, true) else {
            return named(class, false).map(|s| s.selection_span).into_iter().collect();
        };
        let mut at: Vec<Span> = Vec::new();
        for w in self.witnesses.iter_attachment(&WitnessAttachment::SymbolReturnArm(sym.id)) {
            let arm = match &w.payload {
                WitnessPayload::Demanded(d) => &d.arm,
                p => p,
            };
            let (span, gave) = match arm {
                WitnessPayload::Edge(WitnessAttachment::Expr(span)) => (*span, match (self.value_run_on(*span, class, idx), gives) {
                    (Some(t), ContractGives::Undef { .. }) => matches!(t.undefness(), Undefness::Undef | Undefness::MayBeUndef),
                    (Some(t), ContractGives::Arms { arms, .. }) => t.receiver_arms().iter().any(|a| arms.contains(a)),
                    (None, _) => false,
                }),
                WitnessPayload::Fact { family, .. } if family == tags::FACT_UNDEF_ARM => (w.span, matches!(gives, ContractGives::Undef { .. })),
                _ => continue,
            };
            if gave && !at.contains(&span) {
                at.push(span);
            }
        }
        if at.is_empty() {
            at.push(sym.selection_span);
        }
        at
    }

    /// Every use of what a `wanted` method that `class` called on its own
    /// object returned, in source order.
    fn own_uses(&self, class: &str, wanted: &mut dyn FnMut(&str) -> bool) -> Vec<OwnUse> {
        // The calls, by their span and by the variable that keeps the result.
        let mut calls: HashMap<Span, OwnCall> = HashMap::new();
        for w in self.witnesses.all() {
            let WitnessPayload::Invoke {
                callee: Callee::Method { name, lookup: Lookup::Receiver, constructs: false },
                receiver: Some(WitnessAttachment::Expr(on)),
                ..
            } = &w.payload
            else {
                continue;
            };
            if !wanted(name) {
                continue;
            }
            let within = self.enclosing_callable_at(w.span.start).and_then(|s| s.package.as_deref());
            if within != Some(class) {
                continue;
            }
            if let Some(object) = self.own_object(*on) {
                calls.insert(w.span, OwnCall { object, method: name });
            }
        }
        if calls.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for w in self.witnesses.all() {
            let (subject, needs) = match &w.payload {
                WitnessPayload::Projected { base: WitnessAttachment::Expr(b), step } => {
                    let rep = match step {
                        ProjectionStep::HashKey(_) | ProjectionStep::Key => RefRep::Hash,
                        ProjectionStep::ArrayIndex(_) => RefRep::Array,
                        ProjectionStep::Deref { hash } => if *hash { RefRep::Hash } else { RefRep::Array },
                        _ => continue,
                    };
                    (*b, ContractNeed::Reference(rep))
                }
                WitnessPayload::Invoke { callee: Callee::Value(WitnessAttachment::Expr(b)), .. } => (*b, ContractNeed::Reference(RefRep::Code)),
                WitnessPayload::Invoke { callee: Callee::Method { .. }, receiver: Some(WitnessAttachment::Expr(b)), .. } => (*b, ContractNeed::Object),
                _ => continue,
            };
            let Some((call, value)) = self.came_from_call(subject, &calls) else { continue };
            out.push(OwnUse { method: calls[&call].method.to_string(), subject, site: w.span, needs, value });
        }
        out.sort_by_key(|u| (u.site.start, u.site.end));
        crate::util::ghost_stats::count_by("child_contract.uses", out.len() as u64);
        out
    }

    /// The variable at `span`, where it holds the object its method runs on.
    fn own_object(&self, span: Span) -> Option<&str> {
        let sid = self.witnesses.iter_attachment(&WitnessAttachment::Expr(span)).find_map(|w| match &w.payload {
            WitnessPayload::Edge(WitnessAttachment::Place(p)) if p.path.is_empty() => match &p.root {
                Binding::Lexical(sid) | Binding::Receiver(sid) => Some(*sid),
                Binding::Package(..) | Binding::Arguments(_) => None,
            },
            _ => None,
        })?;
        let att = WitnessAttachment::Expr(span);
        let ctx = self.bag_context(None);
        let q = ReducerQuery::new(&att, Some(&ctx)).at(Some(ReadPoint::position(span.start)));
        match ReducerRegistry::with_defaults().query_value(&self.witnesses, &q, Reads::Top) {
            ReducedValue::Type(t) if t.names_invocant() => self.symbols().get(sid.0 as usize).map(|s| s.name.as_str()),
            ReducedValue::Type(_) | ReducedValue::FactMap(_) | ReducedValue::Effects(_) | ReducedValue::None => None,
        }
    }

    /// The call among `calls` whose result, or a part of it, the expression
    /// at `span` reads, with that expression's spelling.
    fn came_from_call(&self, span: Span, calls: &HashMap<Span, OwnCall>) -> Option<(Span, String)> {
        let mut path = String::new();
        let mut at = span;
        loop {
            if let Some(OwnCall { object, method }) = calls.get(&at) {
                return Some((at, format!("{object}->{method}{path}")));
            }
            let mut inner = None;
            for w in self.witnesses.iter_attachment(&WitnessAttachment::Expr(at)) {
                match &w.payload {
                    WitnessPayload::Projected { base: WitnessAttachment::Expr(b), step } if *b != at => {
                        let step = match step {
                            ProjectionStep::HashKey(k) => format!("->{{{k}}}"),
                            ProjectionStep::ArrayIndex(i) => format!("->[{i}]"),
                            _ => return None,
                        };
                        path.insert_str(0, &step);
                        inner = Some(*b);
                    }
                    WitnessPayload::Edge(WitnessAttachment::Place(p)) if p.path.is_empty() => {
                        let Binding::Lexical(sid) = &p.root else { return None };
                        let sym = self.symbols().get(sid.0 as usize)?;
                        let write = self
                            .flow_edges
                            .iter()
                            .filter(|e| e.target_name == sym.name && e.target_scope == sym.scope && e.target_at <= span.start)
                            .max_by_key(|e| e.target_at)?;
                        return (matches!(write.extraction, Extraction::Whole) && calls.contains_key(&write.source))
                            .then(|| (write.source, format!("{}{path}", sym.name)));
                    }
                    _ => {}
                }
            }
            at = inner?;
        }
    }
}
