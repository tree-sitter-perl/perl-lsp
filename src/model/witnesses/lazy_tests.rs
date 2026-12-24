//! A lazy right side is spelled for the solver by its number in this
//! thread's table (`lazy.rs`). The value stores a memo scope holds outlive
//! the query that numbered a term, so a number must never name two terms.

use super::lazy::{spelling_closes, spelling_opens};
use super::{CallArgs, LazyRhs, WitnessAttachment};
use crate::model::file_analysis::{opaque_text, EngineKinds, Held, InferredType, SharedKeys, Span, Unordered};
use crate::solver::value::Kinds;
use crate::solver::graph::LangRules;
use crate::solver::graph::SolveConfig;
use crate::solver::value::store::{Joined, ValueStore};

fn lazy(row: usize) -> InferredType {
    let p = tree_sitter::Point::new(row, 0);
    InferredType::Lazy(Box::new(LazyRhs {
        bag: (0, 1),
        expr: WitnessAttachment::Expr(Span { start: p, end: p }),
        slot: None,
        point: None,
        arity: None,
        demand: None,
        receiver: None,
        args: CallArgs::default(),
    }))
}

fn spelled_in_a_query(t: &InferredType) -> String {
    spelling_opens();
    let s = opaque_text(t).expect("spelled inside a query");
    spelling_closes();
    s
}

#[test]
fn two_queries_never_spell_two_terms_alike() {
    let first = spelled_in_a_query(&lazy(1));
    let second = spelled_in_a_query(&lazy(2));
    assert_ne!(first, second);
}

/// `Unicode::UCD`'s `SWASHNEW`: a store held across queries kept the first
/// query's term under a number the next query gave another term, and a
/// join there read the old term back for the new one (two keys' values
/// swapped and merged).
#[test]
fn a_held_store_reads_each_query_its_own_term() {
    let order = Unordered;
    let cfg = SolveConfig { rules: LangRules::of(&order), ..SolveConfig::new(EngineKinds::engine()) };
    let mut store = ValueStore::<EngineKinds>::new(cfg);
    let hash = |t: InferredType| InferredType::HashWithKeys {
        keys: SharedKeys::in_order(vec![("a".to_string(), Some(Held::new(t)))]),
        rest: None,
        form: crate::model::file_analysis::ListForm::Ref,
    };
    for row in [1, 2] {
        spelling_opens();
        let written = hash(lazy(row));
        let joined = match store.join(&[&written, &InferredType::Undef], &order, usize::MAX) {
            Joined::Value(v) => v,
            _ => panic!("the store holds both"),
        };
        spelling_closes();
        assert_eq!(joined, InferredType::Optional(Box::new(written)), "query {row}");
    }
}
