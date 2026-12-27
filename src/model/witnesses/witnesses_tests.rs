use super::*;
use crate::model::file_analysis::Unordered;
use tree_sitter::Point;

fn p(row: usize, col: usize) -> Point {
    Point { row, column: col }
}

fn span(r0: usize, c0: usize, r1: usize, c1: usize) -> Span {
    Span {
        start: p(r0, c0),
        end: p(r1, c1),
    }
}

fn wvar(name: &str, scope: u32, payload: WitnessPayload) -> Witness {
    Witness {
        attachment: WitnessAttachment::Variable {
            name: name.to_string(),
            scope: ScopeId(scope),
        },
        source: WitnessSource::Builder("test".into()),
        payload,
        span: span(0, 0, 0, 0),
    }
}

// ---- Phase 0: bag stores and retrieves ----

#[test]
fn witness_bag_stores_and_retrieves_by_attachment() {
    let mut bag = WitnessBag::new();
    bag.push(wvar(
        "$self",
        0,
        WitnessPayload::InferredType(BagType(InferredType::FirstParam {
            package: "Foo".into(),
        })),
    ));
    bag.push(wvar("$self", 0, WitnessPayload::Reset));
    bag.push(wvar("$other", 0, WitnessPayload::InferredType(BagType(InferredType::Numeric))));

    let att = WitnessAttachment::Variable {
        name: "$self".into(),
        scope: ScopeId(0),
    };
    let hits = bag.for_attachment(&att);
    assert_eq!(hits.len(), 2);
}

/// `ArrayRef` is one node of what stood there, so it is one of the answer
/// too, however many keys hold one.
#[test]
fn a_write_on_a_hash_of_many_array_refs_is_laid_by_the_solver() {
    use super::solver::engine::{write_closed, Closed};
    use crate::model::file_analysis::{format_inferred_type, Held, ListForm, SharedKeys, WriteKey};
    let keys = (0..200).map(|i| (format!("a{i:03}"), Some(Held::new(InferredType::ArrayRef)))).collect();
    let base = InferredType::HashWithKeys { keys: SharedKeys::new(keys), rest: None, form: ListForm::Ref };
    let Closed::Laid(InferredType::HashWithKeys { keys, .. }) = write_closed(&base, &[WriteKey::Hash("b".into())], Some(&InferredType::Numeric), true, &Unordered) else {
        panic!("the write was refused");
    };
    assert_eq!(keys.len(), 201);
    let held = |i: usize| (keys[i].0.as_str(), format_inferred_type(&*keys[i].1.as_ref().unwrap().open()));
    assert_eq!((held(0), held(200)), (("a000", "ArrayRef".into()), ("b", "Numeric".into())));
}

/// A write under a computed key may land on any key there is, so what it
/// writes is under each of them: the answer is larger than the hash and the
/// value together, by the number of keys.
#[test]
fn a_computed_key_write_lands_on_each_of_many_keys() {
    use super::solver::engine::{write_closed, Closed};
    use crate::model::file_analysis::{format_inferred_type, Held, ListForm, SharedKeys, WriteKey};
    let shape = |keys: Vec<(String, InferredType)>| InferredType::HashWithKeys {
        keys: SharedKeys::new(keys.into_iter().map(|(k, t)| (k, Some(Held::new(t)))).collect()),
        rest: None,
        form: ListForm::Ref,
    };
    let base = shape((0..200).map(|i| (format!("a{i:03}"), InferredType::Numeric)).collect());
    let value = shape(vec![("name".into(), InferredType::String)]);
    let Closed::Laid(InferredType::HashWithKeys { keys, .. }) = write_closed(&base, &[WriteKey::AnyKey], Some(&value), true, &Unordered) else {
        panic!("the write was refused");
    };
    let held = |i: usize| (keys[i].0.as_str(), format_inferred_type(&*keys[i].1.as_ref().unwrap().open()));
    let either = || "Numeric|{ name: String }".to_string();
    assert_eq!((keys.len(), held(0), held(199)), (200, ("a000", either()), ("a199", either())));
}

// ---- A use as a reference keeps an object and names what nothing types ----

fn hash_use() -> UseNeeds {
    UseNeeds { rep: RefRep::Hash, strings: false, undef: UndefAtUse::Vivifies, objects: true }
}

#[test]
fn a_hash_use_keeps_the_class_it_reaches_through() {
    // `sub name { my $self = shift; return $self->{name} }` in a Mojo::Base
    // class: the class's objects are blessed hashes, so the use keeps it.
    let class = InferredType::ClassName("Mojolicious::Routes::Route".into());
    assert_eq!(class.admitted(hash_use(), &Unordered), class);
}

#[test]
fn a_scalar_use_names_the_untyped_part_under_an_absence_mark() {
    // `my $v = $h{n}; if ($v eq 'x') { $v }`: the slot may be absent, and
    // the use names what nothing types under the mark, as the solver's
    // `PStep::Scalar` does (it keeps absence beside the arms).
    let string = Use::Scalar(ScalarUse::String);
    let hoped = InferredType::Hopefully(Box::new(InferredType::Unknown));
    let got = hoped.used(string, &Unordered);
    assert_eq!(got, InferredType::Hopefully(Box::new(InferredType::Open(Box::new(InferredType::String)))));
    let class = InferredType::Hopefully(Box::new(InferredType::ClassName("Foo".into())));
    assert_eq!(class.used(string, &Unordered), class, "a closed value stands");
}

#[test]
fn a_hash_use_of_what_nothing_types_is_a_hash() {
    assert_eq!(InferredType::Unknown.admitted(hash_use(), &Unordered), InferredType::HashRef);
}

#[test]
fn a_hash_use_drops_the_arms_it_dies_on() {
    // `my $x = $c ? 'name' : {}; $x->{k}` under strict refs: past the use
    // the string arm is gone, and undef became the hash the use made.
    let order = &Unordered;
    let x = crate::model::file_analysis::join(&InferredType::String, &InferredType::Optional(Box::new(InferredType::HashRef)), order);
    let past = x.admitted(hash_use(), order);
    assert!(!past.may_be_undef(), "{past:?}");
    assert!(!past.receiver_arms().iter().any(|a| *a == InferredType::String), "{past:?}");
    // Outside `strict refs` the string names a package hash and stands.
    let lax = UseNeeds { strings: true, ..hash_use() };
    assert!(x.admitted(lax, order).receiver_arms().iter().any(|a| *a == InferredType::String));
    // A use no arm survives dies on every path.
    assert_eq!(InferredType::String.admitted(hash_use(), order), InferredType::Never);
}

/// A value the solver holds by name is met with one use once, however many
/// times it is read past it (`AuxOp::once_is_enough`), so each use must add
/// nothing to its own answer.
#[test]
fn a_use_met_twice_is_met_once() {
    use InferredType as T;
    use crate::model::file_analysis::{EntryGives, ListForm};
    let list = |of: T, form| T::listed(vec![(of, EntryGives::One)], form, &Unordered);
    let plain = [
        T::Unknown, T::Never, T::Undef, T::String, T::Numeric, T::Bool, T::HashRef, T::ArrayRef, T::Regexp,
        T::ClassName("Foo".into()),
        list(T::String, ListForm::Ref),
        list(T::HashRef, ListForm::Values),
    ];
    let mut values = plain.to_vec();
    for a in &plain {
        values.extend([T::Optional(Box::new(a.clone())), T::hoped(a.clone())]);
        values.extend(plain.iter().map(|b| crate::model::file_analysis::join(a, b, &Unordered)));
    }
    let mut uses = vec![Use::Reference];
    uses.extend([ScalarUse::String, ScalarUse::Numeric, ScalarUse::Regexp].map(Use::Scalar));
    for bits in 1..8 {
        uses.push(Use::Failed(RefTest { hash: bits & 1 != 0, array: bits & 2 != 0, code: bits & 4 != 0 }));
    }
    for rep in [RefRep::Hash, RefRep::Array, RefRep::Code] {
        for undef in [UndefAtUse::Vivifies, UndefAtUse::Fails, UndefAtUse::Stays] {
            for (strings, objects) in [(false, false), (false, true), (true, false), (true, true)] {
                uses.push(Use::Ref(UseNeeds { rep, strings, undef, objects }));
            }
        }
    }
    for v in &values {
        for u in &uses {
            let once = v.used(*u, &Unordered);
            assert_eq!(once.used(*u, &Unordered), once, "{u:?} of {v:?}");
        }
    }
}

