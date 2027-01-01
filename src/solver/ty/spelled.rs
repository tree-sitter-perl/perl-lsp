//! TYPE: a mirror of the engine's `InferredType` as `--equiv-dump` writes it
//! (serde_json of `types.rs`). Shared lists (`{"Def": [..]}` / `{"Ref": n}`)
//! are expanded on the way in and written as `Def` on the way out.
//!
//! Only the variants the solver reasons about get their own arm; every other
//! variant (`Parametric`, `CodeRef`, `FirstParam`, `Branded`, `RefTagOf`,
//! `TypeConstraintOf`, `Pending`) is an opaque atom ([`Opaque`]) compared by
//! its JSON and carrying the value itself.

use super::{expand_shared, Opaque};
use crate::solver::graph::Beside;
use serde_json::{json, Value};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Ty {
    /// A unit variant: `Numeric`, `String`, `Bool`, `HashRef`, `ArrayRef`,
    /// `Regexp`, `Unknown`, `Never`, `Undef`.
    Unit(String),
    Class(crate::solver::object::ObjectOf),
    /// keys in key order; `None` = a proven key nothing types.
    /// `made`: the code made it (`docs/adr/made-containers.md`); left unsaid,
    /// it did where there is no rest.
    Hash { form: u8, keys: Vec<(String, Option<Ty>)>, rest: Option<(Box<Ty>, Box<Ty>)>, made: bool },
    /// slots = prefix ++ a group of `rest` slots, 0 = exact.
    Seq { form: u8, slots: Vec<Ty>, rest: u32, made: bool },
    Optional(Box<Ty>),
    Hopefully(Box<Ty>),
    /// Written with what stands beside it only where that is an overload.
    Open(Box<Ty>, Beside),
    Union(Vec<Ty>),
    Rec { defs: Vec<Ty>, root: u32 },
    Back(u32),
    /// Any other variant, held whole ([`Opaque`]).
    Other(Opaque),
    /// An object with what it holds: `on`, its class alone.
    Object { on: Box<Ty>, inside: Box<Ty> },
}

/// An open type's known part, and what stands beside it: the pair an engine
/// value writes, or the known part alone, beside which is anything.
pub fn beside(open: &Value) -> (&Value, Beside) {
    match open.as_array().map(Vec::as_slice) {
        Some([known, by]) => (known, if by == "Overload" { Beside::Overload } else { Beside::Anything }),
        _ => (open, Beside::Anything),
    }
}

#[derive(Debug)]
pub struct TyErr(pub String);

/// How many of a written list's last slots repeat: a number, or `null` for
/// none. Refused when it is missing or past the slots, never read as exact.
pub fn rest_of(list: &Value, slots: usize) -> Result<u32, TyErr> {
    match &list["rest"] {
        Value::Null if list.get("rest").is_some() => Ok(0),
        r => r.as_u64().filter(|r| (1..=slots as u64).contains(r)).map(|r| r as u32).ok_or_else(|| TyErr(format!("the rest of {list}"))),
    }
}

fn list(v: &Value) -> Result<&Vec<Value>, TyErr> {
    v.as_array().ok_or_else(|| TyErr(format!("expected a list, got {v}")))
}

impl Ty {
    /// From already-expanded JSON.
    pub fn from_json(v: &Value) -> Result<Ty, TyErr> {
        match v {
            Value::String(s) => Ok(Ty::Unit(s.clone())),
            Value::Object(m) if m.len() == 1 => {
                let (k, x) = m.iter().next().unwrap();
                match k.as_str() {
                    "ClassName" => serde_json::from_value(x.clone()).map(Ty::Class).map_err(|_| TyErr("ClassName".into())),
                    "HashWithKeys" => {
                        let form = x["form"].as_u64().unwrap_or(0) as u8;
                        let mut keys = Vec::new();
                        for kv in list(&x["keys"])? {
                            let kv = list(kv)?;
                            let name = kv[0].as_str().ok_or_else(|| TyErr("key".into()))?.to_string();
                            let val = if kv[1].is_null() { None } else { Some(Ty::from_json(&kv[1])?) };
                            keys.push((name, val));
                        }
                        let rest = match &x["rest"] {
                            Value::Null => None,
                            r => Some((Box::new(Ty::from_json(&r["key"])?), Box::new(Ty::from_json(&r["value"])?))),
                        };
                        let made = x["made"].as_bool().unwrap_or(rest.is_none());
                        Ok(Ty::Hash { form, keys, rest, made })
                    }
                    "Sequence" => {
                        let form = x["form"].as_u64().unwrap_or(0) as u8;
                        let slots = list(&x["slots"])?.iter().map(Ty::from_json).collect::<Result<Vec<_>, _>>()?;
                        let rest = rest_of(x, slots.len())?;
                        Ok(Ty::Seq { form, slots, rest, made: x["made"].as_bool().unwrap_or(rest == 0) })
                    }
                    "Optional" => Ok(Ty::Optional(Box::new(Ty::from_json(x)?))),
                    "Hopefully" => Ok(Ty::Hopefully(Box::new(Ty::from_json(x)?))),
                    "Open" => {
                        let (known, by) = beside(x);
                        Ok(Ty::Open(Box::new(Ty::from_json(known)?), by))
                    }
                    "Union" => Ok(Ty::Union(list(x)?.iter().map(Ty::from_json).collect::<Result<_, _>>()?)),
                    "Rec" => {
                        let defs = list(&x["defs"])?.iter().map(Ty::from_json).collect::<Result<_, _>>()?;
                        Ok(Ty::Rec { defs, root: x["root"].as_u64().unwrap_or(0) as u32 })
                    }
                    "Object" => Ok(Ty::Object { on: Box::new(Ty::from_json(&x["on"])?), inside: Box::new(Ty::from_json(&x["inside"])?) }),
                    "RecVar" => Ok(Ty::Back(x.as_u64().unwrap_or(0) as u32)),
                    _ => Ok(Ty::Other(Opaque::spelled(v.to_string()))),
                }
            }
            _ => Ok(Ty::Other(Opaque::spelled(v.to_string()))),
        }
    }

