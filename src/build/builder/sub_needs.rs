//! What each sub's body needs of its arguments, on every run that comes back
//! (`docs/adr/argument-needs.md`): which argument, and how it is used. Syntax
//! facts only; whether a call breaks one is a query's answer.

use std::collections::{HashMap, HashSet};

use super::control::ReturnsFrom;
use super::*;
use crate::cst::GrammarKind;
use crate::model::conventions::{PERL_SEP, PERL_SPELLINGS};
use crate::model::file_analysis::{split_qualified, ArgumentUse, Binding, EntryGives, HandedTo, HandsOn, ParamPass, PathStep, Place, Slot, Slots, SubNeeds};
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
    makes: ArgumentUse,
}

/// A call that passes on values a body may have been passed.
struct Handing<'a> {
    call: Node<'a>,
    /// Each such value and its place among the callee's arguments.
    passes: Vec<(Node<'a>, u16)>,
}

/// `HandedTo`, before the file's rows are numbered.
enum Callee {
    Here(SymbolId),
    There(HandedTo),
}

struct Param {
    var: Binding,
    slot: u16,
    /// From where it holds the argument.
    since: Point,
    /// It holds the object a method was found on.
    receiver: bool,
}

struct Body<'a> {
    scope: ScopeId,
    decl: Node<'a>,
    params: Vec<Param>,
    start: Point,
    ways: WaysThrough,
}