// ---- Arrayref-backed class via bless target ----

// ---- Context observations ----

// ---- Part 6 + 7 together: fluent chain via Expression-attached Edge ----

#[test]
fn fluent_chain_get_to_resolves_via_edge_chase() {
    // `$r->get('/x')->to('Y#z')` — the RefIdx for `->get(...)`'s
    // result carries `Edge(Symbol(get_sid))`. Registry materialization
    // chases the edge through `Symbol(get_sid)` (where the resolved
    // return type lives, published by writeback), finds Route, and
    // the chain hop sees a plain `InferredType::ClassName`.
    let mut bag = WitnessBag::new();
    let get_ref = RefIdx(42);
    let get_sid = SymbolId(7);
    bag.push(Witness {
        attachment: WitnessAttachment::Expression(get_ref),
        source: WitnessSource::Builder("chain".into()),
        payload: WitnessPayload::Edge(WitnessAttachment::Symbol(get_sid)),
        span: span(0, 0, 0, 0),
    });
    bag.push(Witness {
        attachment: WitnessAttachment::Symbol(get_sid),
        source: WitnessSource::Builder("local_return".into()),
        payload: WitnessPayload::InferredType(BagType(InferredType::ClassName(
            "Mojolicious::Routes::Route".into(),
        ))),
        span: span(0, 0, 0, 0),
    });

    let reg = ReducerRegistry::with_defaults();
    let att = WitnessAttachment::Expression(get_ref);
    let q = ReducerQuery::new(&att, None);
    assert_eq!(
        reg.query(&bag, &q),
        ReducedValue::Type(InferredType::ClassName("Mojolicious::Routes::Route".into()))
    );
}

// Edge with no resolution at the target attachment drops out — the
// query falls through as if the witness wasn't there.
#[test]
fn edge_with_unresolved_target_yields_none() {
    let mut bag = WitnessBag::new();
    bag.push(Witness {
        attachment: WitnessAttachment::Expression(RefIdx(7)),
        source: WitnessSource::Builder("chain".into()),
        payload: WitnessPayload::Edge(WitnessAttachment::Symbol(SymbolId(99))),
        span: span(0, 0, 0, 0),
    });
    let reg = ReducerRegistry::with_defaults();
    let att = WitnessAttachment::Expression(RefIdx(7));
    let q = ReducerQuery::new(&att, None);
    assert_eq!(reg.query(&bag, &q), ReducedValue::None);
}

// Cycle guard: Edge(A) → Edge(B) → Edge(A) terminates returning None
// rather than recursing forever.
#[test]
fn edge_chase_terminates_on_cycle() {
    let mut bag = WitnessBag::new();
    let a = WitnessAttachment::Symbol(SymbolId(1));
    let b = WitnessAttachment::Symbol(SymbolId(2));
    bag.push(Witness {
        attachment: a.clone(),
        source: WitnessSource::Builder("test".into()),
        payload: WitnessPayload::Edge(b.clone()),
        span: span(0, 0, 0, 0),
    });
    bag.push(Witness {
        attachment: b.clone(),
        source: WitnessSource::Builder("test".into()),
        payload: WitnessPayload::Edge(a.clone()),
        span: span(0, 0, 0, 0),
    });
    let reg = ReducerRegistry::with_defaults();
    let q = ReducerQuery::new(&a, None);
    assert_eq!(reg.query(&bag, &q), ReducedValue::None);
}

// Transitive resolution: Edge(A) → Edge(B) → Type(t) lands t at A.
#[test]
fn edge_chase_resolves_transitively() {
    let mut bag = WitnessBag::new();
    let a = WitnessAttachment::Symbol(SymbolId(1));
    let b = WitnessAttachment::Symbol(SymbolId(2));
    bag.push(Witness {
        attachment: a.clone(),
        source: WitnessSource::Builder("test".into()),
        payload: WitnessPayload::Edge(b.clone()),
        span: span(0, 0, 0, 0),
    });
    bag.push(Witness {
        attachment: b.clone(),
        source: WitnessSource::Builder("test".into()),
        payload: WitnessPayload::InferredType(BagType(InferredType::String)),
        span: span(0, 0, 0, 0),
    });
    let reg = ReducerRegistry::with_defaults();
    let q = ReducerQuery::new(&a, None);
    assert_eq!(
        reg.query(&bag, &q),
        ReducedValue::Type(InferredType::String)
    );
}

// ---- Part 5b — narrowing via scoped-span InferredType witnesses ----

#[test]
fn narrowed_span_wins_over_outer_witness_at_inside_point() {
    // Outer scope says $v: HashRef. An `if (ref $v eq 'ARRAY')`
    // body at rows 4..8 narrows $v to ArrayRef. A query at
    // row=5 (inside the body) must see ArrayRef; a query at
    // row=2 (before the if) must see HashRef.
    let mut bag = WitnessBag::new();
    bag.push(Witness {
        attachment: WitnessAttachment::Variable {
            name: "$v".into(),
            scope: ScopeId(0),
        },
        source: WitnessSource::Builder("outer".into()),
        payload: WitnessPayload::InferredType(BagType(InferredType::HashRef)),
        span: span(0, 0, 0, 0), // zero = outer / unconstrained
    });
    bag.push(Witness {
        attachment: WitnessAttachment::Variable {
            name: "$v".into(),
            scope: ScopeId(0),
        },
        source: WitnessSource::Builder("narrowing".into()),
        payload: WitnessPayload::InferredType(BagType(InferredType::ArrayRef)),
        span: span(4, 0, 8, 0),
    });

    let reg = ReducerRegistry::with_defaults();
    let att = WitnessAttachment::Variable {
        name: "$v".into(),
        scope: ScopeId(0),
    };

    let inside = ReducerQuery::new(&att, None)
        .at(Some(ReadPoint::position(p(5, 4))));
    assert_eq!(
        reg.query(&bag, &inside),
        ReducedValue::Type(InferredType::ArrayRef)
    );

    let outside = ReducerQuery::new(&att, None)
        .at(Some(ReadPoint::position(p(2, 0))));
    assert_eq!(
        reg.query(&bag, &outside),
        ReducedValue::Type(InferredType::HashRef)
    );
}

// ---- BranchArm reduction (ternary + explicit if/else) ----
//
// Branch arms are plain `InferredType` witnesses with source
// `Builder("branch_arm")`. For variable arms the walker pushes `Edge(Variable{...})`
// instead and the registry materializes through to the resolved
// type before BranchArmFold sees it. These tests pin the agreement
// rule on direct types.

// A ternary arm: one type witness on the ternary's `BranchArm(span)`.
fn wbranch(t: InferredType) -> Witness {
    Witness {
        attachment: WitnessAttachment::BranchArm(span(0, 0, 0, 0)),
        source: WitnessSource::Builder("branch_arm".into()),
        payload: WitnessPayload::InferredType(BagType(t)),
        span: span(0, 0, 0, 0),
    }
}

#[test]
fn branch_arms_agree_folds_to_that_type() {
    let mut bag = WitnessBag::new();
    bag.push(wbranch(InferredType::Numeric));
    bag.push(wbranch(InferredType::Numeric));
    let reg = ReducerRegistry::with_defaults();
    let att = WitnessAttachment::BranchArm(span(0, 0, 0, 0));
    let q = ReducerQuery::new(&att, None);
    assert_eq!(
        reg.query(&bag, &q),
        ReducedValue::Type(InferredType::Numeric)
    );
}

