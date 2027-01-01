//! The engine's witness steps as the solver reads them: a write's hop, a
//! projection's step, a use's needs. Values lower in `solver::value::lower`.

use crate::solver::graph::{Hop, NeedRep, NeedUndef, Needs, PStep};
use crate::solver::ty::Opaque;
use std::sync::Arc;

/// An engine write's hop as the solver lays it.
pub fn write_hop(h: &super::WriteKey) -> Hop {
    use super::WriteKey as W;
    match h {
        W::Hash(k) => Hop::Hash(k.clone()),
        W::Index(i) => Hop::Index(i64::from(*i)),
        W::Admits(n) => Hop::Admits(needs(n)),
        W::AnyKey => Hop::AnyKey,
        W::AnyIndex => Hop::AnyIndex,
        W::Unknown => Hop::Unknown,
        W::Opened => Hop::Opened,
        W::Append => Hop::Append,
        W::Prepend => Hop::Prepend,
        W::Shift => Hop::Shift,
        W::Pop => Hop::Pop,
        W::Insert(at) => Hop::Insert(*at),
        W::Merge => Hop::Merge,
        W::Clear => Hop::Clear,
        W::Remove => Hop::Remove,
        W::AnyEntry => Hop::AnyEntry,
        W::Extend => Hop::Extend,
        W::Reorder => Hop::Reorder,
        W::Default(k) => Hop::Default(k.clone()),
    }
}

/// An engine projection step as the solver reads it.
pub fn projection_step(s: &crate::model::witnesses::ProjectionStep) -> PStep {
    use crate::model::witnesses::{Passed, ProjectionStep as P, ScalarUse, Use};
    use crate::solver::graph::EveryPassed;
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
        P::Admits(Use::Failed(test)) => PStep::Refuses(need_test(test)),
        P::Every(passed) => {
            let Passed { defined, refers, admits, refuses, number } = passed;
            PStep::Every(EveryPassed { defined: *defined, refers: *refers, admits: admits.as_ref().map(needs), refuses: refuses.as_ref().map(need_test), number: *number })
        }
        P::Admits(Use::Reference) => PStep::Referring,
        P::Admits(Use::Kind(test)) => PStep::Kind(*test),
        P::Admits(Use::Number { plain }) => PStep::Numbers { plain: *plain },
        P::Deref { hash } => PStep::Deref(*hash),
        P::List(op) => PStep::List(*op),
        P::Lookup(by) => PStep::Lookup(*by),
        P::Entries { form, gives } => PStep::Entries(u8::from(*form), gives.as_slice().into()),
        // The step rides whole for the rules to read (`EngineRules::ref_tag`);
        // its spelling is only its identity in a system's key.
        P::RefTag { .. } => PStep::RefTag(Opaque::of(serde_json::to_string(s).expect("a ref tag step has a spelling"), Arc::new(s.clone()))),
        P::Element => PStep::Element,
        P::ListElement { at, every } => PStep::ListElement { at: *at, every: *every },
        P::Values { .. } => PStep::Values,
        P::Defined(_) => PStep::Defined,
        P::Constructed => PStep::Constructed,
        P::Invocant => PStep::Invocant,
        P::Named => PStep::Named,
        P::Compared(texts) => PStep::Compared(texts.clone()),
        P::ValueHop { .. } | P::Key | P::ConstrainedInner | P::ElementOrKey | P::Splice => PStep::Other(format!("{s:?}")),
    }
}

fn need_test(test: &crate::model::witnesses::RefTest) -> crate::solver::graph::NeedTest {
    let crate::model::witnesses::RefTest { hash, array, code, every } = *test;
    crate::solver::graph::NeedTest { hash, array, code, every }
}

fn need_rep(rep: crate::model::witnesses::RefRep) -> NeedRep {
    use crate::model::witnesses::RefRep;
    match rep {
        RefRep::Hash => NeedRep::Hash,
        RefRep::Array => NeedRep::Array,
        RefRep::Code => NeedRep::Code,
    }
}

/// The way back from [`needs`].
pub(crate) fn use_needs(n: Needs) -> crate::model::witnesses::UseNeeds {
    use crate::model::witnesses::{RefRep, UndefAtUse, UseNeeds};
    UseNeeds {
        rep: match n.rep {
            NeedRep::Hash => RefRep::Hash,
            NeedRep::Array => RefRep::Array,
            NeedRep::Code => RefRep::Code,
        },
        strings: n.strings,
        undef: match n.undef {
            NeedUndef::Vivifies => UndefAtUse::Vivifies,
            NeedUndef::Stays => UndefAtUse::Stays,
            NeedUndef::Fails => UndefAtUse::Fails,
        },
        objects: n.objects,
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
