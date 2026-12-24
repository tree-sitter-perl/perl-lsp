//! Each hand-made fixture in `fixtures/` solves to its expected least
//! solution (compared as regular trees), with no re-evaluation, and the
//! same answers under shuffled elimination orders.
use serde_json::Value;
use crate::solver::{graph, ir, ty};
use crate::model::file_analysis::SOLVER_RULES;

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
    let o = ir::run(&doc, None, &SOLVER_RULES).unwrap();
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
    let base = ir::every_json(&o);
    for seed in 1..=16u64 {
        let o2 = ir::run(&doc, Some(seed.wrapping_mul(0x9E3779B97F4A7C15) | 1), &SOLVER_RULES).unwrap();
        assert_eq!(ir::every_json(&o2), base, "{name}: order dependence under seed {seed}");
    }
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
    let s = |n| Slot { n };
    let keys = |ks: &[&str]| ks.iter().map(|k| (crate::solver::graph::Name::from(*k), s(1))).collect::<Vec<_>>();
    let mut arms = vec![
        Arm::Atom("Numeric".into()), Arm::Atom("HashRef".into()), Arm::Atom("{\"x\":1}".into()), Arm::Class("Foo".into()), Arm::Class("Bar::Baz".into()),
        Arm::Hash { form: 0, keys: keys(&[]), rest: None }, Arm::Hash { form: 0, keys: keys(&["a"]), rest: None },
        Arm::Hash { form: 0, keys: keys(&["a", "b"]), rest: Some((s(1), s(2))) }, Arm::Hash { form: 1, keys: keys(&["ab"]), rest: None },
        Arm::Hash { form: 0, keys: keys(&["a b", "z"]), rest: None }, Arm::Hash { form: 0, keys: keys(&["a\"q"]), rest: None },
        Arm::Hash { form: 0, keys: keys(&["a_1"]), rest: Some((s(1), s(2))) },
        Arm::Hash { form: 10, keys: keys(&["a"]), rest: None }, Arm::Hash { form: 2, keys: keys(&["a"]), rest: None },
        Arm::Hash { form: 0, keys: keys(&["it's", "a\\b", "t\tab\n"]), rest: None }, Arm::Hash { form: 0, keys: keys(&["Europe/Berlin", "x.y-z"]), rest: None },
        Arm::Hash { form: 0, keys: keys(&["\u{e9}t\u{e9}", "e\u{301}", "\u{301}e", "\u{7f}", "\u{0}", "\u{1F600}"]), rest: Some((s(1), s(2))) },
        Arm::Hash { form: 0, keys: keys(&["\u{200b}", "~"]), rest: None },
    ];
    for (f, n, r, x) in [(0u8, 0usize, 0u32, 0u32), (0, 9, 1, 0), (0, 10, 1, 0), (1, 2, 0, 0), (0, 12, 2, 1), (0, 1, 1, 0), (0, 100, 0, 0)] {
        arms.push(Arm::seq(f, vec![s(1); n], r, x));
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

const SEQ_NSN: &str = r#"{"Sequence":{"form":0,"layout":null,"slots":{"Def":["Numeric","String","Numeric"]}}}"#;
const SEQ_NN: &str = r#"{"Sequence":{"form":0,"layout":null,"slots":{"Def":["Numeric","Numeric"]}}}"#;
const SEQ_NNN: &str = r#"{"Sequence":{"form":0,"layout":null,"slots":{"Def":["Numeric","Numeric","Numeric"]}}}"#;
const SEQ_NSTAR: &str = r#"{"Sequence":{"form":0,"layout":[1,0],"slots":{"Def":["Numeric"]}}}"#;
const H_A: &str = r#"{"HashWithKeys":{"form":0,"keys":{"Def":[["a","Numeric"]]},"rest":null}}"#;
const H_AB: &str = r#"{"HashWithKeys":{"form":0,"keys":{"Def":[["a","Numeric"],["b","Numeric"]]},"rest":null}}"#;
const H_HOPE_A: &str = r#"{"HashWithKeys":{"form":0,"keys":{"Def":[["a",{"Hopefully":"Numeric"}]]},"rest":null}}"#;
const H1_A: &str = r#"{"HashWithKeys":{"form":1,"keys":{"Def":[["a","Numeric"]]},"rest":null}}"#;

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
            r#"{"Sequence":{"form":0,"layout":null,"slots":{"Def":[{"Hopefully":"Numeric"}]}}}"#,
            r#"{"Sequence":{"form":0,"layout":null,"slots":{"Def":["Top"]}}}"#,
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

// ---- the engine's types and the solver's TYPEs are one spelling ----
#[test]
fn engine_types_round_trip_through_the_solver() {
    use crate::model::file_analysis::InferredType;
    for j in [
        r#""Numeric""#,
        r#"{"Hopefully":"Unknown"}"#,
        r#"{"Open":{"Sequence":{"form":0,"layout":[1,0],"slots":{"Def":["Numeric","String"]}}}}"#,
        r#"{"HashWithKeys":{"form":0,"keys":{"Def":[["a",{"Hopefully":"Numeric"}]]},"rest":{"key":"String","value":"String"}}}"#,
        r#"{"Union":["Numeric",{"ClassName":"Foo"}]}"#,
        // a class and a key named like the solver's top keep their names
        r#"{"ClassName":"Top"}"#,
        r#"{"HashWithKeys":{"form":0,"keys":{"Def":[["Top","Numeric"]]},"rest":null}}"#,
    ] {
        let t: InferredType = serde_json::from_str(j).unwrap();
        let back = ty::Ty::of_inferred(&t).and_then(|x| x.to_inferred());
        assert_eq!(back.as_ref(), Some(&t), "{j}");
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
        arity: None,
        demand: None,
        receiver: None,
        args: Default::default(),
        opened: false,
    };
    let value = crate::model::file_analysis::InferredType::Lazy(Box::new(term));
    let lazy = s.opaque(&ty::Opaque::of(r#"{"Lazy":0}"#.to_string(), std::sync::Arc::new(value)));
    let num = s.atom("Numeric");
    let j = s.join(&[lazy, num]);
    let key = s.read(lazy, &[Step::Key("a".into())]);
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
        site: Span { start: at, end: at },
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
    let o = ir::run(&doc, None, &SOLVER_RULES).unwrap();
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
    let site = Span { start: at, end: at };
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
    let o = ir::run(&doc, None, &SOLVER_RULES).unwrap();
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
    let a_or_more = InferredType::Open(Box::new(InferredType::ClassName("A".into())));
    assert!(matches!(unblessed.ref_tag(RefTagFn::Ref, site, None, &crate::model::file_analysis::Unordered), InferredType::RefTagOf { names: Some(n), .. } if *n == a_or_more));
    assert!(matches!(InferredType::HashRef.ref_tag(RefTagFn::Ref, site, None, &crate::model::file_analysis::Unordered), InferredType::RefTagOf { names: None, .. }));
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
                    "base": { "ty": { "HashWithKeys": { "form": 0, "keys": { "Def": [["a", "Numeric"]] }, "rest": null } } },
                    "hops": [{ "Hash": "tail" }],
                    "replaces": true,
                    "value": { "x": 1 },
                } } },
                { "x": 1, "term": { "x": 0 } },
            ],
            "asks": [{ "key": "aux0", "x": 0, "engine": null }],
        });
        let o = ir::run(&doc, None, &SOLVER_RULES).unwrap();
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
                "base": { "ty": { "HashWithKeys": { "form": 0, "keys": { "Def": [["d", "HashRef"]] }, "rest": null } } },
                "hops": [{ "Hash": "twig" }],
                "replaces": true,
                "value": { "x": 0 },
            } } },
        ],
        "asks": [{ "key": "frame0", "x": 0, "engine": null }],
    });
    let o = ir::run(&doc, None, &SOLVER_RULES).unwrap();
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
                "base": { "ty": { "HashWithKeys": { "form": 0, "keys": { "Def": [["h", "Numeric"]] }, "rest": null } } },
                "hops": [{ "Hash": "twig" }],
                "replaces": true,
                "value": { "x": 0 },
            } } },
            { "x": 2, "term": { "x": 3 } },
        ],
        "asks": [{ "key": "frame0", "x": 0, "engine": null }],
    });
    let o = ir::run(&doc, None, &SOLVER_RULES).unwrap();
    let got = o.answers.iter().find(|(k, _)| k == "frame0").and_then(|(_, t)| t.clone()).map(|t| t.to_json());
    let got = got.expect("a value");
    assert!(got.to_string().contains("twig") && got.to_string().contains("RecVar"), "{got}");
}

