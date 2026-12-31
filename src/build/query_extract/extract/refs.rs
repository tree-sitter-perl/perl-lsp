//! `@ref.*`: a name used where it is not declared — calls, member
//! accesses, type positions, labels.

use super::*;

/// A reference its match names by `@ref.spelled`, placed at the token the
/// `spelled` walk reaches from the node the document tagged. The scopes the
/// walk passed are its qualifier, minted here, where the levels are in hand.
pub(super) fn flatten_spelled<'t>(
    node: tree_sitter::Node<'t>,
    cap: Capture,
    links: &super::links::Links<'t>,
    pack: &LangPack,
    source: &'t [u8],
    match_id: usize,
) -> Flattened<'t> {
    let Some((leaf, scopes)) = links.spelled_leaf(node, source) else {
        return Event::at(node, cap, node.utf8_text(source).unwrap_or(""), match_id);
    };
    let event = Event::at(leaf, cap, leaf.utf8_text(source).unwrap_or(""), match_id);
    match scopes {
        Some(scopes) => {
            let qualifier = scopes.join(pack.names.sep().unwrap_or_default());
            with(event, Payload::Qualifier((pack.shape_name)(&qualifier)))
        }
        None => event,
    }
}

/// The name a string literal spells, which is asked for. A name in a string
/// is whole: no `use` row and no namespace has a say in it. One that spells
/// no name (`Dog::bark`) refers to nothing here.
fn asked(st: &mut ExtractState, literal: &Event, table: crate::model::file_analysis::NameTable) {
    let (pack, Some(text)) = (st.pack, (st.pack.literal_text)(&literal.text)) else { return };
    let Some(sep) = pack.names.use_map_sep() else { return };
    let name = text.trim_start_matches(sep);
    if !name.split(sep).all(|part| !part.is_empty() && part.chars().all(|c| c.is_alphanumeric() || c == '_')) {
        return;
    }
    let (namespace, leaf) = crate::model::conventions::split_qualified(name, &pack.names);
    let mut places = super::docs::Places::of(literal);
    let end = literal.text.len() - 1;
    let (start, token, end) = (places.point(1), places.point(end - leaf.len()), places.point(end));
    let spelled = namespace.map(|_| Span { start, end });
    let kind = match table {
        crate::model::file_analysis::NameTable::Class => RefCap::Type,
        crate::model::file_analysis::NameTable::Function => RefCap::Import,
        crate::model::file_analysis::NameTable::Constant => RefCap::Constant,
    };
    let row = super::docs::refer(st, kind, &format!("{sep}{name}"), Span { start: token, end }, spelled);
    st.out.refs[row].access = crate::model::file_analysis::AccessKind::Test;
}

/// The method a string literal names of the match's receiver, asked for.
fn asked_method(st: &mut ExtractState, literal: &Event) {
    let Some(name) = (st.pack.literal_text)(&literal.text) else { return };
    let Some(recv) = st.adorned.in_match(literal.match_id, Capture::Member(MemberCap::Recv)) else { return };
    let receiver = receiver_at(st, recv);
    let mut places = super::docs::Places::of(literal);
    let token = Span { start: places.point(1), end: places.point(literal.text.len() - 1) };
    let row = super::docs::refer(st, RefCap::MemberCall, &name, token, None);
    st.out.refs[row].receiver = receiver;
    st.out.refs[row].access = crate::model::file_analysis::AccessKind::Test;
}

/// What the `@member.recv` token `recv` says the receiver is.
fn receiver_at(st: &mut ExtractState, recv: &Event) -> Option<SkelReceiver> {
    let ad = st.adorned;
    match recv.payload.as_deref() {
        Some(Payload::Recv(i)) => Some(ad.receiver(recv, i.clone(), expr_on(ad, &mut st.minted, &mut st.out, recv))),
        _ => None,
    }
}

