use super::*;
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
        WitnessPayload::InferredType(InferredType::FirstParam {
            package: "Foo".into(),
        }),
    ));
    bag.push(wvar(
        "$self",
        0,
        WitnessPayload::Observation(TypeObservation::HashRefAccess),
    ));
    bag.push(wvar(
        "$other",
        0,
        WitnessPayload::Observation(TypeObservation::ArrayRefAccess),
    ));

    let att = WitnessAttachment::Variable {
        name: "$self".into(),
        scope: ScopeId(0),
    };
    let hits = bag.for_attachment(&att);
    assert_eq!(hits.len(), 2);
}

// ---- Part 6 core bug: Mojo sub name, blessed-hashref ----

#[test]
fn mojo_sub_name_does_not_flip_type_to_hashref() {
    // `sub name { my $self = shift; return $self->{name} unless @_; … }`
    // inside a Mojo::Base class — `$self` is blessed, and the
    // hashref access is *backing-rep consistent* with Mojo::Base.
    // The old flat-enum inference would overwrite ClassName with
    // HashRef. The resolver must keep the class.
    let mut bag = WitnessBag::new();
    bag.push(wvar(
        "$self",
        0,
        WitnessPayload::InferredType(InferredType::FirstParam {
            package: "Mojolicious::Routes::Route".into(),
        }),
    ));
    bag.push(wvar(
        "$self",
        0,
        WitnessPayload::Observation(TypeObservation::HashRefAccess),
    ));

    let reg = ReducerRegistry::with_defaults();
    let att = WitnessAttachment::Variable {
        name: "$self".into(),
        scope: ScopeId(0),
    };
    let q = ReducerQuery {
        args: Default::default(),        attachment: &att,
        point: None,
        framework: FrameworkFact::MojoBase,
        arity_hint: None, receiver: None, context: None,
    };
    let v = reg.query(&bag, &q);
    assert_eq!(
        v,
        ReducedValue::Type(InferredType::ClassName("Mojolicious::Routes::Route".into()))
    );
}

// ---- Sanity: no class evidence — plain hash access folds to HashRef ----

#[test]
fn plain_hashref_access_without_class_evidence() {
    let mut bag = WitnessBag::new();
    bag.push(wvar(
        "$cfg",
        1,
        WitnessPayload::Observation(TypeObservation::HashRefAccess),
    ));

    let reg = ReducerRegistry::with_defaults();
    let att = WitnessAttachment::Variable {
        name: "$cfg".into(),
        scope: ScopeId(1),
    };
    let q = ReducerQuery {
        args: Default::default(),        attachment: &att,
        point: None,
        framework: FrameworkFact::Plain,
        arity_hint: None, receiver: None, context: None,
    };
    assert_eq!(
        reg.query(&bag, &q),
        ReducedValue::Type(InferredType::HashRef)
    );
}

// ---- Arrayref-backed class via bless target ----

#[test]
fn bless_target_array_with_class_assertion_keeps_class() {
    // `bless [], $c` in scope + `$x = Foo->new` → $x is ClassName,
    // rep is Array. Access as `$x->[0]` matches rep; class wins.
    let mut bag = WitnessBag::new();
    bag.push(wvar(
        "$x",
        2,
        WitnessPayload::InferredType(InferredType::ClassName("Arr::Foo".into())),
    ));
    bag.push(wvar(
        "$x",
        2,
        WitnessPayload::Observation(TypeObservation::BlessTarget(Rep::Array)),
    ));
    bag.push(wvar(
        "$x",
        2,
        WitnessPayload::Observation(TypeObservation::ArrayRefAccess),
    ));

    let reg = ReducerRegistry::with_defaults();
    let att = WitnessAttachment::Variable {
        name: "$x".into(),
        scope: ScopeId(2),
    };
    let q = ReducerQuery {
        args: Default::default(),        attachment: &att,
        point: None,
        framework: FrameworkFact::Plain,
        arity_hint: None, receiver: None, context: None,
    };
    assert_eq!(
        reg.query(&bag, &q),
        ReducedValue::Type(InferredType::ClassName("Arr::Foo".into()))
    );
}

