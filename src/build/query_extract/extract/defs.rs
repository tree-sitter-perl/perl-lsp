//! `@def.*` and the captures that decorate a def (its qualifier, return
//! type, attributes, template params), plus type aliases: the symbol rows.

use super::*;
use std::collections::HashMap;

/// The class whose `@def.class.name` this match captured, as its def
/// minted it: a pattern that names the class again (its `@context.class`,
/// a `@parent` match) reads it rather than minting it a second time.
pub(super) fn class_of_match<'s>(st: &'s ExtractState, match_id: usize) -> Option<&'s str> {
    let class = |part| st.adorned.in_match(match_id, Capture::Def { kind: DefCap::Class, part });
    let name = class(DefPart::Name).or_else(|| class(DefPart::Anchor))?;
    st.class_on(name)
}

/// The name a match's anchored def (`@def.<kind>.anchor`) is given — the
/// pack's `default_name` at the anchor token — which its context names.
pub(super) fn anchored_name(st: &ExtractState, match_id: usize) -> Option<String> {
    st.adorned.of_match(match_id).find_map(|t| match t.cap {
        Capture::Def { kind, part: DefPart::Anchor } => anchor_name(st.pack, kind, t),
        _ => None,
    })
}

/// The name an anchor gives its def: the one its pattern sets, else the
/// pack's default at the anchor token.
fn anchor_name(pack: &LangPack, kind: DefCap, anchor: &Event) -> Option<String> {
    match anchor.payload.as_deref() {
        Some(Payload::Named(n)) => Some(n.clone()),
        _ => (pack.default_name)(kind, anchor.start),
    }
}

/// `@ool.def`: a function definition whose declared name may be qualified
/// (`Ret Class::method(...) {}`). When it is, synthesize the `def.method` /
/// `def.method.name` / `qualifier` events the per-shape patterns emit for the
/// shapes they own; an unqualified one yields nothing here, because its own
/// pattern owns it. The links reach any declarator depth and any number of
/// qualifiers.
pub(super) fn flatten_ool_def<'t>(
    node: tree_sitter::Node<'t>,
    links: &super::links::Links<'t>,
    source: &'t [u8],
    match_id: usize,
    events: &mut Vec<Flattened<'t>>,
) {
    let Some((owner, leaf)) = links.qualified_def(node, source) else {
        return;
    };
    let leaf_text = leaf.utf8_text(source).unwrap_or("");
    // the def symbol spans the whole function_definition; name +
    // owner come from the qualified declarator's leaf + scope.
    let method = |part| Capture::Def { kind: DefCap::Method, part };
    events.push(Event::at(node, method(DefPart::Node), leaf_text, match_id));
    events.push(Event::at(leaf, method(DefPart::Name), leaf_text, match_id));
    events.push(Event::at(node, Capture::Qualifier, owner, match_id));
}

/// `@nested.target`: a pointer/reference declarator CHAIN of any depth.
/// Peel it (where the node is live) to the leaf identifier + the deref
/// stack, then emit the leaf as if the query had captured it directly —
/// downstream join/symbol/witness paths are unchanged, and arbitrary
/// nesting works without enumerating it.
pub(super) fn flatten_nested<'t>(
    node: tree_sitter::Node<'t>,
    links: &super::links::Links<'t>,
    source: &'t [u8],
    match_id: usize,
    events: &mut Vec<Flattened<'t>>,
) {
    if let Some(super::links::Peeled { leaf, stack, def }) = links.peel_declarator(node, source) {
        let ltext = leaf.utf8_text(source).unwrap_or("");
        events.push(Event::at(leaf, Capture::Flow(FlowCap::Target), ltext, match_id));
        let def = Capture::Def { kind: def, part: DefPart::Node };
        events.push(with(Event::at(leaf, def, ltext, match_id), Payload::Deref(stack)));
    }
}

/// The scopes a `@flow.target` at `e` binds in. A target that is the name
/// token defs in its match declare binds where each of them binds (php's
/// promoted parameter is a property and a local on one token); any other
/// binds in the innermost scope, or the def scope of the header it is
/// written in (an annotated parameter).
pub(super) fn binding_scopes(st: &ExtractState, e: &Event) -> Vec<ScopeId> {
    let mut scopes: Vec<ScopeId> = st
        .adorned
        .on(e)
        .filter(|t| t.match_id == e.match_id)
        .filter_map(|t| match t.cap {
            Capture::Def { kind, part: DefPart::Name } => Some(st.def_scope(kind)),
            _ => None,
        })
        .collect();
    scopes.dedup();
    if scopes.is_empty() {
        scopes.push(st.bind_scope());
    }
    scopes
}

