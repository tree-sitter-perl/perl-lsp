//! The engine's side of the solver (`crate::solver`): the systems the
//! registry sets aside and hands it (`engine`), the stored equations
//! dependencies answer with (`stored`), and the one readback from its
//! answers to the engine's types.

pub mod engine;
pub mod stored;

use crate::model::file_analysis::InferredType;
use crate::solver::ty;
impl ty::Ty {
    /// The TYPE an engine type spells, through its serde form (the lab's
    /// `Ty` reads exactly what `--equiv-dump` writes).
    pub fn of_inferred(t: &InferredType) -> Option<ty::Ty> {
        let v = serde_json::to_value(t).ok()?;
        ty::Ty::parse(&v).ok()
    }

    /// The engine type this TYPE spells; `None` when the engine has no
    /// spelling for it.
    pub fn to_inferred(&self) -> Option<InferredType> {
        self.to_inferred_named(None)
    }

    /// The solver's absorbing top spelled as the engine's `Unknown`: both
    /// stand for any value, and the engine has no second spelling of it.
    /// Typed, so a class or a key that happens to be named `Top` keeps its
    /// name.
    fn engine_top(self) -> ty::Ty {
        use ty::Ty;
        let b = |t: Box<Ty>| Box::new(t.engine_top());
        match self {
            Ty::Unit(u) if u == "Top" => Ty::Unit("Unknown".into()),
            Ty::Hash { form, keys, rest } => Ty::Hash {
                form,
                keys: keys.into_iter().map(|(k, t)| (k, t.map(Ty::engine_top))).collect(),
                rest: rest.map(|(k, v)| (b(k), b(v))),
            },
            Ty::Seq { form, slots, layout } => Ty::Seq { form, slots: slots.into_iter().map(Ty::engine_top).collect(), layout },
            Ty::Optional(t) => Ty::Optional(b(t)),
            Ty::Hopefully(t) => Ty::Hopefully(b(t)),
            Ty::Open(t) => Ty::Open(b(t)),
            Ty::Union(arms) => Ty::Union(arms.into_iter().map(Ty::engine_top).collect()),
            Ty::Rec { defs, root, of } => Ty::Rec { defs: defs.into_iter().map(Ty::engine_top).collect(), root, of },
            t @ (Ty::Unit(_) | Ty::Class(_) | Ty::Back(_) | Ty::Other(_)) => t,
        }
    }

    /// `to_inferred`, each recursion's defs named by `names`: the one
    /// readback (`InferredType::from_solver`), absence and the top spelled
    /// as the engine spells them.
    pub fn to_inferred_named(&self, names: Option<crate::model::file_analysis::DefNameOf<'_>>) -> Option<InferredType> {
        let t = self.clone().hope_outermost().engine_top();
        InferredType::from_solver(&t, names)
    }
}

#[cfg(test)]
mod fixtures_tests;
