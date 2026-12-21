//! TYPE: a mirror of the engine's `InferredType` as `--equiv-dump` writes it
//! (serde_json of `types.rs`). Shared lists (`{"Def": [..]}` / `{"Ref": n}`)
//! are expanded on the way in and written as `Def` on the way out.
//!
//! Only the variants the solver reasons about get their own arm; every other
//! variant (`Parametric`, `CodeRef`, `FirstParam`, `Branded`, `RefTagOf`,
//! `TypeConstraintOf`, `Pending`) is an opaque atom ([`Opaque`]) compared by
//! its JSON and carrying the value itself.

use serde_json::{json, Map, Value};

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Ty {
    /// A unit variant: `Numeric`, `String`, `Bool`, `HashRef`, `ArrayRef`,
    /// `Regexp`, `Unknown`, `Never`, `Undef`.
    Unit(String),
    Class(String),
    /// keys in key order; `None` = a proven key nothing types.
    Hash { form: u8, keys: Vec<(String, Option<Ty>)>, rest: Option<(Box<Ty>, Box<Ty>)> },
    /// slots = prefix ++ rest group ++ suffix; layout None = exact.
    Seq { form: u8, slots: Vec<Ty>, layout: Option<(u32, u32)> },
    Optional(Box<Ty>),
    Hopefully(Box<Ty>),
    Open(Box<Ty>),
    Union(Vec<Ty>),
    /// `of`: for each def, the unknowns whose value it is (presentation:
    /// what names the def in a label).
    Rec { defs: Vec<Ty>, root: u32, of: Tags },
    Back(u32),
    /// Any other variant, held whole ([`Opaque`]).
    Other(Opaque),
}

/// A value the solver holds whole, as an atom: named by its canonical
/// spelling, which it compares, orders and prints by, and carrying the
/// value itself for the rules to read (`graph::EngineRules`). A lab
/// document's atom has only its spelling until the rules read it.
#[derive(Clone)]
pub struct Opaque {
    pub text: String,
    pub value: Option<OpaqueValue>,
}

pub type OpaqueValue = std::sync::Arc<dyn std::any::Any + Send + Sync>;

impl Opaque {
    pub fn spelled(text: String) -> Opaque {
        Opaque { text, value: None }
    }

    pub fn of(text: String, value: OpaqueValue) -> Opaque {
        Opaque { text, value: Some(value) }
    }
}

impl std::fmt::Debug for Opaque {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(&self.text, f)
    }
}

impl PartialEq for Opaque {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text
    }
}

impl Eq for Opaque {}

impl PartialOrd for Opaque {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Opaque {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.text.cmp(&other.text)
    }
}

impl std::hash::Hash for Opaque {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        self.text.hash(h)
    }
}

/// Which unknowns each def of a recursion is the value of. Presentation
/// only, as the engine's def names are: two recursions that differ only in
/// it are one type, so it never splits a comparison.
#[derive(Debug, Clone, Default)]
pub struct Tags(pub Vec<Vec<u32>>);

