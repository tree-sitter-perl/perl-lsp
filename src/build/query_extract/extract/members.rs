//! `@member.*` and `@arity.*`: a member access's receiver and operator, and
//! the argument / parameter counts of calls and callables.

use super::*;
use crate::model::conventions::Invocant;
use crate::model::file_analysis::{MemberOp, ParamArity};

/// The call's arguments in order (the `@arity.arg`s of its match's
/// `@arity.args` list), each with what it unpacks into (the `@arity.spread`s on
/// the argument's node) and the name it is passed by (an `@arity.label`
/// inside it); `None` when the match wrote no argument list.
pub(super) fn call_args(ad: &Adorned, minted: &mut [Minted], out: &mut SkeletonAnalysis, match_id: usize) -> Option<Vec<crate::build::query_extract::WrittenArg>> {
    let list = ad.in_match(match_id, Capture::Arity(ArityCap::Args))?;
    let spreads = |a: &Event| {
        use crate::model::witnesses::Unpacked;
        let states = |cap| ad.on(a).any(|s| s.cap == Capture::Arity(cap));
        match (states(ArityCap::Spread), states(ArityCap::SpreadNames)) {
            (true, true) => Some(Unpacked::Either),
            (true, false) => Some(Unpacked::Places),
            (false, true) => Some(Unpacked::Names),
            (false, false) => None,
        }
    };
    let mut args: Vec<crate::build::query_extract::WrittenArg> = Vec::new();
    for t in ad.list_items(list) {
        match t.cap {
            Capture::Arity(ArityCap::Arg) => {
                let inner = ad.on(t).filter(|w| w.cap == Capture::Expr(ExprCap::Wrapper));
                let value = inner.filter_map(|w| ad.in_match(w.match_id, Capture::Expr(ExprCap::WrapperInner))).next().unwrap_or(t);
                args.push(crate::build::query_extract::WrittenArg {
                    span: t.span(),
                    value: expr_on(ad, minted, out, value),
                    callback: ad.on(value).any(|d| matches!(d.cap, Capture::Def { kind: DefCap::Anon, .. })),
                    spread: spreads(t),
                    label: None,
                    comes_back: None,
                });
            },
            // An argument's own name comes right after it: one inside its
            // value is an item of another call's list.
            Capture::Arity(ArityCap::Label) => {
                if let Some(arg) = args.last_mut() {
                    arg.label = Some(t.text.to_string());
                }
            }
            _ => {}
        }
    }
    Some(args)
}

/// How many places the call of a match fills; `None` when it wrote no
/// argument list.
pub(super) fn places_filled(ad: &Adorned, match_id: usize) -> Option<usize> {
    let list = ad.in_match(match_id, Capture::Arity(ArityCap::Args))?;
    let count = |cap| ad.list_items(list).filter(|t| t.cap == Capture::Arity(cap)).count();
    Some(count(ArityCap::Arg) - count(ArityCap::Label))
}

/// How many places a call's arguments fill: a named one fills none.
pub(super) fn places(args: &[crate::build::query_extract::WrittenArg]) -> usize {
    args.iter().filter(|a| a.label.is_none()).count()
}

/// The arguments the call passes by name (`@arity.label`s in its match's
/// `@arity.args` list), each its name and token.
pub(super) fn call_labels(ad: &Adorned, match_id: usize) -> Vec<(String, Span)> {
    let Some(list) = ad.in_match(match_id, Capture::Arity(ArityCap::Args)) else {
        return Vec::new();
    };
    ad.list_items(list)
        .filter(|a| a.cap == Capture::Arity(ArityCap::Label))
        .map(|a| (a.text.to_string(), a.span()))
        .collect()
}