    /// Parse a TYPE from raw engine JSON (shared lists in wire form).
    pub fn parse(v: &Value) -> Result<Ty, TyErr> {
        Ty::from_json(&expand_shared(v).ok_or_else(|| TyErr("a shared Ref before its Def".into()))?)
    }

    pub fn to_json(&self) -> Value {
        match self {
            Ty::Unit(s) => Value::String(s.clone()),
            Ty::Class(c) => json!({ "ClassName": c }),
            Ty::Hash { form, keys, rest, made } => {
                let ks: Vec<Value> = keys
                    .iter()
                    .map(|(k, v)| json!([k, v.as_ref().map(|t| t.to_json()).unwrap_or(Value::Null)]))
                    .collect();
                let unsaid = rest.is_none() == *made;
                let rest = match rest {
                    None => Value::Null,
                    Some((k, v)) => json!({ "key": k.to_json(), "value": v.to_json() }),
                };
                let mut body = json!({ "form": form, "keys": { "Def": ks }, "rest": rest });
                if !unsaid {
                    body["made"] = json!(made);
                }
                json!({ "HashWithKeys": body })
            }
            Ty::Seq { form, slots, rest, made } => {
                let unsaid = (*rest == 0) == *made;
                let rest = (*rest > 0).then_some(rest);
                let mut body = json!({ "form": form, "rest": rest, "slots": { "Def": slots.iter().map(|t| t.to_json()).collect::<Vec<_>>() } });
                if !unsaid {
                    body["made"] = json!(made);
                }
                json!({ "Sequence": body })
            }
            Ty::Optional(t) => json!({ "Optional": t.to_json() }),
            Ty::Hopefully(t) => json!({ "Hopefully": t.to_json() }),
            Ty::Open(t, Beside::Anything) => json!({ "Open": t.to_json() }),
            Ty::Open(t, Beside::Overload) => json!({ "Open": [t.to_json(), Beside::Overload] }),
            Ty::Union(a) => json!({ "Union": a.iter().map(|t| t.to_json()).collect::<Vec<_>>() }),
            Ty::Rec { defs, root } => {
                json!({ "Rec": { "defs": { "Def": defs.iter().map(|t| t.to_json()).collect::<Vec<_>>() }, "names": null, "root": root } })
            }
            Ty::Back(i) => json!({ "RecVar": i }),
            Ty::Object { on, inside } => json!({ "Object": { "on": on.to_json(), "inside": inside.to_json() } }),
            Ty::Other(s) => serde_json::from_str(&s.text).unwrap_or(Value::Null),
        }
    }
}

