//! What each sub's body needs of its arguments, on every run that comes back
//! (`docs/adr/argument-needs.md`): which argument, and how it is used. Syntax
//! facts only; whether a call breaks one is a query's answer.

use std::collections::{HashMap, HashSet};

use super::control::ReturnsFrom;
use super::*;
use crate::cst::GrammarKind;
use crate::model::conventions::{PERL_SEP, PERL_SPELLINGS};
use crate::model::file_analysis::{split_qualified, ArgumentUse, Binding, EntryGives, HandedTo, Need, NeedKind, ParamPass, PathStep, Place, Slot, Slots, SubNeeds};
use crate::model::witnesses::UseNeeds;

/// An argument's use as a reference, as `use_as_reference` meets it.
pub(super) struct ReferenceUse<'a> {
    pub operand: Node<'a>,
    pub context: Node<'a>,
    pub needs: UseNeeds,
}

/// How a body uses the value of one node.
struct UseSite<'a> {
    operand: Node<'a>,
    /// What runs the use: past it, the use has been made.
    by: Node<'a>,
    kind: SiteKind,
}

enum SiteKind {
    Used(ArgumentUse),
    HandedOn { on: Callee, to: u16 },
}

/// `HandedTo`, before the file's rows are numbered.
#[derive(Clone)]
enum Callee {
    Here(SymbolId),
    There(HandedTo),
}

struct Body<'a> {
    scope: ScopeId,
    decl: Node<'a>,
    /// Each positional parameter's variable, its place in `@_`, and from
    /// where it holds the argument.
    params: Vec<(Binding, u16, Point)>,
    start: Point,
    ways: WaysThrough,
}

#[derive(Default)]
struct WaysThrough {
    /// What may leave the body before its end, in source order.
    leaves: Vec<Span>,
    /// The first edit that moves `@_` along: a `$_[0]` past it is another
    /// argument.
    moved: Option<Point>,
}

