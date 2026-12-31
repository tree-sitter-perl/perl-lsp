//! `@doc`: what a documentation comment says, read where the comment
//! stands, and the references it makes: a name in a comment is found and
//! renamed with the ones in the code.

use super::*;

pub(super) fn handle(st: &mut ExtractState, ix: usize, e: &Event) {
    // A comment is tagged by the pattern that finds it and by each that says
    // what it documents.
    if st.adorned.on_ixs(e).any(|on| st.minted[on].doc.is_some()) {
        return;
    }
    let none = DocNames::default();
    let doc = (st.pack.doc)(&e.text, st.doc_around().map_or(&none, |d| &d.names));
    let mut places = Places::of(e);
    for class in &doc.classes {
        let written = &e.text[class.clone()];
        let leaf = crate::model::conventions::split_qualified(written, &st.pack.names).1.len();
        let (start, token) = (places.point(class.start), places.point(class.end - leaf));
        let end = places.point(class.end);
        let spelled = (start != token).then_some(Span { start, end });
        let row = refer(st, RefCap::Type, written, Span { start: token, end }, spelled);
        st.out.refs[row].access = crate::model::file_analysis::AccessKind::Mention;
    }
    claims(st, e, &doc);
    #[cfg(any(test, feature = "php"))]
    if !doc.above.is_empty() && !documents(st, e) {
        // Over a line of a class's body (php's `use SomeTrait;`).
        if let Some(class) = super::scopes::enclosing_class(st).map(str::to_string) {
            state_above(st, &class, e, &doc);
        }
    }
    st.minted[ix].doc = Some(Rc::new(doc));
}

/// Whether `comment` documents a declaration.
fn documents(st: &ExtractState, comment: &Event) -> bool {
    st.adorned.on(comment).any(|c| st.adorned.in_match(c.match_id, Capture::DocOf).is_some())
}

/// Each class above `class` that `comment`, of it, states with type
/// arguments: resolved once the rows its names read are in ([`finish`]).
#[cfg(any(test, feature = "php"))]
fn state_above(st: &mut ExtractState, class: &str, comment: &Event, doc: &Doc) {
    let mut places = Places::of(comment);
    for NamedAbove { ty, forwards, at } in &doc.above {
        let at = Span { start: places.point(at.start), end: places.point(at.end) };
        st.above.push(Above { class: class.to_string(), ty: ty.clone(), forwards: *forwards, at });
    }
}

/// `@extends C<User>` of `class`.
#[cfg(any(test, feature = "php"))]
pub(super) struct Above {
    class: String,
    ty: WrittenType,
    forwards: bool,
    at: Span,
}

/// An object of a class is one of each class above it, under the arguments
/// it states.
#[cfg(any(test, feature = "php"))]
fn see_above(st: &mut ExtractState) {
    use crate::model::witnesses::{Witness, WitnessAttachment, WitnessSource};
    let mut forwarded = Vec::new();
    for Above { class, ty, forwards, at } in std::mem::take(&mut st.above) {
        let site = TypeSite { out: &st.out, names: &st.pack.names, at: at.start, on: Some(&class), of: None };
        let Some(of) = ty.class_word().and_then(|c| Some(site.resolve(StatedType::class(c)).bare_class()?.to_string())) else { continue };
        if forwards {
            forwarded.push(SkelParent { child: class.clone(), parent: of.clone(), edge: ParentEdge::Forward });
        }
        if ty.generic_class().is_none() {
            continue;
        }
        let Some(seen) = Written::of(ty, || Some(class.clone())).returned(&site, st.pack) else { continue };
        let spaces = crate::model::conventions::member_spaces_for(st.pack.id);
        st.out.witnesses.push(Witness {
            attachment: WitnessAttachment::seen_as(class, &of, spaces),
            source: WitnessSource::Builder("seen_as".into()),
            payload: seen.value(),
            span: at,
        });
    }
    st.out.parents.extend(forwarded);
}

