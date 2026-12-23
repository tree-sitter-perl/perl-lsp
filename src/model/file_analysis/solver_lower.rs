//! The engine's witness steps as the solver reads them: a write's hop, a
//! projection's step, a use's needs. Values lower in `solver::value::lower`.

use crate::solver::graph::{Hop, NeedRep, NeedUndef, Needs, PStep};
use crate::solver::ty::Opaque;
use std::sync::Arc;

/// An engine write's hop as the solver lays it, and whether the solver has
/// a hop of its own for it: one it has none for is laid as a write of
/// anything (`Hop::Other`).
// TODO(solver-write-hops): spell `AnyEntry`, `Extend`, `Reorder` and
// `Default` in `graph.rs` `Hop` (as the registry's `extend_in_place`
// lays them) so the solver's systems lay them exactly too. Owner: the
// solver port thread.
pub fn write_hop(h: &super::WriteKey) -> (Hop, bool) {
    use super::WriteKey as W;
    let hop = match h {
        W::Hash(k) => Hop::Hash(k.clone()),
        W::Index(i) => Hop::Index(i64::from(*i)),
        W::Admits(n) => Hop::Admits(needs(n)),
        W::AnyKey => Hop::AnyKey,
        W::AnyIndex => Hop::AnyIndex,
        W::Unknown => Hop::Unknown,
        W::Append => Hop::Append,
        W::Prepend => Hop::Prepend,
        W::Shift => Hop::Shift,
        W::Pop => Hop::Pop,
        W::Insert => Hop::Insert,
        W::Merge => Hop::Merge,
        W::Clear => Hop::Clear,
        W::Remove => Hop::Remove,
        W::AnyEntry | W::Extend | W::Reorder | W::Default(_) => return (Hop::Other(format!("{h:?}")), false),
    };
    (hop, true)
}

/// An engine projection step as the solver reads it.
pub fn projection_step(s: &crate::model::witnesses::ProjectionStep) -> PStep {
    use crate::model::witnesses::{ProjectionStep as P, RefTest, ScalarUse, Use};
    use crate::solver::graph::NeedTest;
    match s {
        P::HashKey(k) => PStep::HashKey(k.clone()),
        P::ArrayIndex(i) => PStep::ArrayIndex(i64::from(*i)),
        P::Slot(i) => PStep::Slot(*i),
        P::Tail(i) => PStep::Tail(*i),
        P::Admits(Use::Scalar(u)) => PStep::Scalar(
            match u {
                ScalarUse::String => "String",
                ScalarUse::Numeric => "Numeric",
                ScalarUse::Regexp => "Regexp",
            }
            .into(),
        ),
        P::Admits(Use::Ref(n)) => PStep::Admits(needs(n)),
        P::Admits(Use::Failed(test)) => {
            let RefTest { hash, array, code, object } = *test;
            PStep::Refuses(NeedTest { hash, array, code, object })
        }
        P::Admits(Use::Reference) => PStep::Referring,
        P::Deref { hash } => PStep::Deref(*hash),
        P::List(op) => PStep::List(*op),
        P::Entries { form, gives } => PStep::Entries(u8::from(*form), gives.as_slice().into()),
        // The step rides whole for the rules to read (`EngineRules::ref_tag`);
        // its spelling is only its identity in a system's key.
        P::RefTag { .. } => PStep::RefTag(Opaque::of(serde_json::to_string(s).expect("a ref tag step has a spelling"), Arc::new(s.clone()))),
        P::Element => PStep::Element,
        P::ListElement { at, every } => PStep::ListElement { at: *at, every: *every },
        P::Values { .. } => PStep::Values,
        P::Defined => PStep::Defined,
        P::Constructed => PStep::Constructed,
        P::Named => PStep::Named,
        P::ValueHop { .. } | P::Key | P::ParamOf { .. } | P::ConstrainedInner | P::ElementOrKey | P::Splice => PStep::Other(format!("{s:?}")),
    }
}

fn need_rep(rep: crate::model::witnesses::RefRep) -> NeedRep {
    use crate::model::witnesses::RefRep;
    match rep {
        RefRep::Hash => NeedRep::Hash,
        RefRep::Array => NeedRep::Array,
        RefRep::Code => NeedRep::Code,
    }
}

fn needs(n: &crate::model::witnesses::UseNeeds) -> Needs {
    use crate::model::witnesses::UndefAtUse;
    Needs {
        rep: need_rep(n.rep),
        strings: n.strings,
        undef: match n.undef {
            UndefAtUse::Vivifies => NeedUndef::Vivifies,
            UndefAtUse::Stays => NeedUndef::Stays,
            UndefAtUse::Fails => NeedUndef::Fails,
        },
        objects: n.objects,
    }
}