#[test]
fn branch_arms_disagree_fold_to_a_union() {
    let mut bag = WitnessBag::new();
    bag.push(wbranch(InferredType::Numeric));
    bag.push(wbranch(InferredType::String));
    let reg = ReducerRegistry::with_defaults();
    let att = WitnessAttachment::BranchArm(span(0, 0, 0, 0));
    let q = ReducerQuery::new(&att, None);
    let ReducedValue::Type(t) = reg.query(&bag, &q) else { panic!("no type") };
    assert_eq!(crate::model::file_analysis::format_type_shape(&t), "Numeric|String");
}

// Edge-shaped branch arm: walker emits `Edge(Variable{...})` for a
// variable return; registry materialization chases through the
// variable's witness, giving BranchArmFold a resolved type.
#[test]
fn branch_arm_edge_resolves_through_variable() {
    let mut bag = WitnessBag::new();
    // Two arms of `my $x = $c ? $a : $b;`. $a and $b both have type
    // String — agreement should fold to String even though the
    // walker couldn't bake the arm types.
    bag.push(Witness {
        attachment: WitnessAttachment::Variable {
            name: "$a".into(),
            scope: ScopeId(0),
        },
        source: WitnessSource::Builder("test".into()),
        payload: WitnessPayload::InferredType(BagType(InferredType::String)),
        span: span(0, 0, 0, 0),
    });
    bag.push(Witness {
        attachment: WitnessAttachment::Variable {
            name: "$b".into(),
            scope: ScopeId(0),
        },
        source: WitnessSource::Builder("test".into()),
        payload: WitnessPayload::InferredType(BagType(InferredType::String)),
        span: span(0, 0, 0, 0),
    });
    bag.push(Witness {
        attachment: WitnessAttachment::BranchArm(span(0, 0, 0, 0)),
        source: WitnessSource::Builder("branch_arm".into()),
        payload: WitnessPayload::Edge(WitnessAttachment::Variable {
            name: "$a".into(),
            scope: ScopeId(0),
        }),
        span: span(0, 0, 0, 0),
    });
    bag.push(Witness {
        attachment: WitnessAttachment::BranchArm(span(0, 0, 0, 0)),
        source: WitnessSource::Builder("branch_arm".into()),
        payload: WitnessPayload::Edge(WitnessAttachment::Variable {
            name: "$b".into(),
            scope: ScopeId(0),
        }),
        span: span(0, 0, 0, 0),
    });
    let reg = ReducerRegistry::with_defaults();
    let att = WitnessAttachment::BranchArm(span(0, 0, 0, 0));
    let q = ReducerQuery::new(&att, None);
    assert_eq!(
        reg.query(&bag, &q),
        ReducedValue::Type(InferredType::String)
    );
}

// ---- ReturnExpr-based arity dispatch ----

fn wsym(sym_id: u32, payload: WitnessPayload) -> Witness {
    Witness {
        attachment: WitnessAttachment::Symbol(crate::model::file_analysis::SymbolId(sym_id)),
        source: WitnessSource::Builder("declared".into()),
        payload,
        span: span(0, 0, 0, 0),
    }
}

#[test]
fn arity_zero_returns_string_default_returns_self() {
    // `sub name { my $self = shift; return $self->{name} unless @_; ...; $self }`
    // — arity 0 → String; default → ClassName(MojoRoute) via Receiver
    // substitution. After phase 5 retired `FluentArityDispatch`, the
    // bag mechanism is `ReturnExpr::UnionOnArgs` on `Symbol(_)` and
    // the chain typer / class lookup threads the receiver.
    let sub_id = 42;
    let mut bag = WitnessBag::new();
    bag.push(wsym(
        sub_id,
        WitnessPayload::ReturnExpr(ReturnExpr::UnionOnArgs {
            branches: vec![
                (ArgGuard::READER, ReturnExpr::Concrete(BagType(InferredType::String))),
                (ArgGuard::Any, ReturnExpr::Receiver),
            ],
        }),
    ));

    let reg = ReducerRegistry::with_defaults();
    let att = WitnessAttachment::Symbol(crate::model::file_analysis::SymbolId(sub_id));
    let receiver = InferredType::ClassName("MojoRoute".into());

    // Caller passes no args: `$r->name` — arity 0.
    let q0 = ReducerQuery::new(&att, None)
        .with_arity(crate::model::witnesses::ArgCount::Exactly(0))
        .with_receiver(Some(receiver.clone()));
    assert_eq!(
        reg.query(&bag, &q0),
        ReducedValue::Type(InferredType::String)
    );

    // Caller passes one arg: `$r->name('x')` — arity 1 falls through
    // to Any → Receiver, returning the invocant class.
    let q1 = ReducerQuery::new(&att, None)
        .with_arity(crate::model::witnesses::ArgCount::Exactly(1))
        .with_receiver(Some(receiver.clone()));
    assert_eq!(
        reg.query(&bag, &q1),
        ReducedValue::Type(receiver.clone())
    );

    // Arity unknown — only `Any` answers it. Returns Receiver substitution.
    let qn = ReducerQuery::new(&att, None)
        .with_receiver(Some(receiver.clone()));
    assert_eq!(reg.query(&bag, &qn), ReducedValue::Type(receiver));
}

/// A scalar use names what nothing types, open; of two holding at a read
/// the one that says more names it, and a value written stands.
#[test]
fn a_scalar_use_names_the_untyped_part() {
    let att = WitnessAttachment::Variable { name: "$n".into(), scope: ScopeId(0) };
    let region = |row: usize| Span { start: Point::new(row, 0), end: Point::new(9, 0) };
    let used = |by: ScalarUse, row: usize| Witness {
        attachment: WitnessAttachment::Uses(Box::new(att.clone())),
        source: WitnessSource::Builder("test".into()),
        payload: WitnessPayload::Used { needs: Use::Scalar(by), operand: Span { start: Point::new(row, 0), end: Point::new(row, 0) } },
        span: region(row),
    };
    let mut bag = WitnessBag::new();
    bag.push(used(ScalarUse::String, 1));
    bag.push(used(ScalarUse::Numeric, 3));
    let reg = ReducerRegistry::with_defaults();
    let read = |bag: &WitnessBag, row: usize| reg.query(bag, &ReducerQuery::new(&att, None).at(Some(ReadPoint::position(Point::new(row, 1)))));
    let open = |t: InferredType| ReducedValue::Type(InferredType::Open(Box::new(t)));
    assert_eq!(read(&bag, 0), ReducedValue::None, "before any use");
    assert_eq!(read(&bag, 2), open(InferredType::String));
    assert_eq!(read(&bag, 4), open(InferredType::Numeric), "the greater use names it");
    bag.push(wvar("$n", 0, WitnessPayload::InferredType(BagType(InferredType::ClassName("Foo".into())))));
    assert_eq!(read(&bag, 4), ReducedValue::Type(InferredType::ClassName("Foo".into())), "a typed value stands");
}

// ---- Plugin override priority short-circuit -----------------------
//
// `apply_type_overrides` pushes a Plugin-source `InferredType`
// witness on `Symbol(sym_id)`. The `PluginOverrideReducer` runs
// first in the default registry and must dominate any other
// Symbol-attached InferredType evidence. Pin the priority short-
// circuit at the reducer level so a future refactor that drops the
// priority check fails here, not silently downstream in
// `--dump-package` provenance.

#[test]
fn plugin_override_priority_dominates_builder_inferred_type() {
    let sym_id = SymbolId(0);
    let mut bag = WitnessBag::new();
    bag.push(Witness {
        attachment: WitnessAttachment::Symbol(sym_id),
        source: WitnessSource::Builder("inferred".into()),
        payload: WitnessPayload::InferredType(BagType(InferredType::HashRef)),
        span: span(0, 0, 0, 0),
    });
    bag.push(Witness {
        attachment: WitnessAttachment::Symbol(sym_id),
        source: WitnessSource::Plugin("test-plugin".into()),
        payload: WitnessPayload::InferredType(BagType(InferredType::ClassName("Baz".into()))),
        span: span(0, 0, 0, 0),
    });
    let reg = ReducerRegistry::with_defaults();
    let att = WitnessAttachment::Symbol(sym_id);
    let q = ReducerQuery::new(&att, None);
    match reg.query(&bag, &q) {
        ReducedValue::Type(InferredType::ClassName(name)) => {
            assert_eq!(
                name.class, "Baz",
                "Plugin priority must dominate Builder-source InferredType on the same Symbol attachment"
            );
        }
        other => panic!("expected ClassName(Baz) from PluginOverrideReducer; got {other:?}"),
    }
}