impl PartialEq for Tags {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for Tags {}

impl PartialOrd for Tags {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Tags {
    fn cmp(&self, _: &Self) -> std::cmp::Ordering {
        std::cmp::Ordering::Equal
    }
}

impl std::hash::Hash for Tags {
    fn hash<H: std::hash::Hasher>(&self, _: &mut H) {}
}

/// What names a def by the unknowns it is the value of (`Tags`): its
/// engine `DefName` as JSON, or `None`.
pub type NameOf<'a> = &'a dyn Fn(&[u32]) -> Option<Value>;

pub fn unit(s: &str) -> Ty {
    Ty::Unit(s.to_string())
}

#[derive(Debug)]
pub struct TyErr(pub String);

fn err<T>(s: impl Into<String>) -> Result<T, TyErr> {
    Err(TyErr(s.into()))
}

/// Expand the shared-list wire form: every `{"Def": [..]}` becomes its list,
/// every `{"Ref": n}` the n-th list completed within the outermost shared
/// list that holds it (post-order, as the engine numbers them).
pub fn expand_shared(v: &Value) -> Result<Value, TyErr> {
    fn go(v: &Value, depth: u32, table: &mut Vec<Value>) -> Result<Value, TyErr> {
        match v {
            Value::Object(m) if m.len() == 1 && m.contains_key("Def") && m["Def"].is_array() => {
                let inner_depth = depth + 1;
                let mut own = Vec::new();
                let mut fresh = Vec::new();
                let t: &mut Vec<Value> = if depth == 0 { &mut fresh } else { table };
                for x in m["Def"].as_array().unwrap() {
                    own.push(go(x, inner_depth, t)?);
                }
                let list = Value::Array(own);
                if depth != 0 {
                    table.push(list.clone());
                }
                Ok(list)
            }
            Value::Object(m) if m.len() == 1 && m.contains_key("Ref") && m["Ref"].is_u64() => {
                if depth == 0 {
                    return err("a shared Ref outside any shared list");
                }
                let n = m["Ref"].as_u64().unwrap() as usize;
                table.get(n).cloned().ok_or_else(|| TyErr(format!("shared Ref {n} before its Def")))
            }
            Value::Object(m) => {
                let mut out = Map::new();
                for (k, x) in m {
                    out.insert(k.clone(), go(x, depth, table)?);
                }
                Ok(Value::Object(out))
            }
            Value::Array(a) => Ok(Value::Array(a.iter().map(|x| go(x, depth, table)).collect::<Result<_, _>>()?)),
            x => Ok(x.clone()),
        }
    }
    // Each outermost shared list numbers its own; `go` at depth 0 starts one.
    fn top(v: &Value) -> Result<Value, TyErr> {
        let mut t = Vec::new();
        go(v, 0, &mut t)
    }
    top(v)
}

fn list(v: &Value) -> Result<&Vec<Value>, TyErr> {
    v.as_array().ok_or_else(|| TyErr(format!("expected a list, got {v}")))
}

impl Ty {
    /// Nodes this type prints as a tree (heads, slots and back-references).
    pub fn size(&self) -> usize {
        1 + match self {
            Ty::Unit(_) | Ty::Class(_) | Ty::Back(_) | Ty::Other(_) => 0,
            Ty::Hash { keys, rest, .. } => {
                keys.iter().filter_map(|(_, t)| t.as_ref()).map(Ty::size).sum::<usize>()
                    + rest.as_ref().map_or(0, |(k, v)| k.size() + v.size())
            }
            Ty::Seq { slots, .. } => slots.iter().map(Ty::size).sum(),
            Ty::Optional(t) | Ty::Hopefully(t) | Ty::Open(t) => t.size(),
            Ty::Union(ts) => ts.iter().map(Ty::size).sum(),
            Ty::Rec { defs, .. } => defs.iter().map(Ty::size).sum(),
        }
    }

    /// From already-expanded JSON.
    pub fn from_json(v: &Value) -> Result<Ty, TyErr> {
        match v {
            Value::String(s) => Ok(Ty::Unit(s.clone())),
            Value::Object(m) if m.len() == 1 => {
                let (k, x) = m.iter().next().unwrap();
                match k.as_str() {
                    "ClassName" => Ok(Ty::Class(x.as_str().ok_or_else(|| TyErr("ClassName".into()))?.to_string())),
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
                        Ok(Ty::Hash { form, keys, rest })
                    }
                    "Sequence" => {
                        let form = x["form"].as_u64().unwrap_or(0) as u8;
                        let slots = list(&x["slots"])?.iter().map(Ty::from_json).collect::<Result<Vec<_>, _>>()?;
                        let layout = match &x["layout"] {
                            Value::Array(a) if a.len() == 2 => {
                                let (r, s) = (a[0].as_u64().unwrap_or(0) as u32, a[1].as_u64().unwrap_or(0) as u32);
                                // As the engine reads a layout: past its slots is exact.
                                (r > 0 && (r + s) as usize <= slots.len()).then_some((r, s))
                            }
                            _ => None,
                        };
                        Ok(Ty::Seq { form, slots, layout })
                    }
                    "Optional" => Ok(Ty::Optional(Box::new(Ty::from_json(x)?))),
                    "Hopefully" => Ok(Ty::Hopefully(Box::new(Ty::from_json(x)?))),
                    "Open" => Ok(Ty::Open(Box::new(Ty::from_json(x)?))),
                    "Union" => Ok(Ty::Union(list(x)?.iter().map(Ty::from_json).collect::<Result<_, _>>()?)),
                    "Rec" => {
                        let defs = list(&x["defs"])?.iter().map(Ty::from_json).collect::<Result<_, _>>()?;
                        Ok(Ty::Rec { defs, root: x["root"].as_u64().unwrap_or(0) as u32, of: Tags::default() })
                    }
                    "RecVar" => Ok(Ty::Back(x.as_u64().unwrap_or(0) as u32)),
                    _ => Ok(Ty::Other(Opaque::spelled(v.to_string()))),
                }
            }
            _ => Ok(Ty::Other(Opaque::spelled(v.to_string()))),
        }
    }