/// A class whose documentation gives it type parameters is made with the ones
/// its constructor's arguments decide.
#[cfg(any(test, feature = "php"))]
pub(super) fn construct(st: &mut ExtractState) {
    use crate::model::witnesses::{ParametricOp, ReturnExpr, StatedReturn, Witness, WitnessAttachment, WitnessPayload, WitnessSource};
    for (row, doc) in std::mem::take(&mut st.constructors) {
        let constructor = &st.out.symbols[row];
        let Some(class) = constructor.package.clone() else { continue };
        let Some(params) = st.out.params_of(&class) else { continue };
        let of = Callable {
            doc: &doc,
            picks: &params,
            params: constructor.params.as_deref().unwrap_or_default(),
            pack: st.pack,
            picking: &[],
        };
        let site = TypeSite { out: &st.out, names: &st.pack.names, at: constructor.name_start, on: None, of: Some(&of) };
        if params.iter().all(|p| site.picks(p).is_empty()) {
            continue;
        }
        let args = params.iter().map(|p| {
            let written = doc.names.0.get(p).cloned().flatten();
            let read = written.and_then(|t| Written::of(t, || Some(class.clone())).returned(&site, st.pack));
            read.map_or_else(|| ReturnExpr::stated(StatedType::unknown()), StatedReturn::of_the_call)
        });
        let made = ReturnExpr::Operator(ParametricOp::InstanceOf { of: Box::new(ReturnExpr::stated(StatedType::class(&class))), args: args.collect() });
        let span = Span { start: constructor.name_start, end: constructor.name_end };
        st.out.witnesses.push(Witness {
            attachment: WitnessAttachment::made_of(&class),
            source: WitnessSource::Builder("made_of".into()),
            payload: WitnessPayload::ReturnExpr(made),
            span,
        });
    }
}

/// A callable whose documentation says what it passes to a callback it takes
/// says so to whoever calls it, as a callable beside it returning that
/// (`conventions::handed_name`).
#[cfg(any(test, feature = "php"))]
pub(super) fn hand_on(st: &mut ExtractState) {
    use crate::model::file_analysis::SymbolFlags;
    use crate::model::witnesses::Takes;
    for (row, doc, at) in std::mem::take(&mut st.hands_on) {
        let of = &st.out.symbols[row];
        let class = of.package.clone();
        let callable = (!of.flags.contains(SymbolFlags::CONSTRUCTOR)).then(|| of.name.clone());
        let mut handed = Vec::new();
        for (param, takes) in super::skeleton::taken(of.params.as_deref().unwrap_or_default()) {
            let Takes::One { place, name } = takes else { continue };
            let Some(ty) = doc.param(&param.binds) else { continue };
            for (nth, ty) in ty.hands().into_iter().enumerate() {
                let says = Written::of(ty, || class.clone());
                let declared = Declared { says: Some(says), doc: Some(doc.clone()), ..Declared::default() };
                let Some(gives) = declared.returned(&st.out, st.pack, row, of.name_start) else { continue };
                for argument in place.map(|p| p.to_string()).into_iter().chain(name.clone()) {
                    let name = crate::model::conventions::handed_name(callable.as_deref(), &argument, nth);
                    handed.push(SkelSymbol {
                        name,
                        start: at.start,
                        end: at.end,
                        name_start: at.start,
                        name_end: at.end,
                        return_type: Some(gives.clone()),
                        attributes: Vec::new(),
                        arity: None,
                        params: None,
                        flags: SymbolFlags::UNSPELLED | SymbolFlags::ANONYMOUS | SymbolFlags::DECLARED_RETURN | (of.flags & SymbolFlags::STATIC),
                        doc: None,
                        pair: None,
                        never_returns: false,
                        gives_name_to: None,
                        body: None,
                        ..of.clone()
                    });
                }
            }
        }
        st.out.symbols.extend(handed);
    }
}

