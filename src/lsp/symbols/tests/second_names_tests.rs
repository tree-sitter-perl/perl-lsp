//! Writes through a second name of a place (a reference, a loop or
//! `map`/`grep` alias, an argument, a ternary target) and through the
//! spellings that rewrite a list (slices, `$#a`, `delete`), against what
//! perl said each variable held. perl ran once, by hand: its output is
//! frozen in `test_files/second_names/expected.tsv` beside the file it ran;
//! regenerate both together when a case is added. No oracle runs here.

use super::diagnostics_tests::parse_analysis;
use super::*;
use crate::model::file_analysis::{Held, InferredType};

const SOURCE: &str = include_str!("../../../../test_files/second_names/Gen.pm");
const EXPECTED: &str = include_str!("../../../../test_files/second_names/expected.tsv");

/// What perl found a variable holding.
#[derive(Debug, PartialEq)]
enum Holds {
    Undef,
    Num,
    Str,
    Ref(String),
    List(Vec<Holds>),
    Hash(Vec<(String, Holds)>),
}

fn holds(s: &str) -> Holds {
    match s {
        "undef" => Holds::Undef,
        "num" => Holds::Num,
        "str" => Holds::Str,
        _ if s.starts_with('[') => {
            let inner = &s[1..s.len() - 1];
            Holds::List(if inner.is_empty() { Vec::new() } else { inner.split(',').map(holds).collect() })
        }
        _ if s.starts_with('{') => {
            let inner = &s[1..s.len() - 1];
            Holds::Hash(match inner.is_empty() {
                true => Vec::new(),
                false => inner
                    .split(',')
                    .map(|kv| {
                        let (k, v) = kv.split_once('=').expect("k=v");
                        (k.to_string(), holds(v))
                    })
                    .collect(),
            })
        }
        _ => Holds::Ref(s.strip_prefix("ref:").expect("a ref").to_string()),
    }
}

/// Why a type that claims one value contradicts what was held. Only a
/// closed claim is judged: an open value, an unknown, a hoped value and
/// a union of several values claim nothing.
fn scalar_wrong(t: &InferredType, h: &Holds) -> Option<String> {
    let says = |what: &str| Some(format!("says {what}"));
    match t {
        InferredType::Optional(inner) if *h != Holds::Undef => scalar_wrong(inner, h),
        InferredType::Optional(_) => None,
        InferredType::Undef => (*h != Holds::Undef).then(|| "says Undef".to_string()),
        InferredType::Never => says("never"),
        InferredType::Numeric | InferredType::String | InferredType::Bool => (!matches!(h, Holds::Num | Holds::Str)).then(|| format!("says {t:?}")),
        InferredType::ClassName(c) => (*h != Holds::Ref(c.clone())).then(|| format!("says {c}")),
        InferredType::Sequence(_) | InferredType::ArrayRef => (*h != Holds::Ref("ARRAY".into())).then(|| "says a list".to_string()),
        InferredType::HashWithKeys { .. } | InferredType::HashRef => (!matches!(h, Holds::Ref(_))).then(|| "says a hash".to_string()),
        _ => None,
    }
}

fn slot_wrong(slot: &Held, h: &Holds) -> Option<String> {
    if slot.is_hoped() {
        return None;
    }
    scalar_wrong(&slot.open(), h)
}

fn list_wrong(t: &InferredType, held: &[Holds]) -> Option<String> {
    let InferredType::Sequence(seq) = t else { return None };
    if seq.is_exact() {
        if seq.prefix().len() != held.len() {
            return Some(format!("says {} elements, has {}", seq.prefix().len(), held.len()));
        }
        return seq.prefix().iter().zip(held).find_map(|(s, h)| slot_wrong(s, h).map(|w| format!("element {w}")));
    }
    // An open list whose every element is one type claims that type of each.
    match (seq.prefix(), seq.rest(), seq.suffix()) {
        ([], [each], []) => held.iter().find_map(|h| slot_wrong(each, h).map(|w| format!("every element {w}"))),
        _ => None,
    }
}

fn hash_wrong(t: &InferredType, held: &[(String, Holds)]) -> Option<String> {
    let InferredType::HashWithKeys { keys, rest: None, .. } = t else { return None };
    let keys = &keys.to_vec()[..];
    if let Some((k, _)) = held.iter().find(|(k, _)| !keys.iter().any(|(n, _)| n == k)) {
        return Some(format!("closed shape lacks key {k}"));
    }
    keys.iter().find_map(|(k, slot)| {
        let slot = slot.as_ref()?;
        match held.iter().find(|(n, _)| n == k) {
            None => (!slot.is_hoped()).then(|| format!("says key {k} present")),
            Some((_, h)) => slot_wrong(slot, h).map(|w| format!("key {k} {w}")),
        }
    })
}