// ---- Plugin-override yielding -----------------------------------
//
// (Sub-return delegation reducers — DelegationReducer /
// SelfMethodTailReducer — were retired with the edge-fact
// migration. The chase now happens via WitnessPayload::Edge during
// registry materialization; see edge_chase_resolves_transitively /
// edge_chase_terminates_on_cycle / edge_with_unresolved_target_yields_none
// for the new contract.)

#[test]
fn plugin_override_reducer_declines_builder_priority_witnesses() {
    // Plugin-priority short-circuit must not fire on Builder-only
    // Symbol+InferredType witnesses (priority == 10). Post-D3,
    // `SubReturnReducer` claims those instead and produces the
    // stored-return answer; what we're asserting here is that the
    // claim is NOT routed through `PluginOverrideReducer`'s
    // priority short-circuit.
    let sym_id = SymbolId(7);
    let mut bag = WitnessBag::new();
    bag.push(Witness {
        attachment: WitnessAttachment::Symbol(sym_id),
        source: WitnessSource::Builder("inferred".into()),
        payload: WitnessPayload::InferredType(BagType(InferredType::String)),
        span: span(0, 0, 0, 0),
    });
    let reg = ReducerRegistry::with_defaults();
    let att = WitnessAttachment::Symbol(sym_id);
    let q = ReducerQuery::new(&att, None);
    // SubReturnReducer (registered last) returns the stored type.
    // PluginOverrideReducer's short-circuit didn't fire — if it had,
    // the answer would still be `Type(String)` but this test is
    // mostly a smoke check that the registry resolves through the
    // expected reducer chain.
    assert_eq!(reg.query(&bag, &q), ReducedValue::Type(InferredType::String));
}

// ---- ReturnExpr reducer ----

/// `Concrete(t)` payload reduces to `t` regardless of receiver/arity.
#[test]
fn return_expr_concrete_resolves_directly() {
    let sym_id = SymbolId(11);
    let mut bag = WitnessBag::new();
    bag.push(Witness {
        attachment: WitnessAttachment::Symbol(sym_id),
        source: WitnessSource::Builder("test".into()),
        payload: WitnessPayload::ReturnExpr(ReturnExpr::Concrete(BagType(InferredType::HashRef))),
        span: span(0, 0, 0, 0),
    });
    let reg = ReducerRegistry::with_defaults();
    let att = WitnessAttachment::Symbol(sym_id);
    let q = ReducerQuery::new(&att, None);
    assert_eq!(reg.query(&bag, &q), ReducedValue::Type(InferredType::HashRef));
}

/// `Receiver` substitutes with `q.receiver`; without one, returns None.
#[test]
fn return_expr_receiver_substitutes_from_query() {
    let sym_id = SymbolId(12);
    let mut bag = WitnessBag::new();
    bag.push(Witness {
        attachment: WitnessAttachment::Symbol(sym_id),
        source: WitnessSource::Builder("test".into()),
        payload: WitnessPayload::ReturnExpr(ReturnExpr::Receiver),
        span: span(0, 0, 0, 0),
    });
    let reg = ReducerRegistry::with_defaults();
    let att = WitnessAttachment::Symbol(sym_id);
    let q_with = ReducerQuery::new(&att, None)
        .with_receiver(Some(InferredType::ClassName("Foo".into())));
    assert_eq!(
        reg.query(&bag, &q_with),
        ReducedValue::Type(InferredType::ClassName("Foo".into()))
    );
    let q_without = ReducerQuery::new(&att, None);
    assert_eq!(reg.query(&bag, &q_without), ReducedValue::None);
}

/// `Arg(n)` substitutes `q.args[n]` — the positional mirror of `Receiver`.
/// Out-of-range or empty args return None (build-time probe, no call site).
#[test]
fn return_expr_arg_substitutes_nth_from_query() {
    let sym_id = SymbolId(21);
    let mut bag = WitnessBag::new();
    bag.push(Witness {
        attachment: WitnessAttachment::Symbol(sym_id),
        source: WitnessSource::Builder("test".into()),
        payload: WitnessPayload::ReturnExpr(ReturnExpr::Arg(1)),
        span: span(0, 0, 0, 0),
    });
    let reg = ReducerRegistry::with_defaults();
    let att = WitnessAttachment::Symbol(sym_id);
    let q_with = ReducerQuery::new(&att, None)
        .with_args(CallArgs::passed(vec![
            InferredType::ClassName("Gadget".into()),
            InferredType::ClassName("Widget".into()),
        ], crate::model::witnesses::ArgCount::Exactly(2)));
    assert_eq!(
        reg.query(&bag, &q_with),
        ReducedValue::Type(InferredType::ClassName("Widget".into())),
        "Arg(1) picks the second argument's type"
    );
    let q_without = ReducerQuery::new(&att, None);
    assert_eq!(
        reg.query(&bag, &q_without),
        ReducedValue::None,
        "no args (bare sym probe) → None, like Receiver without a receiver"
    );
}

/// `UnionOnArgs` dispatches on what the call passes, its object counted:
/// `READER` is the object alone, `Any` is the catch-all. Unmatched returns None.
#[test]
fn return_expr_union_on_args_dispatches_by_arity() {
    let sym_id = SymbolId(13);
    let mut bag = WitnessBag::new();
    bag.push(Witness {
        attachment: WitnessAttachment::Symbol(sym_id),
        source: WitnessSource::Builder("test".into()),
        payload: WitnessPayload::ReturnExpr(ReturnExpr::UnionOnArgs {
            branches: vec![
                (ArgGuard::READER, ReturnExpr::Concrete(BagType(InferredType::String))),
                (ArgGuard::Any, ReturnExpr::Receiver),
            ],
        }),
        span: span(0, 0, 0, 0),
    });
    let reg = ReducerRegistry::with_defaults();
    let att = WitnessAttachment::Symbol(sym_id);

    let q_empty = ReducerQuery::new(&att, None)
        .with_arity(crate::model::witnesses::ArgCount::Exactly(0))
        .with_receiver(Some(InferredType::ClassName("Foo".into())));
    assert_eq!(
        reg.query(&bag, &q_empty),
        ReducedValue::Type(InferredType::String),
        "arity 0 must hit the reader's arm before Any"
    );

    let q_any = ReducerQuery::new(&att, None)
        .with_arity(crate::model::witnesses::ArgCount::Exactly(1))
        .with_receiver(Some(InferredType::ClassName("Foo".into())));
    assert_eq!(
        reg.query(&bag, &q_any),
        ReducedValue::Type(InferredType::ClassName("Foo".into())),
        "arity 1 falls through to Any => Receiver"
    );

    let q_no_hint = ReducerQuery::new(&att, None)
        .with_receiver(Some(InferredType::ClassName("Foo".into())));
    assert_eq!(
        reg.query(&bag, &q_no_hint),
        ReducedValue::Type(InferredType::ClassName("Foo".into())),
        "no hint passes the reader's arm by and \
         hits Any => Receiver — the catch-all"
    );
}