pub(super) fn handle(st: &mut ExtractState, ix: usize, e: &Event) {
    let Capture::Def { kind, part: DefPart::Node } = e.cap else { return };
    let pack = st.pack;
    let ad = st.adorned;
    let mine = |cap: Capture| ad.in_match(e.match_id, cap);
    // The receiver is the object a method runs on, never an argument a
    // call passes by name.
    if kind == DefCap::Input {
        let token = mine(Capture::Def { kind, part: DefPart::Name }).unwrap_or(e);
        if ad.on(token).any(|t| t.cap == Capture::Receiver) {
            return;
        }
    }
    // The name token; for a def named from its anchor, the language's
    // default name at the anchor token; for a nameless def the language's
    // default name (a zero-width token) or the def's own text.
    let name_ix = ad.in_match_ix(e.match_id, Capture::Def { kind, part: DefPart::Name });
    let anchor = ad.in_match_ix(e.match_id, Capture::Def { kind, part: DefPart::Anchor }).and_then(|a| {
        let named = anchor_name(pack, kind, &ad.events()[a])?;
        Some((named, a))
    });
    // A name the pattern sets is the def's own: `A.__init__` names it.
    let set_name = |a: usize| matches!(ad.events()[a].payload.as_deref(), Some(Payload::Named(_)));
    let (name, name_ix, defaulted) = match (name_ix, anchor, (pack.default_name)(kind, e.start)) {
        (Some(n), ..) => (ad.events()[n].text.to_string(), Some(n), false),
        (None, Some((named, a)), _) => (named, Some(a), !set_name(a)),
        (None, None, Some(default)) => (default, None, true),
        (None, None, None) => (e.text.to_string(), Some(ix), false),
    };
    let name_tok = name_ix.map(|n| &ad.events()[n]);
    let (name_start, name_end) = name_tok.map_or((e.start, e.start), |n| (n.start, n.end));
    // A slot written through a receiver is a candidate: its owner is the
    // receiver's type, which the assembled analysis answers
    // (`skeleton::declare_slots`), and which decides whether the write
    // declares. Its name token stays the member reference it is.
    let through = mine(Capture::Def { kind, part: DefPart::Receiver }).map(|r| r.text.to_string());
    if let (None, Some(n)) = (&through, name_ix) {
        let variable = kind.sym_kind() == crate::model::file_analysis::SymKind::Variable;
        for i in ad.within(&ad.events()[n]) {
            st.minted[i].declares = true;
            st.minted[i].names_variable |= variable;
        }
    }
    let qualifier = mine(Capture::Qualifier);
    let scope = st.def_scope(kind);
    // The owner the syntax states: an out-of-line def's qualifier names its
    // owning class, overriding the enclosing-namespace context; a def in a
    // class's own scope is that class's, by the identity the member
    // declarations in it are minted under (`flow::finish`).
    let stated = qualifier.map(|q| q.text.to_string()).or_else(|| st.scopes.class_of(scope).map(str::to_string));
    let (pkg, owner_stated) = match (&through, stated) {
        (Some(_), _) => (None, false),
        (None, Some(owner)) => (Some(owner), true),
        (None, None) if mine(Capture::DefGlobal).is_some() => (None, false),
        (None, None) => (st.package.clone(), false),
    };
    let shaped = (pack.shape_name)(&name);
    // Under a use-map a class is filed under its identity, and its package
    // is the home that identity joins (`scopes::home_of`).
    let (shaped, pkg) = match (kind, pack.names.use_map_sep()) {
        (DefCap::Class, Some(sep)) => {
            let home = super::scopes::home_of(st, st.cur_scope, e.start).map(str::to_string);
            (crate::model::conventions::join_qualified(home.as_deref().unwrap_or(""), &shaped, sep), home)
        }
        _ => (shaped, pkg),
    };
    if kind == DefCap::Class {
        st.minted[name_ix.unwrap_or(ix)].class = Some(shaped.as_str().into());
    }
    // A class-spec def carries its primary's name — the
    // (spec, primary) family edge `Specializes` derives from.
    if let Some(primary) = mine(Capture::SpecPrimary) {
        st.out.specializations.push((shaped.clone(), (pack.shape_name)(&primary.text)));
    }
    // A written return resolves like a parameter's type once the walk is
    // done (`resolve_returns`): a spelling at its site, a relative mark
    // through the class body the def is written in, which only the walk
    // knows; outside every class body the mark names none.
    let return_type = match mine(Capture::RetType) {
        Some(t) if is_relative(ad, t) => {
            st.minted[ix].return_home = super::scopes::enclosing_class(st).map(str::to_string);
            None
        }
        Some(t) => (pack.annot_type)(&t.text).map(StatedReturn::Type),
        None => None,
    };
    // Flags another pattern states about the def's name token
    // (`@mark.<flag>`, `@ns.inline`).
    let on_name: Vec<&Event> = name_tok.map(|n| ad.on(n).collect()).unwrap_or_default();
    let flags = on_name.iter().fold(crate::model::file_analysis::SymbolFlags::default(), |f, t| match t.cap {
        Capture::Mark(m) => f | m.flag(),
        _ => f,
    });
    // A written return type: a hint would echo it.
    let flags = match mine(Capture::RetType) {
        Some(_) => flags | crate::model::file_analysis::SymbolFlags::DECLARED_RETURN,
        None => flags,
    };
    let named_by_language = name_tok.is_some_and(|n| n.cap == Capture::Def { kind, part: DefPart::Anchor }) && !defaulted;
    let flags = match named_by_language {
        true => flags | crate::model::file_analysis::SymbolFlags::NAMED_BY_LANGUAGE,
        false => flags,
    };
    let symbol = SkelSymbol {
        name: shaped,
        kind,
        start: e.start,
        end: e.end,
        name_start,
        name_end,
        package: pkg,
        scope,
        spelled: mine(Capture::Def { kind, part: DefPart::Spelled }).map(|t| t.text.to_string()),
        doc: on_name
            .iter()
            .filter(|t| t.cap == Capture::DocOf)
            .find_map(|t| ad.in_match(t.match_id, Capture::Doc))
            .and_then(|d| (pack.doc_text)(&d.text)),
        pair: mine(Capture::DefPair).map(|_| name_tok.map_or(e.site, |n| n.site).index()),
        return_type,
        deref_stack: ad
            .of_match(e.match_id)
            .find_map(|t| match t.payload.as_deref() {
                Some(Payload::Deref(stack)) => Some(stack.clone()),
                _ => None,
            })
            .unwrap_or_default(),
        attributes: {
            let mut a: Vec<String> =
                ad.of_match(e.match_id).filter(|t| t.cap == Capture::SymAttr).map(|t| t.text.to_string()).collect();
            // a default-named symbol is structure, not an
            // addressable name — completion skips it.
            if defaulted {
                a.push("anonymous".to_string());
            }
            // An inline namespace's members lift into the enclosing one
            // in qualified completion.
            if kind == DefCap::Package && on_name.iter().any(|t| t.cap == Capture::NsInline) {
                a.push("inline".to_string());
            }
            a
        },
        // Filled by span association in `into_file_analysis` — the
        // `@arity.sig` match fires separately from this def name.
        arity: None,
        params: None,
        owner_stated,
        flags,
        member_space: on_name.iter().find_map(|t| match t.cap {
            Capture::Space { id, .. } => Some(id),
            _ => None,
        }),
        never_returns: on_name.iter().any(|t| t.cap == Capture::EndsNever),
        gives_name_to: mine(Capture::Def { kind, part: DefPart::Of }).map(|of| {
            let on = mine(Capture::Def { kind, part: DefPart::OfClass }).map(|c| (c.text.to_string(), c.start));
            (of.text.to_string(), on)
        }),
        body: None,
        inner: None,
        enum_of: None,
    };
    match through {
        Some(receiver) => st.out.slot_writes.push(SlotWrite { symbol, receiver }),
        None => {
            st.minted[ix].def_row = Some(st.out.symbols.len());
            st.minted[ix].def_name = name_ix;
            st.out.symbols.push(symbol);
        }
    }
}