#[test]
fn an_escape_over_a_recursive_hash_settles() {
    check("escape-over-mu", 0)
}

/// A store charges the query it runs in for its work and bytes: run under
/// a budget it fits in, it answers as it does outside a query; under any
/// budget short of what it spends, in either lane, it stops and answers
/// nothing, wherever the budget runs out.
#[test]
fn a_spent_query_stops_the_store() {
    use crate::util::query_budget::{self as budget, Budgets, UNBOUNDED};
    let doc = load("clique4");
    let whole = ir::every_json(&ir::run(&doc, None, &SOLVER_RULES).unwrap());
    let under = |b: Budgets| {
        budget::with_budgets(b, || {
            let _q = budget::enter();
            let out = ir::run(&doc, None, &SOLVER_RULES);
            (out, budget::used())
        })
    };
    let (open, spent) = under(Budgets::UNBOUNDED);
    assert_eq!(ir::every_json(&open.unwrap()), whole);
    assert!(spent.work > 1 && spent.bytes > 1, "{spent:?}");
    for allowed in [0, 1, spent.work / 2, spent.work - 1] {
        let (out, _) = under(Budgets { work: allowed, bytes: UNBOUNDED });
        assert!(matches!(out, Err(crate::solver::solve::Refusal::Spent)), "work budget {allowed} of {}", spent.work);
    }
    for allowed in [0, spent.bytes / 2, spent.bytes - 1] {
        let (out, _) = under(Budgets { work: UNBOUNDED, bytes: allowed });
        assert!(matches!(out, Err(crate::solver::solve::Refusal::Spent)), "bytes budget {allowed} of {}", spent.bytes);
    }
    let (exact, _) = under(Budgets { work: spent.work, bytes: spent.bytes });
    assert_eq!(ir::every_json(&exact.unwrap()), whole, "a budget of exactly what it spends");
}