/// `Operator(RowOf(Receiver))` substitutes Receiver, wraps into the
/// value-side `ParametricType::RowOf` operator. Downstream consumers
/// of `ParametricType::class_name()` evaluate it correctly.
#[test]
fn return_expr_operator_rowof_wraps_receiver() {
    let sym_id = SymbolId(14);
    let mut bag = WitnessBag::new();
    bag.push(Witness {
        attachment: WitnessAttachment::Symbol(sym_id),
        source: WitnessSource::Builder("test".into()),
        payload: WitnessPayload::ReturnExpr(ReturnExpr::Operator(
            ParametricOp::RowOf(Box::new(ReturnExpr::Receiver)),
        )),
        span: span(0, 0, 0, 0),
    });
    let reg = ReducerRegistry::with_defaults();
    let att = WitnessAttachment::Symbol(sym_id);
    let receiver = InferredType::Parametric(ParametricType::ResultSet {
        base: "DBIx::Class::ResultSet".into(),
        row: crate::model::file_analysis::RowSource::Class("Schema::Result::Users".into()),
    });
    let q = ReducerQuery::new(&att, None)
        .with_receiver(Some(receiver.clone()));
    let result = reg.query(&bag, &q);
    let ReducedValue::Type(InferredType::ClassName(class)) = result else {
        panic!("expected ClassName(row); got {:?}", result);
    };
    assert_eq!(
        class.class, "Schema::Result::Users",
        "RowOf(Receiver) over a ResultSet projects eagerly to the row class"
    );
}

// ---- Query memo soundness: receiver identity in the key ----

/// Regression: the per-query result memo must distinguish receivers by
/// IDENTITY, not by `InferredType` variant. `Parent` owns a fluent
/// accessor `m` whose body is `ReturnExpr::Receiver` (returns the
/// invocant). `Foo` and `Bar` both inherit `m` from `Parent`. Resolving
/// `Member{Foo, m}` then `Member{Bar, m}` *within one
/// top-level query* (one shared `QueryState`) reaches the SAME
/// `Member{Parent, m}` attachment with two different receivers.
/// Each must resolve to its OWN child class — `m()` returns the receiver.
///
/// With a variant-only receiver discriminant, both receivers
/// (`ClassName("Foo")`, `ClassName("Bar")`) collapse to one memo key, so
/// the second query gets the first's cached answer: Bar silently resolves
/// to Foo. The fix keys the memo on the receiver's full identity.
#[test]
fn query_memo_keeps_inherited_receiver_per_child_in_one_query() {
    let mut bag = WitnessBag::new();
    // Parent::m is a fluent accessor returning its invocant.
    bag.push(Witness {
        attachment: WitnessAttachment::returns_of("Parent", "m"),
        source: WitnessSource::Builder("test".into()),
        payload: WitnessPayload::ReturnExpr(ReturnExpr::Receiver),
        span: span(0, 0, 0, 0),
    });

    // Foo and Bar both inherit from Parent.
    let mut package_parents: HashMap<String, Vec<String>> = HashMap::new();
    package_parents.insert("Foo".into(), vec!["Parent".into()]);
    package_parents.insert("Bar".into(), vec!["Parent".into()]);
    let package_parents = crate::model::file_analysis::PackageTable::from(package_parents);
    let scopes = Default::default();
    let ctx = BagContext {
        file: None,
        scopes: &scopes,
        symbols: crate::model::file_analysis::SymbolTable::empty(),
        pack: &Default::default(),
        imports: &Default::default(),
        index: crate::model::witnesses::IndexReads::new(None),
        package_parents: &package_parents,
        rails: &[],
        plugin_code: crate::model::file_analysis::PluginCode::NONE,
        stands_in: None,
        equations: None,
        lattice: &crate::model::conventions::PERL_CONVENTIONS.lattice,

        member_spaces: &crate::model::file_analysis::MemberSpaces::PER_FAMILY,

        iteration: &crate::model::conventions::IterationProtocol::NONE,
    };

    let reg = ReducerRegistry::with_defaults();

    // One top-level query → one shared QueryState (memo) across both
    // child reaches. The inheritance fallback recurses
    // Member{Parent, m} carrying each child's receiver.
    let mut state = QueryState::new(None);

    let foo_att = WitnessAttachment::returns_of("Foo", "m");
    let foo_q = ReducerQuery::new(&foo_att, Some(&ctx))
        .with_receiver(Some(InferredType::ClassName("Foo".into())));
    let foo_result = reg.query_rec(&bag, &foo_q, &mut state);

    let bar_att = WitnessAttachment::returns_of("Bar", "m");
    let bar_q = ReducerQuery::new(&bar_att, Some(&ctx))
        .with_receiver(Some(InferredType::ClassName("Bar".into())));
    let bar_result = reg.query_rec(&bag, &bar_q, &mut state);

    assert_eq!(
        *foo_result,
        ReducedValue::Type(InferredType::ClassName("Foo".into())),
        "Foo->m() returns its own receiver"
    );
    assert_eq!(
        *bar_result,
        ReducedValue::Type(InferredType::ClassName("Bar".into())),
        "Bar->m() must return Bar — NOT Foo's memoized answer for the \
         shared Member{{Parent, m}} attachment"
    );
}

/// A stack far smaller than any chase here needs: 256 KiB holds roughly 50
/// debug-build hops of raw recursion. Every test below runs on it, so what they
/// pin is that `query_rec` grows its own stack, not how big this thread's is.
const SMALL_STACK: usize = 256 * 1024;

fn method_return_on_small_stack(hops: usize) -> Option<InferredType> {
    let src = isa_chain(hops);
    std::thread::Builder::new()
        .stack_size(SMALL_STACK)
        .spawn(move || {
            let mut p = tree_sitter::Parser::new();
            p.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
            let tree = p.parse(&src, None).unwrap();
            let fa = crate::build::builder::build(&tree, src.as_bytes());
            fa.find_method_return_type("C0", "target", None, None)
        })
        .expect("spawn")
        .join()
        .expect("the chase must not overflow the stack")
}

/// A chase thousands of hops deep resolves on a stack it would overflow
/// without growing, in both build profiles: how deep a chase goes is bounded
/// by its work budget alone. A stack overflow is not a catchable panic, so
/// reaching the assertion at all is half of what this pins. Base-verify by
/// calling `query_rec_on_stack` directly from `query_rec`: this aborts.
#[test]
fn a_chase_deeper_than_the_stack_resolves() {
    assert!(
        method_return_on_small_stack(500).is_some(),
        "a 500-hop chain must resolve however small the stack"
    );
}

/// `C0` isa `C1` isa … isa `C{n-1}`, which declares `target`. One
/// `query_rec` level per hop.
fn isa_chain(n: usize) -> String {
    let mut src = String::new();
    for i in 0..n {
        src.push_str(&format!("package C{i};\n"));
        if i + 1 < n {
            src.push_str(&format!("our @ISA = (\"C{}\");\n", i + 1));
        }
    }
    src.push_str(&format!("package C{}; sub target {{ return \"hi\" }}\n", n - 1));
    src
}

/// The fold paths that could plausibly read a map (branch-arm agreement,
/// inheritance, a structural literal) answer as written. Stored systems
/// (`docs/adr/stored-equations.md`) record a row that matches its own stamp,
/// so an answer that moved with iteration order would be kept as true.
#[test]
fn folds_that_could_read_a_map_answer_as_written() {
    let returns = |src: &str| -> Vec<(String, String)> {
        let mut parser = crate::build::builder::create_parser();
        let tree = parser.parse(src, None).expect("parse");
        let fa = crate::build::builder::build(&tree, src.as_bytes());
        let mut out: Vec<(String, String)> = fa
            .symbols()
            .iter()
            .filter(|s| matches!(s.kind, crate::model::file_analysis::SymKind::Sub | crate::model::file_analysis::SymKind::Method))
            .map(|s| (s.name.clone(), fa.sub_return_type_at_arity(&s.name, None).map_or("none".into(), |t| crate::model::file_analysis::format_type_shape(&t))))
            .collect();
        out.sort();
        out
    };
    let named = |rows: &[(&str, &str)]| rows.iter().map(|(n, t)| (n.to_string(), t.to_string())).collect::<Vec<_>>();
    assert_eq!(
        returns("package B;\nsub pick { my $c = shift;\n  if ($c) { return 'x' } else { return 'y' }\n}\nsub num { return 1 + 1 }\n1;\n"),
        named(&[("num", "Numeric"), ("pick", "'x'|'y'")])
    );
    assert_eq!(
        returns("package P;\nsub make { my $c = shift; return bless {}, $c }\npackage C;\nour @ISA = ('P');\nsub run { my $s = shift; return $s->make }\n1;\n"),
        named(&[("make", "P"), ("run", "C")])
    );
    assert_eq!(returns("package H;\nsub cfg { return { host => 'h', port => 1 } }\n1;\n"), named(&[("cfg", "{ host: 'h', port: Numeric }")]));
}