pub(super) fn handle(st: &mut ExtractState, ix: usize, e: &Event) {
    match e.cap {
        Capture::Asked(table) => return asked(st, e, table),
        Capture::AskedMethod => return asked_method(st, e),
        _ => {}
    }
    let Capture::Ref(ref_kind) = e.cap else { return };
    let pack = st.pack;
    if ref_kind == RefCap::Label {
        st.out.unordered_refs.push(((pack.shape_name)(&e.text), st.cur_scope, e.span()));
        return;
    }
    // A "reference" on a def's own name token is the declaration, not
    // a use. Only the name: a def node's last token is often a use
    // (python's `def f(o): return o.count` ends at `count`). `ref.type`
    // is exempt: one on the very token a kept def is named by is dropped
    // once the defs are settled (`drop_declarations`).
    if ref_kind != RefCap::Type && st.minted[ix].declares {
        return;
    }
    let ad = st.adorned;
    let recv = ad.in_match(e.match_id, Capture::Member(MemberCap::Recv));
    let receiver = recv.and_then(|r| receiver_at(st, r));
    // op-DX applies only to a written-name receiver (its deref_stack
    // resolves by name); a wrapper/chain doesn't.
    let simple = matches!(&receiver, Some(r) if matches!(r.invocant, crate::model::conventions::Invocant::Name(_)));
    let member_op = simple.then(|| super::members::op_of(ad, e.match_id)).flatten();
    let arg_count = super::members::places_filled(ad, e.match_id);
    let qualifier = match e.payload.as_deref() {
        Some(Payload::Qualifier(q)) => Some(q.clone()),
        _ => None,
    };
    let spelled = ad.in_match(e.match_id, Capture::RefSpelled);
    st.minted[ix].ref_row = Some(st.out.refs.len());
    st.out.refs.push(SkelRef {
        kind: ref_kind,
        // `@ref.spelled`: the name as the match spells it, where that is
        // not the reference token's own text.
        name: (pack.shape_name)(spelled.map_or(&e.text, |s| &s.text)),
        start: e.start,
        end: e.end,
        scope: st.cur_scope,
        receiver,
        member_op,
        arg_count,
        constructs: false,
        spaces: space_ask(ad.on(e)),
        qualifier,
        spelled: spelled.map(Event::span),
        access: crate::model::file_analysis::AccessKind::Read,
        arg_keys: super::members::call_labels(ad, e.match_id),
    });
}

/// A `@ref.type` on a def's own name token (a class, enum or typedef
/// declaring itself) is the declaration, not a use: the symbol stays the
/// token's only claimant.
pub(super) fn drop_declarations(st: &mut ExtractState) {
    for ix in 0..st.minted.len() {
        if let (Some(_), Some(name)) = (st.minted[ix].def_row, st.minted[ix].def_name) {
            st.minted[name].names_symbol = true;
        }
    }
    let ad = st.adorned;
    // A name asked for where it is a token has its reference already.
    for e in ad.events().iter().filter(|e| matches!(e.cap, Capture::Asked(_))) {
        for row in ad.on_ixs(e).filter_map(|on| st.minted[on].ref_row) {
            st.out.refs[row].access = crate::model::file_analysis::AccessKind::Test;
        }
    }
    let mut keep = vec![true; st.out.refs.len()];
    for (ix, e) in ad.events().iter().enumerate() {
        let Some(row) = st.minted[ix].ref_row else { continue };
        if st.out.refs[row].kind == RefCap::Type && ad.on_ixs(e).any(|on| st.minted[on].names_symbol) {
            keep[row] = false;
        }
    }
    let mut it = keep.iter();
    st.out.refs.retain(|_| *it.next().unwrap());
}

/// The namespaces the `@space.*` captures on a member token state.
pub(super) fn space_ask<'a, 's: 'a>(on: impl Iterator<Item = &'a Event<'s>>) -> Option<crate::model::file_analysis::SpaceAsk> {
    use crate::model::file_analysis::SpaceAsk;
    on.fold(None, |acc: Option<SpaceAsk>, t| match t.cap {
        Capture::Space { id, mark } => {
            let a = acc.unwrap_or_default();
            Some(SpaceAsk {
                search: a.search.with(id),
                illegal: if mark == Some(SpaceMark::Illegal) { a.illegal.with(id) } else { a.illegal },
            })
        }
        _ => acc,
    })
}
