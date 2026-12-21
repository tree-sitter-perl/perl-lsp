//! The one readback from the solver's closed value (`solver::ty::Ty`) to the
//! engine's `InferredType`: each node built as it stands, as the serde form
//! the two once met through would have built it, with no text in between.

use super::recursion::{DefIndex, DefName, Recursion};
use super::types::{Held, InferredType, KeyRest, ListForm, Seq, Shared, UnionArms};
use crate::model::witnesses::solver::ty::Ty;

/// What names a recursion's def by the unknowns it is the value of.
pub type DefNameOf<'a> = &'a dyn Fn(&[u32]) -> Option<DefName>;

impl InferredType {
    /// The engine type the solver's value `t` spells, each recursion's defs
    /// named by `names` where it names them; `None` where the engine has
    /// no spelling for a node.
    pub fn from_solver(t: &Ty, names: Option<DefNameOf<'_>>) -> Option<InferredType> {
        Some(match t {
            Ty::Unit(u) => match u.as_str() {
                "HashRef" => InferredType::HashRef,
                "ArrayRef" => InferredType::ArrayRef,
                "Regexp" => InferredType::Regexp,
                "Numeric" => InferredType::Numeric,
                "String" => InferredType::String,
                "Undef" => InferredType::Undef,
                "Bool" => InferredType::Bool,
                "Unknown" => InferredType::Unknown,
                "Never" => InferredType::Never,
                _ => return None,
            },
            Ty::Class(c) => InferredType::ClassName(c.clone()),
            Ty::Hash { form, keys, rest } => InferredType::HashWithKeys {
                keys: Shared::new(
                    keys.iter()
                        .map(|(k, v)| Some((k.clone(), match v { Some(v) => Some(held(v, names)?), None => None })))
                        .collect::<Option<Vec<_>>>()?,
                ),
                rest: match rest {
                    Some((k, v)) => Some(KeyRest { key: held(k, names)?, value: held(v, names)? }),
                    None => None,
                },
                form: ListForm::try_from(*form).ok()?,
            },
            Ty::Seq { form, slots, layout } => InferredType::Sequence(Seq::from_wire_parts(
                Shared::new(slots.iter().map(|s| held(s, names)).collect::<Option<Vec<_>>>()?),
                *layout,
                ListForm::try_from(*form).ok()?,
            )),
            Ty::Optional(t) => InferredType::Optional(Box::new(InferredType::from_solver(t, names)?)),
            Ty::Hopefully(t) => InferredType::Hopefully(Box::new(InferredType::from_solver(t, names)?)),
            Ty::Open(t) => InferredType::Open(Box::new(InferredType::from_solver(t, names)?)),
            Ty::Union(arms) => InferredType::Union(UnionArms(arms.iter().map(|a| InferredType::from_solver(a, names)).collect::<Option<Vec<_>>>()?)),
            Ty::Rec { defs, root, of } => {
                let named: Vec<Option<DefName>> = match names {
                    Some(name) => (0..defs.len())
                        .map(|i| of.0.get(i).and_then(|t| name(t)))
                        .collect(),
                    None => Vec::new(),
                };
                InferredType::Rec(Recursion::from_wire_parts(
                    defs.iter().map(|d| InferredType::from_solver(d, names)).collect::<Option<Vec<_>>>()?,
                    *root,
                    named,
                ))
            }
            Ty::Back(i) => InferredType::RecVar(DefIndex::from_wire(*i)),
            Ty::Other(s) => serde_json::from_str(s).ok()?,
        })
    }
}

fn held(t: &Ty, names: Option<DefNameOf<'_>>) -> Option<Held> {
    Some(Held::from_wire(InferredType::from_solver(t, names)?))
}