/// `WitnessAttachment` is a PLUGIN-FACING serde contract: Rhai manifests
/// build variants by name (`#{ Member: #{ owner: cls, name: m } }`),
/// so a rename of the variant or its fields is an API break, not a
/// refactor. When `MethodOnClass` was renamed, the bundled Moo
/// `handles` delegation edge stopped deserializing and the synthesized
/// method silently vanished — no error, just a missing symbol two tests
/// downstream.
///
/// The aliases are what keep a third-party `.rhai` written against the old
/// spelling working. This pins them, because nothing else does.
#[test]
fn old_plugin_spelling_still_deserializes() {
    let old: WitnessAttachment =
        serde_json::from_str(r#"{"MethodOnClass":{"class":"Foo","name":"bar"}}"#)
            .expect("a plugin written against the pre-rename names must still parse");
    assert_eq!(
        old,
        WitnessAttachment::returns_of("Foo", "bar"),
        "the old spelling must map onto the renamed variant, not a different one",
    );
    let want = WitnessAttachment::returns_of("Foo", "bar");
    for spelling in [
        r#"{"Member":{"owner":"Foo","name":"bar"}}"#,
        r#"{"PackageSymbol":{"package":"Foo","name":"bar"}}"#,
        // `pkg` exists because `package` is a Rhai reserved keyword: unquoted
        // it kills the whole script, so plugin authors need a spelling that
        // cannot be got wrong.
        r#"{"PackageSymbol":{"pkg":"Foo","name":"bar"}}"#,
        r#"{"MethodOnClass":{"class":"Foo","name":"bar"}}"#,
        r#"{"MethodOnClass":{"package":"Foo","name":"bar"}}"#,
    ] {
        let got: WitnessAttachment = serde_json::from_str(spelling)
            .unwrap_or_else(|e| panic!("{spelling} must parse: {e}"));
        assert_eq!(got, want, "{spelling} names the same attachment");
    }
}

// ---- Member kinds: a value hop and a call hop chase different subjects ----

#[test]
fn value_hop_chases_the_field_subject_and_method_hop_the_package_symbol() {
    // `S` overloads `v` across kinds: a field typed Numeric and a method
    // returning String. `$r = $s->v` reads the field, `$c = $s->v()` calls
    // the method — two attachments, so neither can answer for the other.
    let mut bag = WitnessBag::new();
    let s0 = ScopeId(0);
    let var = |n: &str| WitnessAttachment::Variable { name: n.into(), scope: s0 };
    let push = |bag: &mut WitnessBag, att: WitnessAttachment, payload: WitnessPayload| {
        bag.push(Witness {
            attachment: att,
            source: WitnessSource::Builder("test".into()),
            payload,
            span: span(0, 0, 0, 0),
        });
    };
    push(&mut bag, var("$s"), WitnessPayload::InferredType(BagType(InferredType::ClassName("S".into()))));
    push(&mut bag, var("v"), WitnessPayload::InferredType(BagType(InferredType::Numeric)));
    push(
        &mut bag,
        WitnessAttachment::holds_of("S", crate::model::file_analysis::MemberSpaces::PER_FAMILY.values, "v"),
        WitnessPayload::Edge(var("v")),
    );
    push(
        &mut bag,
        WitnessAttachment::returns_of("S", "v"),
        WitnessPayload::InferredType(BagType(InferredType::String)),
    );
    push(
        &mut bag,
        var("$r"),
        WitnessPayload::Projected { base: var("$s"), step: ProjectionStep::ValueHop { member: "v".into(), spaces: crate::model::file_analysis::SpaceAsk::only(crate::model::file_analysis::MemberSpaces::PER_FAMILY.values) } },
    );
    push(
        &mut bag,
        var("$c"),
        WitnessPayload::Invoke {
            callee: crate::model::witnesses::Callee::Method {
                name: "v".into(),
                lookup: crate::model::witnesses::Lookup::Receiver,
                constructs: false,
            },
            receiver: Some(var("$s")),
            args: Some(Vec::new()),
            demand: None,
        },
    );
    let reg = ReducerRegistry::with_defaults();
    let ask = |att: &WitnessAttachment| {
        let q = ReducerQuery::new(att, None);
        reg.query(&bag, &q)
    };
    assert_eq!(ask(&var("$r")), ReducedValue::Type(InferredType::Numeric), "a value read is the field");
    assert_eq!(ask(&var("$c")), ReducedValue::Type(InferredType::String), "a call is the method");
}

#[test]
fn value_hop_on_a_method_only_name_answers_nothing() {
    // No field `m` anywhere: the read must not fall through to the method.
    let mut bag = WitnessBag::new();
    let s0 = ScopeId(0);
    let var = |n: &str| WitnessAttachment::Variable { name: n.into(), scope: s0 };
    let push = |bag: &mut WitnessBag, att: WitnessAttachment, payload: WitnessPayload| {
        bag.push(Witness {
            attachment: att,
            source: WitnessSource::Builder("test".into()),
            payload,
            span: span(0, 0, 0, 0),
        });
    };
    push(&mut bag, var("$s"), WitnessPayload::InferredType(BagType(InferredType::ClassName("S".into()))));
    push(
        &mut bag,
        WitnessAttachment::returns_of("S", "m"),
        WitnessPayload::InferredType(BagType(InferredType::String)),
    );
    push(
        &mut bag,
        var("$r"),
        WitnessPayload::Projected { base: var("$s"), step: ProjectionStep::ValueHop { member: "m".into(), spaces: crate::model::file_analysis::SpaceAsk::only(crate::model::file_analysis::MemberSpaces::PER_FAMILY.values) } },
    );
    let reg = ReducerRegistry::with_defaults();
    let att = var("$r");
    let q = ReducerQuery::new(&att, None);
    assert_eq!(reg.query(&bag, &q), ReducedValue::None);
}

// ---- By-reference parameter binding: the `Param` attachment ----

/// The callee side of a by-reference binding, as its extraction publishes
/// it: `Param{S, execute, 1} → Edge(Variable{$output, body})`, and `$output`
/// typed by the callee's own last write.
fn callee_aliasing_position_one(bag: &mut WitnessBag, typed: bool) {
    let body = ScopeId(1);
    // Zero-width at the write's site, inside the body scope a
    // context-carrying test declares (rows 1..3): a SPANNED type witness is
    // a narrowing region and would be skipped at the scope's end point.
    let push = |bag: &mut WitnessBag, att: WitnessAttachment, payload: WitnessPayload| {
        bag.push(Witness {
            attachment: att,
            source: WitnessSource::Builder("test".into()),
            payload,
            span: span(2, 0, 2, 0),
        });
    };
    if typed {
        push(
            bag,
            WitnessAttachment::Variable { name: "$output".into(), scope: body },
            WitnessPayload::InferredType(BagType(InferredType::String)),
        );
    }
    push(
        bag,
        WitnessAttachment::Param { package: "S".into(), name: "execute".into(), index: 1 },
        WitnessPayload::Edge(WitnessAttachment::Variable { name: "$output".into(), scope: body }),
    );
}

fn ask_var(bag: &WitnessBag, name: &str) -> ReducedValue {
    let att = WitnessAttachment::Variable { name: name.into(), scope: ScopeId(0) };
    let q = ReducerQuery::new(&att, None);
    ReducerRegistry::with_defaults().query(bag, &q)
}

#[test]
fn param_of_binds_the_argument_through_the_receiver_and_only_at_aliased_positions() {
    // `$p->execute($cmd, $out)`: position 1 aliases, position 0 does not.
    // The call site pushes the same edge for both bare variables; only the
    // position the callee's bag aliases answers.
    let mut bag = WitnessBag::new();
    callee_aliasing_position_one(&mut bag, true);
    let s0 = ScopeId(0);
    let var = |n: &str| WitnessAttachment::Variable { name: n.into(), scope: s0 };
    let push = |bag: &mut WitnessBag, att: WitnessAttachment, payload: WitnessPayload| {
        bag.push(Witness {
            attachment: att,
            source: WitnessSource::Builder("test".into()),
            payload,
            span: span(5, 0, 5, 0),
        });
    };
    push(&mut bag, var("$p"), WitnessPayload::InferredType(BagType(InferredType::ClassName("S".into()))));
    for (name, index) in [("$cmd", 0u32), ("$out", 1u32)] {
        push(
            &mut bag,
            var(name),
            WitnessPayload::Projected {
                base: var("$p"),
                step: ProjectionStep::ParamOf { member: "execute".into(), index },
            },
        );
    }
    assert_eq!(
        ask_var(&bag, "$out"),
        ReducedValue::Type(InferredType::String),
        "the aliased position binds the argument to what the callee left in it"
    );
    assert_eq!(ask_var(&bag, "$cmd"), ReducedValue::None, "a by-value position binds nothing");
}

#[test]
fn a_bound_but_untyped_out_parameter_answers_unknown_not_silence() {
    // `function execute($cmd, &$output)` with no type and no write the
    // walker can name: the argument IS bound (a value flowed), so the
    // answer is `Unknown` — silence would read as by-value.
    let mut bag = WitnessBag::new();
    callee_aliasing_position_one(&mut bag, false);
    let param = |index| WitnessAttachment::Param { package: "S".into(), name: "execute".into(), index };
    let ask = |att: WitnessAttachment| ReducerRegistry::with_defaults().query(&bag, &ReducerQuery::new(&att, None));
    assert_eq!(ask(param(1)), ReducedValue::Type(InferredType::Unknown));
    assert_eq!(ask(param(0)), ReducedValue::None, "a by-value position binds nothing");
}

#[test]
fn a_parent_class_aliased_position_answers_the_child_dispatch() {
    // `Child extends S` declares nothing; `$c->execute($cmd, $out)` on a
    // `Child` receiver walks to S's `Param` the way a field read would.
    let mut bag = WitnessBag::new();
    callee_aliasing_position_one(&mut bag, true);
    let s0 = ScopeId(0);
    let var = |n: &str| WitnessAttachment::Variable { name: n.into(), scope: s0 };
    let push = |bag: &mut WitnessBag, att: WitnessAttachment, payload: WitnessPayload| {
        bag.push(Witness {
            attachment: att,
            source: WitnessSource::Builder("test".into()),
            payload,
            span: span(5, 0, 5, 0),
        });
    };
    push(&mut bag, var("$c"), WitnessPayload::InferredType(BagType(InferredType::ClassName("Child".into()))));
    push(
        &mut bag,
        var("$out"),
        WitnessPayload::Projected {
            base: var("$c"),
            step: ProjectionStep::ParamOf { member: "execute".into(), index: 1 },
        },
    );
    let mut packages: std::collections::HashMap<String, crate::model::file_analysis::PackageFacts> =
        std::collections::HashMap::new();
    packages.entry("Child".into()).or_default().parents = vec!["S".into()];
    let packages = crate::model::file_analysis::PackageTable::from(packages);
    // The context's scope chain is what the callee's `Variable` edge walks.
    let scopes = crate::model::file_analysis::Nested::from(vec![
        Scope { id: ScopeId(0), parent: None, kind: crate::model::file_analysis::ScopeKind::File, span: span(0, 0, 9, 0), package: None, owner: None, implicit_receiver: false, runs_on: None, closed: false, in_place: false, captures: Vec::new(), direct: false, hints: Vec::new() },
        Scope {
            id: ScopeId(1),
            parent: Some(ScopeId(0)),
            kind: crate::model::file_analysis::ScopeKind::Method { name: "execute".into() },
            span: span(1, 0, 3, 0),
            package: Some("S".into()),
            owner: None,
            implicit_receiver: false,
            runs_on: None,
            closed: false,
            in_place: false,
            captures: Vec::new(),
            direct: false,
            hints: Vec::new(),
        },
    ]);
    let ctx = BagContext {
        file: None,
        scopes: &scopes,
        symbols: crate::model::file_analysis::SymbolTable::empty(),
        pack: &Default::default(),
        imports: &Default::default(),
        index: crate::model::witnesses::IndexReads::new(None),
        package_parents: &packages,
        rails: &[],
        plugin_code: crate::model::file_analysis::PluginCode::NONE,
        stands_in: None,
        equations: None,
        lattice: &crate::model::conventions::PERL_CONVENTIONS.lattice,

        member_spaces: &crate::model::file_analysis::MemberSpaces::PER_FAMILY,

        iteration: &crate::model::conventions::IterationProtocol::NONE,
    };
    let att = var("$out");
    let q = ReducerQuery::new(&att, Some(&ctx));
    assert_eq!(
        ReducerRegistry::with_defaults().query(&bag, &q),
        ReducedValue::Type(InferredType::String)
    );
}

// An element of a sequence is any of its values: the join of them, so a
// mixed list's element is a union, not nothing.
#[test]
fn an_element_of_a_mixed_sequence_is_any_of_its_values() {
    let mut bag = WitnessBag::new();
    let s0 = ScopeId(0);
    let var = |n: &str| WitnessAttachment::Variable { name: n.into(), scope: s0 };
    let push = |bag: &mut WitnessBag, att: WitnessAttachment, payload: WitnessPayload| {
        bag.push(Witness { attachment: att, source: WitnessSource::Builder("test".into()), payload, span: span(0, 0, 0, 0) });
    };
    let cat = InferredType::ClassName("Cat".into());
    let bird = InferredType::ClassName("Bird".into());
    push(&mut bag, var("@pets"), WitnessPayload::InferredType(BagType(InferredType::Sequence(crate::model::file_analysis::Seq::tuple(vec![cat.clone(), bird.clone()].into(), crate::model::file_analysis::ListForm::Values)))));
    push(&mut bag, var("$p"), WitnessPayload::Projected { base: var("@pets"), step: ProjectionStep::Element });
    let p = var("$p");
    let q = ReducerQuery::new(&p, None);
    let want = crate::model::file_analysis::join(&cat, &bird, &crate::model::file_analysis::Unordered);
    assert!(matches!(want, InferredType::Union(_)));
    assert_eq!(ReducerRegistry::with_defaults().query(&bag, &q), ReducedValue::Type(want));
}

// ---- How an expression ends: the walk's own cycle guard ----

fn wends(att: WitnessAttachment, payload: WitnessPayload) -> Witness {
    Witness { attachment: att, source: WitnessSource::Builder("test".into()), payload, span: span(0, 0, 0, 1) }
}

fn call_ref(i: usize) -> WitnessAttachment {
    WitnessAttachment::Expression(RefIdx(i as u32))
}

/// A call reached through its ref edges onto itself where several nodes
/// collapse onto one key (a C macro expansion remapped onto its call site).
/// The edge adds nothing: what the call states answers, and one whose only
/// witness is the edge is the top, never "does not complete".
#[test]
fn a_call_edging_to_itself_ends_as_it_states() {
    let mut bag = WitnessBag::new();
    bag.push(wends(call_ref(0), WitnessPayload::Edge(call_ref(0))));
    assert_eq!(query_expr_ends(&bag, &call_ref(0), None), Ends::all(), "the edge alone is no evidence");
    bag.push(wends(call_ref(0), WitnessPayload::Effect(Effect::Ends(Ends::EXITS))));
    assert_eq!(query_expr_ends(&bag, &call_ref(0), None), Ends::EXITS);
}

/// A longer cycle joins what every call on it states.
#[test]
fn a_cycle_of_calls_joins_what_each_states() {
    let mut bag = WitnessBag::new();
    bag.push(wends(call_ref(0), WitnessPayload::Edge(call_ref(1))));
    bag.push(wends(call_ref(1), WitnessPayload::Edge(call_ref(0))));
    bag.push(wends(call_ref(1), WitnessPayload::Effect(Effect::Ends(Ends::UNWINDS))));
    assert_eq!(query_expr_ends(&bag, &call_ref(0), None), Ends::UNWINDS);
    assert_eq!(query_expr_ends(&bag, &call_ref(1), None), Ends::UNWINDS);
}

/// Value flow is not how an expression ends: an assignment's edge to its
/// right side is not followed. The calls a statement runs are named where
/// the statement is minted (gates, guard exits).
#[test]
fn value_flow_is_not_how_an_expression_ends() {
    let (assign, rhs) = (span(0, 0, 0, 9), span(0, 5, 0, 9));
    let mut bag = WitnessBag::new();
    bag.push(wends(WitnessAttachment::Expr(assign), WitnessPayload::Edge(WitnessAttachment::Expr(rhs))));
    bag.push(wends(WitnessAttachment::Expr(rhs), WitnessPayload::Effect(Effect::Ends(Ends::UNWINDS))));
    assert_eq!(query_expr_ends(&bag, &WitnessAttachment::Expr(assign), None), Ends::all());
    assert_eq!(query_expr_ends(&bag, &WitnessAttachment::Expr(rhs), None), Ends::UNWINDS);
}

/// A chain of edges far longer than a small thread's stack holds is walked
/// to its end on a stack that grows, instead of aborting the process.
#[test]
fn a_long_chain_of_calls_does_not_overflow_the_stack() {
    let answer = std::thread::Builder::new()
        .stack_size(SMALL_STACK)
        .spawn(|| {
            const HOPS: usize = 5_000;
            let mut bag = WitnessBag::new();
            for i in 0..HOPS {
                bag.push(wends(call_ref(i), WitnessPayload::Edge(call_ref(i + 1))));
            }
            bag.push(wends(call_ref(HOPS), WitnessPayload::Effect(Effect::Ends(Ends::EXITS))));
            query_expr_ends(&bag, &call_ref(0), None)
        })
        .expect("spawn")
        .join()
        .expect("the walk must not overflow the stack");
    assert_eq!(answer, Ends::EXITS, "the chain ends as its far end does");
}

#[test]
fn call_args_bind_to_the_callee_the_call_reaches_and_no_other() {
    use crate::model::file_analysis::SymbolId;
    let bag = WitnessBag::new();
    let cart = InferredType::ClassName("Cart".into());
    let passed = CallArgs::passed(vec![cart.clone()], crate::model::witnesses::ArgCount::Exactly(1));
    assert!(!passed.binds(&bag, SymbolId(1)), "a call's arguments bind nothing until it reaches its callee");

    let at_callee = passed.entering(&bag, SymbolId(1), false).expect("the callee binds them");
    assert!(at_callee.binds(&bag, SymbolId(1)));
    assert_eq!(&*at_callee, &[cart.clone()][..]);
    assert!(at_callee.entering(&bag, SymbolId(1), false).is_none(), "re-entering the callee keeps the frame");

    // Any later callable — an alias, a closure, a bridge — is not the call's.
    let elsewhere = at_callee.entering(&bag, SymbolId(2), true).expect("another callable drops them");
    assert_eq!(elsewhere, CallArgs::default());
    assert!(!elsewhere.binds(&bag, SymbolId(2)));
    assert!(elsewhere.is_empty());

    // A question that is no call binds nothing anywhere.
    assert!(CallArgs::default().entering(&bag, SymbolId(1), true).is_none());
    // A call passing nothing, with no receiver, leaves no frame to key.
    assert_eq!(CallArgs::passed(Vec::new(), crate::model::witnesses::ArgCount::NoCall).entering(&bag, SymbolId(1), false), Some(CallArgs::default()));
}

/// What a class's member holds is asked without what the asker's call passed;
/// what its method returns is asked with it.
#[test]
fn a_member_is_asked_for_without_its_askers_arguments() {
    let bag = WitnessBag::new();
    let on_the_way = CallArgs::passed(vec![InferredType::ClassName("Cart".into())], crate::model::witnesses::ArgCount::Exactly(1));
    let holds = WitnessAttachment::holds_of("Box", crate::model::file_analysis::NamespaceId::default(), "k");
    let returns = WitnessAttachment::returns_of("Box", "k");
    let asked_with = |att: &WitnessAttachment, args: &CallArgs| ReducerQuery::new(att, None).with_args(args.clone()).leaving_call(Some(&bag)).map(|q| q.args().clone());
    assert_eq!(asked_with(&holds, &on_the_way), Some(CallArgs::default()));
    assert_eq!(asked_with(&returns, &on_the_way), None);
}

#[test]
fn call_args_key_by_value() {
    let a = CallArgs::passed(vec![InferredType::ClassName("Cart".into())], crate::model::witnesses::ArgCount::Exactly(1));
    let b = CallArgs::passed(vec![InferredType::ClassName("Cart".into())], crate::model::witnesses::ArgCount::Exactly(1));
    let c = CallArgs::passed(vec![InferredType::ClassName("Box".into())], crate::model::witnesses::ArgCount::Exactly(1));
    assert_eq!(a.key(false), b.key(false));
    assert_ne!(a.key(false), c.key(false));
    assert_eq!(a.types_key(false), b.types_key(false));
    assert_eq!(CallArgs::default().key(true), None);
    let bare = CallArgs::passed(Vec::new(), crate::model::witnesses::ArgCount::NoCall);
    assert_eq!(bare.types_key(false), None);
    // Beside a receiver the bare call binds a window: another question
    // than what the body states.
    assert_ne!(bare.key(true), CallArgs::default().key(true));
    assert_ne!(bare.types_key(true), None);
}

/// An edge into a class's method is a fresh dispatch on that class: the
/// method is asked of the class's Self, the one key every caller of the
/// class meets, and the answer comes back as the dispatch's own receiver.
#[test]
fn a_redispatch_edge_asks_the_receivers_class_as_self() {
    let member = WitnessAttachment::returns_of("Foo".to_string(), "me".to_string());
    let read = WitnessAttachment::Expr(span(3, 0, 3, 9));
    let mut bag = WitnessBag::new();
    for (attachment, payload) in [
        (member.clone(), WitnessPayload::ReturnExpr(ReturnExpr::Receiver)),
        (read.clone(), WitnessPayload::Edge(member.clone())),
    ] {
        bag.push(Witness { attachment, source: WitnessSource::Builder("test".into()), payload, span: span(0, 0, 0, 0) });
    }
    let reg = ReducerRegistry::with_defaults();
    let _scope = FoldMemoScope::enter();
    assert_eq!(
        reg.query(&bag, &ReducerQuery::new(&read, None)),
        ReducedValue::Type(InferredType::ClassName("Foo".into())),
    );
    let as_self = ReducerQuery::new(&member, None).with_receiver(Some(InferredType::FirstParam { package: "Foo".into() }));
    let before = fold_memo_entries(&member);
    assert_eq!(before, 1, "the edge's dispatch is filed once");
    assert_eq!(reg.query_value(&bag, &as_self, crate::model::witnesses::Reads::Whole), ReducedValue::Type(InferredType::FirstParam { package: "Foo".into() }));
    assert_eq!(fold_memo_entries(&member), before, "the edge asked the method under a key of its own");
}

/// Whether a write is already said where it lands is asked of that point,
/// in a short list of facts and in one long enough to be kept in order, in
/// whichever order they were pushed.
#[test]
fn a_fact_is_found_where_it_starts() {
    let att = WitnessAttachment::Variable { name: "$x".into(), scope: ScopeId(0) };
    let at = |row: usize| Span { start: Point::new(row, 0), end: Point::new(row, 0) };
    for rows in [3usize, 40] {
        let mut bag = WitnessBag::new();
        for row in (0..rows).rev() {
            let source = WitnessSource::Builder("reset".into());
            bag.push(Witness { attachment: att.clone(), source, payload: WitnessPayload::Reset, span: at(row * 2) });
        }
        assert_eq!(bag.starting_at(&att, Point::new(2, 0)).count(), 1);
        assert_eq!(bag.starting_at(&att, Point::new(3, 0)).count(), 0);
        assert_eq!(bag.starting_at(&att, Point::new(rows * 2, 0)).count(), 0);
    }
}