/// Resolve each written return to the identities it names at its site, the
/// way a parameter's declared type is.
pub(super) fn resolve_returns(st: &mut ExtractState) {
    let ad = st.adorned;
    for (ix, e) in ad.events().iter().enumerate() {
        let Some(i) = st.minted[ix].def_row else { continue };
        let Some(written) = ad.in_match(e.match_id, Capture::RetType) else { continue };
        let t = match is_relative(ad, written) {
            true => {
                let class = st.minted[ix].return_home.take();
                class.and_then(|c| relative_type(&st.out, st.pack, ad, written, &c))
            }
            false => {
                let stated = st.out.symbols[i].return_type.take();
                stated.map(|r| r.map_stated(|t| written_type_at(&st.out, &st.pack.names, t, written.start)))
            }
        };
        st.out.symbols[i].return_type = match takes_null(ad, written) {
            true => t.map(StatedReturn::or_null),
            false => t,
        };
    }
}

/// Whether null is a value of the written type `t`: a `@type.nullable`
/// another pattern states on its node.
pub(super) fn takes_null(ad: &Adorned, t: &Event) -> bool {
    ad.on(t).any(|x| x.cap == Capture::TypeNullable)
}

/// The class the written type `t` names by where it is written: a
/// `@type.<relative>` another pattern states on its node.
pub(super) fn names_relative(ad: &Adorned, t: &Event) -> Option<RelativeClass> {
    ad.on(t).find_map(|x| match x.cap {
        Capture::TypeRelative(rel) => Some(rel),
        _ => None,
    })
}