/// What a comment over a statement says variables hold. One the statement
/// writes is typed as the write stores it (`flow::claimed`); any other is
/// written, where the comment ends, what it held, read as the comment says.
fn claims(st: &mut ExtractState, comment: &Event, doc: &Doc) {
    if documents(st, comment) {
        return;
    }
    let ad = st.adorned;
    let in_matches = |cap: Capture| ad.on(comment).filter_map(move |c| ad.in_match(c.match_id, cap));
    let mut places = Places::of(comment);
    for claim in &doc.vars {
        let Some((name, token)) = &claim.name else { continue };
        let start = places.point(claim.at.start);
        let token = Span { start: places.point(token.start), end: places.point(token.end) };
        let name = (st.pack.shape_name)(name);
        st.out.unordered_refs.push((name.clone(), st.cur_scope, token));
        let written = in_matches(Capture::DocWritten).find(|w| (st.pack.shape_name)(&w.text) == name);
        if written.is_some_and(|w| super::flow::writes_a_value(ad, w)) {
            continue;
        }
        let lands = written.map_or(comment.end, |w| w.end);
        super::flow::claim(st, name, claim, Span { start, end: token.end }, token, lands);
    }
}

/// A member a comment declares, in the class body it is one of.
pub(super) struct Documented {
    member: DocMember,
    scope: ScopeId,
    class: String,
    name: Span,
    at: Span,
}

/// The members the documentation of the class at event `def`, whose body is
/// `body`, declares on it.
pub(super) fn declare_members(st: &mut ExtractState, def: usize, body: ScopeId) {
    let Some((comment, doc)) = documentation(st, def) else { return };
    let Some(class) = st.minted[def].def_name.and_then(|n| st.minted[n].class.as_deref()).map(str::to_string) else { return };
    #[cfg(any(test, feature = "php"))]
    {
        state_above(st, &class, comment, &doc);
        if !doc.templates.is_empty() {
            st.generic.insert(body, class.clone());
            let at = st.adorned.start_byte(&st.adorned.events()[def]);
            st.out.template_params.extend(doc.templates.iter().map(|t| (class.clone(), t.clone(), at)));
        }
    }
    let mut members: Vec<&DocMember> = doc.members.iter().collect();
    members.sort_by_key(|m| m.at.start);
    let mut places = Places::of(comment);
    for m in members {
        let start = places.point(m.at.start);
        let name = Span { start: places.point(m.name.start), end: places.point(m.name.end) };
        let at = Span { start, end: places.point(m.at.end) };
        st.documented.push(Documented { member: m.clone(), scope: body, class: class.clone(), name, at });
    }
}

/// Declare what comments declare, once every written member is in: one the
/// class writes itself is the one that runs.
pub(super) fn finish(st: &mut ExtractState) {
    use crate::model::file_analysis::{ParamArity, ParamPass, SymKind, SymbolFlags};
    #[cfg(any(test, feature = "php"))]
    see_above(st);
    let documented = std::mem::take(&mut st.documented);
    if documented.is_empty() {
        return;
    }
    let mut written: std::collections::HashSet<(ScopeId, SymKind, String)> =
        st.out.symbols.iter().map(|s| (s.scope, s.kind.sym_kind(), s.name.clone())).collect();
    for Documented { member, scope, class, name: token, at } in documented {
        let (name, kind) = match member.params {
            Some(_) => (member.written.clone(), DefCap::Method),
            None => ((st.pack.shape_name)(&member.written), DefCap::Field),
        };
        if !written.insert((scope, kind.sym_kind(), name.clone())) {
            continue;
        }
        let ty = member.ty.map(|ty| Written::of(ty, || Some(class.clone())));
        let mut flags = SymbolFlags::default();
        flags.set(SymbolFlags::STATIC, member.is_static);
        flags.set(SymbolFlags::DECLARED_RETURN, ty.is_some() && kind == DefCap::Method);
        let arity = member.params.as_ref().map(|params| {
            let counted = || params.iter().filter(|p| !matches!(p.pass, ParamPass::Rest));
            ParamArity {
                total: counted().count(),
                required: counted().filter(|p| p.default.is_none()).count(),
                variadic: counted().count() < params.len(),
            }
        });
        let row = st.out.symbols.len();
        match (kind, ty) {
            (DefCap::Method, Some(says)) => st.returns.push((row, Declared { says: Some(says), ..Declared::default() }, token.start)),
            (_, Some(says)) => super::flow::declare_member(st, &name, scope, token, says),
            _ => {}
        }
        st.out.symbols.push(SkelSymbol {
            kind,
            spelled: (kind == DefCap::Field).then(|| member.spelled_as.clone()),
            name,
            start: at.start,
            end: at.end,
            name_start: token.start,
            name_end: token.end,
            package: Some(class),
            scope,
            doc: member.text,
            pair: None,
            return_type: None,
            deref_stack: Vec::new(),
            attributes: Vec::new(),
            arity,
            params: member.params.map(|ps| {
                ps.into_iter().map(|info| SkelParam { binds: (st.pack.shape_name)(&info.name), info, default: None }).collect()
            }),
            owner_stated: true,
            flags,
            member_space: None,
            gives_name_to: None,
            never_returns: false,
            body: None,
            inner: None,
            enum_of: None,
        });
    }
}