/// Cases known to contradict perl, each with its TODO: the test fails when
/// one stops contradicting it, so the row is dropped here as it lands.
const KNOWN_GAPS: &[(&str, &str)] = &[];

/// The cases of one group, each checked against what perl said. The other
/// cases' subs are blanked to empty lines, so every probe keeps the line
/// `expected.tsv` names and each group builds only its own subs.
fn check(group: impl Fn(&str, &str) -> bool) {
    let rows: Vec<Vec<&str>> = EXPECTED.lines().filter(|l| !l.starts_with('#')).map(|r| r.split('\t').collect()).collect();
    let kept: std::collections::HashSet<&str> = rows.iter().filter(|c| group(c[1], c[2])).map(|c| c[0]).collect();
    assert!(!kept.is_empty(), "the group holds no case");
    let mut keep = true;
    let source: String = SOURCE
        .lines()
        .map(|l| {
            if let Some(id) = l.strip_prefix("sub ").and_then(|r| r.strip_suffix(" {")).filter(|id| id.starts_with('t')) {
                keep = kept.contains(id);
            }
            if keep { l } else { "" }
        })
        .collect::<Vec<_>>()
        .join("\n");
    let analysis = parse_analysis(&source);
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let lines: Vec<&str> = source.lines().collect();
    let warned: std::collections::HashSet<u32> = collect_diagnostics(&analysis, &idx, Default::default())
        .into_iter()
        .filter(|d| matches!(&d.code, Some(NumberOrString::String(c)) if c == "undef-deref" || c == "never-runs"))
        .map(|d| d.range.start.line)
        .collect();
    let mut wrong = Vec::new();
    for cols in rows.iter().filter(|c| kept.contains(c[0])) {
        let [id, kind, _, _, _, probe, held] = cols[..] else { panic!("row {cols:?}") };
        // perl itself died before the probe: there is nothing to judge.
        if held.starts_with("DIED:") {
            continue;
        }
        let line: usize = probe.parse::<usize>().expect("probe line") - 1;
        let held = holds(held);
        let var = match kind {
            "s" => "$x",
            "a" => "@a",
            _ => "%h",
        };
        // The probe reads the variable: `my $p = $x;`.
        let column = lines[line].find(var).expect("the probe names the variable");
        let at = crate::model::witnesses::ReadPoint::position(tree_sitter::Point { row: line, column });
        let claim = analysis.inferred_type_via_bag_ctx(var, at, Some(&idx));
        let why = claim.as_ref().and_then(|t| match &held {
            Holds::List(els) => list_wrong(t, els),
            Holds::Hash(kv) => hash_wrong(t, kv),
            h => scalar_wrong(t, h),
        });
        let known = KNOWN_GAPS.iter().any(|(k, _)| *k == id);
        match (why, known) {
            (Some(why), false) => wrong.push(format!("{id}: {claim:?} {why}")),
            (None, true) => wrong.push(format!("{id}: now agrees with perl; drop it from KNOWN_GAPS")),
            _ => {}
        }
        // A deref of the variable dies only where perl found it undef.
        if held != Holds::Undef && (line.saturating_sub(3)..line + 3).any(|l| warned.contains(&(l as u32))) {
            wrong.push(format!("{id}: warned, but it holds {held:?}"));
        }
    }
    assert!(wrong.is_empty(), "{} of the cases contradict perl:\n{}", wrong.len(), wrong.join("\n"));
}

/// `my $x;` and `my $x = undef;` before the write.
#[test]
fn writes_through_a_second_name_reach_an_undef_scalar() {
    check(|kind, init| kind == "s" && matches!(init, "bare" | "undef"));
}

/// A scalar holding a number or an object before the write.
#[test]
fn writes_through_a_second_name_reach_a_defined_scalar() {
    check(|kind, init| kind == "s" && !matches!(init, "bare" | "undef"));
}

#[test]
fn writes_through_a_second_name_reach_an_array() {
    check(|kind, _| kind == "a");
}

#[test]
fn writes_through_a_second_name_reach_a_hash() {
    check(|kind, _| kind != "s" && kind != "a");
}