/// The operator a member match wrote, with its span: the
/// `@member.op.<which>` some pattern names on its `@member.op` token. A
/// token no pattern names claims no operator, so op-DX stays silent rather
/// than guessing.
pub(super) fn op_of(ad: &Adorned, match_id: usize) -> Option<(MemberOp, Span)> {
    let op = ad.in_match(match_id, Capture::Member(MemberCap::Op))?;
    let which = ad.on(op).filter_map(|t| match t.cap {
        Capture::MemberOp(which) => Some(which.op()),
        _ => None,
    });
    Some((which.last()?, op.span()))
}

/// `@member.recv.name` / `@member.recv`: a member access receiver, which
/// the document states is a written name or an expression. An expression
/// in a wrapper (`(p)`, `(*p)`, `(&o)`) stays the wrapper: the document's
/// `@expr.wrapper` edge types it as what it holds.
pub(super) fn flatten_recv<'t>(
    node: tree_sitter::Node<'t>,
    cap: MemberCap,
    source: &'t [u8],
    match_id: usize,
) -> Flattened<'t> {
    let named = cap == MemberCap::RecvName;
    let text = node.utf8_text(source).unwrap_or("");
    // A written name (`w`, `Widget`) may spell a class; an expression never does.
    let invocant = if named { Invocant::assume_canonical(text) } else { Invocant::Expr };
    with(Event::at(node, Capture::Member(MemberCap::Recv), text, match_id), Payload::Recv(invocant))
}

/// A signature's arity: the parameters tagged in its list.
fn arity_of(ad: &Adorned, sig: &Event) -> ParamArity {
    let mut arity = ParamArity { total: 0, required: 0, variadic: false };
    for t in ad.list_items(sig) {
        match t.cap {
            Capture::Arity(ArityCap::Required) => {
                arity.total += 1;
                arity.required += 1;
            }
            Capture::Arity(ArityCap::Optional) => arity.total += 1,
            Capture::Arity(ArityCap::Variadic) => arity.variadic = true,
            _ => {}
        }
    }
    arity
}

/// A signature's parameters, in order. A parameter's name is the def its
/// node declares; how a call reaches it is what the document states on it
/// (`@arity.either`), narrowed by the separators around it (`@arity.by_name`
/// before it, `@arity.by_place` after it), by place where it states nothing.
/// `None` when a parameter has no name.
fn params_of(ad: &Adorned, sig: &Event, shape_name: fn(&str) -> String) -> Option<Vec<SkelParam>> {
    use crate::model::file_analysis::{ParamInfo, ParamPass};
    let mut params = Vec::new();
    let by_place = Capture::Arity(ArityCap::ByPlace);
    let mut placed_ahead = ad.list_items(sig).filter(|t| t.cap == by_place).count();
    let mut named_after = false;
    for item in ad.list_items(sig) {
        let required = match item.cap {
            Capture::Arity(ArityCap::Required) => true,
            Capture::Arity(ArityCap::Optional) | Capture::Arity(ArityCap::Variadic) => false,
            Capture::Arity(ArityCap::ByName) => {
                named_after = true;
                continue;
            }
            Capture::Arity(ArityCap::ByPlace) => {
                placed_ahead -= 1;
                continue;
            }
            _ => continue,
        };
        let stated = |cap| ad.on(item).any(|t| t.cap == Capture::Arity(cap));
        let pass = if ad.on(item).any(|t| t.cap == Capture::Arity(ArityCap::Variadic)) {
            if stated(ArityCap::RestPlaces) {
                ParamPass::RestPositional
            } else if stated(ArityCap::RestNames) {
                ParamPass::RestNamed
            } else {
                ParamPass::Rest
            }
        } else if named_after {
            ParamPass::Named
        } else if placed_ahead > 0 {
            ParamPass::Positional
        } else if stated(ArityCap::Either) {
            ParamPass::Either
        } else {
            ParamPass::Positional
        };
        let name = ad.within(item).map(|i| &ad.events()[i]).find(|t| {
            matches!(t.cap, Capture::Def { part: DefPart::Name, .. })
        });
        // A parameter the list does not name (C's `int f(int)`) leaves the
        // list unstated: no call can name it, and a list missing it lies.
        let name = name?;
        let receiver = ad.on(name).any(|t| t.cap == Capture::Receiver);
        let spelled = ad
            .within(item)
            .map(|i| &ad.events()[i])
            .find(|t| matches!(t.cap, Capture::Def { part: DefPart::Spelled, .. }));
        let written = ad.within(item).map(|i| &ad.events()[i]).find(|t| t.cap == Capture::Arity(ArityCap::Default));
        let marks = ad.within(item).map(|i| &ad.events()[i]).filter(|t| t.cap == Capture::Arity(ArityCap::Mark));
        let info = ParamInfo {
            name: marks.chain([spelled.unwrap_or(name)]).map(|t| t.text.as_ref()).collect(),
            default: (!required && !pass.is_rest()).then(|| written.map_or_else(|| "…".to_string(), |d| d.text.to_string())),
            key: (pass.takes_name() && !pass.is_rest() && !receiver).then(|| name.text.to_string()),
            pass,
            invocant: if receiver { crate::model::file_analysis::Invocant::Stated } else { crate::model::file_analysis::Invocant::No },
            binding_site: Some(name.start),
        };
        let by_reference = ad.within(item).any(|i| ad.events()[i].cap == Capture::Arity(ArityCap::ByRef));
        params.push(SkelParam { info, binds: shape_name(&name.text), default: written.map(Event::span), by_reference, leaves: None });
    }
    Some(params)
}