// ---- CoreClass (Perl 5.38) — hashref access is a contradiction ----

#[test]
fn core_class_still_holds_class_against_hashref_access() {
    // Perl 5.38 `class` uses opaque fields — `$self->{k}` inside
    // is really a bug, but the type should stay ClassName so the
    // rest of the chain types correctly. A separate diagnostic
    // pass would warn.
    let mut bag = WitnessBag::new();
    bag.push(wvar(
        "$self",
        0,
        WitnessPayload::InferredType(InferredType::FirstParam {
            package: "MyApp::Thing".into(),
        }),
    ));
    bag.push(wvar(
        "$self",
        0,
        WitnessPayload::Observation(TypeObservation::HashRefAccess),
    ));

    let reg = ReducerRegistry::with_defaults();
    let att = WitnessAttachment::Variable {
        name: "$self".into(),
        scope: ScopeId(0),
    };
    let q = ReducerQuery {
        args: Default::default(),        attachment: &att,
        point: None,
        framework: FrameworkFact::CoreClass,
        arity_hint: None, receiver: None, context: None,
    };
    assert_eq!(
        reg.query(&bag, &q),
        ReducedValue::Type(InferredType::ClassName("MyApp::Thing".into()))
    );
}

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
        payload: WitnessPayload::InferredType(InferredType::ClassName(
            "Mojolicious::Routes::Route".into(),
        )),
        span: span(0, 0, 0, 0),
    });

    let reg = ReducerRegistry::with_defaults();
    let att = WitnessAttachment::Expression(get_ref);
    let q = ReducerQuery {
        args: Default::default(),        attachment: &att,
        point: None,
        framework: FrameworkFact::Plain,
        arity_hint: None, receiver: None, context: None,
    };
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
    let q = ReducerQuery {
        args: Default::default(),        attachment: &att,
        point: None,
        framework: FrameworkFact::Plain,
        arity_hint: None, receiver: None, context: None,
    };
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
    let q = ReducerQuery {
        args: Default::default(),        attachment: &a,
        point: None,
        framework: FrameworkFact::Plain,
        arity_hint: None, receiver: None, context: None,
    };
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
        payload: WitnessPayload::InferredType(InferredType::String),
        span: span(0, 0, 0, 0),
    });
    let reg = ReducerRegistry::with_defaults();
    let q = ReducerQuery {
        args: Default::default(),        attachment: &a,
        point: None,
        framework: FrameworkFact::Plain,
        arity_hint: None, receiver: None, context: None,
    };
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
        payload: WitnessPayload::InferredType(InferredType::HashRef),
        span: span(0, 0, 0, 0), // zero = outer / unconstrained
    });
    bag.push(Witness {
        attachment: WitnessAttachment::Variable {
            name: "$v".into(),
            scope: ScopeId(0),
        },
        source: WitnessSource::Builder("narrowing".into()),
        payload: WitnessPayload::InferredType(InferredType::ArrayRef),
        span: span(4, 0, 8, 0),
    });

    let reg = ReducerRegistry::with_defaults();
    let att = WitnessAttachment::Variable {
        name: "$v".into(),
        scope: ScopeId(0),
    };

    let inside = ReducerQuery {
        args: Default::default(),        attachment: &att,
        point: Some(ReadPoint::position(p(5, 4))),
        framework: FrameworkFact::Plain,
        arity_hint: None, receiver: None, context: None,
    };
    assert_eq!(
        reg.query(&bag, &inside),
        ReducedValue::Type(InferredType::ArrayRef)
    );

    let outside = ReducerQuery {
        args: Default::default(),        attachment: &att,
        point: Some(ReadPoint::position(p(2, 0))),
        framework: FrameworkFact::Plain,
        arity_hint: None, receiver: None, context: None,
    };
    assert_eq!(
        reg.query(&bag, &outside),
        ReducedValue::Type(InferredType::HashRef)
    );
}