/// The arms of the written union `t`, where one of them names a class by
/// where it is written: such a type is read arm by arm, any other whole.
fn relative_arms<'a>(ad: &'a Adorned, t: &Event) -> Vec<&'a Event<'a>> {
    let unions = ad.on(t).filter(|x| x.cap == Capture::TypeArms);
    let arms: Vec<&Event> = unions.filter_map(|x| ad.in_match(x.match_id, Capture::TypeArm)).collect();
    match arms.iter().any(|a| names_relative(ad, a).is_some()) {
        true => arms,
        false => Vec::new(),
    }
}

/// Whether the written type `t` names a class by where it is written, whole
/// or in an arm.
pub(super) fn is_relative(ad: &Adorned, t: &Event) -> bool {
    names_relative(ad, t).is_some() || !relative_arms(ad, t).is_empty()
}

/// What such a type says, written in the body of `home`.
pub(super) fn relative_type(out: &SkeletonAnalysis, pack: &LangPack, ad: &Adorned, t: &Event, home: &str) -> Option<StatedReturn> {
    let named = |rel: RelativeClass| out.relative_class(rel, home).map(|c| rel.returns(c));
    if let Some(rel) = names_relative(ad, t) {
        return named(rel);
    }
    let arm = |a: &&Event| match names_relative(ad, a) {
        Some(rel) => named(rel),
        None => (pack.annot_type)(&a.text).map(|t| StatedReturn::Type(written_type_at(out, &pack.names, t, a.start))),
    };
    StatedReturn::any_of(relative_arms(ad, t).iter().map(arm).collect(), &pack.lattice)
}

