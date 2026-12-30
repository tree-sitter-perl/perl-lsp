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
        refer(st, written, Span { start: token, end }, spelled);
    }
    claims(st, e, &doc);
    st.minted[ix].doc = Some(Rc::new(doc));
}

/// What a comment over a statement says variables hold. One the statement
/// writes is typed as the write stores it (`flow::claimed`); any other is
/// written, where the comment ends, what it held, read as the comment says.
fn claims(st: &mut ExtractState, comment: &Event, doc: &Doc) {
    let ad = st.adorned;
    let in_matches = |cap: Capture| ad.on(comment).filter_map(move |c| ad.in_match(c.match_id, cap));
    if in_matches(Capture::DocOf).next().is_some() {
        return;
    }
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

/// The parameters the documentation of the callable at event `def` names,
/// each a reference to the one its scope `body` declares.
pub(super) fn name_parameters(st: &mut ExtractState, def: usize, body: ScopeId) {
    let ad = st.adorned;
    let Some(name) = st.minted[def].def_name else { return };
    let Some(comment) = ad.on(&ad.events()[name]).find(|t| t.cap == Capture::DocOf).and_then(|of| ad.in_match(of.match_id, Capture::Doc)) else {
        return;
    };
    let Some(doc) = st.minted[name].doc.clone() else { return };
    let mut places = Places::of(comment);
    for name in &doc.mentioned {
        let token = Span { start: places.point(name.start), end: places.point(name.end) };
        let name = (st.pack.shape_name)(&comment.text[name.clone()]);
        st.out.unordered_refs.push((name, body, token));
    }
}

/// A reference to the class `name` at `token`, `spelled` where it is
/// qualified.
fn refer(st: &mut ExtractState, name: &str, token: Span, spelled: Option<Span>) {
    st.out.refs.push(SkelRef {
        kind: RefCap::Type,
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
}

/// Where the bytes of a comment stand in the file, asked in the order they
/// come: one pass over it however many names it holds.
struct Places<'e, 's> {
    comment: &'e Event<'s>,
    byte: usize,
    at: Point,
}

impl<'e, 's> Places<'e, 's> {
    fn of(comment: &'e Event<'s>) -> Self {
        Places { comment, byte: 0, at: comment.start }
    }

    fn point(&mut self, byte: usize) -> Point {
        let passed = &self.comment.text[self.byte..byte];
        self.at = match passed.rfind('\n') {
            Some(line) => Point { row: self.at.row + passed.matches('\n').count(), column: passed.len() - line - 1 },
            None => Point { row: self.at.row, column: self.at.column + passed.len() },
        };
        self.byte = byte;
        self.at
    }
}