/// A bare name is spelled without its serde tree, and as that tree spells it:
/// the two are one atom, and sort among a union's arms alike.
#[test]
fn a_name_is_spelled_as_its_serde_form() {
    use crate::model::file_analysis::{opaque_text, InferredType};
    for pass in [0, 7, 1 << 20, 1 << 29, 1 << 30, u32::MAX - 1] {
        let t = InferredType::pending(pass, None);
        assert_eq!(opaque_text(&t), Some(serde_json::to_value(&t).expect("a serde form").to_string()));
    }
}

/// An object reads alike however the solver holds it: every part read off
/// one held whole (the invocant, a parametric type) is what the same read
/// answers off a class by name, anything. A string or a code reference held
/// whole has no part, as the plain string has none.
#[test]
fn a_part_of_an_object_held_whole_reads_as_a_class_s_does() {
    use crate::model::file_analysis::{opaque_text, InferredType, Mark, ParametricType, RefTagFn, Span};
    use graph::{PStep, Step};
    let mut s = graph::Store::new(&SOLVER_RULES);
    let held = |s: &mut graph::Store, t: InferredType| {
        let text = opaque_text(&t).expect("a closed value has a spelling");
        s.opaque(&ty::Opaque::of(text, std::sync::Arc::new(t)))
    };
    let class = s.class("Foo");
    let objects = [
        held(&mut s, InferredType::FirstParam { package: "Foo".into() }),
        held(&mut s, InferredType::branded(InferredType::ClassName("Foo".into()), vec![Mark { ns: "mojo".into(), key: "app".into(), value: "a".into(), scope: Default::default() }])),
        held(&mut s, InferredType::Parametric(ParametricType::ResultSet { base: "Foo".into(), row: crate::model::file_analysis::RowSource::Class("Bar".into()) })),
    ];
    let at = tree_sitter::Point::new(0, 0);
    let tag = InferredType::ClassName("Foo".into()).ref_tag(RefTagFn::Ref, Span { start: at, end: at }, None, &crate::model::file_analysis::Unordered);
    let string = s.atom("String");
    let tag = held(&mut s, tag);
    let code = held(&mut s, InferredType::CodeRef { return_edge: None });
    let key = || "k".to_string();
    let steps = [
        Step::Key(key()),
        Step::Index(0),
        Step::Elem,
        Step::AnyKey,
        Step::EKey(key()),
        Step::ERestKey,
        Step::ERestValue,
        Step::ESlot(0, graph::SlotAt::Prefix(0)),
        Step::P(PStep::HashKey(key())),
        Step::P(PStep::ArrayIndex(0)),
        Step::P(PStep::Element),
        Step::P(PStep::Deref(true)),
    ];
    for st in &steps {
        let read = |s: &mut graph::Store, n| {
            let r = s.read(n, std::slice::from_ref(st));
            s.settle();
            s.finalize(&[r]).pop().flatten().map(|t| t.to_json().to_string())
        };
        let want = read(&mut s, class);
        assert!(want.as_deref().is_some_and(|t| t.contains("Unknown") || t.contains("Open")), "{st:?} off a class reads an open value: {want:?}");
        for o in objects {
            assert_eq!(read(&mut s, o), want, "{st:?}");
        }
        let none = read(&mut s, string);
        assert_eq!(read(&mut s, tag), none, "{st:?}");
        // a string held as a hash names a package variable; code is no hash
        let none = none.filter(|_| !matches!(st, Step::P(PStep::Deref(true))));
        assert_eq!(read(&mut s, code), none, "{st:?}");
    }
}