impl<'a> Builder<'a> {
    pub(super) fn mint_sub_needs(&mut self) {
        let mut left = self.ways_through();
        // Each sub by its declaration's node, its body read once a use in it
        // asks.
        let mut bodies: HashMap<usize, (SymbolId, Option<Body<'a>>)> = self.owner_scope.iter().map(|(sid, (_, decl))| (decl.id(), (*sid, None))).collect();
        let mut order: Vec<(SymbolId, Need)> = Vec::new();
        let mut handed: Vec<(SymbolId, u16, SymbolId, u16)> = Vec::new();
        let mut seen: HashSet<(SymbolId, Need)> = HashSet::new();
        for site in self.use_sites() {
            let Some(ReturnsFrom::Callable(sub)) = self.returns_from(site.by) else { continue };
            // TODO(method-params): a `method`'s receiver is no parameter it
            // writes, and `ParamInfo` marks its first written one as if it
            // were. Mint these once the places are right.
            if sub.is(Kind::MethodDeclarationStatement) {
                continue;
            }
            let Some((sid, body)) = bodies.get_mut(&sub.id()) else { continue };
            let body = body.get_or_insert_with(|| self.needs_body(*sid, sub, left.remove(&sub.id()).unwrap_or_default()));
            let Some(slot) = self.argument_used(body, &site) else { continue };
            let kind = match site.kind {
                SiteKind::Used(by) => NeedKind::Used(by),
                SiteKind::HandedOn { on: Callee::There(on), to } => NeedKind::HandedOn { on, to },
                SiteKind::HandedOn { on: Callee::Here(callee), to } => {
                    handed.push((*sid, slot, callee, to));
                    continue;
                }
            };
            let need = Need { slot, kind };
            if seen.insert((*sid, need.clone())) {
                order.push((*sid, need));
            }
        }
        self.sub_needs = self.number_needs(order, handed);
    }

    /// The rows, in source order. A body that only hands arguments on to
    /// bodies of the file that need nothing needs nothing either.
    fn number_needs(&self, needs: Vec<(SymbolId, Need)>, handed: Vec<(SymbolId, u16, SymbolId, u16)>) -> Vec<SubNeeds> {
        let mut rows: HashMap<SymbolId, Vec<Need>> = HashMap::new();
        for (sid, need) in needs {
            rows.entry(sid).or_default().push(need);
        }
        let mut handing: HashMap<SymbolId, Vec<SymbolId>> = HashMap::new();
        for (sid, _, callee, _) in &handed {
            handing.entry(*callee).or_default().push(*sid);
        }
        let mut needy: Vec<SymbolId> = rows.keys().copied().collect();
        while let Some(callee) = needy.pop() {
            for sid in handing.remove(&callee).unwrap_or_default() {
                rows.entry(sid).or_insert_with(|| {
                    needy.push(sid);
                    Vec::new()
                });
            }
        }
        let mut order: Vec<SymbolId> = rows.keys().copied().collect();
        order.sort_by_key(|sid| (self.symbols[sid.0 as usize].span.start, *sid));
        let row_of: HashMap<SymbolId, u32> = order.iter().copied().zip(0..).collect();
        let mut seen = HashSet::new();
        for edge in handed {
            let (sid, slot, callee, to) = edge;
            if let (Some(&row), true) = (row_of.get(&callee), seen.insert(edge)) {
                rows.entry(sid).or_default().push(Need { slot, kind: NeedKind::HandedOn { on: HandedTo::Here(row), to } });
            }
        }
        let mut names: HashMap<SymbolId, Vec<Box<str>>> = row_of.keys().map(|sid| (*sid, vec![self.symbols[sid.0 as usize].name.as_str().into()])).collect();
        let mut globs: Vec<SymbolId> = self.glob_installs.iter().copied().collect();
        globs.sort_unstable();
        for glob in globs {
            let glob = &self.symbols[glob.0 as usize];
            if let SymbolDetail::Sub { installs: Some(body), .. } = &glob.detail {
                if let Some(names) = names.get_mut(body).filter(|n| !n.iter().any(|n| **n == *glob.name)) {
                    names.push(glob.name.as_str().into());
                }
            }
        }
        order
            .into_iter()
            .map(|sid| SubNeeds {
                at: self.symbols[sid.0 as usize].span.start,
                names: names.remove(&sid).unwrap_or_default().into(),
                needs: rows.remove(&sid).unwrap_or_default().into(),
            })
            .collect()
    }

    /// Every use in the file of a variable or an element of `@_` that some
    /// value does not live through, or that hands it on to a sub.
    fn use_sites(&mut self) -> Vec<UseSite<'a>> {
        let mut sites: Vec<UseSite<'a>> = std::mem::take(&mut self.reference_uses)
            .into_iter()
            .map(|u| UseSite { operand: u.operand, by: u.context, kind: SiteKind::Used(ArgumentUse::Reference(u.needs)) })
            .collect();
        let names_one = |n: Node<'a>| n.is(Kind::Scalar) || crate::cst::arg_slot_index(n, self.source).is_some();
        for call in self.syntax.file_nodes_of_kind(&[Kind::FunctionCallExpression, Kind::AmbiguousFunctionCallExpression, Kind::MethodCallExpression]) {
            let call = call.ts();
            let method = call.is(Kind::MethodCallExpression);
            if method {
                if let (Some(on), Some(name)) = (call.field(Field::Invocant), call.field(Field::Method)) {
                    if names_one(on) && name.is(Kind::Method) {
                        let name = name.utf8_text(self.source).unwrap_or_default().into();
                        sites.push(UseSite { operand: on, by: call, kind: SiteKind::Used(ArgumentUse::Method(name)) });
                    }
                }
            }
            // `&f;` passes the array itself, not one of its values.
            if crate::cst::hands_args_on(self.syntax, call, self.source) {
                continue;
            }
            let Some(on) = self.handed_to(call) else { continue };
            for (i, arg) in self.flat_call_args(self.extract_call_args(call)).into_iter().enumerate() {
                // Past a list no place is known.
                if crate::cst::is_flattening(arg) || self.entry_gives(arg) != EntryGives::One {
                    break;
                }
                if names_one(arg) {
                    let to = (i + usize::from(method)) as u16;
                    sites.push(UseSite { operand: arg, by: call, kind: SiteKind::HandedOn { on: on.clone(), to } });
                }
            }
        }
        sites
    }