// ---- BranchArm reduction (ternary + explicit if/else) ----
//
// Branch arms are now plain `InferredType` witnesses with source
// `Builder("branch_arm")` (no longer a dedicated TypeObservation
// variant). For variable arms the walker pushes `Edge(Variable{...})`
// instead and the registry materializes through to the resolved
// type before BranchArmFold sees it. These tests pin the agreement
// rule on direct types.

// A ternary arm: one type witness on the ternary's `BranchArm(span)`.
fn wbranch(t: InferredType) -> Witness {
    Witness {
        attachment: WitnessAttachment::BranchArm(span(0, 0, 0, 0)),
        source: WitnessSource::Builder("branch_arm".into()),
        payload: WitnessPayload::InferredType(t),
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
    let q = ReducerQuery {
        args: Default::default(),        attachment: &att,
        point: None,
        framework: FrameworkFact::Plain,
        arity_hint: None, receiver: None, context: None,
    };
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
    let q = ReducerQuery {
        args: Default::default(),        attachment: &att,
        point: None,
        framework: FrameworkFact::Plain,
        arity_hint: None, receiver: None, context: None,
    };
    assert_eq!(reg.query(&bag, &q), ReducedValue::Type(crate::model::file_analysis::join(&InferredType::Numeric, &InferredType::String, &crate::model::file_analysis::Unordered)));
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
        payload: WitnessPayload::InferredType(InferredType::String),
        span: span(0, 0, 0, 0),
    });
    bag.push(Witness {
        attachment: WitnessAttachment::Variable {
            name: "$b".into(),
            scope: ScopeId(0),
        },
        source: WitnessSource::Builder("test".into()),
        payload: WitnessPayload::InferredType(InferredType::String),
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
    let q = ReducerQuery {
        args: Default::default(),        attachment: &att,
        point: None,
        framework: FrameworkFact::Plain,
        arity_hint: None, receiver: None, context: None,
    };
    assert_eq!(
        reg.query(&bag, &q),
        ReducedValue::Type(InferredType::String)
    );
}

// ---- ReturnExpr-based arity dispatch ----

fn wsym(sym_id: u32, payload: WitnessPayload) -> Witness {
    Witness {
        attachment: WitnessAttachment::Symbol(crate::model::file_analysis::SymbolId(sym_id)),
        source: WitnessSource::Builder("arity_detection".into()),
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
                (ArgGuard::Empty, ReturnExpr::Concrete(InferredType::String)),
                (ArgGuard::Any, ReturnExpr::Receiver),
            ],
        }),
    ));

    let reg = ReducerRegistry::with_defaults();
    let att = WitnessAttachment::Symbol(crate::model::file_analysis::SymbolId(sub_id));
    let receiver = InferredType::ClassName("MojoRoute".into());

    // Caller passes no args: `$r->name` — arity 0.
    let q0 = ReducerQuery {
        args: Default::default(),        attachment: &att,
        point: None,
        framework: FrameworkFact::Plain,
        arity_hint: Some(0),
        receiver: Some(receiver.clone()),
        context: None,
    };
    assert_eq!(
        reg.query(&bag, &q0),
        ReducedValue::Type(InferredType::String)
    );

    // Caller passes one arg: `$r->name('x')` — arity 1 falls through
    // to Any → Receiver, returning the invocant class.
    let q1 = ReducerQuery {
        args: Default::default(),        attachment: &att,
        point: None,
        framework: FrameworkFact::Plain,
        arity_hint: Some(1),
        receiver: Some(receiver.clone()),
        context: None,
    };
    assert_eq!(
        reg.query(&bag, &q1),
        ReducedValue::Type(receiver.clone())
    );

    // Arity unknown — Empty doesn't match None (strict Some(0)
    // only), Any does. Returns Receiver substitution.
    let qn = ReducerQuery {
        args: Default::default(),        attachment: &att,
        point: None,
        framework: FrameworkFact::Plain,
        arity_hint: None,
        receiver: Some(receiver.clone()),
        context: None,
    };
    assert_eq!(reg.query(&bag, &qn), ReducedValue::Type(receiver));
}