/// `Twig` is a `Leaf` and a `Leaf` is a `Node`, each learned from its own
/// join, and `Twig` never met `Node`: an object of `Leaf` that grows to one of
/// `Node` still rises.
#[test]
fn a_class_outranks_the_one_below_it_whichever_pairs_were_asked() {
    use crate::model::file_analysis::{opaque_text, InferredType as T};
    let under = |x: &str, y: &str| matches!((x, y), ("Twig", "Leaf" | "Node") | ("Leaf", "Node"));
    for pairs in [[["Twig", "Leaf"], ["Leaf", "Node"]], [["Leaf", "Node"], ["Twig", "Leaf"]]] {
        let mut s = graph::Store::with_config(graph::SolveConfig { rules: graph::LangRules::PERL, ..graph::SolveConfig::new(&SOLVER_RULES) });
        for pair in pairs {
            assert!(s.order_classes(&pair.map(String::from), &mut |x, y| under(x, y)));
        }
        let [leaf, node] = ["Leaf", "Node"].map(|c| {
            let t = T::FirstParam { package: c.to_string() };
            let n = s.opaque(&ty::Opaque::of(opaque_text(&t).expect("a closed value has a spelling"), std::sync::Arc::new(t)));
            s.force(n)
        });
        assert_eq!(s.join_vals(&leaf, &node), node);
        assert!(s.rank(&node) > s.rank(&leaf), "asked {pairs:?}: {:?} -> {:?}", s.rank(&leaf), s.rank(&node));
    }
}

/// A join that changes a value raises its rank (`Store::commit` asserts it in
/// every build), however many strings, values held whole and classes one arm
/// takes in, and however many cells one reference names.
#[test]
fn the_rank_rises_over_every_name_a_join_drops() {
    use crate::model::file_analysis::{opaque_text, InferredType as T, Mark, ParametricType, RefTagFn, Span};
    use crate::solver::solve::Rng;
    let tag = |row: usize, names: Option<&str>| {
        let p = tree_sitter::Point { row, column: 0 };
        T::RefTagOf { subject: None, site: Span { start: p, end: p }, via: RefTagFn::Ref, of: None, names: names.map(|c| Box::new(T::ClassName(c.into()))) }
    };
    let classes = ["Twig", "Leaf", "Sib", "Node"];
    let under = |x: &str, y: &str| matches!((x, y), ("Twig", "Leaf" | "Node") | ("Leaf" | "Sib", "Node"));
    let mut rng = Rng(5);
    for ordered in [false, true] {
        let mut s = graph::Store::with_config(graph::SolveConfig { rules: graph::LangRules { class_name_is_class: true, ..graph::LangRules::PERL }, ..graph::SolveConfig::new(&SOLVER_RULES) });
        if ordered {
            assert!(s.order_classes(&classes.map(String::from), &mut |x, y| under(x, y)));
        }
        let held = |s: &mut graph::Store, t: T| {
            let text = opaque_text(&t).expect("a closed value has a spelling");
            s.opaque(&ty::Opaque::of(text, std::sync::Arc::new(t)))
        };
        let mut pool = vec![s.atom("String"), s.atom("Numeric"), held(&mut s, tag(1, None)), held(&mut s, tag(2, None))];
        for (i, c) in classes.iter().enumerate() {
            let mark = Mark { ns: "x".into(), key: "k".into(), value: "v".into(), scope: Default::default() };
            pool.push(s.class(c));
            pool.push(held(&mut s, T::FirstParam { package: c.to_string() }));
            pool.push(held(&mut s, T::Parametric(ParametricType::Instance { base: c.to_string(), args: vec![] })));
            pool.push(held(&mut s, T::branded(T::ClassName(c.to_string()), vec![mark])));
            pool.extend((0..4).map(|k| held(&mut s, tag(10 + 4 * i + k, Some(c)))));
        }
        // references to four cells, two of each sort
        let cells = [s.atom("Numeric"), s.class("Leaf"), s.undef, s.unknown];
        let located = cells.into_iter().enumerate().map(|(i, n)| graph::Val {
            arms: crate::solver::arms::Arms::one(graph::Arm::Loc { hash: i % 2 == 0, cell: graph::Slot { n } }),
            ..graph::Val::default()
        });
        let mut pool: Vec<graph::Val> = pool.into_iter().map(|n| s.force(n)).collect();
        pool.extend(located);
        for _ in 0..4_000 {
            let mut acc = graph::Val::default();
            for _ in 0..10 {
                let more = s.join_vals(&acc, &pool[(rng.next() % pool.len() as u64) as usize]);
                assert!(more == acc || s.rank(&more) > s.rank(&acc), "{:?} -> {:?}\n  {acc:?}\n  {more:?}", s.rank(&acc), s.rank(&more));
                acc = more;
            }
        }
    }
}
