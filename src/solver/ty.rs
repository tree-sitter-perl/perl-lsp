//! What the solver holds without looking into it ([`Opaque`]). `spelled` is
//! the TYPE the tests' documents and laws are written in.

use serde_json::{Map, Value};

#[cfg(test)]
mod spelled;
#[cfg(test)]
pub use spelled::*;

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

/// Expand the shared-list wire form: every `{"Def": [..]}` becomes its list,
/// every `{"Ref": n}` the n-th list completed within the outermost shared
/// list that holds it (post-order, as the engine numbers them). `None` for a
/// `Ref` with no such list.
pub fn expand_shared(v: &Value) -> Option<Value> {
    fn go(v: &Value, depth: u32, table: &mut Vec<Value>) -> Option<Value> {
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
                Some(list)
            }
            Value::Object(m) if m.len() == 1 && m.contains_key("Ref") && m["Ref"].is_u64() => {
                if depth == 0 {
                    return None;
                }
                let n = m["Ref"].as_u64().unwrap() as usize;
                table.get(n).cloned()
            }
            Value::Object(m) => {
                let mut out = Map::new();
                for (k, x) in m {
                    out.insert(k.clone(), go(x, depth, table)?);
                }
                Some(Value::Object(out))
            }
            Value::Array(a) => Some(Value::Array(a.iter().map(|x| go(x, depth, table)).collect::<Option<_>>()?)),
            x => Some(x.clone()),
        }
    }
    // Each outermost shared list numbers its own; `go` at depth 0 starts one.
    fn top(v: &Value) -> Option<Value> {
        let mut t = Vec::new();
        go(v, 0, &mut t)
    }
    top(v)
}