impl std::fmt::Display for Ty {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Ty::Unit(s) => write!(f, "{s}"),
            Ty::Class(c) => write!(f, "{}{}{}", if c.supposed { "~" } else { "" }, if c.exact { "=" } else { "" }, c.class),
            Ty::Hash { form, keys, rest, made } => {
                if rest.is_none() != *made {
                    write!(f, "{}", if *made { "made " } else { "held " })?;
                }
                write!(f, "{}{{", if *form == 1 { "%" } else { "" })?;
                for (i, (k, v)) in keys.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    match v {
                        Some(v) => write!(f, "{k}: {v}")?,
                        None => write!(f, "{k}: _")?,
                    }
                }
                if let Some((k, v)) = rest {
                    write!(f, ", ..{k}=>{v}")?;
                }
                write!(f, "}}")
            }
            Ty::Seq { form, slots, rest, made } => {
                if (*rest == 0) != *made {
                    write!(f, "{}", if *made { "made " } else { "held " })?;
                }
                write!(f, "{}[", if *form == 1 { "@" } else { "" })?;
                let n = slots.len();
                let r = *rest as usize;
                for (i, t) in slots.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    if r > 0 && i == n - r {
                        write!(f, "(")?;
                    }
                    write!(f, "{t}")?;
                    if r > 0 && i == n - 1 {
                        write!(f, ")*")?;
                    }
                }
                write!(f, "]")
            }
            Ty::Optional(t) => write!(f, "{t}?"),
            Ty::Hopefully(t) => write!(f, "~{t}"),
            Ty::Open(t, Beside::Anything) => write!(f, "{t}|…"),
            Ty::Open(t, Beside::Overload) => write!(f, "{t}|overload"),
            Ty::Union(a) => {
                for (i, t) in a.iter().enumerate() {
                    if i > 0 {
                        write!(f, "|")?;
                    }
                    write!(f, "{t}")?;
                }
                Ok(())
            }
            Ty::Rec { defs, root, .. } => {
                write!(f, "μ{root}.")?;
                for (i, d) in defs.iter().enumerate() {
                    write!(f, "{}T{i}={d}", if i > 0 { "; " } else { "<" })?;
                }
                write!(f, ">")
            }
            Ty::Back(i) => write!(f, "T{i}"),
            Ty::Object { on, inside } => write!(f, "{on}<{inside}>"),
            Ty::Other(s) => write!(f, "{}", s.text),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_engine_json() {
        let raw: Value = serde_json::from_str(r#"{"HashWithKeys": {"form": 0, "keys": {"Def": [["kids", {"Hopefully": {"Rec": {"defs": {"Def": [{"Sequence": {"form": 0, "rest": null, "slots": {"Def": [{"RecVar": 1}]}}}, {"HashWithKeys": {"form": 0, "keys": {"Def": [["kids", {"Hopefully": {"RecVar": 0}}], ["leaf", {"Hopefully": "Numeric"}]]}, "rest": null}}]}, "names": {"Def": [null, null]}, "root": 0}}}], ["leaf", {"Hopefully": "Numeric"}]]}, "rest": null}}"#).unwrap();
        let t = Ty::parse(&raw).unwrap();
        let back = Ty::parse(&t.to_json()).unwrap();
        assert_eq!(t, back);
    }

    #[test]
    fn expands_refs() {
        let raw: Value = serde_json::from_str(r#"{"Sequence": {"form": 0, "rest": null, "slots": {"Def": [{"HashWithKeys": {"form": 0, "keys": {"Def": [["a", "Numeric"]]}, "rest": null}}, {"HashWithKeys": {"form": 0, "keys": {"Ref": 0}, "rest": null}}]}}}"#).unwrap();
        let t = Ty::parse(&raw).unwrap();
        match t {
            Ty::Seq { slots, .. } => assert_eq!(slots[0], slots[1]),
            _ => panic!(),
        }
    }
}

impl Ty {
    /// The answer a bare query hands out (`Value::name_invocants`, no
    /// receiver asking): each invocant `FirstParam { package }` is the class
    /// `package`, and a union whose arms that makes equal holds one of them.
    pub fn settled(self, rules: &dyn crate::solver::graph::EngineRules) -> Ty {
        let fp = |s: &Opaque| -> Option<String> {
            let v = s.value.clone().or_else(|| rules.read_spelled(&s.text))?;
            rules.invocant_class(&v)
        };
        let b = |t: Box<Ty>| Box::new(t.settled(rules));
        match self {
            Ty::Other(s) => match fp(&s) {
                Some(p) => Ty::Class(p.into()),
                None => Ty::Other(s),
            },
            Ty::Hash { form, keys, rest, made } => Ty::Hash {
                form,
                made,
                keys: keys.into_iter().map(|(k, t)| (k, t.map(|t| t.settled(rules)))).collect(),
                rest: rest.map(|(k, v)| (b(k), b(v))),
            },
            Ty::Seq { form, slots, rest, made } => Ty::Seq { form, slots: slots.into_iter().map(|t| t.settled(rules)).collect(), rest, made },
            Ty::Object { on, inside } => Ty::Object { on: b(on), inside: b(inside) },
            Ty::Optional(t) => Ty::Optional(b(t)),
            Ty::Hopefully(t) => Ty::Hopefully(b(t)),
            Ty::Open(t, by) => Ty::Open(b(t), by),
            Ty::Union(arms) => {
                let mut arms: Vec<Ty> = arms.into_iter().map(|t| t.settled(rules)).collect();
                arms.sort();
                arms.dedup();
                match arms.len() {
                    1 => arms.pop().unwrap(),
                    _ => Ty::Union(arms),
                }
            }
            Ty::Rec { defs, root } => Ty::Rec { defs: defs.into_iter().map(|t| t.settled(rules)).collect(), root },
            t => t,
        }
    }
}
