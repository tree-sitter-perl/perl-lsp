//! Each hand-made fixture in `fixtures/` solves to its expected least
//! solution (compared as regular trees), with no re-evaluation; every asked
//! unknown's answer is written in the fixture.
use crate::solver::graph::Beside;
use serde_json::Value;
use crate::solver::{graph, ir, ty};
use crate::model::file_analysis::SOLVER_RULES;
use crate::util::query_budget::{self as budget, Budgets, Cost, UNBOUNDED};

const FX: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/model/witnesses/solver/fixtures");

/// A TYPE in canonical spelling: two TYPEs denote the same regular tree
/// exactly when their canonical spellings are equal.
fn canonical(t: &ty::Ty) -> Option<ty::Ty> {
    let mut s = graph::Store::new(&SOLVER_RULES);
    let n = s.from_ty(t);
    s.finalize(&[n]).pop().flatten()
}

fn answer_ty(v: &Value) -> Option<ty::Ty> {
    match v {
        Value::Null => None,
        v => ty::Ty::parse(v.get("type").unwrap_or(v)).ok(),
    }
}

fn load(name: &str) -> Value {
    serde_json::from_str(&std::fs::read_to_string(format!("{FX}/{name}.eq.json")).unwrap()).unwrap()
}

fn check(name: &str, resist: usize) {
    let doc = load(name);
    let o = ir::run(&doc, &SOLVER_RULES).unwrap();
    assert_eq!(o.solve.equations_read, doc["equations"].as_array().unwrap().len() as u64);
    let n_res = o.solve.resist.len() + o.graph.resist.len();
    assert_eq!(n_res, resist, "{name}: resist {:?} {:?}", o.solve.resist, o.graph.resist);
    if let Some(exp) = doc.get("expect").and_then(|e| e.as_array()) {
        for pair in exp {
            let (k, want) = (&pair[0], answer_ty(&pair[1]));
            let got = o.answers.iter().find(|(kk, _)| kk == k).map(|(_, t)| t.clone()).expect("asked");
            let (g, w) = (got.as_ref().and_then(canonical), want.as_ref().and_then(canonical));
            assert_eq!(
                g, w,
                "{name} {k}:\n got  {}\n want {}",
                got.map(|t| t.to_string()).unwrap_or("null".into()),
                want.map(|t| t.to_string()).unwrap_or("null".into())
            );
        }
    }
    let asked = doc["asks"].as_array().map_or(0, Vec::len);
    let stated = doc.get("expect").and_then(|e| e.as_array()).map_or(0, Vec::len);
    assert_eq!(stated, asked, "{name}: every asked unknown has its answer written");
}

#[test]
fn tree_walk() {
    check("walk", 0)
}
#[test]
fn clique_of_four() {
    check("clique4", 0)
}
#[test]
fn accumulator() {
    check("acc", 0)
}
#[test]
fn t10_loop() {
    check("t10", 0)
}
#[test]
fn guarded_writes() {
    check("guarded", 0)
}
#[test]
fn tail_is_self() {
    check("tail", 0)
}
#[test]
fn no_base_case() {
    check("nobase", 0)
}
#[test]
fn stuck_send_in_fluent_chain() {
    check("fluent", 0)
}
#[test]
fn mutual_read() {
    check("mread", 0)
}
#[test]
// Once resisted (re-entry through a guard; a read path that walks down a written value); the
// rounds now solve both: X = {k: C|D}, Z = Numeric|{a: Numeric|{a: Numeric}, b: ~Numeric}.
fn former_resist_classes_solve() {
    check("resist", 0)
}

// Fable's review repros (lab/fixtures/fable-*): re-entry (c1), push+unshift
// loop (c3), key + computed-key write (c6), recursive list not null (r1),
// one write semantics (w1, w3).
#[test]
fn fable_reentry() {
    check("fable-c1", 0)
}
#[test]
fn fable_push_unshift() {
    check("fable-c3", 0)
}
#[test]
fn fable_key_and_computed_key() {
    check("fable-c6", 0)
}
#[test]
fn fable_recursive_list() {
    check("fable-r1", 0)
}
#[test]
fn fable_write_semantics() {
    check("fable-w1", 0);
    check("fable-w3", 0)
}
#[test]
fn fable_hoped_key_through_join() {
    check("fable-b2", 0)
}
#[test]
fn fable_no_silent_bottom() {
    check("fable-t2", 0)
}