/// Variables declared by being written (`@def.assigned`). In source order,
/// a write declares its name only when no declaration the write reaches
/// (`write_lookup_chain`) is in force there — a parameter, an earlier
/// write, the variable around a closure that captures it. The declaration
/// is filed where the write chain ends: the write's callable (or, outside
/// any callable, the file), or past it through a capture by reference
/// (`use (&$x)` declares in the function around the closure, `global` in
/// the file), so every use in the body reaches it whatever the order.
/// Every other write is a `var_writes` row of the declaration it reaches.
pub(super) fn unify_assigned(st: &mut ExtractState) {
    use crate::model::file_analysis::{write_lookup_chain, ScopeId, SymKind};
    if !st.out.symbols.iter().any(|s| s.kind == DefCap::Assigned) {
        return;
    }
    // Every assigned def still here writes its name token, as the
    // declaration or as a write of one: a read on that token is the write.
    for ix in 0..st.minted.len() {
        if let (Some(row), Some(name)) = (st.minted[ix].def_row, st.minted[ix].def_name) {
            if st.out.symbols[row].kind == DefCap::Assigned {
                st.minted[name].assigned = true;
            }
        }
    }
    let mut name_of: Vec<Option<usize>> = vec![None; st.out.symbols.len()];
    for m in &st.minted {
        if let (Some(row), Some(name)) = (m.def_row, m.def_name) {
            name_of[row] = Some(name);
        }
    }
    let out = &mut st.out;
    // Every other Variable def declares where it is written, from its token
    // on. A free constant is no variable: `$X` is another name than `X`.
    // Only whether one is in force is asked, so a scope keeps where its
    // first one is, the top for a variable a write declares.
    let mut in_force_from: HashMap<String, HashMap<ScopeId, tree_sitter::Point>> = HashMap::new();
    let variable = |s: &&SkelSymbol| {
        s.kind != DefCap::Assigned
            && s.kind.sym_kind() == SymKind::Variable
            && !s.flags.contains(crate::model::file_analysis::SymbolFlags::CONSTANT)
    };
    for s in out.symbols.iter().filter(variable) {
        let from = in_force_from.entry(s.name.clone()).or_default().entry(s.scope).or_insert(s.name_start);
        *from = s.name_start.min(*from);
    }
    let mut order: Vec<usize> = (0..out.symbols.len()).filter(|&i| out.symbols[i].kind == DefCap::Assigned).collect();
    order.sort_by_key(|&i| out.symbols[i].name_start);
    let mut keep = vec![true; out.symbols.len()];
    for i in order {
        let s = &out.symbols[i];
        let chain = write_lookup_chain(&out.scopes, s.scope, &s.name);
        // The binders' per-scope rule (`variable_use`), along the write chain.
        let seen = in_force_from
            .get(&s.name)
            .is_some_and(|from| chain.scopes().any(|sc| from.get(&sc).is_some_and(|from| *from <= s.name_start)));
        if seen {
            keep[i] = false;
            out.var_writes.push((s.name.clone(), s.scope, Span { start: s.name_start, end: s.name_end }));
            if let Some(name) = name_of[i] {
                st.minted[name].reassigns = true;
            }
        } else {
            let home = chain.scopes().last().unwrap_or(s.scope);
            in_force_from.entry(s.name.clone()).or_default().insert(home, tree_sitter::Point::default());
            out.symbols[i].scope = home;
        }
    }
    st.retain_symbols(&keep);
}

/// Template params joined to their owner class — the owner shaped like a
/// def name (a partial spec's spelling canonicalizes) so the key matches
/// the Class symbol's identity. Source order = the `ParamOf` index axis.
pub(super) fn join_template_params(st: &mut ExtractState) {
    let ad = st.adorned;
    let mut rows: Vec<(String, String, usize)> = ad
        .events()
        .iter()
        .filter(|e| e.cap == Capture::Tmpl(TmplCap::Param))
        .filter_map(|p| {
            let owner = ad.in_match(p.match_id, Capture::Tmpl(TmplCap::Owner))?;
            Some(((st.pack.shape_name)(&owner.text), p.text.to_string(), ad.start_byte(p)))
        })
        .collect();
    rows.sort_by_key(|&(_, _, pos)| pos);
    rows.dedup();
    st.out.template_params = rows;
}