/// The comment that documents the def at event `def`, and what it says.
fn documentation<'p, 't>(st: &ExtractState<'p, 't>, def: usize) -> Option<(&'p Event<'t>, Rc<Doc>)> {
    let ad = st.adorned;
    let name = st.minted[def].def_name?;
    let of = ad.on(&ad.events()[name]).find(|t| t.cap == Capture::DocOf)?;
    Some((ad.in_match(of.match_id, Capture::Doc)?, st.minted[name].doc.clone()?))
}

/// The parameters the documentation of the callable at event `def` names,
/// each a reference to the one its scope `body` declares.
pub(super) fn name_parameters(st: &mut ExtractState, def: usize, body: ScopeId) {
    let Some((comment, doc)) = documentation(st, def) else { return };
    let mut places = Places::of(comment);
    for name in &doc.mentioned {
        let token = Span { start: places.point(name.start), end: places.point(name.end) };
        let name = (st.pack.shape_name)(&comment.text[name.clone()]);
        st.out.unordered_refs.push((name, body, token));
    }
}

/// A reference to `name` at `token`, `spelled` where it is qualified, and
/// its row.
pub(super) fn refer(st: &mut ExtractState, kind: RefCap, name: &str, token: Span, spelled: Option<Span>) -> usize {
    st.out.refs.push(SkelRef {
        kind,
        name: (st.pack.shape_name)(name),
        start: token.start,
        end: token.end,
        scope: st.cur_scope,
        receiver: None,
        member_op: None,
        arg_count: None,
        constructs: false,
        spaces: None,
        qualifier: None,
        spelled,
        access: crate::model::file_analysis::AccessKind::Read,
        arg_keys: Vec::new(),
    });
    st.out.refs.len() - 1
}

/// Where the bytes of a comment or a literal stand in the file, asked in the order they
/// come: one pass over it however many names it holds.
pub(super) struct Places<'e, 's> {
    comment: &'e Event<'s>,
    byte: usize,
    at: Point,
}

impl<'e, 's> Places<'e, 's> {
    pub(super) fn of(comment: &'e Event<'s>) -> Self {
        Places { comment, byte: 0, at: comment.start }
    }

    pub(super) fn point(&mut self, byte: usize) -> Point {
        let passed = &self.comment.text[self.byte..byte];
        self.at = match passed.rfind('\n') {
            Some(line) => Point { row: self.at.row + passed.matches('\n').count(), column: passed.len() - line - 1 },
            None => Point { row: self.at.row, column: self.at.column + passed.len() },
        };
        self.byte = byte;
        self.at
    }
}