/// `Arm::key_cmp` orders arms exactly as their printed keys do.
#[test]
fn arm_key_cmp_is_key_order() {
    use crate::solver::graph::{Arm, Slot};
    use crate::solver::value::ObjectOf;
    let s = |n| Slot { n };
    let keys = |ks: &[&str]| {
        let mut ks: Vec<_> = ks.iter().map(|k| (crate::solver::graph::Name::from(*k), s(1))).collect();
        ks.sort_by(|a, b| <(crate::solver::graph::Name, Slot) as crate::solver::keyed::Keyed>::order(&a.0, &b.0));
        crate::solver::graph::Keys::new(ks)
    };
    let mut arms = vec![
        Arm::Atom("Numeric".into()), Arm::Atom("HashRef".into()), Arm::Atom("{\"x\":1}".into()), Arm::Class(ObjectOf::or_below("Foo")), Arm::Class(ObjectOf::or_below("Bar::Baz")), Arm::Class(ObjectOf::exactly("Foo")),
        Arm::Hash { form: 0, keys: keys(&[]), rest: None, made: true }, Arm::Hash { form: 0, keys: keys(&["a"]), rest: None, made: true },
        Arm::Hash { form: 0, keys: keys(&["a", "b"]), rest: Some((s(1), s(2))), made: false }, Arm::Hash { form: 1, keys: keys(&["ab"]), rest: None, made: true },
        Arm::Hash { form: 0, keys: keys(&["a b", "z"]), rest: None, made: true }, Arm::Hash { form: 0, keys: keys(&["a\"q"]), rest: None, made: true },
        Arm::Hash { form: 0, keys: keys(&["a_1"]), rest: Some((s(1), s(2))), made: false },
        Arm::Hash { form: 10, keys: keys(&["a"]), rest: None, made: true }, Arm::Hash { form: 2, keys: keys(&["a"]), rest: None, made: true },
        Arm::Hash { form: 0, keys: keys(&["it's", "a\\b", "t\tab\n"]), rest: None, made: true }, Arm::Hash { form: 0, keys: keys(&["Europe/Berlin", "x.y-z"]), rest: None, made: true },
        Arm::Hash { form: 0, keys: keys(&["\u{e9}t\u{e9}", "e\u{301}", "\u{301}e", "\u{7f}", "\u{0}", "\u{1F600}"]), rest: Some((s(1), s(2))), made: false },
        Arm::Hash { form: 0, keys: keys(&["\u{200b}", "~"]), rest: None, made: true },
    ];
    for (f, n, r) in [(0u8, 0usize, 0u32), (0, 9, 1), (0, 10, 1), (1, 2, 0), (0, 12, 2), (0, 12, 10), (0, 1, 1), (0, 100, 0)] {
        arms.push(Arm::seq(f, vec![s(1); n], r, false));
    }
    for a in &arms {
        for b in &arms {
            assert_eq!(a.key_cmp(b), a.key().cmp(&b.key()), "{} vs {}", a.key(), b.key());
        }
    }
}

// ---- `Store::le` ----
// `Store::le` answers by meaning: the pairs below hold, the ones in `NOT`
// must not (a check that can only say yes proves nothing).

fn le(a: &str, b: &str) -> bool {
    let mut s = graph::Store::new(&SOLVER_RULES);
    let p = |s: &mut graph::Store, j: &str| {
        let v: serde_json::Value = serde_json::from_str(j).unwrap();
        s.from_ty(&answer_ty(&serde_json::json!({ "type": v })).unwrap())
    };
    let (x, y) = (p(&mut s, a), p(&mut s, b));
    s.le(x, y)
}

const SEQ_NSN: &str = r#"{"Sequence":{"form":0,"made":true,"rest":null,"slots":{"Def":["Numeric","String","Numeric"]}}}"#;
const SEQ_NN: &str = r#"{"Sequence":{"form":0,"made":true,"rest":null,"slots":{"Def":["Numeric","Numeric"]}}}"#;
const SEQ_NNN: &str = r#"{"Sequence":{"form":0,"made":true,"rest":null,"slots":{"Def":["Numeric","Numeric","Numeric"]}}}"#;
const SEQ_NSTAR: &str = r#"{"Sequence":{"form":0,"made":false,"rest":1,"slots":{"Def":["Numeric"]}}}"#;
const H_A: &str = r#"{"HashWithKeys":{"form":0,"made":true,"keys":{"Def":[["a","Numeric"]]},"rest":null}}"#;
const H_AB: &str = r#"{"HashWithKeys":{"form":0,"made":true,"keys":{"Def":[["a","Numeric"],["b","Numeric"]]},"rest":null}}"#;
const H_HOPE_A: &str = r#"{"HashWithKeys":{"form":0,"made":true,"keys":{"Def":[["a",{"Hopefully":"Numeric"}]]},"rest":null}}"#;
const H1_A: &str = r#"{"HashWithKeys":{"form":1,"made":true,"keys":{"Def":[["a","Numeric"]]},"rest":null}}"#;