/// Def dedup: `f <- function` matches both the sub and the generic var
/// pattern (keep the more specific kind per name site), and a
/// trailing-return function matches both its leading-`auto` pattern and the
/// trailing sibling (keep the rettype-bearing copy).
pub(super) fn dedup(st: &mut ExtractState) {
    let ad = st.adorned;
    let symbols = &st.out.symbols;
    // Each row with the node its def is named at (a nameless def's own
    // node), so the rows of one name token are one run, in row order.
    // A def its pattern names (python's generated `__init__`, at the class
    // name that writes it) is a declaration of its own, never another
    // match's copy of the token's def.
    let mut named_at: Vec<(crate::cst::NodeId, usize)> = (0..st.minted.len())
        .filter_map(|ix| {
            let row = st.minted[ix].def_row?;
            let name = &ad.events()[st.minted[ix].def_name.unwrap_or(ix)];
            if matches!(name.payload.as_deref(), Some(Payload::Named(_))) {
                return None;
            }
            Some((name.site, row))
        })
        .collect();
    named_at.sort_by_key(|&(site, row)| (site.index(), row));
    let mut keep = vec![true; symbols.len()];
    for run in named_at.chunk_by(|a, b| a.0 == b.0) {
        // The defs a pair declares at one token are both kept, and stand in
        // for any other match's def of the same model kind there.
        let paired = |kind: DefCap| {
            run.iter().any(|&(_, j)| symbols[j].pair.is_some() && symbols[j].kind.sym_kind() == kind.sym_kind())
        };
        // The row kept so far for each paired kind, and for the unpaired.
        let mut best: Vec<(Option<DefCap>, usize)> = Vec::new();
        for &(_, i) in run {
            let sym = &symbols[i];
            if sym.pair.is_none() && paired(sym.kind) {
                keep[i] = false;
                continue;
            }
            let key = sym.pair.map(|_| sym.kind);
            match best.iter_mut().find(|(k, _)| *k == key) {
                None => best.push((key, i)),
                Some((_, j)) => {
                    let (gen_i, gen_j) = (sym.kind.is_general(), symbols[*j].kind.is_general());
                    let upgrade_ret =
                        sym.kind == symbols[*j].kind && sym.return_type.is_some() && symbols[*j].return_type.is_none();
                    if (gen_j && !gen_i) || upgrade_ret {
                        keep[*j] = false;
                        *j = i;
                    } else {
                        keep[i] = false;
                    }
                }
            }
        }
    }
    st.retain_symbols(&keep);
}

/// typedef / using aliases, then object-like `#define X body` aliases →
/// `TypeName` witnesses (the alias graph).
///
/// `typedef unsigned short U16` / `using U16 = unsigned short` push
/// `TypeName("U16") → <underlying>`: a primitive stays a
/// leaf; a class-shaped underlying edges to `TypeName(that)` so
/// an alias chain (`typedef V16 W16`) chases; an unrecognized leaf spelling
/// (`unsigned short` — has a space) is `ClassName(text)` so hover shows the
/// raw spelling. Struct/union/enum tag typedefs (`typedef struct op OP`)
/// don't reach here — the skeleton's @parent edge already aliases them.
///
/// A `#define` alias joins the same graph, so a field/var typed
/// `PERL_BITFIELD16` (defined cross-file in another header via a
/// config-guarded `#define`) chases through to its integer leaf. It is
/// gated on a TYPE-shaped body so the sea of value macros (`#define MAX
/// 100`) mints nothing.
///
/// Both emit in match-id (≈ source) order: two `#define`s / typedefs of
/// the SAME alias name (a config-variant type macro like
/// `PERL_BITFIELD16`, guarded `#ifdef … #else …`) land competing
/// `TypeName(alias)` witnesses, and the reducer is latest-wins — a
/// HashMap-iteration emission order makes the winner flip per process
/// (Rust's randomized hasher). Sorted emission fixes the winner to the
/// last-defined variant, deterministically.
pub(super) fn emit_type_aliases(st: &mut ExtractState) {
    let ad = st.adorned;
    let annot_type = st.pack.annot_type;
    let underlying = |name: &Event, of: Capture| ad.in_match(name.match_id, of).map(|u| u.text.trim());
    for name in ad.by_match().filter(|e| e.cap == Capture::Alias(AliasPart::Name)) {
        let Some(underlying) = underlying(name, Capture::Alias(AliasPart::Of)) else { continue };
        st.out.witnesses.push(alias_witness(&name.text, "skeleton-typedef", type_alias_payload(underlying, annot_type)));
    }
    for name in ad.by_match().filter(|e| e.cap == Capture::MacroAlias(AliasPart::Name)) {
        let Some(underlying) = underlying(name, Capture::MacroAlias(AliasPart::Of)) else { continue };
        if !looks_like_type_spelling(underlying) {
            continue;
        }
        st.out.witnesses.push(alias_witness(&name.text, "skeleton-macro-alias", type_alias_payload(underlying, annot_type)));
    }
}

fn alias_witness(
    alias: &str,
    source: &str,
    payload: crate::model::witnesses::WitnessPayload,
) -> crate::model::witnesses::Witness {
    crate::model::witnesses::Witness {
        attachment: crate::model::witnesses::WitnessAttachment::TypeName(alias.to_string()),
        source: crate::model::witnesses::WitnessSource::Builder(source.into()),
        payload,
        span: Span { start: Point { row: 0, column: 0 }, end: Point { row: 0, column: 0 } },
    }
}