    /// The sub `call` runs, as far as its site says it.
    fn handed_to(&self, call: Node<'a>) -> Option<Callee> {
        if call.is(Kind::MethodCallExpression) {
            let on = call.field(Field::Invocant)?;
            let class = match on.kind_of() {
                Kind::Bareword | Kind::Package => {
                    let written = on.utf8_text(self.source).ok()?;
                    // A sub of the name runs instead, and its value is asked.
                    if self.find_callee_symbol(written, on.start_position()).is_some() {
                        return None;
                    }
                    written.strip_suffix(PERL_SEP).unwrap_or(written).to_string()
                }
                _ => self.token_class(on)?,
            };
            let name = call.field(Field::Method).filter(|m| m.is(Kind::Method))?.utf8_text(self.source).ok()?;
            let plain = split_qualified(name, &PERL_SPELLINGS).0.is_none();
            return plain.then(|| Callee::There(HandedTo::Method { class: class.into(), name: name.into() }));
        }
        let r = &self.refs[*self.call_refs.get(&call.id())?.last()?];
        if !matches!(r.kind, RefKind::FunctionCall) || r.runs_builtin() {
            return None;
        }
        if let Some(sub) = r.held_sub().or_else(|| self.find_callee_symbol(&r.target_name, r.span.start)) {
            let body = match self.symbols[sub.0 as usize].detail {
                SymbolDetail::Sub { installs: Some(body), .. } => body,
                _ => sub,
            };
            return Some(Callee::Here(body));
        }
        Some(Callee::There(HandedTo::Function {
            name: r.unqualified_target_name(&PERL_SPELLINGS).into(),
            package: r.resolved_package().map(Into::into),
            written: split_qualified(&r.target_name, &PERL_SPELLINGS).0.is_some(),
            from: self.import_scope_at(r.span.start).package().into(),
        }))
    }

    /// Which argument the use takes, where every run of the body that comes
    /// back makes it on the value the call passed.
    fn argument_used(&self, body: &Body<'a>, site: &UseSite<'a>) -> Option<u16> {
        let (slot, place, since) = self.argument_at(body, site.operand)?;
        let at = node_to_span(site.by);
        // A `try` comes back from a use that dies in it.
        let caught = self.syntax.around(site.by, Kind::TryStatement.id()).next().is_some_and(|t| t.start_byte() > body.decl.start_byte());
        if caught || !super::control::always_runs(self.syntax, self.control_roles(), site.by) {
            return None;
        }
        // A run that has left already, unless what leaves makes this use.
        let holds = |outer: Span, inner: Span| outer.start <= inner.start && inner.end <= outer.end;
        let makes_it = |l: Span| holds(l, at) || self.runs_before(site.by).is_some_and(|first| holds(first, l));
        if body.ways.leaves.iter().take_while(|l| l.start < at.start).any(|l| !makes_it(*l)) {
            return None;
        }
        if !place.is_variable() && body.ways.moved.is_some_and(|m| m < at.start) {
            return None;
        }
        let before = Span { start: since, end: at.start };
        let written = |w: &crate::model::file_analysis::PlaceDisturbanceIndex| w.earliest_in(&place, before).is_some();
        let kept = since >= at.start || !written(&self.rebinds) && !self.place_disturbances.as_ref().is_some_and(written);
        kept.then_some(slot)
    }