/// What each kept def holds inside its own node, read off the tree where
/// a separate match captured it:
///
/// - a callable's arity is its own parameter list's (`@arity.sig`): the
///   first one inside the def after the name token, a nested
///   function-pointer declarator's or a lambda's coming later;
/// - a class's inner scope is the first scope opened inside its def;
/// - an enumerator's enum is the nearest class def around it. Its body
///   opens no scope, so the enumerators stay in the scope around the enum.
pub(super) fn finish(st: &mut ExtractState) {
    use crate::model::file_analysis::SymKind;
    let ad = st.adorned;
    let before = |a: Point, b: Point| (a.row, a.column) < (b.row, b.column);
    for (ix, e) in ad.events().iter().enumerate() {
        let Some(row) = st.minted[ix].def_row else { continue };
        let kind = st.out.symbols[row].kind;
        match kind.sym_kind() {
            _ if matches!(kind, DefCap::Sub | DefCap::Method | DefCap::Anon) => {
                let name_end = st.out.symbols[row].name_end;
                let sig = ad
                    .within(e)
                    .map(|i| &ad.events()[i])
                    .find(|t| t.cap == Capture::Arity(ArityCap::Sig) && !before(t.start, name_end));
                st.out.symbols[row].arity = sig.map(|sig| arity_of(ad, sig));
                st.out.symbols[row].params = sig.and_then(|sig| params_of(ad, sig, st.pack.shape_name));
            }
            SymKind::Class => {
                st.out.symbols[row].inner =
                    ad.within(e).filter(|&i| ad.events()[i].site != e.site).find_map(|i| st.minted[i].opens);
            }
            SymKind::Enumerator => {
                st.out.symbols[row].enum_of = ad.around(e).find_map(|i| {
                    let class = &st.out.symbols[st.minted[i].def_row?];
                    (class.kind.sym_kind() == SymKind::Class).then(|| class.name.clone())
                });
            }
            _ => {}
        }
    }
}

/// The callables written as values, each by its node: read once the rows
/// stay where they are.
pub(super) fn closures(st: &mut ExtractState) {
    let ad = st.adorned;
    for (ix, e) in ad.events().iter().enumerate() {
        let Some(row) = st.minted[ix].def_row.filter(|&row| st.out.symbols[row].kind == DefCap::Anon) else { continue };
        let node = expr_on(ad, &mut st.minted, &mut st.out, e);
        st.out.closures.push((node, row));
    }
}