#[test]
fn holds() {
    for (a, b) in [
        (r#""Bool""#, r#""Numeric""#),
        (r#""Undef""#, r#""Unknown""#),
        (H_A, r#""HashRef""#),
        (H_A, H_HOPE_A),
        (SEQ_NN, SEQ_NSTAR),
        (r#""Numeric""#, r#""Top""#),
        (r#"{"Optional":"Numeric"}"#, r#""Top""#),
        (r#"{"Hopefully":"Top"}"#, r#"{"Hopefully":"Top"}"#),
        (r#""Top""#, r#"{"Hopefully":"Top"}"#),
        // a whole value is present: a hash whose key may be missing is under top
        (H_HOPE_A, r#""Top""#),
        (r#"{"Union":["Numeric","String"]}"#, r#"{"Open":"String"}"#),
    ] {
        assert!(le(a, b), "{a} <= {b} should hold");
    }
    let u = format!(r#"{{"Union":[{SEQ_NN},{SEQ_NNN}]}}"#);
    assert!(le(SEQ_NN, &u));
}

#[test]
fn does_not_hold() {
    let u = format!(r#"{{"Union":[{SEQ_NN},{SEQ_NNN}]}}"#);
    for (a, b) in [
        (SEQ_NSN, u.as_str()),
        (SEQ_NSN, SEQ_NNN),
        (r#""String""#, r#""Numeric""#),
        (r#""Numeric""#, r#""Bool""#),
        (r#"{"ClassName":"Foo"}"#, r#"{"ClassName":"Bar"}"#),
        (r#"{"ClassName":"Foo"}"#, r#""HashRef""#),
        // a class and a hash ref overlap, neither under the other
        (r#""HashRef""#, r#"{"ClassName":"Foo"}"#),
        (r#""Undef""#, r#""Numeric""#),
        (r#"{"Optional":"Numeric"}"#, r#""Numeric""#),
        (r#"{"Open":"Numeric"}"#, r#""Numeric""#),
        (r#""Top""#, r#""Unknown""#),
        // top holds every arm and undef, never absence it does not say
        (r#"{"Hopefully":"Never"}"#, r#""Top""#),
        (r#"{"Hopefully":"Top"}"#, r#""Top""#),
        (
            r#"{"Sequence":{"form":0,"made":true,"rest":null,"slots":{"Def":[{"Hopefully":"Numeric"}]}}}"#,
            r#"{"Sequence":{"form":0,"made":true,"rest":null,"slots":{"Def":["Top"]}}}"#,
        ),
        (r#""Top""#, r#"{"Open":"Numeric"}"#),
        (H_A, H_AB),
        (H_HOPE_A, H_A),
        (H1_A, r#""HashRef""#),
        (SEQ_NSTAR, SEQ_NN),
        (r#""ArrayRef""#, SEQ_NSTAR),
    ] {
        assert!(!le(a, b), "{a} <= {b} must not hold");
    }
}

// ---- a value held in the solver's cells reads back as itself ----
#[test]
fn a_value_reads_back_from_its_cells_as_itself() {
    use crate::model::file_analysis::{EngineKinds, InferredType};
    for j in [
        r#""Numeric""#,
        r#"{"Hopefully":"Unknown"}"#,
        r#"{"Open":[{"Sequence":{"form":0,"made":false,"rest":1,"slots":{"Def":["Numeric","String"]}}},"Anything"]}"#,
        // undef is said beside an overload, which anything swallows
        r#"{"Open":["Numeric","Overload"]}"#,
        r#"{"Open":[{"Optional":"Numeric"},"Overload"]}"#,
        r#"{"HashWithKeys":{"form":0,"made":false,"keys":{"Def":[["a",{"Hopefully":"Numeric"}]]},"rest":{"key":"String","value":"String"}}}"#,
        r#"{"Union":["Numeric",{"ClassName":"Foo"}]}"#,
        // a class and a key named like the solver's top keep their names
        r#"{"ClassName":"Top"}"#,
        r#"{"HashWithKeys":{"form":0,"made":true,"keys":{"Def":[["Top","Numeric"]]},"rest":null}}"#,
        // a tree whose nodes hold lists of nodes, met first at the list
        r#"{"HashWithKeys":{"form":0,"made":true,"keys":{"Def":[["kids",{"Hopefully":{"Rec":{"defs":{"Def":[{"HashWithKeys":{"form":0,"made":true,"keys":{"Def":[["kids",{"Hopefully":{"RecVar":1}}],["leaf","Numeric"]]},"rest":null}},{"Sequence":{"form":0,"made":false,"rest":1,"slots":{"Def":[{"RecVar":0}]}}}]},"names":null,"root":1}}}],["leaf","Numeric"]]},"rest":null}}"#,
    ] {
        let t: InferredType = serde_json::from_str(j).unwrap();
        let mut s = graph::Store::new(&SOLVER_RULES);
        let n = s.from_ty(&ty::Ty::parse(&serde_json::from_str(j).unwrap()).unwrap());
        assert_eq!(s.read_back::<EngineKinds>(&[n], &[], &crate::solver::value::named::Names::brought()), [Some(t)], "{j}");
    }
}
#[test]
fn values_of_a_self_joined_list_settle() {
    check("hoist-values", 0)
}
#[test]
fn values_of_a_list_holding_its_own_first_value_close() {
    check("values-of-own-ref", 0)
}

// ---- a lazy right side as a term ----

/// A lazy right side the system carries stays itself, and anything to
/// whatever looks into it: a read off it, a guard on it and a write
/// through it treat it as an open value.
#[test]
fn a_lazy_term_is_carried_and_reads_anything() {
    use graph::Step;
    let mut s = graph::Store::new(&SOLVER_RULES);
    // A lazy right side is never spelled outside the query that laid it, so
    // the solver holds it only as the engine hands it over, value and all.
    let term = crate::model::witnesses::LazyRhs {
        bag: crate::model::witnesses::BagId::Unnamed,
        file: None,
        expr: crate::model::witnesses::WitnessAttachment::Expression(crate::model::witnesses::RefIdx(0)),
        slot: None,
        point: None,
        arity: crate::model::witnesses::ArgCount::NoCall,
        demand: None,
        receiver: None,
        args: Default::default(),
        opened: false,
        past: Default::default(),
    };
    let value = crate::model::file_analysis::InferredType::Lazy(term.into());
    let lazy = s.opaque(&ty::Opaque::of(r#"{"Lazy":0}"#.to_string(), std::sync::Arc::new(value)));
    let num = s.atom("Numeric");
    let j = s.join(&[lazy, num]);
    let key = s.read(lazy, &[Step::P(graph::PStep::HashKey("a".into()))]);
    s.settle();
    let tys = s.finalize(&[j, key]);
    let show = |t: &Option<ty::Ty>| t.as_ref().map(|t| t.to_json().to_string()).unwrap_or_default();
    assert!(show(&tys[0]).contains(r#"{"Lazy":0}"#), "carried: {}", show(&tys[0]));
    assert_eq!(show(&tys[1]), r#"{"Hopefully":"Unknown"}"#, "a read off it reads anything: {}", show(&tys[1]));
}
#[test]
fn escape_through_a_computed_key_opens_the_rest() {
    check("escape-any-key-rest", 0)
}

/// `ProjectionStep::Constructed` in the solver builds each arm's object as
/// the engine does (`InferredType::new_object`): an object or class keeps
/// its class, a `ref` string builds the class it spells, an arm naming no
/// class opens the value; a value that constructs itself round a cycle
/// closes on what it starts from.
#[test]
fn constructed_builds_each_arms_object() {
    use crate::model::file_analysis::{InferredType, RefTagFn, Span};
    let at = tree_sitter::Point::new(0, 0);
    let tag = InferredType::RefTagOf {
        subject: None,
        site: crate::model::witnesses::HeldSite::new(crate::model::witnesses::SourceMark::of(b""), Span { start: at, end: at }),
        via: RefTagFn::Ref,
        of: None,
        names: Some(Box::new(InferredType::ClassName("B".into()))),
    };
    let ty = |t: &InferredType| serde_json::json!({ "ty": serde_json::to_value(t).unwrap() });
    let proj = |x: u32| serde_json::json!({ "project": { "base": { "x": x }, "step": "Constructed" } });
    let doc = serde_json::json!({
        "ir_version": 1,
        "path": "constructed",
        "unknowns": [
            { "id": 0, "scc": 0, "label": "x0", "engine_known": true, "engine": null },
            { "id": 1, "scc": 0, "label": "x1", "engine_known": true, "engine": null },
            { "id": 2, "scc": 1, "label": "x2", "engine_known": true, "engine": null },
            { "id": 3, "scc": 1, "label": "x3", "engine_known": true, "engine": null },
        ],
        "sccs": [
            { "id": 0, "unknowns": [0, 1], "canonical_order": [0, 1], "heads": [] },
            { "id": 1, "unknowns": [2, 3], "canonical_order": [2, 3], "heads": [] },
        ],
        "equations": [
            { "x": 0, "term": { "join": [ty(&InferredType::ClassName("A".into())), ty(&tag)] } },
            { "x": 1, "term": proj(0) },
            { "x": 2, "term": { "join": [ty(&InferredType::ClassName("A".into())), ty(&InferredType::String), proj(3)] } },
            { "x": 3, "term": proj(2) },
        ],
        "asks": [
            { "key": "x1", "x": 1, "engine": null },
            { "key": "x3", "x": 3, "engine": null },
        ],
    });
    let o = ir::run(&doc, &SOLVER_RULES).unwrap();
    let got = |k: &str| o.answers.iter().find(|(kk, _)| kk == k).and_then(|(_, t)| t.clone()).map(|t| t.to_json());
    assert_eq!(got("x1"), Some(serde_json::json!({ "Union": [{ "ClassName": "A" }, { "ClassName": "B" }] })));
    assert_eq!(got("x3"), Some(serde_json::json!({ "Open": { "ClassName": "A" } })));
}

/// `my $class = ref $self` over a value the solver holds: the tag spells
/// the class of each arm, and building on it builds that class, round a
/// cycle too; two classes spell both, and an arm that says no class leaves the
/// others spelled, open: one more arm never takes a class away.
#[test]
fn a_ref_tag_spells_the_class_of_a_held_value() {
    use crate::model::file_analysis::{InferredType, RefTagFn, Span};
    use crate::model::witnesses::ProjectionStep;
    let at = tree_sitter::Point::new(3, 4);
    let site = crate::model::witnesses::HeldSite::new(crate::model::witnesses::SourceMark::of(b""), Span { start: at, end: at });
    let step = serde_json::to_value(ProjectionStep::RefTag { via: RefTagFn::Ref, site, subject: None }).unwrap();
    let ty = |t: &InferredType| serde_json::json!({ "ty": serde_json::to_value(t).unwrap() });
    let tag = |x: u32| serde_json::json!({ "project": { "base": { "x": x }, "step": step.clone() } });
    let new = |t: serde_json::Value| serde_json::json!({ "project": { "base": t, "step": "Constructed" } });
    let doc = serde_json::json!({
        "ir_version": 1,
        "path": "ref-tag",
        "unknowns": [
            { "id": 0, "scc": 0, "label": "x0", "engine_known": true, "engine": null },
            { "id": 1, "scc": 0, "label": "x1", "engine_known": true, "engine": null },
            { "id": 2, "scc": 1, "label": "x2", "engine_known": true, "engine": null },
        ],
        "sccs": [
            { "id": 0, "unknowns": [0, 1], "canonical_order": [0, 1], "heads": [] },
            { "id": 1, "unknowns": [2], "canonical_order": [2], "heads": [] },
        ],
        "equations": [
            // $x = A->new; loop: $x = (ref $x)->new
            { "x": 0, "term": { "join": [ty(&InferredType::ClassName("A".into())), { "x": 1 }] } },
            { "x": 1, "term": new(tag(0)) },
            { "x": 2, "term": tag(0) },
        ],
        "asks": [
            { "key": "x0", "x": 0, "engine": null },
            { "key": "x2", "x": 2, "engine": null },
        ],
    });
    let o = ir::run(&doc, &SOLVER_RULES).unwrap();
    let got = |k: &str| o.answers.iter().find(|(kk, _)| kk == k).and_then(|(_, t)| t.clone()).map(|t| t.to_json());
    assert_eq!(got("x0"), Some(serde_json::json!({ "ClassName": "A" })));
    let spelled = InferredType::ClassName("A".into()).ref_tag(RefTagFn::Ref, site, None, &crate::model::file_analysis::Unordered);
    assert_eq!(got("x2"), Some(serde_json::to_value(&spelled).unwrap()));
    let two = crate::model::file_analysis::join(
        &InferredType::ClassName("A".into()),
        &InferredType::ClassName("B".into()),
        &crate::model::file_analysis::Unordered,
    );
    assert!(matches!(two.ref_tag(RefTagFn::Ref, site, None, &crate::model::file_analysis::Unordered), InferredType::RefTagOf { names: Some(n), .. } if *n == two));
    let unblessed = crate::model::file_analysis::join(&InferredType::ClassName("A".into()), &InferredType::HashRef, &crate::model::file_analysis::Unordered);
    let a_or_more = InferredType::Open(Box::new(InferredType::ClassName("A".into())), Beside::Anything);
    assert!(matches!(unblessed.ref_tag(RefTagFn::Ref, site, None, &crate::model::file_analysis::Unordered), InferredType::RefTagOf { names: Some(n), .. } if *n == a_or_more));
    assert!(matches!(InferredType::HashRef.ref_tag(RefTagFn::Ref, site, None, &crate::model::file_analysis::Unordered), InferredType::RefTagOf { names: None, .. }));
    let text = InferredType::Numeric.ref_tag(RefTagFn::Ref, site, None, &crate::model::file_analysis::Unordered);
    assert!(matches!(&text, InferredType::RefTagOf { names: Some(n), .. } if **n == InferredType::text("")), "a number is no reference: {text:?}");
    assert_eq!((text.spelled_class().cloned(), text.new_object()), (None, None), "which names no class");
}

/// `ref` gives a string whatever it is asked of, a value that may be
/// anything included.
#[test]
fn a_ref_tag_of_anything_is_a_string() {
    use crate::model::file_analysis::{InferredType, RefTagFn, Span, Unordered};
    let at = tree_sitter::Point::new(3, 4);
    let site = crate::model::witnesses::HeldSite::new(crate::model::witnesses::SourceMark::of(b""), Span { start: at, end: at });
    let step = serde_json::to_string(&crate::model::witnesses::ProjectionStep::RefTag { via: RefTagFn::Ref, site, subject: None }).unwrap();
    let mut s = graph::Store::new(&SOLVER_RULES);
    let top = s.top;
    let tag = s.read(top, &[graph::Step::P(graph::PStep::RefTag(ty::Opaque::spelled(step)))]);
    s.settle();
    let given = s.finalize(&[tag])[0].clone().map(|t| t.to_json());
    let spelled = InferredType::Unknown.ref_tag(RefTagFn::Ref, site, None, &Unordered);
    assert_eq!(given, Some(serde_json::to_value(&spelled).unwrap()));
}

/// Two `ref` strings of one place are one string: the classes of both, `''`
/// adding nothing to a class (`undef` gives it), and any other text leaving
/// the class open. Each says more than either of the two did.
#[test]
fn two_ref_tags_of_one_place_are_one_string() {
    use crate::model::file_analysis::{InferredType as T, ListForm, RefTagFn, SharedKeys, Span, Unordered};
    let at = tree_sitter::Point::new(3, 4);
    let site = crate::model::witnesses::HeldSite::new(crate::model::witnesses::SourceMark::of(b""), Span { start: at, end: at });
    let tag = |t: &T| t.ref_tag(RefTagFn::Ref, site, None, &Unordered);
    let class = |c: &str| T::ClassName(c.into());
    let a_or_more = T::Open(Box::new(class("A")), Beside::Anything);
    let unblessed = T::HashWithKeys { keys: SharedKeys::in_order(vec![]), rest: None, form: ListForm::Ref, made: true };
    for (one, two, names) in [
        (T::Undef, class("A"), Some(class("A"))),
        (unblessed.clone(), class("A"), Some(a_or_more.clone())),
        (T::HashRef, class("A"), Some(a_or_more)),
        (T::Undef, T::HashRef, None),
        (unblessed, T::HashRef, None),
    ] {
        for (a, b) in [(tag(&one), tag(&two)), (tag(&two), tag(&one))] {
            let joined = a.tags_joined(&b).expect("one place");
            let T::RefTagOf { names: said, .. } = &joined else { panic!("{joined:?}") };
            assert_eq!(said.as_deref(), names.as_ref(), "{one:?} and {two:?}");
            for part in [a, b] {
                assert!(part == joined || part.tag_rank() < joined.tag_rank(), "{part:?} to {joined:?}");
            }
        }
    }
}

/// `my $n = { a => $v }; $n->{tail} = $n`: the value is the container the
/// write lands in, which exists as its base does, so the write is laid at
/// once and the slot reads the container exactly (`μ`), not no value.
#[test]
fn a_self_store_through_a_held_value_is_a_recursion() {
    for label in ["aux1", "frame1"] {
        let doc = serde_json::json!({
            "ir_version": 2,
            "path": "self-store",
            "unknowns": [
                { "id": 0, "scc": 0, "label": "aux0", "engine_known": false, "engine": null },
                { "id": 1, "scc": 0, "label": label, "engine_known": false, "engine": null },
            ],
            "sccs": [{ "id": 0, "unknowns": [0, 1], "canonical_order": [0, 1], "heads": [] }],
            "equations": [
                { "x": 0, "term": { "extend": {
                    "base": { "ty": { "HashWithKeys": { "form": 0, "made": true, "keys": { "Def": [["a", "Numeric"]] }, "rest": null } } },
                    "hops": [{ "Hash": "tail" }],
                    "replaces": true,
                    "value": { "x": 1 },
                } } },
                { "x": 1, "term": { "x": 0 } },
            ],
            "asks": [{ "key": "aux0", "x": 0, "engine": null }],
        });
        let o = ir::run(&doc, &SOLVER_RULES).unwrap();
        let got = o.answers.iter().find(|(k, _)| k == "aux0").and_then(|(_, t)| t.clone()).map(|t| t.to_json());
        let got = got.expect("a value");
        let tail = &got["HashWithKeys"]["keys"]["Def"][1];
        assert_eq!(tail[0], "tail", "{label}: {got}");
        assert!(tail[1].to_string().contains("RecVar") && !tail[1].to_string().contains("\"Open\""), "{label}: the slot is the container, exactly: {got}");
    }
}

/// `for (@tags) { $self->{d}{$_} = 1 } $self->{twig} = $self; return $self`:
/// the value stored is the container after later writes onto it, which is
/// still the same container, so the store is laid and reads μ.
#[test]
fn a_self_store_through_later_writes_is_a_recursion() {
    let doc = serde_json::json!({
        "ir_version": 2,
        "path": "self-store-later",
        "unknowns": [
            { "id": 0, "scc": 0, "label": "frame0", "engine_known": false, "engine": null },
            { "id": 1, "scc": 0, "label": "aux1", "engine_known": false, "engine": null },
            { "id": 2, "scc": 0, "label": "aux2", "engine_known": false, "engine": null },
        ],
        "sccs": [{ "id": 0, "unknowns": [0, 1, 2], "canonical_order": [0, 1, 2], "heads": [] }],
        "equations": [
            { "x": 0, "term": { "x": 1 } },
            { "x": 1, "term": { "extend": { "base": { "x": 2 }, "hops": ["Unknown"], "replaces": false, "value": null } } },
            { "x": 2, "term": { "extend": {
                "base": { "ty": { "HashWithKeys": { "form": 0, "made": true, "keys": { "Def": [["d", "HashRef"]] }, "rest": null } } },
                "hops": [{ "Hash": "twig" }],
                "replaces": true,
                "value": { "x": 0 },
            } } },
        ],
        "asks": [{ "key": "frame0", "x": 0, "engine": null }],
    });
    let o = ir::run(&doc, &SOLVER_RULES).unwrap();
    let got = o.answers.iter().find(|(k, _)| k == "frame0").and_then(|(_, t)| t.clone()).map(|t| t.to_json());
    let got = got.expect("a value");
    assert!(got.to_string().contains("twig") && got.to_string().contains("RecVar"), "{got}");
}

/// XML::Twig's `new` as its stored row spells it: the value stored is the
/// frame's answer, a join of guard steps (`Admits`) over the container and
/// a later write onto it. A narrowing of the container is still the
/// container, so the store is laid and reads μ.
#[test]
fn a_self_store_through_a_guard_step_is_a_recursion() {
    let admits = |x: u32| serde_json::json!({ "project": { "base": { "x": x }, "step": { "Admits": { "Ref": { "rep": "Hash", "strings": false, "undef": "Vivifies", "objects": true } } } } });
    let doc = serde_json::json!({
        "ir_version": 2,
        "path": "self-store-guard",
        "unknowns": [
            { "id": 0, "scc": 0, "label": "frame0", "engine_known": false, "engine": null },
            { "id": 1, "scc": 0, "label": "aux1", "engine_known": false, "engine": null },
            { "id": 2, "scc": 0, "label": "aux2", "engine_known": false, "engine": null },
            { "id": 3, "scc": 0, "label": "aux3", "engine_known": false, "engine": null },
        ],
        "sccs": [{ "id": 0, "unknowns": [0, 1, 2, 3], "canonical_order": [0, 1, 2, 3], "heads": [] }],
        "equations": [
            { "x": 0, "term": { "join": [admits(1), admits(3)] } },
            { "x": 1, "term": { "extend": { "base": { "x": 3 }, "hops": ["Unknown"], "replaces": false, "value": null } } },
            { "x": 3, "term": { "extend": {
                "base": { "ty": { "HashWithKeys": { "form": 0, "made": true, "keys": { "Def": [["h", "Numeric"]] }, "rest": null } } },
                "hops": [{ "Hash": "twig" }],
                "replaces": true,
                "value": { "x": 0 },
            } } },
            { "x": 2, "term": { "x": 3 } },
        ],
        "asks": [{ "key": "frame0", "x": 0, "engine": null }],
    });
    let o = ir::run(&doc, &SOLVER_RULES).unwrap();
    let got = o.answers.iter().find(|(k, _)| k == "frame0").and_then(|(_, t)| t.clone()).map(|t| t.to_json());
    let got = got.expect("a value");
    assert!(got.to_string().contains("twig") && got.to_string().contains("RecVar"), "{got}");
}

#[test]
fn an_escape_over_a_recursive_hash_settles() {
    check("escape-over-mu", 0)
}

/// `acc`'s cycle solved as one query's work under `budgets`: the outcome, and
/// what the query was charged.
fn solve_in_a_query(budgets: Budgets) -> (Result<ir::Outcome, crate::solver::solve::Refusal>, Cost) {
    budget::with_budgets(budgets, || {
        let _q = budget::enter();
        let out = ir::run(&load("acc"), &SOLVER_RULES);
        (out, budget::used())
    })
}

#[test]
fn a_solve_charges_its_query_work_and_bytes() {
    let (out, used) = solve_in_a_query(Budgets::UNBOUNDED);
    assert!(out.is_ok());
    assert!(used.work > 0 && used.bytes > 0, "{used:?}");
}

/// A store its query cannot pay for refuses: no answer, not a partial one.
#[test]
fn a_solve_out_of_work_answers_nothing() {
    let (out, _) = solve_in_a_query(Budgets { work: 1, bytes: UNBOUNDED });
    assert!(matches!(out, Err(crate::solver::solve::Refusal::Spent)));
}

#[test]
fn a_solve_out_of_bytes_answers_nothing() {
    let (out, _) = solve_in_a_query(Budgets { work: UNBOUNDED, bytes: 1 });
    assert!(matches!(out, Err(crate::solver::solve::Refusal::Spent)));
}

/// Nothing names the parts of an object held whole, so a key read off the
/// invocant is anything, and may be absent. Read as nothing, a call on it
/// has no value. A code reference has no keys: the read dies.
#[test]
fn a_part_of_an_object_held_whole_reads_as_anything() {
    use crate::model::file_analysis::{opaque_text, InferredType};
    let mut s = graph::Store::new(&SOLVER_RULES);
    let mut key_of = |t: InferredType| {
        let text = opaque_text(&t).expect("a closed value has a spelling");
        let held = s.opaque(&ty::Opaque::of(text, std::sync::Arc::new(t)));
        let part = s.read(held, &[graph::Step::P(graph::PStep::HashKey("k".into()))]);
        s.settle();
        s.finalize(&[part]).pop().flatten().map(|t| t.to_json().to_string())
    };
    let invocant = key_of(InferredType::FirstParam { package: "Foo".into() });
    let code = key_of(InferredType::CodeRef { return_edge: None });
    assert_eq!(invocant.as_deref(), Some(r#"{"Hopefully":"Unknown"}"#));
    assert_eq!(code, None);
}

/// A bare name is spelled without its serde tree, and as that tree spells it:
/// the two are one atom, and sort among a union's arms alike.
#[test]
fn a_name_is_spelled_as_its_serde_form() {
    use crate::model::file_analysis::{opaque_text, InferredType};
    let spelled = |pass| opaque_text(&InferredType::pending(pass));
    assert_eq!(spelled(7).as_deref(), Some(r#"{"Pending":{"pass":7}}"#));
    assert_eq!(spelled(1 << 30).as_deref(), Some(r#"{"Pending":{"pass":1073741824}}"#));
}

/// A join that changes a value raises its rank (`Store::commit` asserts it in
/// every build), however many strings one arm takes in. A class takes in
/// nothing.
#[test]
fn the_rank_rises_over_every_name_a_join_drops() {
    use crate::model::file_analysis::{opaque_text, InferredType as T, Mark, ParametricType, RefTagFn, Span};
    let tag = |row: usize, names: Option<&str>| {
        let p = tree_sitter::Point { row, column: 0 };
        T::RefTagOf { subject: None, site: crate::model::witnesses::HeldSite::new(crate::model::witnesses::SourceMark::of(b""), Span { start: p, end: p }), via: RefTagFn::Ref, of: None, names: names.map(|c| Box::new(T::ClassName(c.into()))) }
    };
    let invocant = |c: &str| T::FirstParam { package: c.into() };
    let instance = |c: &str| T::Parametric(ParametricType::Instance { base: c.into(), args: vec![] });
    let marked = |c: &str| {
        let mark = Mark { ns: "x".into(), key: "k".into(), value: "v".into(), scope: Default::default() };
        T::branded(T::ClassName(c.into()), vec![mark])
    };
    let class = |c: &str| T::ClassName(c.into());
    let held = |s: &mut graph::Store, t: T| match t {
        T::String => s.atom("String"),
        T::ClassName(c) => s.object(&c),
        t => {
            let text = opaque_text(&t).expect("a closed value has a spelling");
            s.opaque(&ty::Opaque::of(text, std::sync::Arc::new(t)))
        }
    };
    // Each value changes the join of those before it, leaving `arms`.
    for (arms, steps) in [
        (1, vec![tag(1, None), tag(2, None), tag(3, Some("Leaf")), tag(4, Some("Sib")), T::String]),
        (6, vec![tag(1, Some("Leaf")), tag(2, Some("Leaf")), invocant("Leaf"), instance("Leaf"), marked("Leaf"), class("Leaf")]),
        (6, vec![tag(1, Some("Twig")), tag(2, Some("Sib")), class("Twig"), invocant("Leaf"), instance("Sib"), class("Node")]),
    ] {
        let mut s = graph::Store::with_config(graph::SolveConfig { rules: graph::LangRules::PERL, ..graph::SolveConfig::new(&SOLVER_RULES) });
        let mut acc = graph::Val::default();
        for step in steps {
            let shown = format!("{step:?}");
            let n = held(&mut s, step);
            let v = s.force(n);
            let more = s.join_vals(&acc, &v);
            assert!(s.rank(&more) > s.rank(&acc), "{shown}: {:?} -> {:?}\n  {acc:?}\n  {more:?}", s.rank(&acc), s.rank(&more));
            acc = more;
        }
        assert_eq!(acc.arms.len(), arms, "{acc:?}");
    }
}

/// A reference that names one more cell ranks higher, though it is still one
/// arm.
#[test]
fn the_rank_rises_with_the_cells_a_reference_names() {
    let mut s = graph::Store::new(&SOLVER_RULES);
    let cells = [s.atom("Numeric"), s.class("Leaf"), s.undef];
    let mut acc = graph::Val::default();
    for n in cells {
        let one = graph::Val { arms: crate::solver::arms::Arms::one(graph::Arm::Loc { hash: true, cell: graph::Slot { n }, made: crate::solver::graph::Maker::Held }), ..graph::Val::default() };
        let more = s.join_vals(&acc, &one);
        assert!(s.rank(&more) > s.rank(&acc), "{:?} -> {:?}\n  {acc:?}\n  {more:?}", s.rank(&acc), s.rank(&more));
        assert_eq!(more.arms.len(), 1, "{more:?}");
        acc = more;
    }
}