/// What a body needs, before the file's rows are numbered.
#[derive(Default)]
struct Row {
    uses: Vec<(u16, ArgumentUse)>,
    hands: Vec<(Callee, Box<[(u16, u16)]>)>,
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
        let mut rows: HashMap<SymbolId, Row> = HashMap::new();
        for site in self.use_sites() {
            let Some((sid, body)) = self.body_around(site.by, &mut bodies, &mut left) else { continue };
            let Some((slot, false)) = self.argument_used(body, site.operand, site.by) else { continue };
            let uses = &mut rows.entry(sid).or_default().uses;
            let use_ = (slot, site.makes);
            if !uses.contains(&use_) {
                uses.push(use_);
            }
        }
        for Handing { call, passes } in self.handings() {
            let Some((sid, body)) = self.body_around(call, &mut bodies, &mut left) else { continue };
            // The receiver of a method is not asked for anything.
            let used = |operand| self.argument_used(body, operand, call).and_then(|(slot, receiver)| (!receiver).then_some(slot));
            let args: Box<[(u16, u16)]> = passes.iter().filter_map(|(operand, to)| Some((used(*operand)?, *to))).collect();
            if args.is_empty() {
                continue;
            }
            let Some(on) = self.handed_to(call, body) else { continue };
            rows.entry(sid).or_default().hands.push((on, args));
        }
        self.sub_needs = self.number_needs(rows);
    }

    /// The sub whose body `site` is in.
    fn body_around<'b>(
        &self,
        site: Node<'a>,
        bodies: &'b mut HashMap<usize, (SymbolId, Option<Body<'a>>)>,
        left: &mut HashMap<usize, WaysThrough>,
    ) -> Option<(SymbolId, &'b Body<'a>)> {
        let Some(ReturnsFrom::Callable(sub)) = self.returns_from(site) else { return None };
        // TODO(method-params): a `method`'s receiver is no parameter it
        // writes, and `ParamInfo` marks its first written one as if it
        // were. Rule: `ParamInfo` counts a `method`'s parameters from the first
        // one it writes, and its needs are minted as any sub's are.
        if sub.is(Kind::MethodDeclarationStatement) {
            return None;
        }
        let (sid, body) = bodies.get_mut(&sub.id())?;
        let body = body.get_or_insert_with(|| self.needs_body(*sid, sub, left.remove(&sub.id()).unwrap_or_default()));
        Some((*sid, body))
    }

    /// The rows, in source order. A body that only hands arguments on to
    /// bodies of the file that need nothing needs nothing either.
    fn number_needs(&self, mut rows: HashMap<SymbolId, Row>) -> Vec<SubNeeds> {
        let mut handing: HashMap<SymbolId, Vec<SymbolId>> = HashMap::new();
        let mut needy: Vec<SymbolId> = Vec::new();
        for (sid, row) in &rows {
            let mut elsewhere = false;
            for (on, _) in &row.hands {
                match on {
                    Callee::Here(callee) => handing.entry(*callee).or_default().push(*sid),
                    Callee::There(_) => elsewhere = true,
                }
            }
            if elsewhere || !row.uses.is_empty() {
                needy.push(*sid);
            }
        }
        let mut needs: HashSet<SymbolId> = needy.iter().copied().collect();
        while let Some(callee) = needy.pop() {
            needy.extend(handing.remove(&callee).unwrap_or_default().into_iter().filter(|sid| needs.insert(*sid)));
        }
        rows.retain(|sid, _| needs.contains(sid));
        let mut order: Vec<SymbolId> = rows.keys().copied().collect();
        order.sort_by_key(|sid| (self.symbols[sid.0 as usize].span.start, *sid));
        let row_of: HashMap<SymbolId, u32> = order.iter().copied().zip(0..).collect();
        let mut names: HashMap<SymbolId, Vec<Box<str>>> = row_of.keys().map(|sid| (*sid, vec![self.symbols[sid.0 as usize].name.as_str().into()])).collect();
        let mut globs: Vec<SymbolId> = self.glob_installs.iter().copied().collect();
        globs.sort_unstable();
        for glob in globs {
            let glob = &self.symbols[glob.0 as usize];
            if let SymbolDetail::Sub { installs: Some(Installs::Here(body)), .. } = &glob.detail {
                if let Some(names) = names.get_mut(body).filter(|n| !n.iter().any(|n| **n == *glob.name)) {
                    names.push(glob.name.as_str().into());
                }
            }
        }
        order
            .into_iter()
            .map(|sid| {
                let row = rows.remove(&sid).unwrap_or_default();
                let mut seen = HashSet::new();
                let hands = row.hands.into_iter().filter_map(|(on, args)| {
                    let on = match on {
                        Callee::Here(callee) => HandedTo::Here(*row_of.get(&callee)?),
                        Callee::There(on) => on,
                    };
                    let hand = HandsOn { on, args };
                    seen.insert(hand.clone()).then_some(hand)
                });
                SubNeeds {
                    at: self.symbols[sid.0 as usize].span.start,
                    names: names.remove(&sid).unwrap_or_default().into(),
                    uses: row.uses.into(),
                    hands: hands.collect(),
                }
            })
            .collect()
    }

    /// Every use in the file of a variable or an element of `@_` that some
    /// value does not live through.
    fn use_sites(&mut self) -> Vec<UseSite<'a>> {
        let mut sites: Vec<UseSite<'a>> = std::mem::take(&mut self.reference_uses)
            .into_iter()
            .map(|u| UseSite { operand: u.operand, by: u.context, makes: ArgumentUse::Reference(u.needs) })
            .collect();
        for call in self.syntax.file_nodes_of_kind(&[Kind::MethodCallExpression]) {
            let call = call.ts();
            if let (Some(on), Some(name)) = (call.field(Field::Invocant), call.field(Field::Method)) {
                if self.names_one(on) && name.is(Kind::Method) {
                    sites.push(UseSite { operand: on, by: call, makes: ArgumentUse::Method(name.utf8_text(self.source).unwrap_or_default().into()) });
                }
            }
        }
        sites
    }

    fn names_one(&self, n: Node<'a>) -> bool {
        n.is(Kind::Scalar) || crate::cst::arg_slot_index(n, self.source).is_some()
    }

    /// Every call in the file that passes a variable or an element of `@_`.
    fn handings(&self) -> Vec<Handing<'a>> {
        let mut out = Vec::new();
        for call in self.syntax.file_nodes_of_kind(&[Kind::FunctionCallExpression, Kind::AmbiguousFunctionCallExpression, Kind::MethodCallExpression]) {
            let call = call.ts();
            // `&f;` passes the array itself, not one of its values.
            if crate::cst::hands_args_on(self.syntax, call, self.source) {
                continue;
            }
            let first = usize::from(call.is(Kind::MethodCallExpression));
            let args = self.flat_call_args(self.extract_call_args(call)).into_iter();
            // Past a list no place is known.
            let placed = args.take_while(|arg| !crate::cst::is_flattening(*arg) && self.entry_gives(*arg) == EntryGives::One);
            let passes: Vec<_> = placed.zip(first as u16..).filter(|(arg, _)| self.names_one(*arg)).collect();
            if !passes.is_empty() {
                out.push(Handing { call, passes });
            }
        }
        out
    }

    /// The sub `call` runs, as far as its site says it.
    fn handed_to(&self, call: Node<'a>, body: &Body<'a>) -> Option<Callee> {
        if call.is(Kind::MethodCallExpression) {
            let on = call.field(Field::Invocant)?;
            let name = call.field(Field::Method).filter(|m| m.is(Kind::Method))?.utf8_text(self.source).ok()?;
            if split_qualified(name, &PERL_SPELLINGS).0.is_some() {
                return None;
            }
            let class = match on.kind_of() {
                Kind::Bareword | Kind::Package => {
                    let written = on.utf8_text(self.source).ok()?;
                    // A sub of the name runs instead, and its value is asked.
                    if self.find_callee_symbol(written, on.start_position()).is_some() {
                        return None;
                    }
                    written.strip_suffix(PERL_SEP).unwrap_or(written).to_string()
                }
                _ => match self.token_class(on) {
                    Some(class) => class,
                    None => {
                        let on = match self.argument_used(body, on, call) {
                            Some((slot, _)) => HandedTo::OnArgument { slot, name: name.into() },
                            None => HandedTo::OnValue { at: node_to_span(on), name: name.into() },
                        };
                        return Some(Callee::There(on));
                    }
                },
            };
            return Some(Callee::There(HandedTo::Method { class: class.into(), name: name.into() }));
        }
        let r = &self.refs[*self.call_refs.get(&call.id())?.last()?];
        if !matches!(r.kind, RefKind::FunctionCall) || r.runs_builtin() {
            return None;
        }
        if let Some(sub) = r.held_sub().or_else(|| self.find_callee_symbol(&r.target_name, r.span.start)) {
            let body = match self.symbols[sub.0 as usize].detail {
                SymbolDetail::Sub { installs: Some(Installs::Here(body)), .. } => body,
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

    /// Which argument `by` uses as `operand`, where every run of the body that
    /// comes back does so on the value the call passed, and whether it is the
    /// object a method was found on.
    fn argument_used(&self, body: &Body<'a>, operand: Node<'a>, by: Node<'a>) -> Option<(u16, bool)> {
        let (slot, receiver, place, since) = self.argument_at(body, operand)?;
        let at = node_to_span(by);
        // A `try` comes back from a use that dies in it.
        let caught = self.syntax.around(by, Kind::TryStatement.id()).next().is_some_and(|t| t.start_byte() > body.decl.start_byte());
        if caught || !super::control::always_runs(self.syntax, self.control_roles(), by) {
            return None;
        }
        // A run that has left already, unless what leaves makes this use.
        let holds = |outer: Span, inner: Span| outer.start <= inner.start && inner.end <= outer.end;
        let makes_it = |l: Span| holds(l, at) || self.runs_before(by).is_some_and(|first| holds(first, l));
        if body.ways.leaves.iter().take_while(|l| l.start < at.start).any(|l| !makes_it(*l)) {
            return None;
        }
        if !place.is_variable() && body.ways.moved.is_some_and(|m| m < at.start) {
            return None;
        }
        let before = Span { start: since, end: at.start };
        let written = |w: &crate::model::file_analysis::PlaceDisturbanceIndex| w.earliest_in(&place, before).is_some();
        let kept = since >= at.start || !written(&self.rebinds) && !self.place_disturbances.as_ref().is_some_and(written);
        kept.then_some((slot, receiver))
    }

    /// The argument `operand` holds as its body is entered, and since when.
    fn argument_at(&self, body: &Body<'a>, operand: Node<'a>) -> Option<(u16, bool, Place, Point)> {
        let place = self.exact_place(crate::cst::peel_groups(operand))?;
        if place.is_variable() {
            let p = body.params.iter().find(|p| p.var == place.root)?;
            return Some((p.slot, p.receiver, place, p.since));
        }
        match (&place.root, place.path.as_slice()) {
            (Binding::Arguments(scope), [PathStep::Array(Slots::One(Slot::Const(n)))]) if *scope == body.scope => {
                Some((u16::try_from(*n).ok()?, false, place, body.start))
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
                let receiver = slot == 0 && crate::model::conventions::is_conventional_invocant_name(&p.name);
                let Some(at) = p.binding_site.filter(|at| p.default.is_none() || self.keeps_what_is_passed(*at)) else { continue };
                let (var, since) = self.holds_argument_from(&p.name, at, start, scope);
                params.push(Param { var, slot: slot as u16, since, receiver });
            }
        }
        Body { scope, decl, params, start, ways }
    }

    /// Whether the default of the parameter bound at `at` stands in only for
    /// an argument the call leaves out (`$h = {}`), not for one it passes
    /// (`$h //= {}`, `shift || {}`).
    fn keeps_what_is_passed(&self, at: Point) -> bool {
        let parameter = self.syntax.covering(at, at).and_then(|n| self.syntax.around(n.ts(), Kind::OptionalParameter.id()).next());
        parameter.is_some_and(|p| (0..p.child_count()).filter_map(|i| p.child(i)).any(|token| !token.is_named() && token.utf8_text(self.source) == Ok("=")))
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