    /// The argument `operand` holds as its body is entered, and since when.
    fn argument_at(&self, body: &Body<'a>, operand: Node<'a>) -> Option<(u16, Place, Point)> {
        let place = self.exact_place(crate::cst::peel_groups(operand))?;
        if place.is_variable() {
            let (_, slot, since) = body.params.iter().find(|(var, ..)| *var == place.root)?;
            return Some((*slot, place, *since));
        }
        match (&place.root, place.path.as_slice()) {
            (Binding::Arguments(scope), [PathStep::Array(Slots::One(Slot::Const(n)))]) if *scope == body.scope => {
                Some((u16::try_from(*n).ok()?, place, body.start))
            }
            _ => None,
        }
    }

    /// What each sub's body leaves early by, and where it first moves `@_`
    /// along, by the sub's declaration.
    fn ways_through(&self) -> HashMap<usize, WaysThrough> {
        let mut out: HashMap<usize, WaysThrough> = HashMap::new();
        let mut of = |n: Node<'a>, note: &dyn Fn(&mut WaysThrough)| {
            if let Some(ReturnsFrom::Callable(sub)) = self.returns_from(n) {
                note(out.entry(sub.id()).or_default());
            }
        };
        for n in self.syntax.file_nodes_of_kind(&[Kind::ReturnExpression, Kind::GotoExpression]) {
            of(n.ts(), &|w| w.leaves.push(node_to_span(n.ts())));
        }
        for n in self.syntax.file_nodes_of_kind(&[Kind::Func1opCallExpression, Kind::FunctionCallExpression, Kind::AmbiguousFunctionCallExpression]) {
            let n = n.ts();
            let edits = self.builtin_call_name(n).and_then(|f| crate::model::builtins::list_end_edit(&f)).is_some();
            if edits && self.touches_args(n) {
                let at = n.start_position();
                of(n, &|w| w.moved = Some(w.moved.map_or(at, |m| m.min(at))));
            }
        }
        for w in out.values_mut() {
            w.leaves.sort_by_key(|l| l.start);
        }
        out
    }

    fn needs_body(&self, sid: SymbolId, decl: Node<'a>, ways: WaysThrough) -> Body<'a> {
        let (scope, _) = self.owner_scope[&sid];
        let start = decl.field(Field::Body).unwrap_or(decl).start_position();
        let mut params = Vec::new();
        if let SymbolDetail::Sub { params: declared, .. } = &self.symbols[sid.0 as usize].detail {
            for (slot, p) in declared.iter().enumerate() {
                if p.pass != ParamPass::Positional {
                    break;
                }
                // A default stands in for what the call leaves out, and the
                // object a method was found on is one it has the method for.
                let receiver = slot == 0 && crate::model::conventions::is_conventional_invocant_name(&p.name);
                let (None, false, Some(at)) = (&p.default, receiver, p.binding_site) else { continue };
                let (var, since) = self.holds_argument_from(&p.name, at, start, scope);
                params.push((var, slot as u16, since));
            }
        }
        Body { scope, decl, params, start, ways }
    }

    /// The variable the parameter `name`, bound at `at`, is, and from where it
    /// holds the argument: past the statement that unpacks it, whose own
    /// write lands at its end, or from the body's `start` for a signature's.
    fn holds_argument_from(&self, name: &str, at: Point, start: Point, scope: ScopeId) -> (Binding, Point) {
        let past = |p: Point| Point { row: p.row, column: p.column + 1 };
        let unpacks = self
            .syntax
            .covering(at, at)
            .and_then(|n| self.syntax.around(n.ts(), Kind::ExpressionStatement.id()).next())
            .filter(|s| s.start_position() >= start);
        let Some(unpacks) = unpacks else {
            return (self.binding_key_in(name, start, scope), start);
        };
        let end = past(unpacks.end_position());
        let var = self.binding_key_in(name, end, scope);
        let place = Place::variable(var.clone());
        let mut since = unpacks.end_position();
        let mut from = unpacks.start_position();
        while let Some(own) = self.rebinds.earliest_in(&place, Span { start: from, end }) {
            from = past(own);
            since = since.max(from);
        }
        (var, since)
    }
}