    /// Parse a TYPE from raw engine JSON (shared lists in wire form).
    pub fn parse(v: &Value) -> Result<Ty, TyErr> {
        Ty::from_json(&expand_shared(v)?)
    }

    pub fn to_json(&self) -> Value {
        self.to_json_named(None)
    }

    /// `to_json`, each recursion's defs named by `names` where it names
    /// them.
    pub fn to_json_named(&self, names: Option<NameOf<'_>>) -> Value {
        match self {
            Ty::Unit(s) => Value::String(s.clone()),
            Ty::Class(c) => json!({ "ClassName": c }),
            Ty::Hash { form, keys, rest } => {
                let ks: Vec<Value> = keys
                    .iter()
                    .map(|(k, v)| json!([k, v.as_ref().map(|t| t.to_json_named(names)).unwrap_or(Value::Null)]))
                    .collect();
                let rest = match rest {
                    None => Value::Null,
                    Some((k, v)) => json!({ "key": k.to_json_named(names), "value": v.to_json_named(names) }),
                };
                json!({ "HashWithKeys": { "form": form, "keys": { "Def": ks }, "rest": rest } })
            }
            Ty::Seq { form, slots, layout } => {
                let layout = match layout {
                    None => Value::Null,
                    Some((r, s)) => json!([r, s]),
                };
                json!({ "Sequence": { "form": form, "layout": layout, "slots": { "Def": slots.iter().map(|t| t.to_json_named(names)).collect::<Vec<_>>() } } })
            }
            Ty::Optional(t) => json!({ "Optional": t.to_json_named(names) }),
            Ty::Hopefully(t) => json!({ "Hopefully": t.to_json_named(names) }),
            Ty::Open(t) => json!({ "Open": t.to_json_named(names) }),
            Ty::Union(a) => json!({ "Union": a.iter().map(|t| t.to_json_named(names)).collect::<Vec<_>>() }),
            Ty::Rec { defs, root, of } => {
                let named: Vec<Value> = match names {
                    Some(name) => (0..defs.len()).map(|i| of.0.get(i).and_then(|t| name(t)).unwrap_or(Value::Null)).collect(),
                    None => Vec::new(),
                };
                let names_json = match named.iter().any(|n| !n.is_null()) {
                    true => json!({ "Def": named }),
                    false => Value::Null,
                };
                json!({ "Rec": { "defs": { "Def": defs.iter().map(|t| t.to_json_named(names)).collect::<Vec<_>>() }, "names": names_json, "root": root } })
            }
            Ty::Back(i) => json!({ "RecVar": i }),
            Ty::Other(s) => serde_json::from_str(&s.text).unwrap_or(Value::Null),
        }
    }
}

impl std::fmt::Display for Ty {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Ty::Unit(s) => write!(f, "{s}"),
            Ty::Class(c) => write!(f, "{c}"),
            Ty::Hash { form, keys, rest } => {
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
            Ty::Seq { form, slots, layout } => {
                write!(f, "{}[", if *form == 1 { "@" } else { "" })?;
                let n = slots.len();
                let (r, s) = layout.map(|(r, s)| (r as usize, s as usize)).unwrap_or((0, 0));
                for (i, t) in slots.iter().enumerate() {
                    if i > 0 {
                        write!(f, ", ")?;
                    }
                    if r > 0 && i == n - r - s {
                        write!(f, "(")?;
                    }
                    write!(f, "{t}")?;
                    if r > 0 && i == n - s - 1 {
                        write!(f, ")*")?;
                    }
                }
                write!(f, "]")
            }
            Ty::Optional(t) => write!(f, "{t}?"),
            Ty::Hopefully(t) => write!(f, "~{t}"),
            Ty::Open(t) => write!(f, "{t}|…"),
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
            Ty::Other(s) => write!(f, "{}", s.text),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_engine_json() {
        let raw: Value = serde_json::from_str(r#"{"HashWithKeys": {"form": 0, "keys": {"Def": [["kids", {"Hopefully": {"Rec": {"defs": {"Def": [{"Sequence": {"form": 0, "layout": null, "slots": {"Def": [{"RecVar": 1}]}}}, {"HashWithKeys": {"form": 0, "keys": {"Def": [["kids", {"Hopefully": {"RecVar": 0}}], ["leaf", {"Hopefully": "Numeric"}]]}, "rest": null}}]}, "names": {"Def": [null, null]}, "root": 0}}}], ["leaf", {"Hopefully": "Numeric"}]]}, "rest": null}}"#).unwrap();
        let t = Ty::parse(&raw).unwrap();
        let back = Ty::parse(&t.to_json()).unwrap();
        assert_eq!(t, back);
    }

    #[test]
    fn expands_refs() {
        let raw: Value = serde_json::from_str(r#"{"Sequence": {"form": 0, "layout": null, "slots": {"Def": [{"HashWithKeys": {"form": 0, "keys": {"Def": [["a", "Numeric"]]}, "rest": null}}, {"HashWithKeys": {"form": 0, "keys": {"Ref": 0}, "rest": null}}]}}}"#).unwrap();
        let t = Ty::parse(&raw).unwrap();
        match t {
            Ty::Seq { slots, .. } => assert_eq!(slots[0], slots[1]),
            _ => panic!(),
        }
    }
}

impl Ty {
    /// The same value with absence spelled where the engine keeps it: on
    /// the slot that holds a value, outermost, never inside a recursion's
    /// body. The solver keeps absence as a flag of the value, so a
    /// recursion whose value may be missing reads back as `μT. ~{..T..}`;
    /// the engine spells that `~μT. {..~T..}` (`T = ~T'`, `T' = {..~T'..}`),
    /// and one value has one spelling only if every reader writes it so.
    // TODO(open-into-binder): openness has two spellings the same way. A
    // value stored into itself and escaped reads `{ tail: (μT. {tail: T?}|…)? }`
    // or `μR. { tail: (R|…)? }`, and the closing graph picks by which path
    // built it; push the `|…` into the binder as absence is pushed out here.
    // Owner: the solver port thread.
    pub fn hope_outermost(self) -> Ty {
        fn hoped(t: Ty) -> Ty {
            match t {
                Ty::Hopefully(_) => t,
                Ty::Unit(ref u) if u == "Never" => t,
                t => Ty::Hopefully(Box::new(t)),
            }
        }
        /// `Back(i)` for each `i` in `which`, hoped; a nested recursion is
        /// a scope of its own.
        fn hope_backs(t: Ty, which: &[bool]) -> Ty {
            let b = |t: Box<Ty>| Box::new(hope_backs(*t, which));
            match t {
                Ty::Back(i) if which.get(i as usize).copied().unwrap_or(false) => Ty::Hopefully(Box::new(Ty::Back(i))),
                Ty::Hash { form, keys, rest } => Ty::Hash {
                    form,
                    keys: keys.into_iter().map(|(k, t)| (k, t.map(|t| hope_backs(t, which)))).collect(),
                    rest: rest.map(|(k, v)| (b(k), b(v))),
                },
                Ty::Seq { form, slots, layout } => Ty::Seq { form, slots: slots.into_iter().map(|t| hope_backs(t, which)).collect(), layout },
                Ty::Optional(t) => Ty::Optional(b(t)),
                Ty::Hopefully(t) => Ty::Hopefully(b(t)),
                Ty::Open(t) => Ty::Open(b(t)),
                Ty::Union(arms) => Ty::Union(arms.into_iter().map(|t| hope_backs(t, which)).collect()),
                t => t,
            }
        }
        let b = |t: Box<Ty>| Box::new(t.hope_outermost());
        match self {
            Ty::Hash { form, keys, rest } => Ty::Hash {
                form,
                keys: keys.into_iter().map(|(k, t)| (k, t.map(Ty::hope_outermost))).collect(),
                rest: rest.map(|(k, v)| (b(k), b(v))),
            },
            Ty::Seq { form, slots, layout } => Ty::Seq { form, slots: slots.into_iter().map(Ty::hope_outermost).collect(), layout },
            Ty::Optional(t) => Ty::Optional(b(t)),
            Ty::Open(t) => Ty::Open(b(t)),
            // a slot hoped and never written (`{ a: ~never }`) is a key that
            // may be absent and holds nothing when present: the mark is all
            // it says, so it stays (the registry's `Held` keeps it too)
            Ty::Hopefully(t) => match t.hope_outermost() {
                t @ Ty::Unit(_) if matches!(&t, Ty::Unit(u) if u == "Never") => Ty::Hopefully(Box::new(t)),
                t => hoped(t),
            },
            Ty::Union(arms) => Ty::Union(arms.into_iter().map(Ty::hope_outermost).collect()),
            Ty::Rec { defs, root, of } => {
                let mut defs: Vec<Ty> = defs.into_iter().map(Ty::hope_outermost).collect();
                let mut hoped_defs = vec![false; defs.len()];
                // A def that is only a hoped back-reference (`~Back`) would
                // take its mark back every round; no minimised graph writes
                // one, and the bound stops it if one ever does.
                for _ in 0..=defs.len() {
                    let now: Vec<bool> = defs.iter().map(|d| matches!(d, Ty::Hopefully(_))).collect();
                    if !now.iter().any(|h| *h) {
                        break;
                    }
                    defs = defs
                        .into_iter()
                        .map(|d| match d {
                            Ty::Hopefully(t) => *t,
                            d => d,
                        })
                        .map(|d| hope_backs(d, &now))
                        .map(Ty::hope_outermost)
                        .collect();
                    hoped_defs.iter_mut().zip(&now).for_each(|(h, n)| *h |= *n);
                }
                let rec = Ty::Rec { defs, root, of };
                match hoped_defs.get(root as usize).copied().unwrap_or(false) {
                    true => Ty::Hopefully(Box::new(rec)),
                    false => rec,
                }
            }
            t => t,
        }
    }

    /// The solver's absorbing top spelled as the engine's `Unknown`: both
    /// stand for any value, and the engine has no second spelling of it.
    /// Typed, so a class or a key that happens to be named `Top` keeps its
    /// name.
    pub fn engine_top(self) -> Ty {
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

    /// The answer a bare query hands out (`registry::settle_invocant` with no
    /// receiver): each method invocant `FirstParam { package }` is the class
    /// `package`, and a union whose arms that makes equal holds one of them.
    pub fn settled(self, rules: &dyn super::graph::EngineRules) -> Ty {
        let fp = |s: &Opaque| -> Option<String> {
            let v = s.value.clone().or_else(|| rules.read_spelled(&s.text))?;
            rules.invocant_class(&v)
        };
        let b = |t: Box<Ty>| Box::new(t.settled(rules));
        match self {
            Ty::Other(s) => match fp(&s) {
                Some(p) => Ty::Class(p),
                None => Ty::Other(s),
            },
            Ty::Hash { form, keys, rest } => Ty::Hash {
                form,
                keys: keys.into_iter().map(|(k, t)| (k, t.map(|t| t.settled(rules)))).collect(),
                rest: rest.map(|(k, v)| (b(k), b(v))),
            },
            Ty::Seq { form, slots, layout } => Ty::Seq { form, slots: slots.into_iter().map(|t| t.settled(rules)).collect(), layout },
            Ty::Optional(t) => Ty::Optional(b(t)),
            Ty::Hopefully(t) => Ty::Hopefully(b(t)),
            Ty::Open(t) => Ty::Open(b(t)),
            Ty::Union(arms) => {
                let mut arms: Vec<Ty> = arms.into_iter().map(|t| t.settled(rules)).collect();
                arms.sort();
                arms.dedup();
                match arms.len() {
                    1 => arms.pop().unwrap(),
                    _ => Ty::Union(arms),
                }
            }
            Ty::Rec { defs, root, of } => Ty::Rec { defs: defs.into_iter().map(|t| t.settled(rules)).collect(), root, of },
            t => t,
        }
    }
}