#[test]
fn numeric_then_string_prefers_numeric_noop_when_class_set() {
    let mut bag = WitnessBag::new();
    bag.push(wvar(
        "$n",
        0,
        WitnessPayload::Observation(TypeObservation::NumericUse),
    ));
    let reg = ReducerRegistry::with_defaults();
    let att = WitnessAttachment::Variable {
        name: "$n".into(),
        scope: ScopeId(0),
    };
    let q = ReducerQuery {
        args: Default::default(),        attachment: &att,
        point: None,
        framework: FrameworkFact::Plain,
        arity_hint: None, receiver: None, context: None,
    };
    assert_eq!(
        reg.query(&bag, &q),
        ReducedValue::Type(InferredType::Numeric)
    );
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
        payload: WitnessPayload::InferredType(InferredType::HashRef),
        span: span(0, 0, 0, 0),
    });
    bag.push(Witness {
        attachment: WitnessAttachment::Symbol(sym_id),
        source: WitnessSource::Plugin("test-plugin".into()),
        payload: WitnessPayload::InferredType(InferredType::ClassName("Baz".into())),
        span: span(0, 0, 0, 0),
    });
    let reg = ReducerRegistry::with_defaults();
    let att = WitnessAttachment::Symbol(sym_id);
    let q = ReducerQuery {
        args: Default::default(),        attachment: &att,
        point: None,
        framework: FrameworkFact::Plain,
        arity_hint: None, receiver: None, context: None,
    };
    match reg.query(&bag, &q) {
        ReducedValue::Type(InferredType::ClassName(name)) => {
            assert_eq!(
                name, "Baz",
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
        payload: WitnessPayload::InferredType(InferredType::String),
        span: span(0, 0, 0, 0),
    });
    let reg = ReducerRegistry::with_defaults();
    let att = WitnessAttachment::Symbol(sym_id);
    let q = ReducerQuery {
        args: Default::default(),        attachment: &att,
        point: None,
        framework: FrameworkFact::Plain,
        arity_hint: None, receiver: None, context: None,
    };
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
        payload: WitnessPayload::ReturnExpr(ReturnExpr::Concrete(InferredType::HashRef)),
        span: span(0, 0, 0, 0),
    });
    let reg = ReducerRegistry::with_defaults();
    let att = WitnessAttachment::Symbol(sym_id);
    let q = ReducerQuery {
        args: Default::default(),        attachment: &att,
        point: None,
        framework: FrameworkFact::Plain,
        arity_hint: None,
        receiver: None,
        context: None,
    };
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
    let q_with = ReducerQuery {
        args: Default::default(),        attachment: &att,
        point: None,
        framework: FrameworkFact::Plain,
        arity_hint: None,
        receiver: Some(InferredType::ClassName("Foo".into())),
        context: None,
    };
    assert_eq!(
        reg.query(&bag, &q_with),
        ReducedValue::Type(InferredType::ClassName("Foo".into()))
    );
    let q_without = ReducerQuery {
        args: Default::default(),        attachment: &att,
        point: None,
        framework: FrameworkFact::Plain,
        arity_hint: None,
        receiver: None,
        context: None,
    };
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
    let q_with = ReducerQuery {
        attachment: &att,
        point: None,
        framework: FrameworkFact::Plain,
        arity_hint: None,
        receiver: None,
        args: CallArgs::passed(vec![
            InferredType::ClassName("Gadget".into()),
            InferredType::ClassName("Widget".into()),
        ]),
        context: None,
    };
    assert_eq!(
        reg.query(&bag, &q_with),
        ReducedValue::Type(InferredType::ClassName("Widget".into())),
        "Arg(1) picks the second argument's type"
    );
    let q_without = ReducerQuery {
        attachment: &att,
        point: None,
        framework: FrameworkFact::Plain,
        arity_hint: None,
        receiver: None,
        args: Default::default(),
        context: None,
    };
    assert_eq!(
        reg.query(&bag, &q_without),
        ReducedValue::None,
        "no args (bare sym probe) → None, like Receiver without a receiver"
    );
}

