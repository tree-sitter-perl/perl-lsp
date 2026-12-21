//! The one readback from the solver's closed value (`solver::ty::Ty`) to the
//! engine's value: each node built as it stands, as its serde form
//! builds it, with no text in between.

use super::*;
use crate::solver::shared::Shared;
use crate::solver::ty::Ty;

/// What names a recursion's def by the unknowns it is the value of.
pub type DefNameOf<'a, K> = &'a dyn Fn(&[u32]) -> Option<DefName<K>>;

impl<K: Kinds> Value<K> {
    /// The engine type the solver's value `t` spells, each recursion's defs
    /// named by `names` where it names them; `None` where the engine has
    /// no spelling for a node.
    pub fn from_solver(t: &Ty, names: Option<DefNameOf<'_, K>>) -> Option<Value<K>> {
        Some(match t {
            Ty::Unit(u) => match u.as_str() {
                "HashRef" => Value::HashRef,
                "ArrayRef" => Value::ArrayRef,
                "Regexp" => Value::Regexp,
                "Numeric" => Value::Numeric,
                "String" => Value::String,
                "Undef" => Value::Undef,
                "Bool" => Value::Bool,
                "Unknown" => Value::Unknown,
                "Never" => Value::Never,
                _ => return None,
            },
            Ty::Class(c) => Value::ClassName(c.clone()),
            Ty::Hash { form, keys, rest } => Value::HashWithKeys {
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
            Ty::Seq { form, slots, layout } => Value::Sequence(Seq::from_wire_parts(
                Shared::new(slots.iter().map(|s| held(s, names)).collect::<Option<Vec<_>>>()?),
                *layout,
                ListForm::try_from(*form).ok()?,
            )),
            Ty::Optional(t) => Value::Optional(Box::new(Value::from_solver(t, names)?)),
            Ty::Hopefully(t) => Value::Hopefully(Box::new(Value::from_solver(t, names)?)),
            Ty::Open(t) => Value::Open(Box::new(Value::from_solver(t, names)?)),
            Ty::Union(arms) => Value::Union(UnionArms::of(arms.iter().map(|a| Value::from_solver(a, names)).collect::<Option<Vec<_>>>()?)),
            Ty::Rec { defs, root, of } => {
                let named: Vec<Option<DefName<K>>> = match names {
                    Some(name) => (0..defs.len())
                        .map(|i| of.0.get(i).and_then(|t| name(t)))
                        .collect(),
                    None => Vec::new(),
                };
                Value::Rec(Recursion::from_wire_parts(
                    defs.iter().map(|d| Value::from_solver(d, names)).collect::<Option<Vec<_>>>()?,
                    *root,
                    named,
                ))
            }
            Ty::Back(i) => Value::RecVar(DefIndex::from_wire(*i)),
            Ty::Other(o) => o.value.as_ref()?.downcast_ref::<Value<K>>()?.clone(),
        })
    }
}

fn held<K: Kinds>(t: &Ty, names: Option<DefNameOf<'_, K>>) -> Option<Held<K>> {
    Some(Held::from_wire(Value::from_solver(t, names)?))
}