/// `UnionOnArgs` dispatches on `q.arity_hint`. `Empty` matches `Some(0)`,
/// `Any` is the catch-all. Unmatched returns None.
#[test]
fn return_expr_union_on_args_dispatches_by_arity() {
    let sym_id = SymbolId(13);
    let mut bag = WitnessBag::new();
    bag.push(Witness {
        attachment: WitnessAttachment::Symbol(sym_id),
        source: WitnessSource::Builder("test".into()),
        payload: WitnessPayload::ReturnExpr(ReturnExpr::UnionOnArgs {
            branches: vec![
                (ArgGuard::Empty, ReturnExpr::Concrete(InferredType::String)),
                (ArgGuard::Any, ReturnExpr::Receiver),
            ],
        }),
        span: span(0, 0, 0, 0),
    });
    let reg = ReducerRegistry::with_defaults();
    let att = WitnessAttachment::Symbol(sym_id);

    let q_empty = ReducerQuery {
        args: Default::default(),        attachment: &att,
        point: None,
        framework: FrameworkFact::Plain,
        arity_hint: Some(0),
        receiver: Some(InferredType::ClassName("Foo".into())),
        context: None,
    };
    assert_eq!(
        reg.query(&bag, &q_empty),
        ReducedValue::Type(InferredType::String),
        "arity 0 must hit the Empty arm before Any"
    );

    let q_any = ReducerQuery {
        args: Default::default(),        attachment: &att,
        point: None,
        framework: FrameworkFact::Plain,
        arity_hint: Some(1),
        receiver: Some(InferredType::ClassName("Foo".into())),
        context: None,
    };
    assert_eq!(
        reg.query(&bag, &q_any),
        ReducedValue::Type(InferredType::ClassName("Foo".into())),
        "arity 1 falls through to Any => Receiver"
    );

    let q_no_hint = ReducerQuery {
        args: Default::default(),        attachment: &att,
        point: None,
        framework: FrameworkFact::Plain,
        arity_hint: None,
        receiver: Some(InferredType::ClassName("Foo".into())),
        context: None,
    };
    assert_eq!(
        reg.query(&bag, &q_no_hint),
        ReducedValue::Type(InferredType::ClassName("Foo".into())),
        "no hint falls through Empty (strict Some(0) only) and \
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
    let q = ReducerQuery {
        args: Default::default(),        attachment: &att,
        point: None,
        framework: FrameworkFact::Plain,
        arity_hint: None,
        receiver: Some(receiver.clone()),
        context: None,
    };
    let result = reg.query(&bag, &q);
    let ReducedValue::Type(InferredType::ClassName(class)) = result else {
        panic!("expected ClassName(row); got {:?}", result);
    };
    assert_eq!(
        class, "Schema::Result::Users",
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
    let package_framework: HashMap<String, FrameworkFact> = HashMap::new();
    let scopes: Vec<Scope> = Vec::new();
    let consumers: Vec<String> = Vec::new();
    let ctx = BagContext {
        scopes: &scopes,
        symbols: &[],
        package_framework: &package_framework,
        module_index: None,
        package_parents: &package_parents,
        app_surface_consumers: &consumers,
        lattice: &crate::model::conventions::PERL_CONVENTIONS.lattice,

        member_spaces: &crate::model::file_analysis::MemberSpaces::PER_FAMILY,
    };

    let reg = ReducerRegistry::with_defaults();

    // One top-level query → one shared QueryState (memo) across both
    // child reaches. The inheritance fallback recurses
    // Member{Parent, m} carrying each child's receiver.
    let mut state = QueryState::new();

    let foo_att = WitnessAttachment::returns_of("Foo", "m");
    let foo_q = ReducerQuery {
        args: Default::default(),        attachment: &foo_att,
        point: None,
        framework: FrameworkFact::Plain,
        arity_hint: None,
        receiver: Some(InferredType::ClassName("Foo".into())),
        context: Some(&ctx),
    };
    let foo_result = reg.query_rec(&bag, &foo_q, &mut state);

    let bar_att = WitnessAttachment::returns_of("Bar", "m");
    let bar_q = ReducerQuery {
        args: Default::default(),        attachment: &bar_att,
        point: None,
        framework: FrameworkFact::Plain,
        arity_hint: None,
        receiver: Some(InferredType::ClassName("Bar".into())),
        context: Some(&ctx),
    };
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

/// A chase past `QUERY_REC_DEPTH_CAP` stops at the budget and answers `None`.
/// A stack overflow is not a catchable panic, so reaching the assertion at all
/// is half of what this pins.
#[test]
fn a_chase_past_the_depth_cap_degrades_instead_of_aborting() {
    const HOPS: usize = 600;
    let answer = method_return_on_small_stack(HOPS);
    assert!(
        answer.is_none(),
        "a {HOPS}-hop chase is past the cap, so a truncated answer is expected; \
         got {answer:?}"
    );
}

/// A chase just under the cap resolves, on a stack it would overflow without
/// growing — in both build profiles. Base-verify by calling
/// `query_rec_on_stack` directly from `query_rec`: this aborts.
#[test]
fn a_chase_deeper_than_the_stack_resolves_within_the_cap() {
    assert!(
        method_return_on_small_stack(480).is_some(),
        "a 480-hop chain is within the cap and must resolve however small the stack"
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

/// The fold must not depend on map iteration order — a gate, not a note.
///
/// Today nothing relies on this. Once conclusions are baked into the cache
/// (`docs/adr/conclusion-layer.md`) it becomes a correctness precondition:
/// a fold that varies by iteration order produces a stale answer that
/// MATCHES ITS OWN FINGERPRINT, which is a perfect mechanism protecting a
/// broken premise. So it fails a build here instead.
///
/// The lever is that `RandomState` seeds per instance, so two independently
/// built analyses of the same source carry maps with different iteration
/// orders. That makes this probabilistic per source and reliable across the
/// set — which is why the vacuity guard below matters more than it looks:
/// if seeding ever stops varying, this test would pass by construction while
/// checking nothing, and it says so instead.
///
/// Scope honestly: this observes no order dependence on the fold paths
/// exercised below. It is not a proof over all Perl.
#[test]
fn the_fold_does_not_depend_on_map_iteration_order() {
    use std::collections::HashMap;

    // Vacuity guard. Two same-content maps must disagree about iteration
    // order, or the comparison below proves nothing.
    let order_of = || {
        let m: HashMap<u32, u32> = (0..64u32).map(|i| (i, i)).collect();
        m.keys().copied().collect::<Vec<_>>()
    };
    let mut seeds_vary = false;
    for _ in 0..8 {
        if order_of() != order_of() {
            seeds_vary = true;
            break;
        }
    }
    assert!(
        seeds_vary,
        "two independently built HashMaps iterated identically 8 times — \
         map seeding no longer varies per instance, so this test cannot \
         detect order dependence and must be rewritten rather than trusted"
    );

    // One source per fold path that could plausibly read a map: framework
    // accessor synthesis, branch-arm agreement, arity discrimination,
    // inheritance, and a structural projection.
    let sources: &[(&str, &str)] = &[
        ("moo accessors", "package W;\nuse Moo;\nhas name => (is => 'ro', isa => sub {});\n\
                           has size => (is => 'rw');\nsub go { my $s = shift; return $s->name }\n1;\n"),
        ("branch arms", "package B;\nsub pick { my $c = shift;\n  if ($c) { return 'x' } else { return 'y' }\n}\n\
                         sub num { return 1 + 1 }\n1;\n"),
        ("arity union", "package A;\nsub acc { my $s = shift; if (@_) { return $s } return $s->{v} }\n\
                         sub go { my $s = shift; return $s->acc(1) }\n1;\n"),
        ("inheritance", "package P;\nsub make { my $c = shift; return bless {}, $c }\n\
                         package C;\nour @ISA = ('P');\nsub run { my $s = shift; return $s->make }\n1;\n"),
        ("projection", "package H;\nsub cfg { return { host => 'h', port => 1 } }\n\
                        sub go { my $s = shift; my $c = $s->cfg; return $c->{host} }\n1;\n"),
    ];

    // Every sub's resolved return, sorted by name so the COMPARISON is over
    // values rather than over output ordering — output ordering is not the
    // property under test.
    let conclusions = |src: &str| -> Vec<(String, String)> {
        let mut parser = crate::build::builder::create_parser();
        let tree = parser.parse(src, None).expect("parse");
        let fa = crate::build::builder::build(&tree, src.as_bytes());
        let mut out: Vec<(String, String)> = fa
            .symbols()
            .iter()
            .filter(|s| {
                matches!(
                    s.kind,
                    crate::model::file_analysis::SymKind::Sub
                        | crate::model::file_analysis::SymKind::Method
                )
            })
            .map(|s| {
                let t = fa.sub_return_type_at_arity(&s.name, None);
                (s.name.clone(), format!("{t:?}"))
            })
            .collect();
        out.sort();
        out
    };

    for (label, src) in sources {
        let first = conclusions(src);
        assert!(
            !first.is_empty(),
            "{label}: no subs resolved, so this source exercises nothing"
        );
        // Several rounds: each build re-seeds, so a dependence that only
        // shows on some orderings still surfaces.
        for round in 0..6 {
            let again = conclusions(src);
            assert_eq!(
                first, again,
                "{label}: the fold gave a different answer on round {round} \
                 with identical input — an iteration-order dependence, which \
                 makes a baked conclusion unsound"
            );
        }
    }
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
    push(&mut bag, var("$s"), WitnessPayload::InferredType(InferredType::ClassName("S".into())));
    push(&mut bag, var("v"), WitnessPayload::InferredType(InferredType::Numeric));
    push(
        &mut bag,
        WitnessAttachment::holds_of("S", crate::model::file_analysis::MemberSpaces::PER_FAMILY.values, "v"),
        WitnessPayload::Edge(var("v")),
    );
    push(
        &mut bag,
        WitnessAttachment::returns_of("S", "v"),
        WitnessPayload::InferredType(InferredType::String),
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
        },
    );
    let reg = ReducerRegistry::with_defaults();
    let ask = |att: &WitnessAttachment| {
        let q = ReducerQuery {
            args: Default::default(),
            attachment: att,
            point: None,
            framework: FrameworkFact::Plain,
            arity_hint: None,
            receiver: None,
            context: None,
        };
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
    push(&mut bag, var("$s"), WitnessPayload::InferredType(InferredType::ClassName("S".into())));
    push(
        &mut bag,
        WitnessAttachment::returns_of("S", "m"),
        WitnessPayload::InferredType(InferredType::String),
    );
    push(
        &mut bag,
        var("$r"),
        WitnessPayload::Projected { base: var("$s"), step: ProjectionStep::ValueHop { member: "m".into(), spaces: crate::model::file_analysis::SpaceAsk::only(crate::model::file_analysis::MemberSpaces::PER_FAMILY.values) } },
    );
    let reg = ReducerRegistry::with_defaults();
    let att = var("$r");
    let q = ReducerQuery {
        args: Default::default(),
        attachment: &att,
        point: None,
        framework: FrameworkFact::Plain,
        arity_hint: None,
        receiver: None,
        context: None,
    };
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
            WitnessPayload::InferredType(InferredType::String),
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
    let q = ReducerQuery {
        args: Default::default(),
        attachment: &att,
        point: None,
        framework: FrameworkFact::Plain,
        arity_hint: None,
        receiver: None,
        context: None,
    };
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
    push(&mut bag, var("$p"), WitnessPayload::InferredType(InferredType::ClassName("S".into())));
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
    let s0 = ScopeId(0);
    bag.push(Witness {
        attachment: WitnessAttachment::Variable { name: "$out".into(), scope: s0 },
        source: WitnessSource::Builder("test".into()),
        payload: WitnessPayload::Edge(WitnessAttachment::Param {
            package: "S".into(),
            name: "execute".into(),
            index: 1,
        }),
        span: span(5, 0, 5, 0),
    });
    assert_eq!(ask_var(&bag, "$out"), ReducedValue::Type(InferredType::Unknown));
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
    push(&mut bag, var("$c"), WitnessPayload::InferredType(InferredType::ClassName("Child".into())));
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
    // The context's scope chain is what the callee's `Variable` edge walks.
    let scopes: Vec<Scope> = vec![
        Scope { id: ScopeId(0), parent: None, kind: crate::model::file_analysis::ScopeKind::File, span: span(0, 0, 9, 0), package: None, owner: None, implicit_receiver: false, runs_on: None, closed: false, captures: Vec::new(), direct: false, hints: Vec::new() },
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
            captures: Vec::new(),
            direct: false,
            hints: Vec::new(),
        },
    ];
    let ctx = BagContext {
        scopes: &scopes,
        symbols: &[],
        package_framework: &packages,
        module_index: None,
        package_parents: &packages,
        app_surface_consumers: &[],
        lattice: &crate::model::conventions::PERL_CONVENTIONS.lattice,

        member_spaces: &crate::model::file_analysis::MemberSpaces::PER_FAMILY,
    };
    let att = var("$out");
    let q = ReducerQuery {
        args: Default::default(),
        attachment: &att,
        point: None,
        framework: FrameworkFact::Plain,
        arity_hint: None,
        receiver: None,
        context: Some(&ctx),
    };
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
    push(&mut bag, var("@pets"), WitnessPayload::InferredType(InferredType::Sequence(vec![cat.clone(), bird.clone()])));
    push(&mut bag, var("$p"), WitnessPayload::Projected { base: var("@pets"), step: ProjectionStep::Element });
    let q = ReducerQuery {
        args: Default::default(),
        attachment: &var("$p"),
        point: None,
        framework: FrameworkFact::Plain,
        arity_hint: None,
        receiver: None,
        context: None,
    };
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

/// A chain of edges far longer than a small thread's stack holds degrades to
/// the top past the depth budget instead of aborting the process.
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
    assert_eq!(answer, Ends::all(), "past the depth budget the answer is the top");
}

#[test]
fn call_args_bind_to_the_callee_the_call_reaches_and_no_other() {
    use crate::model::file_analysis::SymbolId;
    let bag = WitnessBag::new();
    let cart = InferredType::ClassName("Cart".into());
    let passed = CallArgs::passed(vec![cart.clone()]);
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
    assert_eq!(CallArgs::passed(Vec::new()).entering(&bag, SymbolId(1), false), Some(CallArgs::default()));
}

#[test]
fn call_args_key_by_value() {
    let a = CallArgs::passed(vec![InferredType::ClassName("Cart".into())]);
    let b = CallArgs::passed(vec![InferredType::ClassName("Cart".into())]);
    let c = CallArgs::passed(vec![InferredType::ClassName("Box".into())]);
    assert_eq!(a.key(), b.key());
    assert_ne!(a.key(), c.key());
    assert_eq!(a.types_key(), b.types_key());
    assert_eq!(CallArgs::default().key(), None);
    assert_eq!(CallArgs::passed(Vec::new()).types_key(), None);
}
