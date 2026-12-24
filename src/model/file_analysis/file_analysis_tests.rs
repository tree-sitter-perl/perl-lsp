use crate::model::file_analysis::Acquire;
use super::*;
use tree_sitter::Point;

/// Helper: build a minimal FileAnalysis with a single file scope and given type constraints.
/// Constraints are pushed via `push_type_constraint` so the witness bag carries them —
/// the bag is the sole store post-D4-followup.
fn fa_with_constraints(constraints: Vec<TypeConstraint>) -> FileAnalysis {
    let mut fa = FileAnalysis::new(FileAnalysisParts {
        scopes: vec![Scope {
            id: ScopeId(0),
            parent: None,
            kind: ScopeKind::File,
            span: Span {
                start: Point::new(0, 0),
                end: Point::new(10, 0),
            },
            package: None,
            owner: None,
            implicit_receiver: false,
            runs_on: None,
            closed: false,
            in_place: false,
            captures: Vec::new(),
            direct: false,
            hints: Vec::new(),
        }]
        .into(),
        ..Default::default()
    });
    for tc in constraints {
        fa.push_type_constraint(tc);
    }
    fa
}

fn constraint(var: &str, row: usize, inferred_type: InferredType) -> TypeConstraint {
    TypeConstraint {
        variable: var.to_string(),
        scope: ScopeId(0),
        constraint_span: Span {
            start: Point::new(row, 0),
            end: Point::new(row, 20),
        },
        inferred_type: crate::model::witnesses::BagType(inferred_type),
    }
}

// ---- Type constraint resolution tests ----

#[test]
fn test_resolve_hashref_type() {
    let fa = fa_with_constraints(vec![constraint("$href", 0, InferredType::HashRef)]);
    assert_eq!(
        fa.inferred_type_via_bag("$href", Point::new(1, 0)),
        Some(InferredType::HashRef)
    );
}

#[test]
fn test_resolve_arrayref_type() {
    let fa = fa_with_constraints(vec![constraint("$aref", 0, InferredType::ArrayRef)]);
    assert_eq!(
        fa.inferred_type_via_bag("$aref", Point::new(1, 0)),
        Some(InferredType::ArrayRef)
    );
}

#[test]
fn test_resolve_coderef_type() {
    let fa = fa_with_constraints(vec![constraint(
        "$cref",
        0,
        InferredType::CodeRef { return_edge: None },
    )]);
    assert_eq!(
        fa.inferred_type_via_bag("$cref", Point::new(1, 0)),
        Some(InferredType::CodeRef { return_edge: None })
    );
}

#[test]
fn test_resolve_regexp_type() {
    let fa = fa_with_constraints(vec![constraint("$re", 0, InferredType::Regexp)]);
    assert_eq!(
        fa.inferred_type_via_bag("$re", Point::new(1, 0)),
        Some(InferredType::Regexp)
    );
}

#[test]
fn test_resolve_numeric_type() {
    let fa = fa_with_constraints(vec![constraint("$n", 0, InferredType::Numeric)]);
    assert_eq!(
        fa.inferred_type_via_bag("$n", Point::new(1, 0)),
        Some(InferredType::Numeric)
    );
}

#[test]
fn test_resolve_string_type() {
    let fa = fa_with_constraints(vec![constraint("$s", 0, InferredType::String)]);
    assert_eq!(
        fa.inferred_type_via_bag("$s", Point::new(1, 0)),
        Some(InferredType::String)
    );
}

#[test]
fn test_resolve_reassignment_changes_type() {
    let fa = fa_with_constraints(vec![
        constraint("$x", 0, InferredType::HashRef),
        constraint("$x", 3, InferredType::ArrayRef),
    ]);
    assert_eq!(
        fa.inferred_type_via_bag("$x", Point::new(1, 0)),
        Some(InferredType::HashRef)
    );
    assert_eq!(
        fa.inferred_type_via_bag("$x", Point::new(4, 0)),
        Some(InferredType::ArrayRef)
    );
}

#[test]
fn test_resolve_sub_return_type() {
    use crate::model::witnesses::{Witness, WitnessAttachment, WitnessPayload, WitnessSource};
    // Hand-craft a FileAnalysis with a sub that has a return type.
    // Post-D3, return types live on `Symbol(_)` only — seed
    // `Symbol(0)` directly so the bag-routed query picks it up.
    let mut fa = FileAnalysis::new(FileAnalysisParts {
        scopes: vec![Scope {
            id: ScopeId(0),
            parent: None,
            kind: ScopeKind::File,
            span: Span {
                start: Point::new(0, 0),
                end: Point::new(10, 0),
            },
            package: None,
            owner: None,
            implicit_receiver: false,
            runs_on: None,
            closed: false,
            in_place: false,
            captures: Vec::new(),
            direct: false,
            hints: Vec::new(),
        }]
        .into(),
        symbols: vec![Symbol {
            id: SymbolId(0),
            name: "get_config".to_string(),
            kind: SymKind::Sub,
            span: Span {
                start: Point::new(0, 0),
                end: Point::new(2, 1),
            },
            selection_span: Span {
                start: Point::new(0, 4),
                end: Point::new(0, 14),
            },
            scope: ScopeId(0),
            package: None,
            detail: SymbolDetail::Sub {
                params: vec![],
                is_method: false,
                doc: None,
                opaque_return: false,
                is_constant: false,
                lexical: false,
                returns_own_keys: false,
            },
            namespace: Namespace::Language,
            presentation: Default::default(),
            attributes: Vec::new(),
            deref_stack: Vec::new(),
            flags: Default::default(),
        member_space: None,
            declared_with: None,
            arity: None,
            in_force: None,
        }]
        .into(),
        ..Default::default()
    });
    let zero_span = Span {
        start: Point::new(0, 0),
        end: Point::new(0, 0),
    };
    fa.witnesses.push(Witness {
        attachment: WitnessAttachment::Symbol(SymbolId(0)),
        source: WitnessSource::Builder("local_return".into()),
        payload: WitnessPayload::InferredType(crate::model::witnesses::BagType(InferredType::HashRef)),
        span: zero_span,
    });
    assert_eq!(
        fa.sub_return_type_at_arity("get_config", None),
        Some(InferredType::HashRef)
    );
    assert_eq!(fa.sub_return_type_at_arity("nonexistent", None), None);
}

// ---- Return type resolution tests (decoupled, pure function) ----

/// Perl's rules with no class order: the join the return-arm tests pin.
struct Perl;

impl TypeOrder for Perl {
    fn isa(&self, child: &str, ancestor: &str) -> bool {
        Unordered.isa(child, ancestor)
    }

    fn common_class(&self, classes: &[&str]) -> Option<String> {
        Unordered.common_class(classes)
    }

    fn holds(&self, rule: Subsumption) -> bool {
        crate::model::conventions::PERL_CONVENTIONS.lattice.holds(rule)
    }

    fn withholds(&self) -> bool {
        false
    }

    fn note_early_cut(&self) {}
}

#[test]
fn test_resolve_return_type_all_agree() {
    assert_eq!(
        join_all(&[InferredType::HashRef, InferredType::HashRef], &Perl),
        Some(InferredType::HashRef),
    );
}

#[test]
fn test_resolve_return_type_disagreement() {
    assert_eq!(
        join_all(&[InferredType::HashRef, InferredType::ArrayRef], &Perl),
        Some(join(&InferredType::HashRef, &InferredType::ArrayRef, &Unordered)),
    );
}

#[test]
fn test_resolve_return_type_empty() {
    assert_eq!(join_all::<EngineKinds>(&[], &Perl), None);
}

fn open(t: InferredType) -> InferredType {
    InferredType::Open(Box::new(t))
}

#[test]
fn an_unknown_arm_leaves_the_known_arms_open() {
    // An arm nothing can name keeps the typed arms as possibilities (`X | …`):
    // not `Unknown` (which throws away the arm we know) and not the closed
    // typed arm (which claims the untyped one is that too).
    assert_eq!(
        join_all(&[InferredType::ClassName("Foo".into()), InferredType::Unknown], &Perl),
        Some(open(InferredType::ClassName("Foo".into()))),
    );
    assert_eq!(join_all(&[InferredType::HashRef, InferredType::Unknown], &Perl), Some(open(InferredType::HashRef)));
    // Nothing known stays the top; an open union stays open whatever joins it.
    assert_eq!(join(&InferredType::Unknown, &InferredType::Unknown, &Perl), InferredType::Unknown);
    let foo_open = open(class("Foo"));
    assert_eq!(join(&foo_open, &class("Foo"), &Unordered), foo_open);
    assert_eq!(join(&foo_open, &InferredType::Unknown, &Unordered), foo_open);
    assert_eq!(join(&foo_open, &class("Bar"), &Unordered), open(join(&class("Bar"), &class("Foo"), &Unordered)));
    assert_eq!(join(&foo_open, &class("Bar"), &Unordered), join(&class("Bar"), &foo_open, &Unordered));
}

#[test]
fn an_open_union_proves_nothing_about_the_whole_value() {
    let foo_open = open(class("Foo"));
    assert!(!foo_open.may_be_undef());
    assert_eq!(foo_open.class_name(), None);
    assert_eq!(foo_open.receiver_arms(), &[class("Foo")]);
    assert_eq!(fit(&foo_open, &class("Foo"), &Unordered), Fit::Undecided);
    assert_eq!(fit(&open(class("Bar")), &class("Foo"), &Unordered), Fit::Undecided);
}

#[test]
fn an_undef_arm_does_not_wrap_unknown_in_optional() {
    // `Optional<Unknown>` would claim a value half nothing supports, and an
    // undef arm beside one nothing names says nothing of what the value is.
    assert_eq!(join_return_arms(&[InferredType::Unknown], true, &Unordered), Some(InferredType::Unknown));
    // The rule for a KNOWN value arm is untouched.
    assert_eq!(
        join_return_arms(&[InferredType::ClassName("Foo".into())], true, &Unordered),
        Some(InferredType::Optional(Box::new(InferredType::ClassName("Foo".into())))),
    );
}

/// `Dog`, `Cat`, `Cow`, `Pig`, `Hen` isa `Animal`; nothing else.
struct Farm;

impl TypeOrder for Farm {
    fn isa(&self, child: &str, ancestor: &str) -> bool {
        child == ancestor || (ancestor == "Animal" && ["Dog", "Cat", "Cow", "Pig", "Hen"].contains(&child))
    }

    fn common_class(&self, classes: &[&str]) -> Option<String> {
        if classes.iter().all(|c| self.isa(c, "Animal")) {
            Some("Animal".into())
        } else {
            Unordered.common_class(classes)
        }
    }

    fn holds(&self, rule: Subsumption) -> bool {
        Perl.holds(rule)
    }

    fn withholds(&self) -> bool {
        false
    }

    fn note_early_cut(&self) {}
}

fn class(c: &str) -> InferredType {
    InferredType::ClassName(c.into())
}

#[test]
fn join_takes_the_ancestor_of_related_classes() {
    assert_eq!(join(&class("Dog"), &class("Animal"), &Farm), class("Animal"));
    assert_eq!(join(&class("Animal"), &class("Dog"), &Farm), class("Animal"));
    // An ancestor arriving later folds the union's arms into it.
    let dog_or_cat = join(&class("Dog"), &class("Cat"), &Farm);
    assert_eq!(join(&dog_or_cat, &class("Animal"), &Farm), class("Animal"));
}

#[test]
fn unrelated_arms_join_to_a_canonical_union() {
    let ab = join(&class("Bar"), &class("Foo"), &Unordered);
    let ba = join(&class("Foo"), &class("Bar"), &Unordered);
    assert_eq!(ab, ba);
    let InferredType::Union(arms) = &ab else { panic!("expected a union, got {ab:?}") };
    assert_eq!(&arms[..], &[class("Bar"), class("Foo")]);
    // Associative: grouping doesn't move the answer.
    let n = InferredType::Numeric;
    assert_eq!(join(&ab, &n, &Unordered), join(&class("Bar"), &join(&class("Foo"), &n, &Unordered), &Unordered));
    // Idempotent, and a union never nests.
    assert_eq!(join(&ab, &ab, &Unordered), ab);
    assert_eq!(join(&ab, &class("Foo"), &Unordered), ab);
}

#[test]
fn an_undef_arm_wraps_the_union_in_optional() {
    let ab = join(&class("Bar"), &class("Foo"), &Unordered);
    let opt = join(&ab, &InferredType::Undef, &Unordered);
    assert_eq!(opt, InferredType::Optional(Box::new(ab.clone())));
    assert_eq!(join(&InferredType::Optional(Box::new(class("Bar"))), &class("Foo"), &Unordered), opt);
}

#[test]
fn an_unknown_arm_opens_a_union() {
    let ab = join(&class("Bar"), &class("Foo"), &Unordered);
    assert_eq!(join(&ab, &InferredType::Unknown, &Unordered), open(ab));
}

#[test]
fn past_the_cap_classes_are_the_top() {
    // No class widens to an ancestor: the pick is monotone only on a tree,
    // and the class graph arrives late (Lean review of the solver port).
    let animals: Vec<InferredType> = ["Dog", "Cat", "Cow", "Pig"].iter().map(|c| class(c)).collect();
    // At the cap: still a union.
    assert!(matches!(join_all(&animals, &Farm), Some(InferredType::Union(_))));
    let mut five = animals.clone();
    five.push(class("Hen"));
    let (t, steps) = join_all_traced(&five, &Farm).unwrap();
    assert_eq!(t, InferredType::Unknown);
    assert!(matches!(&steps[..], [Widening::Top { members }] if members.len() == 5));
    // The cap is a function of the set: any order lands the same.
    let mut rev = five.clone();
    rev.reverse();
    assert_eq!(join_all(&rev, &Farm), Some(InferredType::Unknown));
}

#[test]
fn subsumption_is_the_languages_call() {
    let foo = class("Foo");
    // Perl: truth is a number. An object and a hash ref overlap (an object
    // may be no hash, a hash ref may be any class's), so both stay.
    assert!(matches!(join(&foo, &InferredType::HashRef, &Perl), InferredType::Union(_)));
    assert_eq!(join(&InferredType::Bool, &InferredType::Numeric, &Perl), InferredType::Numeric);
    // A language declaring neither keeps both arms.
    assert!(matches!(join(&foo, &InferredType::HashRef, &Unordered), InferredType::Union(_)));
    assert!(matches!(join(&InferredType::Bool, &InferredType::Numeric, &Unordered), InferredType::Union(_)));
}

#[test]
fn join_lifts_a_plain_arm_into_an_optional() {
    let foo = class("Foo");
    let opt = InferredType::Optional(Box::new(foo.clone()));
    assert_eq!(join(&opt, &foo, &Unordered), opt.clone());
    assert_eq!(join(&foo, &opt, &Unordered), opt);
}

fn tuple(form: ListForm, slots: &[InferredType]) -> InferredType {
    InferredType::Sequence(Seq::tuple(slots.to_vec().into(), form))
}

/// `$t = [$t, $t]`, thirty times over: the two lists joined share their parts,
/// so a pair of them is met once per path to it, 2^30 times at the bottom.
/// Merged once each, this is thirty merges.
#[test]
fn a_join_merges_a_pair_of_nested_lists_once() {
    const DEEP: usize = 30;
    let tower = |leaf: InferredType| (0..DEEP).fold(leaf, |t, _| tuple(ListForm::Ref, &[t.clone(), t]));
    let mut at = join(&tower(InferredType::String), &tower(InferredType::Numeric), &Unordered);
    for level in 0..DEEP {
        let InferredType::Sequence(list) = &at else { panic!("level {level}: {at:?}") };
        assert_eq!(list.slots().len(), 2, "level {level}");
        at = InferredType::clone(&list.slots()[level % 2]);
    }
    assert_eq!(at, join(&InferredType::String, &InferredType::Numeric, &Unordered));
}

#[test]
fn sequences_absorb_or_stay_arms_below_the_cap() {
    use crate::solver::value::Value::{Numeric as N, String as S};
    let ab = tuple(ListForm::Ref, &[N, S]);
    let abc = tuple(ListForm::Ref, &[N, S, N]);
    // Neither admits the other: two arms, both lengths intact.
    assert!(matches!(join(&ab, &abc, &Unordered), InferredType::Union(arms) if arms.len() == 2));
    // A list admits a tuple: one of the slots' join is the answer as it is.
    let list_of = |slot: &InferredType| InferredType::Sequence(Seq::new(vec![], vec![Held::new(slot.clone())], vec![], ListForm::Ref));
    let list = list_of(&join(&N, &S, &Unordered));
    assert_eq!(join(&list, &ab, &Unordered), list);
    // By its layout, whatever its slots hold: the tuple's join in.
    assert_eq!(join(&list_of(&N), &ab, &Unordered), list);
    assert_eq!(join(&ab, &list_of(&N), &Unordered), list);
    // Two tuples of one length are one tuple, slot by slot.
    let ba = tuple(ListForm::Ref, &[S, N]);
    let either = join(&N, &S, &Unordered);
    assert_eq!(join(&ab, &ba, &Unordered), tuple(ListForm::Ref, &[either.clone(), either]));
    // `ArrayRef` is a list of values nothing names: what a list held stays
    // as what a slot may hold.
    assert_eq!(join(&InferredType::ArrayRef, &abc, &Unordered), list_of(&join(&InferredType::Unknown, &join(&N, &S, &Unordered), &Unordered)));
    assert_eq!(join(&InferredType::ArrayRef, &list_of(&InferredType::Unknown), &Unordered), InferredType::ArrayRef);
    // A list's values and a reference to one never merge.
    let values = tuple(ListForm::Values, &[N, S]);
    assert!(matches!(join(&ab, &values, &Unordered), InferredType::Union(arms) if arms.len() == 2));
    // No values or one nothing types is a list of values, never a reference.
    let lengths: Vec<InferredType> = (0..6).map(|n| tuple(ListForm::Values, &vec![InferredType::Unknown; n])).collect();
    let merged = join_all(&lengths, &Unordered).unwrap();
    assert!(matches!(&merged, InferredType::Sequence(s) if s.form == ListForm::Values), "{merged:?}");
}

#[test]
fn past_the_cap_sequences_merge_to_a_prefix_and_a_rest() {
    use crate::solver::value::Value::Numeric as N;
    // `ones`: (), (1), (1, 1), … — the join stops the width without a cap.
    let arms: Vec<InferredType> = (1..=5)
        .map(|n| tuple(ListForm::Values, &vec![N; n]))
        .collect();
    let (t, steps) = join_all_traced(&arms, &Unordered).unwrap();
    assert_eq!(
        t,
        InferredType::Sequence(Seq::new(
            vec![Held::new(N)],
            vec![Held::new(N)],
            vec![],
            ListForm::Values
        ))
    );
    assert!(matches!(&steps[..], [Widening::Merged { members, .. }] if members.len() == 5));
    let mut rev = arms.clone();
    rev.reverse();
    assert_eq!(join_all(&rev, &Unordered), Some(t));
    // Tuples of one length merge slot by slot.
    let five: Vec<InferredType> = ["Dog", "Cat", "Cow", "Pig", "Hen"]
        .iter()
        .map(|c| tuple(ListForm::Ref, &[class(c), N]))
        .collect();
    let InferredType::Sequence(seq) = join_all(&five, &Farm).unwrap() else {
        panic!()
    };
    assert!(seq.is_exact());
    assert_eq!(seq.slots().len(), 2);
    // Five classes in one slot are past the cap: the top.
    assert_eq!(*seq.slots()[0].open(), InferredType::Unknown);
}

#[test]
fn a_hoped_for_value_joined_with_undef_keeps_both_marks() {
    // Absence and undef are two facts: a key that may be missing and may
    // hold undef is both (absence outermost), as the solver's lattice has it.
    let foo = class("Foo");
    let hoped = InferredType::hoped(foo.clone());
    assert_eq!(join(&hoped, &foo, &Unordered), hoped);
    assert_eq!(
        join(&hoped, &InferredType::Undef, &Unordered),
        InferredType::hoped(InferredType::Optional(Box::new(foo.clone())))
    );
    // It dispatches as what it holds, and a `defined` guard strips it.
    assert_eq!(hoped.class_name(), Some("Foo"));
    assert_eq!(hoped.defined_part(), Some(&foo));
    // `Unknown` swallows undef and `…`, never absence: `~Top` is the top.
    assert_eq!(
        InferredType::hoped(InferredType::Unknown),
        InferredType::Hopefully(Box::new(InferredType::Unknown))
    );
    assert!(!InferredType::hoped(InferredType::Unknown).is_known());
}

#[test]
fn a_key_one_join_arm_lacks_is_hoped_for() {
    let hash = |ks: &[(&str, InferredType)], rest: Option<KeyRest>| InferredType::HashWithKeys {
        keys: ks
            .iter()
            .map(|(k, v)| (k.to_string(), Some(Held::new(v.clone()))))
            .collect(),
        rest,
        form: ListForm::Ref,
    };
    let a = hash(&[("id", InferredType::Numeric)], None);
    let ab = hash(
        &[
            ("id", InferredType::Numeric),
            ("name", InferredType::String),
        ],
        None,
    );
    assert_eq!(
        join(&a, &ab, &Unordered),
        hash(
            &[
                ("id", InferredType::Numeric),
                ("name", InferredType::hoped(InferredType::String))
            ],
            None
        )
    );
    // Read through the other side's rest, the key holds what the rest does too.
    let typed_rest = KeyRest {
        key: Held::new(InferredType::String),
        value: Held::new(InferredType::Numeric),
    };
    let joined = join(&hash(&[], Some(typed_rest.clone())), &ab, &Unordered);
    let name = join(&InferredType::String, &InferredType::Numeric, &Unordered);
    assert_eq!(
        joined,
        hash(
            &[
                ("id", InferredType::hoped(InferredType::Numeric)),
                ("name", InferredType::hoped(name))
            ],
            Some(typed_rest)
        )
    );
}

#[test]
fn join_of_keyed_hashes_is_commutative_and_sorted() {
    let hash = |ks: &[(&str, Option<InferredType>)]| InferredType::HashWithKeys {
        keys: SharedKeys::in_order(ks.iter().map(|(k, v)| (k.to_string(), v.clone().map(Held::new))).collect()),
        rest: None,
        form: crate::model::file_analysis::ListForm::Ref,
    };
    let a = hash(&[("port", Some(InferredType::Numeric)), ("host", Some(InferredType::String))]);
    let b = hash(&[("user", None), ("port", Some(InferredType::String))]);
    let ab = join(&a, &b, &Unordered);
    assert_eq!(ab, join(&b, &a, &Unordered));
    let num_or_str = join(&InferredType::Numeric, &InferredType::String, &Unordered);
    assert_eq!(
        ab,
        hash(&[
            ("host", Some(InferredType::hoped(InferredType::String))),
            ("port", Some(num_or_str)),
            ("user", Some(InferredType::Hopefully(Box::new(InferredType::Unknown))))
        ])
    );
    let c = hash(&[("port", Some(InferredType::Numeric))]);
    assert_eq!(join(&ab, &c, &Unordered), join(&a, &join(&b, &c, &Unordered), &Unordered));
}

#[test]
fn test_resolve_return_type_object_beside_hashref() {
    // Object + HashRef → both: a bare hash ref may be blessed into a class
    // nothing here names, so the object does not stand for it.
    let both = join_all(&[InferredType::ClassName("Foo".into()), InferredType::HashRef], &Perl).unwrap();
    assert!(matches!(&both, InferredType::Union(arms) if arms.len() == 2), "got {both:?}");
    // Order shouldn't matter
    assert_eq!(join_all(&[InferredType::HashRef, InferredType::ClassName("Foo".into())], &Perl), Some(both));
}

#[test]
fn a_bare_container_joined_with_a_shape_stays_open() {
    // The join names the shape's parts and says nothing more of the bare
    // hash or array: it may still be blessed.
    let shape = InferredType::HashWithKeys {
        keys: SharedKeys::in_order(vec![("a".to_string(), Some(Held::new(InferredType::Numeric)))]),
        rest: None,
        form: ListForm::Ref,
    };
    let pair = tuple(ListForm::Ref, &[InferredType::Numeric]);
    let hash = join(&InferredType::HashRef, &shape, &Unordered);
    assert!(hash.key_value("a").is_some(), "{hash:?}");
    for t in [InferredType::HashRef, hash] {
        assert!(t.is_open_container() && t.dispatches_open(), "{t:?}");
    }
    let list = join(&InferredType::ArrayRef, &pair, &Unordered);
    for t in [InferredType::ArrayRef, list] {
        assert!(t.is_open_container() && t.dispatches_open(), "{t:?}");
    }
}

#[test]
fn test_resolve_return_type_object_does_not_subsume_arrayref() {
    // Object + ArrayRef → their union, not the object
    let t = join_all(&[InferredType::ClassName("Foo".into()), InferredType::ArrayRef], &Perl).unwrap();
    assert!(matches!(&t, InferredType::Union(arms) if arms.len() == 2), "got {t:?}");
}

#[test]
fn test_resolve_return_type_two_classes_union_beside_the_hash() {
    let classes = join(&InferredType::ClassName("Bar".into()), &InferredType::ClassName("Foo".into()), &Perl);
    assert_eq!(
        join_all(&[
            InferredType::ClassName("Foo".into()),
            InferredType::HashRef,
            InferredType::ClassName("Bar".into()),
        ], &Perl),
        Some(join(&classes, &InferredType::HashRef, &Perl)),
    );
}

#[test]
fn test_resolve_return_type_single() {
    assert_eq!(
        join_all(&[InferredType::CodeRef { return_edge: None }], &Perl),
        Some(InferredType::CodeRef { return_edge: None }),
    );
}

#[test]
fn test_class_name_helper() {
    assert_eq!(
        InferredType::ClassName("Foo".into()).class_name(),
        Some("Foo")
    );
    assert_eq!(
        InferredType::FirstParam {
            package: "Bar".into()
        }
        .class_name(),
        Some("Bar")
    );
    assert_eq!(InferredType::HashRef.class_name(), None);
    assert_eq!(InferredType::ArrayRef.class_name(), None);
    assert_eq!(InferredType::CodeRef { return_edge: None }.class_name(), None);
    assert_eq!(InferredType::Regexp.class_name(), None);
    assert_eq!(InferredType::Numeric.class_name(), None);
    assert_eq!(InferredType::String.class_name(), None);
}

// `test_sub_return_type_imported_fallback` and
// `test_enrich_imported_types_pushes_constraints` were removed in
// D3: the imported-returns path no longer rides a name-keyed bag
// attachment. Cross-file imports resolve through
// `query_sub_return_type` walking `module_index.find_exporters` and
// recursing into the cached module's `Symbol(_)` witness; the
// integration tests under `symbols_tests.rs` (e.g.
// `test_demo_chain_empirical_truth_table`) and
// `builder_tests.rs::enrichment_twice_does_not_crash_on_stale_indices`
// exercise the new path end-to-end against a real `ModuleIndex`.

// ---- Phase 5: refs_by_target index + eager HashKeyAccess resolution ----

fn build_fa_from_source(source: &str) -> FileAnalysis {
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&ts_parser_perl::LANGUAGE.into())
        .unwrap();
    let tree = parser.parse(source, None).unwrap();
    crate::build::builder::build(&tree, source.as_bytes())
}

/// Slice-2: `evict_witness_bag` clears the bag and sets the flag while every
/// pinned projection (refs, symbols, resolved dispatch targets, parents)
/// survives — the completeness guarantee that references/goto/rename stay whole
/// after eviction (the bag-free whole-tree queries).
#[test]
fn evict_witness_bag_keeps_pinned_drops_bag() {
    let src = "package Foo;\nsub bar { my $self = shift; return 'x'; }\nsub baz { Foo::bar(); }\n";
    let mut fa = build_fa_from_source(src);
    assert!(!fa.bag_is_evicted());
    assert!(!fa.witnesses.is_empty(), "expected a populated bag pre-eviction");
    let refs_before: Vec<_> = fa.refs.iter().map(|r| r.target_name.clone()).collect();
    let syms_before: Vec<_> = fa.symbols.iter().map(|s| s.name.clone()).collect();
    let targets_before: Vec<_> =
        fa.refs.iter().map(|r| r.method_target().cloned()).collect();
    let parents_before = fa.packages.clone();
    assert!(!refs_before.is_empty() && !syms_before.is_empty());

    fa.evict_witness_bag();

    assert!(fa.bag_is_evicted());
    assert!(fa.witnesses.is_empty(), "bag vec must be cleared");
    // Pinned fields byte-for-byte unchanged — the whole-tree queries stay complete.
    let refs_after: Vec<_> = fa.refs.iter().map(|r| r.target_name.clone()).collect();
    let syms_after: Vec<_> = fa.symbols.iter().map(|s| s.name.clone()).collect();
    let targets_after: Vec<_> =
        fa.refs.iter().map(|r| r.method_target().cloned()).collect();
    assert_eq!(refs_before, refs_after);
    assert_eq!(syms_before, syms_after);
    assert_eq!(targets_before, targets_after);
    assert_eq!(parents_before, fa.packages);
    // Idempotent.
    fa.evict_witness_bag();
    assert!(fa.bag_is_evicted());
    assert!(fa.witnesses.is_empty());
}

/// Fully-qualified same-file call (`Foo::baz()`) — goto-def lands on the
/// local `sub baz` in package Foo, and references on the def includes the
/// qualified call site. The ref's `target_name` is the whole `Foo::baz`
/// path; resolution matches on the bare tail + `resolved_package`.
#[test]
fn test_qualified_call_local_goto_def_and_references() {
    let src = "package Foo;\nsub baz { 42 }\npackage main;\nFoo::baz();\n";
    let fa = build_fa_from_source(src);

    // Cursor on `baz` in `Foo::baz()` (line 3 = 0-indexed; `baz` starts
    // at col 5 after `Foo::`).
    let def = fa
        .find_definition(Point::new(3, 6), None)
        .expect("goto-def on Foo::baz() should resolve to the local sub");
    // The def is `sub baz` on line 1.
    assert_eq!(def.start.row, 1, "should land on `sub baz`, got {:?}", def);

    // References anchored on the call site must include the call span.
    let refs = fa.find_references(Point::new(3, 6), None);
    assert!(
        refs.iter().any(|s| s.start.row == 3),
        "references should include the Foo::baz() call site, got {:?}",
        refs,
    );
    // And the declaration.
    assert!(
        refs.iter().any(|s| s.start.row == 1),
        "references should include the sub baz declaration, got {:?}",
        refs,
    );
}

/// Fully-qualified METHOD call (`$obj->Widget::build()`): Perl dispatches
/// `build` from the NAMED class `Widget`, ignoring the invocant's class. So
/// goto-def / hover / rename resolve against `Widget` even when `$obj` is
/// untyped, the rename narrows to the `build` tail, and references find the
/// call site.
#[test]
fn test_fq_method_call_nav_dispatches_from_named_class() {
    use crate::model::file_analysis::{RefKind, RenameKind};
    // `$obj` is deliberately untyped — only the qualifier names the class.
    let src = "package Widget;\nsub build { my ($class, $n) = @_; return 1 }\npackage main;\nmy $obj = get_thing();\nmy $r = $obj->Widget::build();\n";
    let fa = build_fa_from_source(src);

    // The FQ method ref keeps the full path in target_name but resolves its
    // dispatch class to the qualifier.
    let mref = fa
        .refs
        .iter()
        .find(|r| matches!(r.kind, RefKind::MethodCall { .. }) && r.target_name == "Widget::build")
        .expect("FQ method ref present");
    assert_eq!(
        fa.receiver_classes(mref, None, ReceiverPolicy::Navigate).single().map(str::to_string).as_deref(),
        Some("Widget"),
        "FQ call dispatches from the named class, not the (untyped) invocant"
    );
    // method_name_span is narrowed to the `build` tail (col 22), not the
    // whole `Widget::build` token (col 14) — so rename rewrites only `build`.
    if let RefKind::MethodCall { method_name_span, .. } = &mref.kind {
        assert_eq!(method_name_span.start.column, 22, "rename span is the bare tail");
    }

    // goto-def on the `build` tail (line 4, col 22) lands on `sub build`.
    let def = fa
        .find_definition(Point::new(4, 22), None)
        .expect("FQ method goto-def resolves to the local sub");
    assert_eq!(def.start.row, 1, "should land on `sub build`, got {:?}", def);

    // rename resolves to the bare method on the qualifier class.
    match fa.rename_kind_at(Point::new(4, 22), None) {
        Some(RenameKind::Method { name, class, .. }) => {
            assert_eq!(name, "build");
            assert_eq!(class, "Widget");
        }
        other => panic!("expected Method rename, got {:?}", other),
    }
}

/// `$self->SUPER::m` dispatches to the enclosing package's PARENT method —
/// goto-def jumps to it and renaming the parent method rewrites the SUPER call
/// (a dangling SUPER call would be a broken rename).
/// SUPER walks the FULL parent MRO, not just the first parent: with
/// `@ISA = (A, B)`, `$self->SUPER::m` finds `m` on B when only B defines it,
/// and it skips the enclosing class itself (Perl's SUPER searches parents).
#[test]
fn test_super_resolves_across_all_parents() {
    let src = "package A;\nsub a_only { 1 }\npackage B;\nsub b_only { 2 }\npackage Child;\nuse parent -norequire, 'A', 'B';\nsub go { my $self = shift; return $self->SUPER::b_only }\n";
    let fa = build_fa_from_source(src);
    // Method only on the SECOND parent — first-parent-only would miss it.
    assert_eq!(
        fa.resolve_super_method("Child", "b_only", None).map(|r| r.class().to_string()).as_deref(),
        Some("B"),
        "SUPER must search all parents, not just the first"
    );
    assert_eq!(
        fa.resolve_super_method("Child", "a_only", None).map(|r| r.class().to_string()).as_deref(),
        Some("A"),
    );
    // SUPER skips the enclosing class: Child defines `go`, but SUPER::go from
    // Child must not resolve to Child::go.
    assert!(
        fa.resolve_super_method("Child", "go", None).is_none(),
        "SUPER skips the current package"
    );
}

#[test]
fn test_super_method_nav_resolves_to_parent() {
    use crate::model::file_analysis::{RefKind, RenameKind};
    let src = "package Base;\nsub greet { return 1 }\npackage Child;\nuse parent -norequire, 'Base';\nsub greet { my $self = shift; return $self->SUPER::greet }\n";
    let fa = build_fa_from_source(src);

    let sref = fa
        .refs
        .iter()
        .find(|r| matches!(r.kind, RefKind::MethodCall { .. }) && r.target_name == "SUPER::greet")
        .expect("SUPER method ref present");
    assert_eq!(
        fa.receiver_classes(sref, None, ReceiverPolicy::Navigate).single().map(str::to_string).as_deref(),
        Some("Base"),
        "SUPER dispatches to the enclosing package's parent"
    );
    let span = if let RefKind::MethodCall { method_name_span, .. } = &sref.kind {
        *method_name_span
    } else {
        unreachable!()
    };
    // goto-def on the SUPER call lands on `Base::greet` (line 1).
    let def = fa
        .find_definition(span.start, None)
        .expect("SUPER goto-def resolves");
    assert_eq!(def.start.row, 1, "SUPER::greet resolves to Base::greet, got {:?}", def);
    // Renaming targets the parent method on `Base` (so the SUPER call tracks).
    match fa.rename_kind_at(span.start, None) {
        Some(RenameKind::Method { name, class, .. }) => {
            assert_eq!(name, "greet");
            assert_eq!(class, "Base");
        }
        other => panic!("expected Method rename on Base, got {:?}", other),
    }
}

/// A qualified call to package Foo's `baz` must not resolve to a same-named
/// `baz` in another package — `resolved_package` isolates the qualifier.
#[test]
fn test_qualified_call_does_not_cross_package() {
    let src = "package Foo;\nsub baz { 1 }\npackage Bar;\nsub baz { 2 }\npackage main;\nBar::baz();\n";
    let fa = build_fa_from_source(src);

    // Cursor on `baz` in `Bar::baz()` (line 5, col 5).
    let def = fa
        .find_definition(Point::new(5, 6), None)
        .expect("Bar::baz() should resolve");
    // Bar's `sub baz` is on line 3, not Foo's on line 1.
    assert_eq!(def.start.row, 3, "should land on Bar's sub baz, got {:?}", def);
}

/// Dynamic method dispatch: `my $m = 'get_config'; __PACKAGE__->$m()`.
/// Constant folding recovers the method name "get_config" from the
/// string assignment, so the MethodCallBinding fires and $c picks up
/// the return type. The access $c->{host} then links to the HashKeyDef.
/// This path already worked for method-call types in the old builder;
/// the phase 5 tests pin it so we don't regress when we refactor the
/// fixup.
#[test]
fn test_phase5_dynamic_method_call_via_constant_folding() {
    let fa = build_fa_from_source(
        r#"
            package Demo::dyn;
            sub get_config { return { host => 'localhost', port => 5432 } }
            my $method = 'get_config';
            my $c = __PACKAGE__->$method();
            my $h = $c->{host};
        "#,
    );

    let def = fa
        .symbols
        .iter()
        .find(|s| {
            s.name == "host"
                && s.kind == SymKind::HashKeyDef
                && matches!(&s.detail, SymbolDetail::HashKeyDef {
                    owner: HashKeyOwner::Sub { name, .. }, ..
                } if name == "get_config")
        })
        .expect("HashKeyDef host owned by get_config");

    let indexed = key_access_refs(&fa, def.id);
    assert!(
        !indexed.is_empty(),
        "dynamic method call via $method='get_config' should link $c->{{host}} back to the def",
    );
}

/// Cross-file consumer-side resolution (the phase-5 follow-up, unified).
/// Consumer has `my $c = Imported::get_config(); $c->{host}`. At build
/// time we don't know get_config returns HashRef. The access's owner,
/// read with the index, is the PRODUCER's package — no consumer-side synthetic
/// stub is materialized; the producer's real HashKeyDef is the single
/// source. rename / references / goto-def all route cross-file through
/// that owner edge.
#[test]
fn test_phase5_consumer_side_cross_file_resolves_via_enrichment() {
    use crate::index::module_index::ModuleIndex;
    use std::sync::Arc;

    let mut fa = build_fa_from_source(
        r#"
            use TestExporter qw(get_config);
            my $c = get_config();
            my $h = $c->{host};
        "#,
    );

    // Sanity: before enrichment the access has no link (there's no
    // local HashKeyDef for "host" and no local get_config sub).
    let hka_before = fa
        .refs
        .iter()
        .find(|r| matches!(r.kind, RefKind::HashKeyAccess { .. }) && r.target_name == "host")
        .expect("HashKeyAccess host");
    assert!(
        hka_before.resolved_symbol().is_none(),
        "pre-enrichment, access should not be resolved"
    );

    // Stub `TestExporter` with `get_config` returning a hashref whose
    // keys (host, port, name) the builder synthesizes as HashKeyDefs.
    let test_exporter_pm = r#"
package TestExporter;
use Exporter 'import';
our @EXPORT_OK = qw(get_config);
sub get_config { return { host => 'h', port => 1, name => 'n' }; }
1;
"#;
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(
        std::path::PathBuf::from("/tmp/TestExporter.pm"),
        Arc::new(build_fa_from_source(test_exporter_pm)),
    );
    fa.enrich_imported_types_with_keys(Some(&idx));

    // Unified model: no consumer-side synthetic HashKeyDef is materialized —
    // the producer's real def is the single source.
    assert!(
        !fa.symbols.iter().any(|s| s.name == "host" && s.kind == SymKind::HashKeyDef),
        "no consumer-side synthetic HashKeyDef should be injected (producer def is the source)",
    );

    // The access's owner, read with the index, is the producer's, so the
    // `$c->{host}` access reaches the producer's `host` def cross-file. This
    // owner edge is what rename / references / goto-def walk.
    let hka = fa
        .refs
        .iter()
        .find(|r| matches!(r.kind, RefKind::HashKeyAccess { .. }) && r.target_name == "host")
        .expect("HashKeyAccess host");
    assert!(
        matches!(
            fa.key_owner(hka, Some(&idx)).iter().next().cloned(),
            Some(HashKeyOwner::Sub { package: Some(p), name })
                if p == "TestExporter" && name == "get_config"
        ),
        "access owner must carry the producer package (Sub{{Some(TestExporter), get_config}}), got {:?}",
        hka.hash_key_owner(),
    );
}

/// A `defined` guard strips what its read holds when asked, so an optional
/// only the index can type (an imported sub's undef-or-object return)
/// strips past the guard too.
#[test]
fn defined_strips_an_optional_only_the_index_types() {
    use crate::index::module_index::ModuleIndex;
    use std::sync::Arc;
    let producer = "package Maker;\nuse Exporter 'import';\nour @EXPORT = ('maybe');\nsub maybe { return rand() ? Foo->new : undef; }\n1;\n";
    let consumer = "package C;\nuse Maker;\nsub u {\n    my $r = maybe();\n    return unless defined $r;\n    $r->go;\n}\n";
    let fa = build_fa_from_source(consumer);
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(std::path::PathBuf::from("/tmp/Maker.pm"), Arc::new(build_fa_from_source(producer)));
    let foo = InferredType::ClassName("Foo".into());
    assert_eq!(
        fa.inferred_type_via_bag_ctx("$r", crate::model::witnesses::ReadPoint::position(Point::new(4, 0)), Some(&idx)),
        Some(InferredType::Optional(Box::new(foo.clone()))),
        "ahead of the guard `$r` is the import's Optional<Foo>",
    );
    assert_eq!(
        fa.inferred_type_via_bag_ctx("$r", crate::model::witnesses::ReadPoint::position(Point::new(5, 4)), Some(&idx)),
        Some(foo),
        "past `defined $r` the strip reads the same import",
    );
}

/// A parameter read in another file's sub answers the call's argument: the
/// imported function's chase and the method's class-ladder chase each enter
/// the callee with the call's arguments bound.
#[test]
fn a_parameter_read_across_files_answers_the_calls_argument() {
    use crate::index::module_index::ModuleIndex;
    use std::sync::Arc;
    let util = "package Util;\nuse Exporter 'import';\nour @EXPORT = ('ident', 'copy_of');\nsub ident { my ($o) = @_; $o }\nsub copy_of { my ($obj) = @_; return bless { %$obj }, ref $obj }\n1;\n";
    let boxed = "package Box;\nsub new { my $class = shift; return bless {}, $class }\nsub named { my ($self, $x) = @_; $x }\n1;\n";
    let consumer = "package C;\nuse Util;\nuse Box;\nsub u {\n    my $a = ident(Cart->new);\n    my $b = copy_of(Cart->new);\n    my $d = Box->new->named(Cart->new);\n    return;\n}\n";
    let fa = build_fa_from_source(consumer);
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(std::path::PathBuf::from("/tmp/Util.pm"), Arc::new(build_fa_from_source(util)));
    idx.register_workspace_module(std::path::PathBuf::from("/tmp/Box.pm"), Arc::new(build_fa_from_source(boxed)));
    let cart = Some(InferredType::ClassName("Cart".into()));
    for var in ["$a", "$b", "$d"] {
        let at = crate::model::witnesses::ReadPoint::position(Point::new(7, 4));
        assert_eq!(fa.inferred_type_via_bag_ctx(var, at, Some(&idx)), cart, "{var}");
    }
}

/// Cross-file hash-key completion reads the producer's real keys through the
/// index — no consumer-side stub. `$c = get_config(); $c->{<TAB>` offers the
/// producer's `host`/`port`, resolved by `complete_hash_keys_for_owner`'s
/// cross-file walk (the single source rename/references also use).
#[test]
fn imported_hash_key_completion_resolves_cross_file_without_stub() {
    use crate::index::module_index::ModuleIndex;
    use std::sync::Arc;

    let producer = r#"
package Cfg;
use Exporter 'import';
our @EXPORT = ('get_config');
sub get_config { return { host => 'h', port => 1 }; }
1;
"#;
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(
        std::path::PathBuf::from("/tmp/Cfg.pm"),
        Arc::new(build_fa_from_source(producer)),
    );

    let consumer = build_fa_from_source(
        "use Cfg;\nmy $c = get_config();\nmy $h = $c->{};\n",
    );
    // No stub injected; completion still offers the producer's keys cross-file.
    assert!(
        !consumer.symbols.iter().any(|s| s.kind == SymKind::HashKeyDef),
        "no synthetic HashKeyDef stub should exist in the consumer",
    );
    let keys: std::collections::HashSet<String> = consumer
        .complete_hash_keys("$c", Point::new(2, 12), Some(&idx))
        .into_iter()
        .map(|c| c.label)
        .collect();
    assert!(
        keys.contains("host") && keys.contains("port"),
        "cross-file completion should offer imported keys host+port, got {:?}",
        keys,
    );
}

/// Enrichment's imported-name scan is NEED-driven (call-bindings-keyed):
/// an imported sub the file never calls contributes nothing to enrichment
/// — and must not COST anything either. This pins both halves against a
/// producer exporting a called sub and a never-called one:
/// the called binding still gets its TC + owner stamp and its hash-key
/// completion, while the never-called import leaves zero artifacts (no TC,
/// no owner stamp — there is no receiver variable a completion or rename
/// could even start from, so nothing user-visible can depend on scanning it).
/// A delta enrichment adds sits after the build's in the bag, whatever its
/// line: the shapes a read folds are in source order, so the closed shape
/// an imported value retypes at line 3 does not outrank the shape the
/// dynamic write at line 4 opened (BMO Serialize.pm's `changes`).
#[test]
fn an_enrichment_time_delta_does_not_outrank_a_later_write() {
    use crate::index::module_index::ModuleIndex;
    use std::sync::Arc;

    let mut fa = build_fa_from_source(
        "use TestExporter qw(get_config);\nmy $e = { user => 1 };\n$e->{cfg} = get_config();\n$e->{$ENV{K}} = 1;\nprint $e->{changes};\n",
    );
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(
        std::path::PathBuf::from("/tmp/TestExporter.pm"),
        Arc::new(build_fa_from_source(
            "package TestExporter;\nuse Exporter 'import';\nour @EXPORT_OK = qw(get_config);\nsub get_config { return { host => 'h' }; }\n1;\n",
        )),
    );
    fa.enrich_imported_types_with_keys(Some(&idx));
    let typos: Vec<String> = fa.closed_shape_key_typos(Some(&idx)).into_iter().map(|t| t.key).collect();
    assert!(typos.is_empty(), "{:?}", typos);
}

#[test]
fn enrichment_scan_is_call_binding_keyed_uncalled_imports_contribute_nothing() {
    use crate::index::module_index::ModuleIndex;
    use std::sync::Arc;

    let producer = r#"
package Cfg;
use Exporter 'import';
our @EXPORT = ('get_config', 'get_other');
sub get_config { return { host => 'h', port => 1 }; }
sub get_other  { return { secret => 's', token => 't' }; }
1;
"#;
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(
        std::path::PathBuf::from("/tmp/Cfg.pm"),
        Arc::new(build_fa_from_source(producer)),
    );

    let mut fa = build_fa_from_source(
        "use Cfg;\nmy $c = get_config();\nmy $h = $c->{host};\nmy $x = $c->{};\n",
    );
    fa.enrich_imported_types_with_keys(Some(&idx));

    // The CALLED import still enriches: owner stamp on the access...
    let hka = fa
        .refs
        .iter()
        .find(|r| matches!(r.kind, RefKind::HashKeyAccess { .. }) && r.target_name == "host")
        .expect("HashKeyAccess host");
    assert!(
        matches!(
            fa.key_owner(hka, Some(&idx)).iter().next().cloned(),
            Some(HashKeyOwner::Sub { package: Some(p), name })
                if p == "Cfg" && name == "get_config"
        ),
        "called import's keys are its producer's, got {:?}",
        fa.key_owner(hka, Some(&idx)).iter().next().cloned(),
    );
    // ...and hash-key completion for its receiver still answers cross-file.
    let keys: std::collections::HashSet<String> = fa
        .complete_hash_keys("$c", Point::new(3, 13), Some(&idx))
        .into_iter()
        .map(|c| c.label)
        .collect();
    assert!(
        keys.contains("host") && keys.contains("port"),
        "called import keeps cross-file hash-key completion, got {:?}",
        keys,
    );

    // The NEVER-called import contributes nothing — exactly as before the
    // narrowing (its map entries were dead weight: every consumer of the
    // scan's output is keyed by `call_bindings`).
    assert!(
        !fa.symbols.iter().any(|s| s.name == "secret" || s.name == "token"),
        "no artifacts for an imported sub the file never calls",
    );
    assert!(
        !fa.refs.iter().any(|r| {
            matches!(
                r.hash_key_owner(),
                Some(HashKeyOwner::Sub { name, .. }) if name == "get_other"
            )
        }),
        "no owner stamps referencing the never-called import",
    );
}

/// End-to-end demo shape: mirrors `test_files/phase5_demo.pl` so a
/// regression in the demo surfaces here first. Three access sites all
/// flow through the qualified `Demo::phase5::get_config()` binding.
#[test]
fn test_phase5_demo_file_shape_resolves_all_access_sites() {
    let fa = build_fa_from_source(
        r#"
            package Demo::phase5;
            sub get_config {
                return { host => 'localhost', port => 5432, name => 'mydb' };
            }
            my $c = Demo::phase5::get_config();
            my $h1 = $c->{host};
            my $h2 = $c->{host};
            my $p  = $c->{port};
        "#,
    );

    let def_host = fa
        .symbols
        .iter()
        .find(|s| {
            s.name == "host"
                && s.kind == SymKind::HashKeyDef
                && matches!(&s.detail, SymbolDetail::HashKeyDef {
                    owner: HashKeyOwner::Sub { package: Some(p), name }, ..
                } if p == "Demo::phase5" && name == "get_config")
        })
        .expect("Demo::phase5::get_config's HashKeyDef `host`");

    let indexed = key_access_refs(&fa, def_host.id);
    // Two $c->{host} accesses — both should resolve to the same def.
    assert_eq!(
        indexed.len(),
        2,
        "expected 2 $c->{{host}} accesses to link via refs_by_target, got {} (indexes: {:?})",
        indexed.len(),
        indexed,
    );

    // The port access must NOT be under host's target.
    let def_port = fa
        .symbols
        .iter()
        .find(|s| {
            s.name == "port"
                && s.kind == SymKind::HashKeyDef
                && matches!(&s.detail, SymbolDetail::HashKeyDef {
                    owner: HashKeyOwner::Sub { name, .. }, ..
                } if name == "get_config")
        })
        .expect("HashKeyDef port");
    let port_refs = key_access_refs(&fa, def_port.id);
    assert_eq!(
        port_refs.len(),
        1,
        "expected exactly one $c->{{port}} access"
    );
}

/// Qualified call: `Demo::phase5::get_config()` should link $c->{host}
/// to the HashKeyDef emitted inside `sub get_config` in the same package.
/// Previously broken: the binding fixup looked up `return_types` by the
/// qualified func_name ("Demo::phase5::get_config"), missed, and left
/// $c->{host} with owner=None. Now the fixup strips the package prefix.
#[test]
fn test_phase5_qualified_sub_call_links_hash_key_access() {
    let fa = build_fa_from_source(
        r#"
            package Demo::phase5;
            sub get_config { return { host => 'localhost', port => 5432 } }
            my $c = Demo::phase5::get_config();
            my $h = $c->{host};
        "#,
    );

    let def = fa
        .symbols
        .iter()
        .find(|s| {
            s.name == "host"
                && s.kind == SymKind::HashKeyDef
                && matches!(&s.detail, SymbolDetail::HashKeyDef {
                    owner: HashKeyOwner::Sub { package: Some(p), name }, ..
                } if p == "Demo::phase5" && name == "get_config")
        })
        .expect("HashKeyDef host owned by Sub{Some(Demo::phase5), get_config}");

    let indexed = key_access_refs(&fa, def.id);
    assert!(
            !indexed.is_empty(),
            "qualified call `Demo::phase5::get_config()` should link $c->{{host}} to the def via refs_by_target",
        );
}

/// Chain through an intermediate sub: `sub chain { return get_config() }`
/// with `$c = chain(); $c->{host}`. The hash key ownership must flow
/// through chain to get_config, where the actual HashKeyDefs live.
/// Previously broken: $c's owner was Sub{_, "chain"}, which has no
/// HashKeyDefs, so refs_by_target matched nothing.
#[test]
fn test_phase5_hash_key_owner_flows_through_intermediate_sub() {
    let fa = build_fa_from_source(
        r#"
            package Demo::phase5;
            sub get_config { return { host => 'localhost', port => 5432 } }
            sub chain_helper { return get_config() }
            my $c = chain_helper();
            my $h = $c->{host};
        "#,
    );

    // The HashKeyDef for `host` lives under get_config, not chain_helper.
    let def = fa
        .symbols
        .iter()
        .find(|s| {
            s.name == "host"
                && s.kind == SymKind::HashKeyDef
                && matches!(&s.detail, SymbolDetail::HashKeyDef {
                    owner: HashKeyOwner::Sub { name, .. }, ..
                } if name == "get_config")
        })
        .expect("host HashKeyDef owned by get_config");

    // The access $c->{host} must link to this def, even though $c was
    // bound to chain_helper() (the intermediate sub with no keys).
    let indexed = key_access_refs(&fa, def.id);
    assert!(
        !indexed.is_empty(),
        "chain_helper → get_config delegation should flow $c->{{host}} to get_config's HashKeyDef",
    );
}

/// Previously broken: references on a hash key owned by a sub's return
/// value didn't flow through refs_by_target because resolves_to was never
/// set on HashKeyAccess refs. Phase 5 links HashKeyAccess.resolved_symbol() to
/// the matching HashKeyDef at build time via (target_name, owner) lookup.
#[test]
fn test_phase5_hash_key_access_links_to_def_symbol() {
    let fa = build_fa_from_source(
        r#"
            sub get_config { return { host => 'localhost', port => 5432 } }
            my $cfg = get_config();
            my $h = $cfg->{host};
        "#,
    );

    // Find the HashKeyDef "host" owned by Sub { name: "get_config", .. }.
    let def = fa.symbols.iter().find(|s| {
        s.name == "host"
            && s.kind == SymKind::HashKeyDef
            && matches!(&s.detail, SymbolDetail::HashKeyDef {
                    owner: HashKeyOwner::Sub { name, .. }, ..
                } if name == "get_config")
    });
    assert!(
        def.is_some(),
        "HashKeyDef 'host' owned by Sub get_config should exist"
    );
    let def_id = def.unwrap().id;

    // The `$cfg->{host}` access should be indexed under this symbol.
    let indexed = key_access_refs(&fa, def_id);
    assert!(
        !indexed.is_empty(),
        "refs_by_target should index $cfg->{{host}} access under the HashKeyDef, got empty"
    );
    let access = &fa.refs[indexed[0]];
    assert!(matches!(access.kind, RefKind::HashKeyAccess { .. }));
    assert_eq!(access.target_name, "host");
}

/// Previously broken: find_references on the HashKeyDef required a tree
/// argument to match accesses (the HashKeyAccess.owner was resolved lazily
/// in the query via `resolve_hash_owner_from_tree`). Phase 5 links the ref
/// to the def at build time, so the query returns the access even when
/// the caller passes no tree.
#[test]
fn test_phase5_find_references_on_hash_key_def_without_tree() {
    let fa = build_fa_from_source(
        r#"
            sub get_config { return { host => 1, port => 2 } }
            my $cfg = get_config();
            my $h = $cfg->{host};
            my $p = $cfg->{port};
        "#,
    );
    let def_host = fa
        .symbols
        .iter()
        .find(|s| {
            s.name == "host"
                && s.kind == SymKind::HashKeyDef
                && matches!(&s.detail, SymbolDetail::HashKeyDef {
                    owner: HashKeyOwner::Sub { name, .. }, ..
                } if name == "get_config")
        })
        .expect("host HashKeyDef");

    // Cursor on the def returns the def itself + every access — the same
    // set an access-site cursor returns, so def↔access rename/references
    // stay symmetric (a hash-key def has no ref at its own token, so it
    // must opt into `include_decl` explicitly; the access→def link is made
    // at build time, no tree needed here).
    let point = def_host.selection_span.start;
    let refs = fa.find_references(point, None);
    // The access at `$cfg->{host}` (row 3).
    assert!(
        refs.iter().any(|s| s.start.row == 3),
        "expected to find the access on row 3 ($cfg->{{host}}), got {:?}",
        refs,
    );
    // The def token itself must be present (symmetry with the access side).
    assert!(
        refs.iter().any(|s| *s == def_host.selection_span),
        "expected the def token in its own reference set, got {:?}",
        refs,
    );
    // `port` is a different key on the same sub — must NOT be swept in.
    assert!(
        !refs.iter().any(|s| s.start.row == 4),
        "unrelated key 'port' (row 4) must stay out of host's set, got {:?}",
        refs,
    );
}

/// Previously broken: refs_by_target was absent. Even variable refs
/// relied on a linear scan of `refs` per query. Phase 5 exposes an
/// O(1) lookup for any resolved ref.
/// Pin the exhaustive document outline for `test_files/plugin_mojo_demo.pl`.
///
/// Covers every plugin path in a single real file: mojo-helpers
/// (simple + dotted chains), mojo-routes (`->to`), mojo-lite (verb
/// DSL), minion tasks, mojo-events (`->on`). This is what a user
/// actually sees in `<leader>o` — each plugin-emitted entry leads its
/// name with the call that registered it (`helper`, `get`, `add_task`,
/// `on`), so stacked registrations (GET vs POST on the same path) and
/// the kind of entry stay distinguishable in clients that render only
/// `name` (stock nvim, Telescope, aerial, Helix, Zed); params ride in
/// `detail` (`| …` here).
///
/// Internal plumbing — mojo-helpers' synthetic proxy classes and
/// their `[proxy]` namespaces, the intermediate segment Methods
/// that chain dotted helpers — must NOT show up. It's invisible
/// to the user but pins the no-duplicate-`helper users` invariant
/// that was the motivating bug.
#[test]
fn plugin_mojo_demo_outline_pinned() {
    let path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("test_files/plugin_mojo_demo.pl");
    let src = std::fs::read_to_string(&path).expect("plugin_mojo_demo.pl is checked into the repo");
    let fa = build_fa_from_source(&src);
    let rendered = render_outline(&fa.document_symbols());
    let expected = "\
[NAMESPACE] MyApp | package @L34
  [VARIABLE] $app | my @L44
  [FUNCTION] helper current_user | ($fallback) @L45
  [FUNCTION] helper users.create | ($name, $email) @L52
  [FUNCTION] helper users.delete | ($id) @L56
  [FUNCTION] helper admin.users.purge | ($force) @L62
  [VARIABLE] $r | my @L70
  [FUNCTION] to Users#list @L71
  [FUNCTION] to Users#create @L72
  [FUNCTION] to Admin::Dashboard#index @L73
  [FUNCTION] get /users/profile @L79
  [FUNCTION] post /users/profile | ($form_data) @L84
  [FUNCTION] any /fallback @L90
  [VARIABLE] $minion | my @L105
  [FUNCTION] add_task send_email | ($to, $subject, $body) @L107
  [FUNCTION] add_task resize_image | ($path, $width, $height) @L113
[NAMESPACE] MyApp::Progress | package @L131
  [FUNCTION] new | sub @L134
    [FUNCTION] on ready | ($ctx) @L137
    [FUNCTION] on step | ($n, $total) @L138
    [FUNCTION] on done | ($result) @L139
  [FUNCTION] tick | sub ($n) @L143
";
    // Subs/vars nest under their owning `package` (#62): everything declared
    // under `package MyApp;` lands beneath it, the `MyApp::Progress` methods
    // beneath that, and `new`'s events stay one level deeper still. `use`
    // lines absent: outlines show structure, not imports. File-scope `my`
    // vars ($app, $r, $minion) survive; sub-body lexicals ($class/$self in
    // new, $self/$n in tick) are dropped as working state.
    assert_eq!(
        rendered, expected,
        "\n---- ACTUAL ----\n{}\n---- EXPECTED ----\n{}",
        rendered, expected,
    );
}

/// Serialize an outline tree to the `[LSP_KIND] name @L<line>`
/// form the pin test compares against. Indent = two spaces per
/// depth. LSP kind uses the same path symbols.rs takes for the
/// real documentSymbol response (`outline_lsp_kind`), so the
/// snapshot reflects what clients actually receive.
fn render_outline(items: &[OutlineSymbol]) -> String {
    fn walk(o: &OutlineSymbol, depth: usize, buf: &mut String) {
        let kind = crate::lsp::symbols::outline_lsp_kind(o);
        // lsp_types SymbolKind's Debug is verbose ("SymbolKind(12)");
        // map the handful of kinds we actually emit by hand.
        let name = lsp_kind_name(kind);
        let pad = "  ".repeat(depth);
        let detail = o.detail.as_deref().map(|d| format!(" | {}", d)).unwrap_or_default();
        buf.push_str(&format!(
            "{}[{}] {}{} @L{}\n",
            pad,
            name,
            o.name,
            detail,
            o.span.start.row + 1,
        ));
        for c in &o.children {
            walk(c, depth + 1, buf);
        }
    }
    let mut buf = String::new();
    for o in items {
        walk(o, 0, &mut buf);
    }
    buf
}

fn lsp_kind_name(k: tower_lsp::lsp_types::SymbolKind) -> &'static str {
    use tower_lsp::lsp_types::SymbolKind as K;
    match k {
        K::FUNCTION => "FUNCTION",
        K::METHOD => "METHOD",
        K::CLASS => "CLASS",
        K::NAMESPACE => "NAMESPACE",
        K::MODULE => "MODULE",
        K::VARIABLE => "VARIABLE",
        K::EVENT => "EVENT",
        K::FIELD => "FIELD",
        K::PROPERTY => "PROPERTY",
        K::CONSTANT => "CONSTANT",
        K::KEY => "KEY",
        _ => "OTHER",
    }
}

/// #62: statement-form `package Foo;` is a namespace pin, not a lexical
/// scope, yet the outline must nest its subs/vars beneath it (sticky scroll /
/// breadcrumb depend on the tree). Code in `main` before any package stays at
/// the top level; a later package becomes a sibling container, not a child.
#[test]
fn outline_nests_subs_under_their_package() {
    let src = "\
sub top_level {}

package Alpha;
sub one {}
sub two {}

package Beta;
sub three {}
";
    let fa = build_fa_from_source(src);
    let rendered = render_outline(&fa.document_symbols());
    let expected = "\
[FUNCTION] top_level | sub @L1
[NAMESPACE] Alpha | package @L3
  [FUNCTION] one | sub @L4
  [FUNCTION] two | sub @L5
[NAMESPACE] Beta | package @L7
  [FUNCTION] three | sub @L8
";
    assert_eq!(
        rendered, expected,
        "\n---- ACTUAL ----\n{}\n---- EXPECTED ----\n{}",
        rendered, expected,
    );

    // The container's range must enclose its children (LSP requirement for
    // sticky scroll): `Alpha`'s one-line decl span widens past `two` (L5).
    let alpha = fa
        .document_symbols()
        .into_iter()
        .find(|s| s.name == "Alpha")
        .expect("Alpha package in outline");
    assert!(
        alpha.span.end.row >= 4,
        "package span should widen to cover nested subs, got end {:?}",
        alpha.span.end,
    );
}

/// A Mojo helper registered inside `startup` nests under it AND its outline
/// extent encloses the callback body — the LSP containment the editor's
/// sticky-scroll / breadcrumb rely on to pin the helper while the cursor is
/// in its body. `selection_span` stays the name so goto-def anchors precisely.
#[test]
fn mojo_helper_outline_extent_covers_callback_body() {
    let src = "\
package MyApp;
use Mojo::Base 'Mojolicious', -signatures;
sub startup ($self) {
  $self->helper(format_money => sub ($c, $cents) {
    my $dollars = $cents / 100;
    return sprintf '$%.2f', $dollars;
  });
}
1;
";
    let fa = build_fa_from_source(src);
    let outline = fa.document_symbols();
    let myapp = outline.iter().find(|s| s.name == "MyApp").expect("MyApp container");
    let startup = myapp
        .children
        .iter()
        .find(|s| s.name == "startup")
        .expect("startup nested under MyApp");
    let helper = startup
        .children
        .iter()
        .find(|s| s.name.contains("format_money"))
        .expect("helper nested under startup");
    // Name line is L3; the callback body runs through L5.
    assert_eq!(helper.selection_span.start.row, 3, "selection anchors the name");
    assert!(
        helper.span.end.row >= 5,
        "outline extent must enclose the callback body, got end {:?}",
        helper.span.end,
    );
}

/// #61: goto-def on the module name in `use Foo::Bar;` must resolve as a
/// package reference (→ external `.pm`), not fall back to the use statement's
/// own Module symbol (the self-reference bug). The builder emits a PackageRef
/// on the name span, and same-file `find_definition` returns None for an
/// out-of-file package so cross-file resolution takes over.
#[test]
fn use_module_name_emits_package_ref() {
    use crate::model::file_analysis::RefKind;
    let fa = build_fa_from_source("use File::Copy;\n");
    let r = fa
        .ref_at(Point::new(0, 6))
        .expect("a ref on the module name 'File::Copy'");
    assert!(matches!(r.kind, RefKind::PackageRef), "got {:?}", r.kind);
    assert_eq!(r.target_name, "File::Copy");
    // No local package `File::Copy` ⇒ honest None, not a self-reference.
    assert_eq!(fa.find_definition(Point::new(0, 6), None), None);
}

#[test]
fn test_phase5_refs_by_target_index_populated_for_variables() {
    let fa = build_fa_from_source(
        r#"
            my $x = 1;
            $x = 2;
            my $y = $x + 1;
        "#,
    );
    // Find the variable symbol $x.
    let x_sym = fa
        .symbols
        .iter()
        .find(|s| s.name == "$x" && s.kind == SymKind::Variable)
        .expect("$x variable symbol");
    let indexed = fa.refs_to_symbol(x_sym.id);
    // Two usages after decl: `$x = 2` (write) and `$x + 1` (read).
    assert!(
        indexed.len() >= 2,
        "expected >= 2 refs to $x via refs_by_target, got {}: {:?}",
        indexed.len(),
        indexed,
    );
}

// ---- Part 6/7 witness-bag integration ----

/// The spike's driving case: a Mojo::Base class whose method
/// reads `$self->{k}` (blessed-hashref). The legacy
/// `inferred_type` may flip to HashRef; the witness-based
/// `inferred_type_via_bag` must keep the class.
#[test]
fn test_witnesses_mojo_self_stays_class_on_hashref_access() {
    let fa = build_fa_from_source(
        r#"
package Mojolicious::Routes::Route;
use Mojo::Base -base;

sub name {
    my $self = shift;
    return $self->{name} unless @_;
    $self->{name} = shift;
    $self;
}
        "#,
    );

    // Framework mode was detected.
    assert_eq!(
        fa.package_framework("Mojolicious::Routes::Route").as_ref(),
        Some(&crate::model::witnesses::FrameworkFact::MojoBase),
        "Mojo::Base package should record MojoBase framework"
    );

    // Witness bag has entries for $self.
    let self_wits: Vec<_> = fa
        .witnesses
        .all()
        .iter()
        .filter(|w| {
            matches!(w.attachment.variable_binding(),
                Some(crate::model::file_analysis::Binding::Lexical(sid)) if fa.symbol(*sid).name == "$self")
        })
        .collect();
    assert!(
        !self_wits.is_empty(),
        "expected witnesses for $self, got none (bag size: {})",
        fa.witnesses.len()
    );

    // Find the body of `sub name` and pick a point inside it.
    // The `$self->{name} unless @_;` line is row 5 (0-indexed).
    let point_in_body = Point { row: 6, column: 4 };
    let t = fa.inferred_type_via_bag("$self", point_in_body);
    assert!(
        matches!(t, Some(InferredType::ClassName(ref n)) if n == "Mojolicious::Routes::Route"),
        "via-bag type at body point should be ClassName(Route), got {:?}",
        t
    );
}

/// Part 7 fluent-chain: `$r->get('/x')->to('Y#z')` — the `->to`
/// call has an invocant expression that's itself a method call.
/// The bag lets us ask "what's the return type of ref[i]?" without
/// needing a named intermediate variable. Verifies the seed is
/// present and the bag's edge-chase materialization resolves the
/// chain hop to its target sub's return type.
#[test]
fn test_witnesses_fluent_chain_seeds_expression_witnesses() {
    let fa = build_fa_from_source(
        r#"
package MyApp::Route;
sub get  { my $self = shift; return $self; }
sub to   { my $self = shift; return $self; }

package main;
my $r = MyApp::Route->new;
$r->get('/x')->to('Y#z');
        "#,
    );

    // Expected: Expression-attached witnesses for each method
    // call. At minimum: one for `->new`, one for `->get`, one for
    // `->to`.
    let expr_wits: Vec<_> = fa
        .witnesses
        .all()
        .iter()
        .filter(|w| {
            matches!(
                w.attachment,
                crate::model::witnesses::WitnessAttachment::Expression(_)
            )
        })
        .collect();
    assert!(
        expr_wits.len() >= 3,
        "expected >= 3 Expression witnesses (new, get, to), got {}",
        expr_wits.len()
    );

    // Find the `->get` ref by name.
    let get_ref_idx = fa
        .refs
        .iter()
        .position(|r| matches!(r.kind, RefKind::MethodCall { .. }) && r.target_name == "get")
        .expect("->get ref should exist");

    // Querying the bag for the get-call's return should yield
    // MyApp::Route (since its return is `return $self`, which is
    // FirstParam → ClassName projection).
    let t = fa.method_call_return_type_via_bag(get_ref_idx, None);
    assert!(
        matches!(t, Some(InferredType::ClassName(ref n)) if n == "MyApp::Route"),
        "->get's return type via bag should be ClassName(MyApp::Route), got {:?}",
        t
    );
}

/// Part 1 — mutated keys on the class. Write-access HashKeyAccess
/// refs push mutation facts; the helper returns them for dynamic-
/// key completion.
#[test]
fn test_witnesses_mutated_keys_on_mojo_class() {
    let fa = build_fa_from_source(
        r#"
package Mojolicious::Routes::Route;
use Mojo::Base -base;

sub boot {
    my $self = shift;
    $self->{name}    = 'root';
    $self->{custom}  = 42;
    $self->{counter} = 0;
    return $self;
}
        "#,
    );

    let mut keys = fa.mutated_keys_on_class("Mojolicious::Routes::Route", None);
    keys.sort();
    // `$self` is the class's instance, so every write is the class's.
    assert_eq!(keys, ["counter", "custom", "name"]);
}

/// Fluent chain through `resolve_expression_type` public path:
/// `$r->get('/x')->to('Y#z')` — `to`'s invocant is a
/// method_call_expression. We walk the tree, recursively resolve
/// `$r->get('/x')`'s type; for that to work, `get`'s return type
/// must resolve. Inside `get`, `return $self` (where $self =
/// shift inside `sub get` of a class) is FirstParam → ClassName.
///
/// The witness wiring doesn't change this path's logic — it just
/// makes sure the `$self` inside `get` doesn't get flipped to
/// HashRef by intervening `$self->{k}` accesses (the Mojo bug).
#[test]
fn test_wiring_fluent_chain_resolves_through_expression_type() {
    let source = r#"
package MyApp::Route;
use Mojo::Base -base;

sub get {
    my $self = shift;
    $self->{_pattern} = shift;
    return $self;
}

sub to {
    my $self = shift;
    $self->{_target} = shift;
    return $self;
}

package main;
my $r = MyApp::Route->new;
$r->get('/x')->to('Y#z');
"#;

    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&ts_parser_perl::LANGUAGE.into())
        .unwrap();
    let tree = parser.parse(source, None).unwrap();
    let fa = crate::build::builder::build(&tree, source.as_bytes());

    // Find the `->to` method call node by walking the tree.
    fn find_to_node<'a>(node: tree_sitter::Node<'a>) -> Option<tree_sitter::Node<'a>> {
        if node.kind() == "method_call_expression" {
            if let Some(m) = node.child_by_field_name("method") {
                if m.utf8_text(&[]).ok() == Some("to") {
                    return Some(node);
                }
            }
        }
        for i in 0..node.named_child_count() {
            if let Some(c) = node.named_child(i) {
                if let Some(r) = find_to_node(c) {
                    return Some(r);
                }
            }
        }
        None
    }

    // The `->to`'s invocant is `$r->get('/x')`, a
    // method_call_expression. Grab its type — should be
    // ClassName(MyApp::Route) because `get` returns $self.
    //
    // We walk the tree looking for the method_call_expression
    // whose *invocant* is itself a method_call_expression — that's
    // our fluent chain site.
    let source_bytes = source.as_bytes();
    let to_node = {
        let mut stack: Vec<tree_sitter::Node> = vec![tree.root_node()];
        let mut found: Option<tree_sitter::Node> = None;
        while let Some(n) = stack.pop() {
            if n.kind() == "method_call_expression" {
                if let Some(m) = n.child_by_field_name("method") {
                    if m.utf8_text(source_bytes).ok() == Some("to") {
                        found = Some(n);
                        break;
                    }
                }
            }
            for i in 0..n.named_child_count() {
                if let Some(c) = n.named_child(i) {
                    stack.push(c);
                }
            }
        }
        found.expect("found ->to node")
    };

    let invocant = to_node.child_by_field_name("invocant").expect("invocant");
    let ty = crate::lsp::cursor_context::resolve_expression_type(&fa, invocant, source_bytes, None);
    let class = ty.as_ref().and_then(|t| t.class_name());
    assert_eq!(
        class,
        Some("MyApp::Route"),
        "fluent chain: invocant type of `->to` should resolve to \
             MyApp::Route (ClassName or FirstParam), got {:?}",
        ty
    );
    let _ = find_to_node; // silence unused warning in case we refactor
}

/// End-to-end wiring check: the public path
/// `invocant_classes_in_scope` now goes through the witness bag, so
/// the Mojo `$self->{k}` access inside a Mojo::Base method no
/// longer flips `$self` to HashRef — method chains downstream
/// still see the class.
#[test]
fn test_wiring_mojo_self_invocant_class_via_public_api() {
    let fa = build_fa_from_source(
        r#"
package Mojolicious::Routes::Route;
use Mojo::Base -base;

sub name {
    my $self = shift;
    return $self->{name} unless @_;
    $self->{name} = shift;
    $self;
}
        "#,
    );

    // At a point inside the method body after `$self` has been
    // assigned via `shift`, the flat `inferred_type` returns
    // HashRef (because the access flipped it). The witness-based
    // path — which is what `invocant_classes_in_scope` now calls —
    // should return the class.
    let point = Point { row: 6, column: 15 };

    // Walk up the scope chain to find the sub's scope.
    let scope = fa.scope_at(point).expect("scope");

    let resolved = fa.resolve_invocant_class_test("$self", scope, point);
    assert_eq!(
        resolved.as_deref(),
        Some("Mojolicious::Routes::Route"),
        "invocant_classes_in_scope (public path) should see $self as the class, \
             not HashRef — got {:?}",
        resolved
    );
}

/// Ternary RETURN: `sub f { return $c ? $self : $self }` —
/// both arms agree on `$self` (FirstParam), so `f`'s return
/// type collapses to that class. Same reduction as the RHS-
/// ternary + explicit-if/else-return paths, just emitted from
/// the return-expression visit on a Symbol attachment.
#[test]
fn test_witnesses_ternary_return_on_sub_symbol() {
    let fa = build_fa_from_source(
        r#"
package MyApp::Widget;

sub choose {
    my $self = shift;
    my $flag = shift;
    return $flag ? $self : $self;
}

sub literal_mix {
    my ($flag) = @_;
    return $flag ? 1 : 2;
}

sub disagree {
    my ($flag) = @_;
    return $flag ? 1 : "two";
}
        "#,
    );

    let choose = fa
        .symbols
        .iter()
        .find(|s| s.name == "choose" && matches!(s.kind, SymKind::Sub))
        .expect("sub choose");
    let return_type = fa.symbol_return_type_stated(choose.id, None);
    assert!(
        matches!(&return_type, Some(InferredType::FirstParam { package }) if package == "MyApp::Widget")
            || matches!(&return_type, Some(InferredType::ClassName(n)) if n == "MyApp::Widget"),
        "choose's return: ternary arms both $self → class; got {:?}",
        return_type
    );

    let literal = fa
        .symbols
        .iter()
        .find(|s| s.name == "literal_mix" && matches!(s.kind, SymKind::Sub))
        .expect("sub literal_mix");
    let return_type = fa.symbol_return_type_stated(literal.id, None);
    assert_eq!(
        return_type,
        Some(InferredType::Numeric),
        "literal_mix: both arms Numeric"
    );

    let disagree = fa
        .symbols
        .iter()
        .find(|s| s.name == "disagree" && matches!(s.kind, SymKind::Sub))
        .expect("sub disagree");
    let return_type = fa.symbol_return_type_stated(disagree.id, None);
    assert_eq!(
        return_type,
        Some(join(&InferredType::Numeric, &InferredType::String, &Unordered)),
        "disagree: arms Numeric vs String → their union"
    );
}

/// Ternary: `my $n = $c ? 1 : 2;` → both arms are Numeric, so
/// the fold via the bag yields Numeric.
#[test]
fn test_witnesses_ternary_agreeing_arms_yield_type() {
    let fa = build_fa_from_source(
        r#"
my $c = 1;
my $n = $c ? 10 : 20;
my $s = $c ? "a" : "b";
my $x = $c ? 10 : "oops";
        "#,
    );

    // $n: both arms Numeric.
    let p_n = Point { row: 3, column: 0 };
    let t_n = fa.inferred_type_via_bag("$n", p_n);
    assert_eq!(t_n, Some(InferredType::Numeric), "agreeing numeric arms");

    // $s: both arms String.
    let p_s = Point { row: 4, column: 0 };
    let t_s = fa.inferred_type_via_bag("$s", p_s);
    assert_eq!(t_s, Some(InferredType::String), "agreeing string arms");

    // $x: disagreeing arms join to their union.
    let p_x = Point { row: 5, column: 0 };
    let t_x = fa.inferred_type_via_bag("$x", p_x);
    assert_eq!(
        t_x,
        Some(join(&InferredType::Numeric, &InferredType::String, &Unordered)),
        "disagreeing arms: their union"
    );
}

/// Explicit if/else return arms use the same BranchArm reduction
/// as ternary. `sub pick { if ($c) { return 10 } else { return 20 } }`
/// — both arms Numeric, so the reducer returns Numeric for the
/// sub's return type.
#[test]
fn test_witnesses_if_else_branch_arm_on_sub() {
    let fa = build_fa_from_source(
        r#"
sub pick {
    my $c = shift;
    if ($c) { return 10 }
    else    { return 20 }
}

sub mix {
    my $c = shift;
    if ($c) { return 10 }
    else    { return "nope" }
}
        "#,
    );

    // Find the `pick` sub's symbol.
    let pick_sym = fa
        .symbols
        .iter()
        .find(|s| s.name == "pick" && matches!(s.kind, SymKind::Sub))
        .expect("sub pick");
    let mix_sym = fa
        .symbols
        .iter()
        .find(|s| s.name == "mix" && matches!(s.kind, SymKind::Sub))
        .expect("sub mix");

    // Query the bag for the sub's Symbol attachment, expect the
    // BranchArmFold to produce Numeric for `pick` and the arms' union
    // for `mix`.
    use crate::model::witnesses::{
        ReducedValue, ReducerQuery, ReducerRegistry, WitnessAttachment,
    };
    let reg = ReducerRegistry::with_defaults();

    let att_p = WitnessAttachment::Symbol(pick_sym.id);
    let q_p = ReducerQuery::new(&att_p, None);
    assert_eq!(
        reg.query(&fa.witnesses, &q_p),
        ReducedValue::Type(InferredType::Numeric),
        "pick: both arms Numeric → Numeric"
    );

    let att_m = WitnessAttachment::Symbol(mix_sym.id);
    let q_m = ReducerQuery::new(&att_m, None);
    assert_eq!(
        reg.query(&fa.witnesses, &q_m),
        ReducedValue::Type(join(&InferredType::Numeric, &InferredType::String, &Unordered)),
        "mix: Numeric vs String → their union"
    );
}

/// Extended arity idioms (Part C): exact-N matching.
#[test]
fn test_witnesses_arity_exact_n_variants() {
    let fa = build_fa_from_source(
        r#"
sub postfix_eq {
    return "zero" unless @_;
    return "one"  if @_ == 1;
    return "two"  if @_ == 2;
    return "many";
}

sub postfix_scalar {
    return "zero" if !@_;
    return "one"  if scalar(@_) == 1;
    return "dflt";
}

sub explicit_if {
    my ($self) = @_;
    if (@_ == 1) { return "alpha" }
    if (@_ == 2) { return "beta"  }
    return "gamma";
}
        "#,
    );

    // postfix_eq: arity-indexed returns.
    assert_eq!(
        fa.sub_return_type_at_arity("postfix_eq", Some(0)),
        Some(InferredType::String),
        "postfix: arity 0 via `unless @_`"
    );
    assert_eq!(
        fa.sub_return_type_at_arity("postfix_eq", Some(1)),
        Some(InferredType::String),
        "postfix: arity 1 via `if @_ == 1`"
    );
    assert_eq!(
        fa.sub_return_type_at_arity("postfix_eq", Some(2)),
        Some(InferredType::String),
        "postfix: arity 2 via `if @_ == 2`"
    );
    assert_eq!(
        fa.sub_return_type_at_arity("postfix_eq", Some(3)),
        Some(InferredType::String),
        "postfix: arity 3 → default"
    );

    // postfix_scalar: `!@_` and `scalar(@_) == 1` variants.
    assert_eq!(
        fa.sub_return_type_at_arity("postfix_scalar", Some(0)),
        Some(InferredType::String),
        "postfix: arity 0 via `if !@_`"
    );
    assert_eq!(
        fa.sub_return_type_at_arity("postfix_scalar", Some(1)),
        Some(InferredType::String),
        "postfix: arity 1 via `if scalar(@_) == 1`"
    );

    // explicit_if: `if (@_ == N) { return … }`.
    assert_eq!(
        fa.sub_return_type_at_arity("explicit_if", Some(1)),
        Some(InferredType::String),
        "explicit: arity 1 via if (@_ == 1) return arm"
    );
    assert_eq!(
        fa.sub_return_type_at_arity("explicit_if", Some(2)),
        Some(InferredType::String),
        "explicit: arity 2"
    );
}

/// Part 6b — fluent arity dispatch. Two unambiguous return
/// types on either side of `unless @_` — arity 0 vs default
/// return different types. Verifies the reducer picks correctly.
#[test]
fn test_witnesses_fluent_arity_dispatch_literal_returns() {
    let fa = build_fa_from_source(
        r#"
package MyApp::Route;

sub name {
    my $self = shift;
    return "configured" unless @_;
    return 42;
}
        "#,
    );

    let t0 = fa.sub_return_type_at_arity("name", Some(0));
    let t1 = fa.sub_return_type_at_arity("name", Some(1));
    let td = fa.sub_return_type_at_arity("name", None);

    assert_eq!(
        t0,
        Some(InferredType::String),
        "arity=0 fires the `unless @_` branch (String return)"
    );
    assert_eq!(
        t1,
        Some(InferredType::Numeric),
        "arity=1 falls through to default branch (Numeric return)"
    );
    assert_eq!(
        td,
        Some(InferredType::Numeric),
        "no arity hint also falls through to default"
    );
}

/// Non-Mojo class without any framework mode: hashref-only access
/// with no class assertion should still fold to HashRef (the bag
/// mirror of the current flat behavior).
#[test]
fn test_witnesses_plain_hashref_without_class_evidence() {
    let fa = build_fa_from_source(
        r#"
my $cfg = { host => 'localhost' };
my $host = $cfg->{host};
        "#,
    );

    let point = Point { row: 2, column: 20 };
    let t = fa.inferred_type_via_bag("$cfg", point);
    assert!(
        t.as_ref().is_some_and(|t| t.is_hash_shaped() && t.class_name().is_none()),
        "without class evidence, $cfg is hash-shaped and classless: {:?}",
        t,
    );
}

/// Inherited-method rename — pin the chain that the LSP rename
/// path walks. e2e `rename: process → execute` was the surface
/// failure: `rename_method_in_class` strict-matches both the
/// def's `package` and the call site's `invocant_class`, so a
/// rename starting on `$worker->process()` (invocant=MyWorker)
/// only catches the call sites in the child class — never
/// reaches `sub process` in `BaseWorker.pm`. The chain is
/// `[child, …, defining ancestor]`; backend renames in every
/// link and merges. Stops at the first defining ancestor so
/// overrides in unrelated branches aren't lumped in.
#[test]
fn red_pin_method_rename_chain_walks_to_defining_ancestor() {
    // Same-file inheritance — keeps the test free of the
    // module_index, which still gets exercised end-to-end via the
    // e2e suite.
    let src = "\
package Animal;
sub speak { return '...' }
sub breathe { return 1 }

package Dog;
our @ISA = ('Animal');
sub speak { return 'Woof!' }
# `breathe` inherited; no override

package main;
my $dog = bless {}, 'Dog';
$dog->breathe();
$dog->speak();
";
    let fa = build_fa_from_source(src);

    // Inherited (defined in Animal, not in Dog) — chain runs
    // child → defining ancestor and stops.
    let chain = fa.member_rename_chain("Dog", "breathe", MemberKind::CALLABLE, None);
    assert_eq!(
        chain,
        vec!["Dog".to_string(), "Animal".to_string()],
        "inherited method: chain must reach the defining ancestor",
    );

    // Override (Dog defines `speak` itself) — chain stops at
    // child. Walking past the override into Animal would lump
    // two semantically distinct methods together in one rename.
    let chain = fa.member_rename_chain("Dog", "speak", MemberKind::CALLABLE, None);
    assert_eq!(
        chain,
        vec!["Dog".to_string()],
        "overridden method: chain must stop at the defining (= child) class, \
             not include the parent's same-named method",
    );

    // Unknown method: degrade to the original class so the
    // backend's per-class rename still runs (no edits, no harm).
    let chain = fa.member_rename_chain("Dog", "nonexistent", MemberKind::CALLABLE, None);
    assert_eq!(chain, vec!["Dog".to_string()]);
}

// ---- Mojolicious route controller-token → class ----
//
// `camelize_controller` / `module_tail_matches` unit coverage moved with
// the logic into `plugin::bridged_invocant` (the resolver is plugin-owned
// now, not core). See that module's `#[cfg(test)] mod tests`.

/// Cross-file pin: a route `->to('users#list')` (controller token
/// `users`, lowercase, never a Perl package name on its own) resolves
/// its MethodCall invocant to the controller class under the app's
/// namespace that owns `list`.
#[test]
fn test_route_controller_token_resolves_cross_file() {
    use std::sync::Arc;

    // App file declaring the route. The mojo-routes plugin turns the
    // `->to('users#list')` string into a `MethodCall { invocant: "users",
    // method_name: "list" }` — the token is passed raw.
    let app = build_fa_from_source(
        r#"
        package Some::App;
        use Mojo::Base 'Mojolicious';
        sub startup {
            my $self = shift;
            $self->routes->get('/users')->to('users#list');
        }
        1;
        "#,
    );

    // The controller class lives in another file under the app's
    // controller namespace and defines `list`.
    let controller = build_fa_from_source(
        r#"
        package Some::App::Controller::Users;
        use Mojo::Base 'Mojolicious::Controller';
        sub list { my $c = shift; }
        1;
        "#,
    );

    let idx = crate::index::module_index::stub_index::with_mojo_stubs();
    idx.register_workspace_module(
        std::path::PathBuf::from("/tmp/Some_App_Controller_Users.pm"),
        Arc::new(controller),
    );

    let to_ref = app
        .refs
        .iter()
        .find(|r| {
            r.target_name == "list"
                && marked_token(&app, r, &idx).as_deref() == Some("Users")
        })
        .expect("plugin emits MethodCall {invocant: users, method: list} for ->to('users#list')");

    let class = app.receiver_classes(to_ref, Some(&idx), ReceiverPolicy::Navigate).single().map(str::to_string);
    assert_eq!(
        class.as_deref(),
        Some("Some::App::Controller::Users"),
        "controller token `users` should camelize + workspace-resolve to the owning controller class",
    );
}

/// Composition pin (crm's Alerts.pm shape): a partial `->to('#list')`
/// off a route whose controller default was set by an ancestor
/// `->to('alerts#')` must inherit `alerts`, camelize it, and resolve
/// cross-file to the owning controller class — exactly like the full
/// form `->to('alerts#list')` does. Mirrors:
///
/// ```text
/// my $alerts_r = $r->any('/alerts')->to('alerts#');  # brand controller=alerts
/// $alerts_r->get('/')->to('#list');                  # partial: inherits alerts
/// my $crud = $alerts_r->under('/:type')->to('#get'); # nested: inherits alerts
/// $crud->get('/x')->to('#read');                     # partial off nested
/// ```
#[test]
fn test_partial_route_brand_composes_with_camelize_cross_file() {
    use std::sync::Arc;

    let app = build_fa_from_source(
        r#"
        package GenericCo::App;
        use Mojo::Base 'Mojolicious';
        sub startup {
            my $self = shift;
            my $r = $self->routes;
            my $alerts_r = $r->any('/alerts')->to('alerts#');
            $alerts_r->get('/')->to('#list');
            my $crud = $alerts_r->under('/:type')->to('#get_alert');
            $crud->get('/settings')->to('#read_settings');
            my $billing_r = $r->any('/billing')->to('billing#');
            $billing_r->get('/')->to('#index');
        }
        1;
        "#,
    );

    let alerts = build_fa_from_source(
        r#"
        package GenericCo::Controller::Alerts;
        use Mojo::Base 'Mojolicious::Controller';
        sub list { my $c = shift; }
        sub get_alert { my $c = shift; }
        sub read_settings { my $c = shift; }
        1;
        "#,
    );
    let billing = build_fa_from_source(
        r#"
        package GenericCo::Controller::Billing;
        use Mojo::Base 'Mojolicious::Controller';
        sub index { my $c = shift; }
        1;
        "#,
    );

    let idx = crate::index::module_index::stub_index::with_mojo_stubs();
    idx.register_workspace_module(
        std::path::PathBuf::from("/tmp/GenericCo_Controller_Alerts.pm"),
        Arc::new(alerts),
    );
    idx.register_workspace_module(
        std::path::PathBuf::from("/tmp/GenericCo_Controller_Billing.pm"),
        Arc::new(billing),
    );

    // Direct child (`$alerts_r->get('/')->to('#list')`), nested via
    // `under` (`$crud` inherits `alerts`), and a partial off the nested
    // group all resolve to the same controller class as the full form.
    for action in ["list", "get_alert", "read_settings"] {
        let to_ref = app
            .refs
            .iter()
            .find(|r| {
                r.target_name == action
                    && marked_token(&app, r, &idx).as_deref() == Some("Alerts")
            })
            .unwrap_or_else(|| {
                panic!("partial ->to('#{action}') should emit MethodCall {{invocant: Alerts (camelized), method: {action}}}")
            });

        let class = app.receiver_classes(to_ref, Some(&idx), ReceiverPolicy::Navigate).single().map(str::to_string);
        assert_eq!(
            class.as_deref(),
            Some("GenericCo::Controller::Alerts"),
            "partial ->to('#{action}') should inherit controller `alerts`, camelize, and resolve cross-file",
        );
    }

    // Sibling group re-brands its own descendants — no leak from
    // `alerts`. The partial `#index` inherits `billing`, not `alerts`.
    let index_ref = app
        .refs
        .iter()
        .find(|r| {
            r.target_name == "index"
                && marked_token(&app, r, &idx).as_deref() == Some("Billing")
        })
        .expect("sibling group partial ->to('#index') should inherit `billing` (camelized)");
    assert_eq!(
        app.receiver_classes(index_ref, Some(&idx), ReceiverPolicy::Navigate).single().map(str::to_string).as_deref(),
        Some("GenericCo::Controller::Billing"),
        "sibling group must re-brand to `billing`, not leak `alerts`",
    );
}

/// When the same short controller name exists under multiple controller
/// roots, ownership of the action disambiguates: only the class that
/// actually defines the method is chosen.
#[test]
fn test_route_controller_token_disambiguates_by_ownership() {
    use std::sync::Arc;

    let app = build_fa_from_source(
        r#"
        package Some::App;
        use Mojo::Base 'Mojolicious';
        sub startup {
            my $self = shift;
            $self->routes->get('/r')->to('reports#monthly');
        }
        1;
        "#,
    );

    // Two `*::Controller::Reports` classes; only the second defines
    // `monthly`. The first is a decoy with a different action.
    let decoy = build_fa_from_source(
        r#"
        package Alpha::Controller::Reports;
        sub daily { }
        1;
        "#,
    );
    let owner = build_fa_from_source(
        r#"
        package Beta::Controller::Reports;
        sub monthly { }
        1;
        "#,
    );

    let idx = crate::index::module_index::stub_index::with_mojo_stubs();
    idx.register_workspace_module(
        std::path::PathBuf::from("/tmp/Alpha_Reports.pm"),
        Arc::new(decoy),
    );
    idx.register_workspace_module(
        std::path::PathBuf::from("/tmp/Beta_Reports.pm"),
        Arc::new(owner),
    );

    let to_ref = app
        .refs
        .iter()
        .find(|r| {
            r.target_name == "monthly"
                && marked_token(&app, r, &idx).as_deref() == Some("Reports")
        })
        .expect("MethodCall for ->to('reports#monthly')");

    let class = app.receiver_classes(to_ref, Some(&idx), ReceiverPolicy::Navigate).single().map(str::to_string);
    assert_eq!(
        class.as_deref(),
        Some("Beta::Controller::Reports"),
        "ownership of `monthly` should pick Beta over the Alpha decoy",
    );
}

// ---- ReceiverGated seam ----

#[test]
fn receiver_gated_applies_on_exact_gate() {
    let pp: std::collections::HashMap<String, Vec<String>> = std::collections::HashMap::new();
    let gated = ReceiverGated::new("Minion", 7u32);
    assert_eq!(
        gated.resolve_for(Some("Minion"), &pp, None),
        GateResult::Applies(&7u32),
    );
}

#[test]
fn receiver_gated_applies_through_local_ancestry() {
    let mut pp: std::collections::HashMap<String, Vec<String>> = std::collections::HashMap::new();
    pp.insert("My::Minion".into(), vec!["Minion".into()]);
    let gated = ReceiverGated::new("Minion", "payload");
    // A descendant resolves through the single `class_isa` walk.
    assert_eq!(
        gated.resolve_for(Some("My::Minion"), &pp, None),
        GateResult::Applies(&"payload"),
    );
}

#[test]
fn receiver_gated_does_not_apply_for_unrelated_class() {
    let pp: std::collections::HashMap<String, Vec<String>> = std::collections::HashMap::new();
    let gated = ReceiverGated::new("Minion", 1u8);
    // A concrete, unrelated receiver is a settled negative — NOT untyped.
    assert_eq!(
        gated.resolve_for(Some("Some::Other"), &pp, None),
        GateResult::DoesNotApply,
    );
}

#[test]
fn receiver_gated_untyped_for_unknown_receiver() {
    let pp: std::collections::HashMap<String, Vec<String>> = std::collections::HashMap::new();
    let gated = ReceiverGated::new("Minion", 1u8);
    assert_eq!(gated.resolve_for(None, &pp, None), GateResult::ReceiverUntyped);
    assert_eq!(gated.resolve_for(Some(""), &pp, None), GateResult::ReceiverUntyped);
}

// ---- %EXPORT_TAGS membership folds into the export surface (B-tag / NAV-B) ----

#[test]
fn export_tags_plain_hash_members_are_exported() {
    let fa = build_fa_from_source(
        r#"
        package M;
        our @EXPORT_OK = qw( foo );
        our %EXPORT_TAGS = (
            all             => [ @EXPORT_OK ],
            data_conversion => [ qw{ hashify words_from_string } ],
        );
        sub foo { 1 }
        sub hashify { 2 }
        sub words_from_string { 3 }
        1;
        "#,
    );
    // Members reached only via a tag list join the same surface as @EXPORT_OK.
    assert!(fa.exports_name("hashify"), "tag member hashify should export");
    assert!(fa.exports_name("words_from_string"));
    assert!(fa.exports_name("foo"));
    // The tag *names* are selectors, not subs — never exports.
    assert!(!fa.exports_name("data_conversion"));
    assert!(!fa.exports_name("all"));
}

#[test]
fn export_tags_readonly_wrapped_members_are_exported() {
    // The Perl::Critic::Utils shape: the table is hidden inside a
    // `Readonly::Hash our %EXPORT_TAGS => (...)` call. The wrapper function is
    // not load-bearing; the declared variable is the witness.
    let fa = build_fa_from_source(
        r#"
        package M;
        Readonly::Array our @EXPORT_OK => qw( interpolate );
        Readonly::Hash our %EXPORT_TAGS => (
            all             => [ @EXPORT_OK ],
            data_conversion => [ qw{ hashify words_from_string interpolate } ],
        );
        sub interpolate { 1 }
        sub hashify { 2 }
        sub words_from_string { 3 }
        1;
        "#,
    );
    assert!(fa.exports_name("hashify"), "Readonly-wrapped tag member should export");
    assert!(fa.exports_name("words_from_string"));
    assert!(fa.exports_name("interpolate"));
    assert!(!fa.exports_name("data_conversion"));
    assert!(!fa.exports_name("all"));
}

#[test]
fn name_in_no_export_or_tag_is_not_exported() {
    // Regression guard: a sub that is neither in @EXPORT* nor any tag list
    // stays unexported — the fold widens the surface only for tag members.
    let fa = build_fa_from_source(
        r#"
        package M;
        our @EXPORT_OK = qw( foo );
        our %EXPORT_TAGS = (
            data_conversion => [ qw{ hashify } ],
        );
        sub foo { 1 }
        sub hashify { 2 }
        sub private_helper { 3 }
        1;
        "#,
    );
    assert!(fa.exports_name("hashify"));
    assert!(fa.exports_name("foo"));
    assert!(!fa.exports_name("private_helper"), "non-exported sub must stay unexported");
}

#[test]
fn cross_file_slot_write_types_the_read() {
    // A4 v2: the typed slot write lives in the PARENT class's file;
    // the read in the child file narrows through the registry's
    // Field cross-file + ancestor arm at query time.
    use std::sync::Arc;
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let parent_src = "package Parent;\nsub init {\n    my ($self) = @_;\n    $self->{conn} = My::Conn->new;\n}\n1;\n";
    {
        let mut parser = crate::build::builder::create_parser();
        let tree = parser.parse(parent_src, None).unwrap();
        let fa = crate::build::builder::build(&tree, parent_src.as_bytes());
        idx.insert_cache(
            "Parent",
            Some(Arc::new(crate::model::file_analysis::CachedModule::new(
                crate::util::canonical_path::CanonicalPath::fixture(std::path::PathBuf::from("/fake/Parent.pm")),
                Arc::new(fa),
            ))),
        );
    }
    let child_src = "package Child;\nuse Moo;\nextends 'Parent';\nsub go {\n    my ($self) = @_;\n    my $x = $self->{conn};\n}\n1;\n";
    let mut parser = crate::build::builder::create_parser();
    let tree = parser.parse(child_src, None).unwrap();
    let fa = crate::build::builder::build(&tree, child_src.as_bytes());

    // the read expression `$self->{conn}` on line 5 (0-based)
    let read_span = fa
        .refs
        .iter()
        .find(|r| {
            matches!(r.kind, RefKind::HashKeyAccess { .. })
                && r.target_name == "conn"
                && r.span.start.row == 5
        })
        .map(|r| r.span)
        .expect("read-site hash key ref");
    // the Expr witness covers the whole `$self->{conn}` element; ask at
    // the element span — expr_type_at_span finds the narrowest cover.
    let t = fa.expr_type_at_span(
        Span { start: Point { row: 5, column: 12 }, end: Point { row: 5, column: 25 } },
        Some(&idx),
    );
    assert_eq!(
        t,
        Some(InferredType::Open(Box::new(InferredType::ClassName("My::Conn".into())))),
        "read at {read_span:?} should narrow via the parent file's slot write, open to writes no file in hand makes",
    );
    // and the variable that received it — `$x` rides Edge(Expr(read))
    let t2 = fa.inferred_type_via_bag_ctx(
        "$x",
        crate::model::witnesses::ReadPoint::position(Point { row: 6, column: 0 }),
        Some(&idx),
    );
    assert_eq!(t2, Some(InferredType::Open(Box::new(InferredType::ClassName("My::Conn".into())))));
}


#[test]
fn constructor_slot_write_through_an_inherited_new_types_the_read() {
    // The object a constructor writes into comes from the parent's `new` in
    // ANOTHER file, so the build cannot type it: the write is filed by key
    // and the read decides it is the child's. Named `$obj`, not `$self`, so
    // nothing here leans on the receiver's spelling.
    use std::sync::Arc;
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let parent_src = "package Parent;\nsub new {\n    my $class = shift;\n    my $self = bless {}, $class;\n    return $self->init(@_);\n}\nsub init {\n    my $self = shift;\n    return $self;\n}\n1;\n";
    {
        let mut parser = crate::build::builder::create_parser();
        let tree = parser.parse(parent_src, None).unwrap();
        let fa = crate::build::builder::build(&tree, parent_src.as_bytes());
        idx.insert_cache(
            "Parent",
            Some(Arc::new(crate::model::file_analysis::CachedModule::new(
                crate::util::canonical_path::CanonicalPath::fixture(std::path::PathBuf::from("/fake/Parent.pm")),
                Arc::new(fa),
            ))),
        );
    }
    let child_src = "package Child;\nour @ISA = ('Parent');\nsub new {\n    my ($class) = @_;\n    my $obj = $class->SUPER::new();\n    $obj->{conn} = My::Conn->new;\n    return $obj;\n}\nsub go {\n    my ($self) = @_;\n    my $x = $self->{conn};\n}\n1;\n";
    let mut parser = crate::build::builder::create_parser();
    let tree = parser.parse(child_src, None).unwrap();
    // The child is a project file like any other: the parent's `new` runs
    // `$self->init` on the child, whose parents the index answers.
    let fa = idx.insert_workspace_for_test(
        std::path::PathBuf::from("/fake/Child.pm"),
        crate::build::builder::build(&tree, child_src.as_bytes()),
    );

    let t = fa.inferred_type_via_bag_ctx("$x", crate::model::witnesses::ReadPoint::position(Point { row: 11, column: 0 }), Some(&idx));
    // A slot is open to writes no file in hand makes.
    assert_eq!(t, Some(InferredType::Open(Box::new(InferredType::ClassName("My::Conn".into())))));
}

/// Deterministic cost pin: every class's read of a key the build filed
/// unowned needs the objects of the same writes. Resolving them once per
/// bucket keeps a pass (`query_pass`) of N reads linear; per read it is N
/// chases each.
#[test]
fn reads_of_a_filed_key_resolve_its_writes_once() {
    use crate::model::witnesses::materialize_reads;
    let cost = |classes: usize| {
        let mut src = String::new();
        for i in 0..classes {
            src.push_str(&format!(
                "package P{i};\nsub new {{ bless {{}}, shift }} sub make{i} {{ P{i}->new }}\nsub fill {{ my $o = make{i}(); $o->{{k}} = My::Conn->new; }}\nsub go {{ my ($self) = @_; my $x = $self->{{k}};\n}}\n"
            ));
        }
        let fa = build_fa_from_source(&src);
        let _pass = fa.query_pass(None);
        let before = materialize_reads();
        for i in 0..classes {
            let at = crate::model::witnesses::ReadPoint::position(Point { row: 5 * i + 4, column: 0 });
            assert_eq!(fa.inferred_type_via_bag_ctx("$x", at, None), Some(InferredType::Open(Box::new(InferredType::ClassName("My::Conn".into())))), "class P{i}");
        }
        materialize_reads() - before
    };
    let (short, long) = (cost(40), cost(80));
    assert!(long < short * 3, "40 classes read {short} witnesses, 80 read {long}: superlinear");
}

/// A slot read answers alike with and without a scope open. A bucket whose
/// own objects read the slot (`$o->{next}{next} = ...`) is where a chase on
/// the reader's path, cut by its cycle guard, would drop a write the shared
/// index keeps.
#[test]
fn a_slot_read_answers_alike_with_and_without_a_scope() {
    let fa = build_fa_from_source(
        "package Node;\nsub new { bless {}, shift }\nsub make { Node->new }\nsub link {\n    my ($self, $other) = @_;\n    my $o = make();\n    $o->{next} = Node->new;\n    $o->{next}{next} = Other->new;\n    $self->{next}{next} = $other;\n}\nsub go {\n    my ($self) = @_;\n    my $x = $self->{next};\n    my $y = $x->{next};\n}\n1;\n",
    );
    let mut bare = Vec::new();
    for (v, row) in [("$x", 13), ("$y", 14)] {
        bare.push(fa.inferred_type_via_bag_ctx(v, crate::model::witnesses::ReadPoint::position(Point { row, column: 0 }), None));
    }
    let scoped: Vec<_> = {
        let _pass = fa.query_pass(None);
        [("$x", 13), ("$y", 14)].iter().map(|(v, row)| fa.inferred_type_via_bag_ctx(v, crate::model::witnesses::ReadPoint::position(Point { row: *row, column: 0 }), None)).collect()
    };
    assert_eq!(bare, scoped);
}

#[test]
fn a_write_through_another_class_object_is_not_the_readers() {
    // The filed write joins only the owner its object turns out to be: a
    // `Child` read never takes what was written into an `Other`.
    let fa = build_fa_from_source(
        "package Other;\nsub new { bless {}, shift }\npackage Child;\nsub new { bless {}, shift }\nsub fill {\n    my ($self) = @_;\n    my $o = make_other();\n    $o->{conn} = My::Conn->new;\n}\nsub go {\n    my ($self) = @_;\n    my $x = $self->{conn};\n}\nsub make_other { Other->new }\n1;\n",
    );
    let t = fa.inferred_type_via_bag_ctx("$x", crate::model::witnesses::ReadPoint::position(Point { row: 12, column: 0 }), None);
    assert_ne!(t, Some(InferredType::ClassName("My::Conn".into())));
}

#[test]
fn ref_of_the_invocant_names_its_class() {
    // `ref $proto || $proto` and `ref $_[0] ? ref shift : shift` are the
    // invocant's class, so the constructor built on them is typed.
    let fa = build_fa_from_source(
        "package Node;\nsub new {\n    my $class = ref $_[0] || $_[0];\n    bless { children => [] }, $class;\n}\npackage Doc;\nour @ISA = ('Node');\nsub new {\n    my $class = ref $_[0] ? ref shift : shift;\n    my $self = $class->SUPER::new;\n    $self->{ro} = 1;\n    return $self;\n}\nsub go {\n    my ($self) = @_;\n    my $x = $self->{ro};\n}\n1;\n",
    );
    assert_eq!(fa.inferred_type_via_bag_ctx("$class", crate::model::witnesses::ReadPoint::position(Point { row: 3, column: 0 }), None), Some(InferredType::ClassName("Node".into())));
    assert_eq!(
        fa.inferred_type_via_bag_ctx("$class", crate::model::witnesses::ReadPoint::position(Point { row: 9, column: 0 }), None).map(InferredType::into_invocant).as_ref().and_then(InferredType::class_name),
        Some("Doc"),
    );
    assert_eq!(fa.inferred_type_via_bag_ctx("$self", crate::model::witnesses::ReadPoint::position(Point { row: 10, column: 0 }), None), Some(InferredType::ClassName("Doc".into())));
    assert_eq!(fa.inferred_type_via_bag_ctx("$x", crate::model::witnesses::ReadPoint::position(Point { row: 16, column: 0 }), None), Some(InferredType::Open(Box::new(InferredType::Numeric))));
}

/// A `shift` in one arm of a construct that runs one arm is not seen from
/// its other arm; past the construct it may have run, so the window is
/// unknown there.
#[test]
fn a_shift_in_one_arm_is_not_seen_from_the_other() {
    let fa = build_fa_from_source(
        "package Doc;\nsub new {\n    my $x = ref $_[0] ? do { shift; undef } : shift; bless {}, $x;\n    my $y = shift;\n    return $x;\n}\n1;\n",
    );
    let names = |var: &str| -> Vec<String> {
        fa.inferred_type_via_bag_ctx(var, crate::model::witnesses::ReadPoint::position(Point { row: 4, column: 0 }), None)
            .map(|t| t.into_invocant().receiver_arms().iter().filter_map(|a| a.class_name().map(str::to_string)).collect())
            .unwrap_or_default()
    };
    assert_eq!(names("$x"), vec!["Doc".to_string()]);
    assert!(names("$y").is_empty(), "{:?}", names("$y"));
}

/// A call handed a variable declared in its own arguments writes that
/// variable, though its name is bound only past the statement.
#[test]
fn a_call_writes_the_variable_declared_in_its_arguments() {
    let fa = build_fa_from_source("sub f {\n    my $file = shift;\n    open(my $fh, '<', $file) or die;\n    return $fh;\n}\n1;\n");
    let t = fa.inferred_type_via_bag_ctx("$fh", crate::model::witnesses::ReadPoint::position(Point { row: 3, column: 11 }), None);
    assert_ne!(t, Some(InferredType::Undef));
}

/// A sub handed a reference may write through it however it was written:
/// `$$r = ...` on a shifted parameter names no argument of its own.
#[test]
fn a_sub_handed_a_reference_may_write_through_it() {
    let fa = build_fa_from_source(
        "sub fill {\n    my $r = shift;\n    $$r = {};\n    return;\n}\n\
         sub f {\n    fill(\\my $v);\n    return $v;\n}\n1;\n",
    );
    let t = fa.inferred_type_via_bag_ctx("$v", crate::model::witnesses::ReadPoint::position(Point { row: 7, column: 4 }), None);
    assert_ne!(t, Some(InferredType::Undef));
}

/// A string eval runs in the scope it is written in: it may write a lexical
/// its text names, or any lexical when the text is not all there.
#[test]
fn a_string_eval_may_write_the_lexicals_it_can_reach() {
    let fa = build_fa_from_source(
        "sub f {\n    my $a = undef;\n    my $b = undef;\n    eval '$a = 1';\n    return;\n}\n\
         sub g {\n    my ($code) = @_;\n    my $c = undef;\n    eval $code;\n    return;\n}\n\
         sub h {\n    my $d = undef;\n    eval { 1 };\n    return;\n}\n1;\n",
    );
    let at = |var: &str, row| fa.inferred_type_via_bag_ctx(var, crate::model::witnesses::ReadPoint::position(Point { row, column: 4 }), None);
    assert_ne!(at("$a", 4), Some(InferredType::Undef));
    assert_eq!(at("$b", 4), Some(InferredType::Undef));
    assert_ne!(at("$c", 10), Some(InferredType::Undef));
    assert_eq!(at("$d", 15), Some(InferredType::Undef));
}

/// The names a string eval reaches are read off its text's own tree: a
/// name's sigil is its container's, a word that only looks like `eval` runs
/// nothing, an escaped quote hides nothing, and text that runs text of its
/// own reaches everything.
#[test]
fn a_string_evals_names_come_from_its_tree() {
    use crate::model::witnesses::ReadPoint;
    // Whether `$v`, undef before the eval, is still undef for certain after.
    let untouched = |eval: &str| {
        let fa = build_fa_from_source(&format!("sub f {{\n    my $v = undef;\n    {eval};\n    return;\n}}\n1;\n"));
        fa.inferred_type_via_bag_ctx("$v", ReadPoint::position(Point { row: 3, column: 4 }), None) == Some(InferredType::Undef)
    };
    for writes in [
        r#"eval '$v = 1'"#,
        r#"eval '${ v } = 1'"#,
        r#"eval "\$v = \"a\\n\"""#,
        r#"eval 'print "$v"'"#,
        r#"eval 's/x/$v = 1/e'"#,
        r#"eval 's/x/f(\'$v\')/ee'"#,
        r#"eval '/(?{ $n++ })/'"#,
        r#"eval 'eval $code'"#,
        r#"eval 'evalbytes $code'"#,
        r#"eval '$x = ; foo( {'"#,
        r#"eval "f($code)""#,
        r#"evalbytes '$v = 1'"#,
        r#"evalbytes $code"#,
        // Text the names are not read from.
        r#"eval 'CORE::eval($code)'"#,
        r#"eval 'CORE::evalbytes $code'"#,
        r#"eval 'evalbytes'"#,
        r#"CORE::eval($code)"#,
        r#"evalbytes"#,
        r#"s/x/f()/ee"#,
        r#"/(?{ $v = 1 })/"#,
        r#"eval "format X =\n@<\n\\\$v = 1\n.\nwrite""#,
        r#"eval 'use re "eval"; /$p/'"#,
        r#"use re 'eval'; /$p/"#,
        r#"use re 'eval'; eval '/$p/'"#,
        // Builtins that write what they are handed.
        r#"tie $v, 'T'"#,
        r#"vec($v, 3, 1) = 1"#,
        r#"substr($v, 0, 0) = 'x'"#,
        r#"substr($v, 0, 0) =~ s/x/y/"#,
        r#"substr($v, 0, 0, 'x')"#,
        r#"CORE::chomp($v)"#,
    ] {
        assert!(!untouched(writes), "{writes}");
    }
    for spares in [
        r#"eval '$w = 1'"#,
        r#"eval '$v[0] = 1; $v{k} = 1; $#v'"#,
        r#"eval '$evaluate = 1'"#,
        r#"eval '# $v'"#,
        r#"eval 'eval { $w = 1 }'"#,
        r#"eval '$w = \'a\''"#,
        r#"eval "\$w = \"a\"""#,
        r#"eval '$main::v = 1'"#,
        // The pragma ends with its block, and a sub may be called anything.
        r#"{ use re 'eval'; } /$p/"#,
        r#"use re 'eval'; no re 'eval'; /$p/"#,
        r#"use re '/x'; /$p/"#,
        r#"sub evalbytes { 1 }"#,
        r#"eval ''"#,
        r#"evalbytes '$w = 1'"#,
        // Text ending in a name the grammar reads to a line end.
        r#"eval '\${^LAST_FH}'"#,
        // The file's own subs, which the sigil calls past the builtin.
        r#"&eval"#,
        r#"&eval($code)"#,
        r#"&evalbytes($code)"#,
        r#"s/x/f()/e"#,
        r#"/$p/"#,
        r#"eval '/$p/'"#,
        r#"vec($v, 3, 1)"#,
        r#"substr($v, 0, 1)"#,
    ] {
        assert!(untouched(spares), "{spares}");
    }
}

/// `&log($z)` calls the file's own `log`, so it says nothing the builtin's
/// row says of its argument; `log($z)` does.
#[test]
fn a_sigil_call_is_never_the_builtin_of_its_name() {
    use crate::model::witnesses::ReadPoint;
    let after = |call: &str| {
        let fa = build_fa_from_source(&format!("sub log {{ 1 }}\nsub f {{\n    my ($z) = @_;\n    {call};\n    return $z;\n}}\n1;\n"));
        fa.inferred_type_via_bag_ctx("$z", ReadPoint::position(Point { row: 4, column: 11 }), None).as_ref().map(crate::model::file_analysis::format_type_shape)
    };
    assert_eq!(after("log($z)").as_deref(), Some("Numeric|…"), "the builtin takes a number");
    assert_eq!(after("&log($z)").as_deref(), Some("unknown"), "the sub may be handed anything");
}

/// `ref` of a union spells each arm's class, so a constructor called on
/// it, or a bless into it, builds one of each; an arm that is no object
/// spells no class, and an open value's classes stay open.
#[test]
fn ref_of_a_union_names_each_arms_class() {
    let fa = build_fa_from_source(
        "package Base;\nsub new { my ($class) = @_; return bless {}, $class }\n\
         package A;\nour @ISA = ('Base');\npackage B;\nour @ISA = ('Base');\npackage main;\nuse Scalar::Util qw(blessed);\n\
         sub pick { my ($c) = @_; return $c ? A->new : B->new }\n\
         sub mixed { my ($c) = @_; return $c ? A->new : {} }\n\
         sub opened { my ($c, $u) = @_; return $c ? A->new : $u }\n\
         my $u = pick(1);\nmy $twin = ref($u)->new;\nmy $blessed = bless {}, ref $u;\nmy $named = blessed($u)->new;\n\
         my $m = mixed(1);\nmy $mt = ref($m)->new;\n\
         my $o = opened(1, $ARGV[0]);\nmy $ot = ref($o)->new;\n1;\n",
    );
    let at = |var: &str| fa.inferred_type_via_bag_ctx(var, crate::model::witnesses::ReadPoint::position(Point { row: 19, column: 0 }), None);
    let classes = |var: &str| -> Vec<String> {
        at(var).map(|t| t.receiver_arms().iter().filter_map(|a| a.class_name().map(str::to_string)).collect()).unwrap_or_default()
    };
    let both = vec!["A".to_string(), "B".to_string()];
    assert_eq!(classes("$twin"), both, "{:?}", at("$twin"));
    assert_eq!(classes("$blessed"), both, "{:?}", at("$blessed"));
    assert_eq!(classes("$named"), both, "{:?}", at("$named"));
    // The `{}` arm says no class of its own; it takes none from the other.
    assert_eq!(classes("$mt"), vec!["A".to_string()], "{:?}", at("$mt"));
    assert!(at("$mt").is_some_and(|t| t.is_open()), "{:?}", at("$mt"));
    assert_eq!(classes("$ot"), vec!["A".to_string()], "{:?}", at("$ot"));
    assert!(at("$ot").is_some_and(|t| t.is_open()), "{:?}", at("$ot"));
}

#[test]
fn ref_of_an_unblessed_value_stays_a_string() {
    let fa = build_fa_from_source("my $h = {};\nmy $t = ref $h;\nmy $u = ref($h) || 'HASH';\n1;\n");
    assert!(fa.inferred_type_via_bag_ctx("$t", crate::model::witnesses::ReadPoint::position(Point { row: 3, column: 0 }), None).is_some_and(|t| t.is_string()));
    assert!(fa.inferred_type_via_bag_ctx("$u", crate::model::witnesses::ReadPoint::position(Point { row: 3, column: 0 }), None).is_some_and(|t| t.is_string()));
}

#[test]
fn a_bless_into_a_string_that_names_no_class_builds_no_string() {
    // `ref $obj` of a plain parameter spells a class no one has named yet:
    // the blessed value is an object of a class nothing names (`unknown`),
    // never the string. A string that does
    // name one (`ref` of a value held here, or of the argument a call
    // passes) still builds that class.
    let fa = build_fa_from_source(
        "package Cart;\nsub new { bless { items => [] }, shift }\npackage main;\n\
         sub copy_of { my ($obj) = @_; return bless { %$obj }, ref $obj }\n\
         sub kind_of { my ($obj, $kind) = @_; return bless {}, $kind }\n\
         sub twin { my $c = Cart->new; return bless {}, ref $c }\n\
         my $c2 = copy_of(Cart->new);\nmy $c3 = copy_of();\n1;\n",
    );
    let at = |var: &str| fa.inferred_type_via_bag_ctx(var, crate::model::witnesses::ReadPoint::position(Point { row: 8, column: 0 }), None);
    assert_eq!(fa.sub_return_type_at_arity("copy_of", None), Some(InferredType::Unknown));
    assert_eq!(fa.sub_return_type_at_arity("kind_of", None), Some(InferredType::Unknown));
    assert_eq!(fa.sub_return_type_at_arity("twin", None), Some(InferredType::ClassName("Cart".into())));
    assert_eq!(at("$c2"), Some(InferredType::ClassName("Cart".into())), "the call's argument names the class");
    assert_eq!(at("$c3"), Some(InferredType::Unknown), "a call that passes nothing names no class");
}

#[test]
fn loader_config_types_register_conf_cross_file() {
    // #25, framework-mediated: `plugin 'GenericCoApp', {...}` in the app
    // types `$conf` inside the plugin's register — callers enumerable
    // by construction (the PluginLoad facts name this module).
    use std::sync::Arc;
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let app_src = "use Mojolicious::Lite;\nplugin 'GenericCoApp', { minion => 1, redis => 'r' };\napp->start;\n";
    {
        let mut parser = crate::build::builder::create_parser();
        let tree = parser.parse(app_src, None).unwrap();
        let fa = crate::build::builder::build(&tree, app_src.as_bytes());
        assert!(
            fa.plugin.loads.iter().any(|f| f.name == "GenericCoApp" && f.config_span.is_some()),
            "the lite plugin arm should record the loader fact: {:?}",
            fa.plugin.loads,
        );
        idx.register_workspace_module(
            std::path::PathBuf::from("/fake/conf/app.pl.pm-shim"),
            Arc::new(fa),
        );
    }
    // packageless shim doesn't register; use insert_cache instead
    let app_src2 = "package MyApp::Boot;\nuse Mojolicious::Lite;\nplugin 'GenericCoApp', { minion => 1, redis => 'r' };\n1;\n";
    {
        let mut parser = crate::build::builder::create_parser();
        let tree = parser.parse(app_src2, None).unwrap();
        let fa = crate::build::builder::build(&tree, app_src2.as_bytes());
        idx.insert_cache(
            "MyApp::Boot",
            Some(Arc::new(crate::model::file_analysis::CachedModule::new(
                crate::util::canonical_path::CanonicalPath::fixture(std::path::PathBuf::from("/fake/conf/Boot.pm")),
                Arc::new(fa),
            ))),
        );
    }

    let plugin_src = "package Mojolicious::Plugin::GenericCoApp;\nuse Mojo::Base 'Mojolicious::Plugin';\n\nsub register {\n    my ($self, $app, $conf) = @_;\n}\n1;\n";
    let mut parser = crate::build::builder::create_parser();
    let tree = parser.parse(plugin_src, None).unwrap();
    let mut fa = crate::build::builder::build(&tree, plugin_src.as_bytes());
    assert!(
        !fa.loader_config_params.is_empty(),
        "the param_types from_loader_config rule should mint a marker",
    );
    fa.enrich_imported_types_with_keys(Some(&idx));

    let t = fa.inferred_type_via_bag("$conf", Point { row: 5, column: 0 });
    match t {
        Some(InferredType::HashWithKeys { keys, .. }) => {
            let mut names: Vec<&str> = keys.iter().map(|(k, _)| k.as_str()).collect();
            names.sort();
            assert_eq!(names, vec!["minion", "redis"]);
        }
        other => panic!("expected the gathered config shape, got {other:?}"),
    }
}


// ---- Member{owner, name, Holds}: one subject, source-agnostic across flavors ----
//
// Every Perl field flavor (Moo `has`, classic `$self->{k}` hash slot, Corinna
// `field`) and every access form (accessor call, hash-slot deref, field var)
// projects onto the SAME language-generic `Member{owner, name, Holds}` bag primitive a
// C struct member uses — resolved via `field_subject_of_ref`, which dispatches
// on the access SHAPE, never the field flavor (rule #10). These lock the
// convergence the refs-splat relies on.

use crate::model::witnesses::WitnessAttachment;

fn field_subject_named(fa: &FileAnalysis, name: &str, kind_is_hash: Option<bool>) -> Vec<WitnessAttachment> {
    fa.refs
        .iter()
        .filter(|r| match kind_is_hash {
            Some(true) => matches!(r.kind, RefKind::HashKeyAccess { .. }),
            Some(false) => matches!(r.kind, RefKind::MethodCall { .. }),
            None => true,
        })
        .filter_map(|r| fa.field_subject_of_ref(r, None))
        .filter(|att| matches!(att, WitnessAttachment::Member { name: n, aspect: crate::model::witnesses::MemberAspect::Holds, .. } if n == name))
        .collect()
}

#[test]
fn field_subject_moo_accessor_and_hashslot_are_one_subject() {
    // A Moo attr accessed as BOTH `$self->status` (accessor) and
    // `$self->{status}` (internal slot) is one subject.
    let src = "\
package Widget;
use Moo;
has 'status' => (is => 'rw');
sub open_it { my $self = shift; $self->{status} = 'open'; return $self->status; }
sub check   { my $self = shift; return $self->status eq 'ready'; }
1;
";
    let fa = build_fa_from_source(src);
    let want = WitnessAttachment::holds_of("Widget", crate::model::file_analysis::MemberSpaces::PER_FAMILY.values, "status");

    let acc = field_subject_named(&fa, "status", Some(false));
    let hash = field_subject_named(&fa, "status", Some(true));
    assert!(!acc.is_empty(), "expected accessor-call refs for status");
    assert!(!hash.is_empty(), "expected hash-slot refs for status");
    for s in acc.iter().chain(hash.iter()) {
        assert_eq!(*s, want, "every status access folds onto the one Field subject");
    }
}

#[test]
fn field_subject_classic_hashkey_converges() {
    // No framework: `$self->{count}` across methods is still one Field subject
    // (owner = the access class, no accessor to climb through).
    let src = "\
package Counter;
sub new  { my $class = shift; return bless { count => 0 }, $class; }
sub incr { my $self = shift; $self->{count}++; return $self; }
sub value { my $self = shift; return $self->{count}; }
1;
";
    let fa = build_fa_from_source(src);
    let want = WitnessAttachment::holds_of("Counter", crate::model::file_analysis::MemberSpaces::PER_FAMILY.values, "count");
    let subs = field_subject_named(&fa, "count", Some(true));
    assert!(subs.len() >= 2, "expected >=2 count hash accesses, got {}", subs.len());
    for s in &subs {
        assert_eq!(*s, want);
    }
}

#[test]
fn field_subject_corinna_field_converges() {
    let src = "\
use v5.38;
use experimental 'class';
class Point {
    field $x :param :reader = 0;
    method shift_x { $x = $x + 1; return $x; }
    method describe { return \"x=$x\"; }
}
";
    let fa = build_fa_from_source(src);
    let want = WitnessAttachment::holds_of("Point", crate::model::file_analysis::MemberSpaces::PER_FAMILY.values, "x");
    let subs = field_subject_named(&fa, "x", None);
    assert!(!subs.is_empty(), "expected Corinna field-var uses to route to a subject");
    for s in &subs {
        assert_eq!(*s, want, "Corinna field uses fold onto one per-class subject");
    }
}

#[test]
fn field_subject_cross_class_converges_on_parent_owner() {
    // A Moo attr declared on a parent, used in a child (both spellings), folds
    // onto the PARENT's subject — the same ancestor walk the C roles used.
    let src = "\
package Animal;
use Moo;
has 'name' => (is => 'rw');
sub greet { my $self = shift; return $self->name; }
package Dog;
use Moo;
extends 'Animal';
sub bark { my $self = shift; return $self->name; }
sub tag  { my $self = shift; return $self->{name}; }
1;
";
    let fa = build_fa_from_source(src);
    let want = WitnessAttachment::holds_of("Animal", crate::model::file_analysis::MemberSpaces::PER_FAMILY.values, "name");
    let subs = field_subject_named(&fa, "name", None);
    assert!(subs.len() >= 3, "expected parent+child accesses, got {}", subs.len());
    for s in &subs {
        assert_eq!(*s, want, "inherited field converges on the declaring parent subject");
    }
}

/// A cross-file return-type cycle must terminate fast: `A::foo` returns a
/// chained call whose type flows through `B`, and `B::bar` returns a
/// chained call whose type flows back through `A`. Before the occurs
/// check on the `expr_type_at_span` ⇄ `method_call_return_type_via_bag`
/// pair this spun for minutes (the registry guards each single query, but
/// the receiver chase mints a fresh query per FA hop, so the cross-file
/// cycle re-entered unbounded). The guard makes a node already on the
/// active resolution stack answer None instead of recursing.
#[test]
fn test_cross_file_return_type_cycle_terminates() {
    use crate::index::module_index::ModuleIndex;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    // `foo`'s return is the chained call `$b->bar->foo` (receiver is
    // itself a method call → exercises the FA-level mutual recursion, not
    // just the registry's internal guard). `bar` symmetrically returns
    // `$a->foo->bar`, closing the cross-file cycle.
    let a = build_fa_from_source(
        r#"
        package A;
        sub new { return bless {}, shift }
        sub foo {
            my $self = shift;
            my $b = B->new;
            return $b->bar->foo;
        }
        1;
        "#,
    );
    let b = build_fa_from_source(
        r#"
        package B;
        sub new { return bless {}, shift }
        sub bar {
            my $self = shift;
            my $a = A->new;
            return $a->foo->bar;
        }
        1;
        "#,
    );

    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(std::path::PathBuf::from("/tmp/B.pm"), Arc::new(b));

    // The outer `->foo` MethodCall in A whose receiver is the chain
    // `$b->bar` — resolving its return type walks straight into the cycle.
    let (foo_call_idx, _) = a
        .refs
        .iter()
        .enumerate()
        .find(|(_, r)| {
            r.target_name == "foo" && matches!(r.kind, RefKind::MethodCall { .. })
        })
        .expect("chained `$b->bar->foo` emits a MethodCall ref for `foo`");

    let start = Instant::now();
    let ty = a.method_call_return_type_via_bag(foo_call_idx, Some(&idx));
    let elapsed = start.elapsed();

    assert!(
        elapsed < Duration::from_secs(5),
        "cross-file return-type cycle should short-circuit, took {elapsed:?}",
    );
    // Sane answer: either unresolved (cycle broken → None) or a concrete
    // class — never a hang, never a panic.
    assert!(
        ty.is_none() || ty.as_ref().and_then(|t| t.class_name_lenient()).is_some(),
        "expected None or a class type from the cycle, got {ty:?}",
    );
}

/// `P->new->step->step->…` with `n` steps; `step` returns its invocant.
/// Typing the outermost call chases each receiver in turn, call ⇄ receiver
/// expression, so the resolve stack reaches `2n` deep.
fn fluent_chain_return_on_small_stack(n: usize) -> Option<InferredType> {
    let mut src = String::from(
        "package P;\nsub new { my $c = shift; return bless {}, $c }\n\
         sub step { my $s = shift; return $s }\npackage main;\nmy $r = P->new",
    );
    for _ in 0..n {
        src.push_str("->step");
    }
    src.push_str(";\n");
    // Built on a roomy stack: the builder's own walk of a chain this deep is
    // not what these tests pin (it overflows 2 MiB in a debug build at 300).
    let fa = std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(move || build_fa_from_source(&src))
        .expect("spawn")
        .join()
        .expect("build");
    std::thread::Builder::new()
        // About 50 debug-build hops of raw recursion: far less than either
        // chain below needs, so what this pins is that the resolvers grow
        // their own stack.
        .stack_size(256 * 1024)
        .spawn(move || {
            let outermost = fa
                .refs
                .iter()
                .enumerate()
                .filter(|(_, r)| r.target_name == "step")
                .max_by_key(|(_, r)| (r.span.end.row, r.span.end.column))
                .map(|(i, _)| i)
                .expect("the chain emits `step` call refs");
            // Inside one pass, as every production reader asks: the chain is
            // linear there, and quadratic with nothing remembered.
            let _pass = fa.query_pass(None);
            fa.method_call_return_type_via_bag(outermost, None)
        })
        .expect("spawn")
        .join()
        .expect("the chase must not overflow the stack")
}

/// A chain within `RESOLVE_DEPTH_CAP` resolves on a stack it would overflow
/// without growing. Base-verify by calling the `_uncached` resolvers directly
/// from their guarded entries: this aborts.
#[test]
fn a_fluent_chain_deeper_than_the_stack_resolves() {
    assert_eq!(
        fluent_chain_return_on_small_stack(120),
        Some(InferredType::ClassName("P".into())),
    );
}

/// Past the cap the receiver chase stops; the call still answers from its own
/// build-time edge, and the process does not abort.
#[test]
fn a_fluent_chain_past_the_resolve_cap_does_not_abort() {
    assert_eq!(
        fluent_chain_return_on_small_stack(300),
        Some(InferredType::ClassName("P".into())),
    );
}

/// The fused-binding contract: a ref's resolution outcome is ONE value
/// (`Ref::binding`), so re-stamping an owner structurally drops any stale
/// linked symbol — the components can never drift apart, and the linker
/// only attaches a symbol through a resolved owner.
#[test]
fn binding_owner_restamp_drops_stale_symbol_link() {
    let mut r = Ref {
        kind: RefKind::HashKeyAccess { var_text: "$cfg".to_string(), dies_on_undef: false, literal: false },
        span: Span { start: Point { row: 0, column: 0 }, end: Point { row: 0, column: 4 } },
        scope: ScopeId(0),
        target_name: "host".to_string(),
        access: AccessKind::Read,
        binding: None,
        folded_from: None,
        arg_count: None,
        evaluated_before: None,
    };
    // Linking without a resolved owner is a no-op — nothing to attach to.
    r.link_owned_symbol(SymbolId(7));
    assert_eq!(r.resolved_symbol(), None);
    assert_eq!(r.hash_key_owner(), None);

    r.bind_hash_key_owner(HashKeyOwner::Class("Config".to_string()));
    r.link_owned_symbol(SymbolId(7));
    assert_eq!(r.resolved_symbol(), Some(SymbolId(7)));

    // Re-owning (the enrichment re-stamp) invalidates the old link.
    r.bind_hash_key_owner(HashKeyOwner::Sub { package: Some("P".into()), name: "get".into() });
    assert_eq!(r.resolved_symbol(), None, "stale HashKeyDef link must not survive a re-own");
    assert!(matches!(r.hash_key_owner(), Some(HashKeyOwner::Sub { .. })));

    // Kind-mismatched projections stay honest: no method target, no package pin.
    assert_eq!(r.method_target(), None);
    assert_eq!(r.resolved_package(), None);
}

// ---- MEASUREMENT PROBE (not a net) ----
// What a whole-analysis copy costs, and how big the enrichment delta really
// is. `--ignored --nocapture` so it never runs in the normal bar.

#[test]
#[ignore]
fn probe_copy_cost_and_delta_size() {
    use std::time::Instant;
    let root = std::path::Path::new("gold-corpus/local/lib/perl5");
    fn walk(d: &std::path::Path, out: &mut Vec<std::path::PathBuf>, cap: usize) {
        if out.len() >= cap {
            return;
        }
        let Ok(rd) = std::fs::read_dir(d) else { return };
        for e in rd.flatten() {
            if out.len() >= cap {
                return;
            }
            let p = e.path();
            if p.is_dir() {
                walk(&p, out, cap);
            } else if p.extension().map(|x| x == "pm").unwrap_or(false)
                && std::fs::metadata(&p)
                    .map(|m| m.len() > 4000 && m.len() < 400_000)
                    .unwrap_or(false)
            {
                out.push(p);
            }
        }
    }
    let mut files = Vec::new();
    walk(root, &mut files, 150);
    if files.is_empty() {
        eprintln!("SKIP: no substrate at gold-corpus/local");
        return;
    }
    let mut parser = crate::build::builder::create_parser();
    let mut analyses: Vec<FileAnalysis> = Vec::new();
    for f in &files {
        let Ok(src) = std::fs::read_to_string(f) else { continue };
        let Some(tree) = parser.parse(&src, None) else { continue };
        analyses.push(crate::build::builder::build(&tree, src.as_bytes()));
    }
    eprintln!("== {} analyses ==", analyses.len());

    let t = Instant::now();
    let mut encoded = 0usize;
    for a in &analyses {
        let bin = bincode::serialize(a).unwrap();
        encoded += bin.len();
        let mut c: FileAnalysis = bincode::deserialize(&bin).unwrap();
        c.after_deserialize();
        std::hint::black_box(&c);
    }
    let serde_ms = t.elapsed().as_secs_f64() * 1000.0;

    let t = Instant::now();
    for a in &analyses {
        let c = a.clone();
        std::hint::black_box(&c);
    }
    let clone_ms = t.elapsed().as_secs_f64() * 1000.0;

    eprintln!(
        "COPY  serde {:8.1} ms   clone {:8.1} ms   speedup {:5.1}x   (encoded {:.1} MB)",
        serde_ms,
        clone_ms,
        serde_ms / clone_ms.max(0.001),
        encoded as f64 / 1e6
    );

    // A REAL index, so enrichment actually resolves imports — with `None`
    // the pass short-circuits and the delta measures nothing.
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    for (f, a) in files.iter().zip(analyses.iter()) {
        idx.register_workspace_module(f.clone(), std::sync::Arc::new(a.clone()));
    }
    let (mut base_total, mut delta_total) = (0usize, 0usize);
    let (mut ds, mut dr, mut dw) = (0i64, 0i64, 0i64);
    let mut enriched_any = 0usize;
    for a in &analyses {
        let before = a.heap_estimate().total();
        let mut c = a.clone();
        let (s0, r0, w0) = (c.symbols().len(), c.refs().len(), c.witnesses.len());
        c.enrich_imported_types_with_keys(Some(&idx));
        base_total += before;
        delta_total += c.heap_estimate().total().saturating_sub(before);
        let (dsi, dri, dwi) = (
            c.symbols().len() as i64 - s0 as i64,
            c.refs().len() as i64 - r0 as i64,
            c.witnesses.len() as i64 - w0 as i64,
        );
        if dsi != 0 || dri != 0 || dwi != 0 {
            enriched_any += 1;
        }
        ds += dsi;
        dr += dri;
        dw += dwi;
    }
    eprintln!("DELTA {enriched_any}/{} files changed at all", analyses.len());

    // The split that decides whether removing the COPY is still worth
    // anything: if enrichment itself dominates once the copy is a clone,
    // an overlay buys the smaller half.
    let t = Instant::now();
    let copies: Vec<FileAnalysis> = analyses.iter().map(|a| a.clone()).collect();
    let copy_ms = t.elapsed().as_secs_f64() * 1000.0;
    let t = Instant::now();
    for mut c in copies {
        c.enrich_imported_types_with_keys(Some(&idx));
        std::hint::black_box(&c);
    }
    let enrich_ms = t.elapsed().as_secs_f64() * 1000.0;
    eprintln!(
        "BUILD copy {:7.1} ms ({:4.1}%)   enrich {:7.1} ms ({:4.1}%)   total {:7.1} ms",
        copy_ms,
        100.0 * copy_ms / (copy_ms + enrich_ms),
        enrich_ms,
        100.0 * enrich_ms / (copy_ms + enrich_ms),
        copy_ms + enrich_ms
    );

    // Inside enrich: with NO index the import walk short-circuits, so the
    // difference is the cross-file provider chase — the part an overlay
    // cannot touch.
    let t = Instant::now();
    for a in &analyses {
        let mut c = a.clone();
        c.enrich_imported_types_with_keys(None);
        std::hint::black_box(&c);
    }
    let noidx_ms = t.elapsed().as_secs_f64() * 1000.0;
    eprintln!(
        "ENRICH  local-only {:7.1} ms   with-index {:7.1} ms   cross-file chase {:7.1} ms ({:4.1}% of build)",
        noidx_ms,
        enrich_ms,
        enrich_ms - noidx_ms,
        100.0 * (enrich_ms - noidx_ms) / (copy_ms + enrich_ms)
    );
    eprintln!(
        "DELTA base {:.2} MB   delta {:.2} MB   = {:.3}% of base",
        base_total as f64 / 1e6,
        delta_total as f64 / 1e6,
        100.0 * delta_total as f64 / base_total.max(1) as f64
    );
    eprintln!("DELTA counts: symbols {ds:+}  refs {dr:+}  witnesses {dw:+}");
}

/// An in-scope lexical is a TIER above every cross-file completion tier —
/// not a scope-size magnitude. The old `min(scope_size, 255)` spelling
/// saturated to 255 for any multi-line scope, parking real lexicals below
/// imports/auto-import/builtins; invisible while completion was uncapped,
/// candidate loss (the sweep's 526-row sigil block) once rank-then-cut
/// landed. Sub-scoped lexicals are PRIORITY_LOCAL, file-scoped ones
/// PRIORITY_FILE_WIDE, and both outrank the explicit-import tier.
#[test]
fn lexical_completion_priority_is_the_local_tier() {
    let fa = build_fa_from_source(
        "our $wide = 1;\nsub f {\n    my $inner = 2;\n    my $x = $inner;\n}\n",
    );
    let cands = fa.complete_variables(Point::new(3, 12), '$');
    let pri = |label: &str| {
        cands
            .iter()
            .find(|c| c.label == label)
            .unwrap_or_else(|| panic!("{label} offered"))
            .sort_priority
    };
    assert_eq!(pri("$inner"), PRIORITY_LOCAL, "sub-scoped lexical is the local tier");
    assert_eq!(pri("$wide"), PRIORITY_FILE_WIDE, "file-scoped our-var is the file tier");
    for c in &cands {
        assert!(
            c.sort_priority < PRIORITY_EXPLICIT_IMPORT,
            "{} at {} would lose to the import tiers under the cap",
            c.label,
            c.sort_priority
        );
    }
}

/// The tier ladder's implicit invariant: the one-step demotions
/// (`priority.saturating_add(1)` on the `$#arr` cross-sigil form,
/// `PRIORITY_LOCAL + 1` in `rank_candidates_by_expected_type`) assume a
/// nudged value cannot cross into the next tier. That holds only while
/// adjacent named tiers sit at least two apart — today FILE_WIDE(10) →
/// EXPLICIT_IMPORT(12) is exactly the minimum. Pin the headroom so a
/// future tier inserted one above an existing one fails HERE instead of
/// silently reordering nudged candidates into the wrong tier.
#[test]
fn completion_tier_ladder_keeps_one_step_headroom() {
    use crate::model::file_analysis::{
        PRIORITY_AUTO_ADD_QW, PRIORITY_BARE_IMPORT, PRIORITY_BUILTIN, PRIORITY_CLOSURE,
        PRIORITY_DYNAMIC, PRIORITY_EXPLICIT_IMPORT, PRIORITY_FILE_WIDE, PRIORITY_LESS_RELEVANT,
        PRIORITY_LOCAL, PRIORITY_UNIMPORTED,
    };
    let ladder = [
        PRIORITY_LOCAL,
        PRIORITY_FILE_WIDE,
        PRIORITY_EXPLICIT_IMPORT,
        PRIORITY_BARE_IMPORT,
        PRIORITY_LESS_RELEVANT,
        PRIORITY_BUILTIN,
        PRIORITY_AUTO_ADD_QW,
        PRIORITY_UNIMPORTED,
        PRIORITY_DYNAMIC,
        PRIORITY_CLOSURE,
    ];
    for w in ladder.windows(2) {
        assert!(
            w[1] >= w[0] + 2,
            "adjacent tiers {} and {} leave no headroom for the one-step demotions",
            w[0],
            w[1]
        );
    }
}

/// The isa walkers terminate in BOUNDED time, not merely cycle-free —
/// `walk_ancestry`'s budget (200 visited classes, set well above any real
/// MRO) cuts off a pathological chain instead of walking it to the end.
/// Pinned because the build-time face (`Builder::package_isa_local`) now
/// delegates here after retiring the one isa walk that had no bound at
/// all (a seen-set alone guarantees "no cycle", which is weaker than
/// "terminates in bounded time" on a deep or wide legitimate graph).
#[test]
fn isa_walk_budget_bounds_a_pathological_chain() {
    use std::collections::HashMap;
    let mut parents: HashMap<String, Vec<String>> = HashMap::new();
    for i in 0..300 {
        parents.insert(format!("C{i}"), vec![format!("C{}", i + 1)]);
    }
    // Within budget: a normal chain resolves.
    assert!(crate::model::file_analysis::class_isa("C0", "C10", &parents, None));
    // Past budget: the walk gives up instead of visiting 300 classes.
    assert!(
        !crate::model::file_analysis::class_isa("C0", "C299", &parents, None),
        "the visit budget must cut off a chain no real MRO produces"
    );
    // Self is always isa self, budget untouched.
    assert!(crate::model::file_analysis::class_isa("C0", "C0", &parents, None));
}

/// DIVERGENT-CASE PIN, written BEFORE the walk engines collapse (the
/// fan-out half lives in `graph_tests`): the isa family's guarantee is a
/// VISIT budget (200), not a depth cap — a legitimate-if-extreme chain
/// deeper than GraphView's 21 still resolves. A collapse that silently
/// adopted the depth cap for isa questions would flip this to false with
/// nothing left to notice: after the merge both walkers are the same
/// walker, so the guarantee must be established in advance, not verified
/// after.
#[test]
fn deep_isa_chain_within_visit_budget_still_resolves() {
    use std::collections::HashMap;
    let mut parents: HashMap<String, Vec<String>> = HashMap::new();
    for i in 0..150 {
        parents.insert(format!("C{i}"), vec![format!("C{}", i + 1)]);
    }
    assert!(
        crate::model::file_analysis::class_isa("C0", "C149", &parents, None),
        "depth 149 > the graph walker's 21, visits 150 < the isa budget 200: must hold"
    );
}

/// A union receiver read under the index lives in the session's receiver
/// memo, where the readers after it in the same session find it; nothing is
/// frozen on the ref.
#[test]
fn a_union_receiver_read_under_the_index_lives_in_the_session_memo() {
    use crate::index::module_index::ModuleIndex;
    use crate::model::file_analysis::ReceiverPolicy;
    use crate::model::witnesses::ResolutionSession;

    let fa = build_fa_from_source(
        "package A;\nsub new { bless {}, shift }\nsub m { 1 }\n\
         package B;\nsub new { bless {}, shift }\nsub m { 2 }\n\
         package main;\nmy $c = 1;\nmy $x = $c ? A->new : B->new;\n$x->m;\n",
    );
    let idx = ModuleIndex::new_for_test();
    let i = fa
        .refs
        .iter()
        .position(|r| matches!(r.kind, RefKind::MethodCall { .. }) && r.target_name == "m")
        .expect("the `$x->m` MethodCall ref");

    let _session = ResolutionSession::enter_with_receivers(&idx);
    assert_eq!(
        fa.receiver_classes(&fa.refs[i], Some(&idx), ReceiverPolicy::Navigate)
            .iter()
            .collect::<Vec<_>>(),
        ["A", "B"]
    );
    let (classes, _) = ResolutionSession::receiver_answer(&idx, fa.instance.id(), i)
        .expect("the read left its answer in the memo");
    assert_eq!(classes.iter().collect::<Vec<_>>(), ["A", "B"]);
    assert!(fa.refs[i].frozen_receiver().is_none(), "nothing is frozen on the ref");

    let copy = fa.clone();
    assert!(
        ResolutionSession::receiver_answer(&idx, copy.instance.id(), i).is_none(),
        "a clone is another copy and shares nothing"
    );
}

/// PROBE: does `heap_estimate` track the truth on a GIANT file?
///
/// The FHEM investigation's RSS hypothesis: the hub LRU held 176-232 entries
/// of 46k-line analyses while claiming 134 MB — ~600 KB/entry, absurd on its
/// face if the estimate drifts low on big files, because then the cap
/// retains gigabytes while believing itself within budget (the accounting-
/// vs-reality family of the pack-bag-cache ratchet P0). Truth is measured
/// as the RSS delta across N clones, amortized.
#[test]
#[ignore]
fn probe_heap_estimate_vs_truth_on_a_giant_file() {
    fn rss_kb() -> u64 {
        let s = std::fs::read_to_string("/proc/self/status").unwrap();
        s.lines()
            .find(|l| l.starts_with("VmRSS:"))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|v| v.parse().ok())
            .unwrap()
    }
    // A synthetic FHEM-shaped giant: thousands of subs in main, dense
    // hash-key traffic, string literals — ~40k lines.
    let mut src = String::from("package main;\n");
    for i in 0..3000 {
        src.push_str(&format!(
            "sub Unit{i}_Define {{\n  my ($hash, $def) = @_;\n  \
             $hash->{{NAME}} = 'unit{i}';\n  $hash->{{STATE}} = 'defined';\n  \
             $hash->{{READINGS}}{{temperature}}{{VAL}} = {i};\n  \
             my $cfg = {{ host => 'h{i}', port => {i}, retry => 3 }};\n  \
             Log3($hash, 3, \"unit{i} defined with some longer message text\");\n  \
             return undef;\n}}\n\
             sub Unit{i}_Set {{\n  my ($hash, @args) = @_;\n  \
             my $name = $hash->{{NAME}};\n  \
             return \"unknown command\" if !@args;\n  \
             $hash->{{helper}}{{lastSet}} = join(' ', @args);\n  return undef;\n}}\n"
        ));
    }
    src.push_str("1;\n");
    let mut parser = crate::build::builder::create_parser();
    let tree = parser.parse(&src, None).unwrap();
    let fa = crate::build::builder::build(&tree, src.as_bytes());
    let est = fa.heap_estimate().total();

    const N: usize = 8;
    let before = rss_kb();
    let clones: Vec<_> = (0..N).map(|_| fa.clone()).collect();
    let after = rss_kb();
    let true_per_clone_kb = (after.saturating_sub(before)) / N as u64;
    drop(clones);
    eprintln!(
        "lines={} est={} KB true~={} KB ratio(true/est)={:.1}",
        src.lines().count(),
        est / 1024,
        true_per_clone_kb,
        true_per_clone_kb as f64 / (est as f64 / 1024.0).max(1.0),
    );
    eprintln!("{}", fa.heap_estimate());
}

#[test]
fn field_walk_admits_value_members_only() {
    // Perl holds members per family: a VALUE read admits fields alone, so
    // a name only a method carries is an honest miss for it.
    let fa = build_fa_from_source(
        "\
package W;
sub recorded { 1 }
1;
",
    );
    assert!(matches!(
        fa.resolve_method_in_ancestors("W", "recorded", None),
        Some(MethodResolution::Local { .. })
    ));
    assert!(fa.resolve_field_in_ancestors("W", "recorded", None).is_none());
}

#[test]
fn a_member_ask_crosses_families_only_in_a_shared_namespace() {
    let stored = [SymKind::Field, SymKind::Variable, SymKind::Enumerator];
    let callable = [SymKind::Sub, SymKind::Method];
    for k in stored {
        assert!(MemberKind::VALUE.admits_decl(k, None, &MemberSpaces::PER_FAMILY));
        assert!(!MemberKind::CALLABLE.admits_decl(k, None, &MemberSpaces::PER_FAMILY));
        assert!(MemberKind::CALLABLE.admits_decl(k, None, &MemberSpaces::SHARED));
    }
    for k in callable {
        assert!(MemberKind::CALLABLE.admits_decl(k, None, &MemberSpaces::PER_FAMILY));
        assert!(!MemberKind::VALUE.admits_decl(k, None, &MemberSpaces::PER_FAMILY));
        assert!(MemberKind::VALUE.admits_decl(k, None, &MemberSpaces::SHARED));
    }
    for (want, other) in [(MemberKind::VALUE, MemberKind::CALLABLE), (MemberKind::CALLABLE, MemberKind::VALUE)] {
        assert!(want.admits_ref(Some(want), &MemberSpaces::PER_FAMILY));
        assert!(!want.admits_ref(Some(other), &MemberSpaces::PER_FAMILY));
        assert!(want.admits_ref(Some(other), &MemberSpaces::SHARED));
        assert!(want.admits_ref(None, &MemberSpaces::PER_FAMILY), "a non-member use is not refused");
    }
    assert_eq!(
        crate::model::conventions::PERL_CONVENTIONS.member_spaces,
        MemberSpaces::PER_FAMILY,
        "a Perl call reaches a sub, never a `field` of the same name"
    );
}

#[test]
fn has_synthesis_links_accessor_and_ctor_key_as_co_declared() {
    // One `has 'size'` token mints the accessor Method and the constructor
    // key; the pair is a minted relation, so the group finds the accessor
    // through it rather than through a span coincidence.
    let fa = build_fa_from_source(
        "\
package Widget;
use Moo;
has 'size' => (is => 'rw');
1;
",
    );
    let key = fa
        .symbols()
        .iter()
        .find(|s| s.kind == SymKind::HashKeyDef && s.name == "size")
        .expect("ctor key");
    let accessor = fa
        .symbols()
        .iter()
        .find(|s| s.kind == SymKind::Method && s.name == "size")
        .expect("accessor");
    assert_eq!(key.declared_with, Some(accessor.id));
    assert_eq!(accessor.declared_with, Some(key.id));
}

/// A hash literal's keys and a later `$d{k} = …` are minted as Write refs,
/// not defs; completion still offers them as the hash's keys.
#[test]
fn test_complete_hash_keys_offers_literal_and_written_keys() {
    let fa = build_fa_from_source(
        "my %d = (alpha => 1, 'beta', 2);\n$d{gamma} = 3;\nmy $x = $d{};\n",
    );
    let keys: std::collections::BTreeSet<String> = fa
        .complete_hash_keys("$d", Point::new(2, 11), None)
        .into_iter()
        .map(|c| c.label)
        .collect();
    let want: std::collections::BTreeSet<String> =
        ["alpha", "beta", "gamma"].iter().map(|s| s.to_string()).collect();
    assert_eq!(keys, want);
}

fn a_of_foo() -> MethodRow {
    MethodRow { class: "Foo".into(), method: "a".into(), from: None }
}

#[test]
fn unknown_return_is_not_displayed() {
    // `fix`'s untyped argument flows to its return, which then joins an
    // untyped read: a value flowed that nothing names. A display surface
    // shows no return rather than `→ unknown`.
    let fa = build_fa_from_source(
        "package Foo;\n\
         sub fix { my ($s) = @_; $s = $s->{j} if $s; return $s; }\n\
         sub a { my $t = shift; fix($t->{k}) }\n\
         1;\n",
    );
    assert_eq!(fa.find_method_return_type("Foo", "a", None, None), Some(InferredType::Unknown));
    assert_eq!(fa.typed_rows(&[a_of_foo()], None), ["Foo"]);
}

#[test]
fn an_open_return_is_displayed_with_its_unknown_part() {
    // The `''` arm joins the untyped argument: `String|…`, shown as such.
    let fa = build_fa_from_source(
        "package Foo;\n\
         sub fix { my ($s) = @_; $s = '' if $s; return $s; }\n\
         sub a { my $t = shift; fix($t->{k}) }\n\
         1;\n",
    );
    assert_eq!(
        fa.find_method_return_type("Foo", "a", None, None),
        Some(InferredType::Open(Box::new(InferredType::String)))
    );
    assert_eq!(fa.typed_rows(&[a_of_foo()], None), ["Foo → String|…"]);
}

/// A bareword invocant naming a sub whose zero-argument call returns a
/// class is that call, for every text-invocant consumer: `shop->buy`
/// dispatches on what `shop()` returns, not on a class named `shop`.
#[test]
fn bareword_invocant_naming_a_class_returning_sub_is_the_call() {
    let fa = build_fa_from_source(
        r#"
package Shop;
sub new { my $class = shift; return bless {}, $class }
sub buy { 1 }

package main;
sub shop { return Shop->new }
shop->buy;
        "#,
    );
    let point = Point { row: 7, column: 6 };
    assert_eq!(fa.invocant_text_classes(Some("shop"), point, None).single(), Some("Shop"));
    assert_eq!(fa.invocant_text_type("shop", point, None), Some(InferredType::ClassName("Shop".into())));
}

/// The sub's value may be several classes, or undef on some path: the word
/// is still its call. A sub whose value says no class leaves the word a
/// class spelling.
#[test]
fn bareword_invocant_is_the_call_whenever_its_value_says_a_class() {
    let fa = build_fa_from_source(
        r#"
package Cat;
sub new { my $class = shift; return bless {}, $class }
package Dog;
sub new { my $class = shift; return bless {}, $class }

package main;
sub pet { return $ENV{CAT} ? Cat->new : Dog->new }
sub maybe { return unless $ENV{CAT}; return Cat->new }
sub count { return 3 }
pet->x; maybe->x; count->x;
        "#,
    );
    let point = Point { row: 10, column: 5 };
    let classes = |word| fa.invocant_text_classes(Some(word), point, None).into_iter().collect::<Vec<_>>();
    assert_eq!(classes("pet"), ["Cat", "Dog"]);
    assert_eq!(classes("maybe"), ["Cat"]);
    assert_eq!(classes("count"), ["count"]);
    assert!(!fa.invocant_names_class("pet", point, None));
    assert!(!fa.invocant_names_class("maybe", point, None));
    assert!(fa.invocant_names_class("count", point, None));
}

/// A qualified word is a call only of its own package's sub.
#[test]
fn a_qualified_bareword_invocant_calls_that_packages_sub() {
    let fa = build_fa_from_source(
        r#"
package Cat;
sub new { my $class = shift; return bless {}, $class }
package Foo;
sub pet { return Cat->new }
package main;
sub Bar { return Cat->new }
Foo::pet->x; Foo::Bar->x;
        "#,
    );
    let point = Point { row: 7, column: 6 };
    assert_eq!(fa.invocant_text_classes(Some("Foo::pet"), point, None).single(), Some("Cat"));
    assert_eq!(fa.invocant_text_classes(Some("Foo::Bar"), point, None).single(), Some("Foo::Bar"));
}

/// A receiver reassigned in its method dispatches on its new value: the
/// inferred type answers before the enclosing package does.
#[test]
fn reassigned_receiver_dispatches_on_its_new_value() {
    let fa = build_fa_from_source(
        r#"
package Other;
sub new { my $class = shift; return bless {}, $class }
sub o { 1 }

package Mine;
sub m {
    my $self = shift;
    $self = Other->new;
    $self->o;
}
        "#,
    );
    let point = Point { row: 9, column: 10 };
    assert_eq!(fa.invocant_text_classes(Some("$self"), point, None).single(), Some("Other"));
}

/// Demand is what a file uses: its imports, its parents, and every package
/// its references name — first-named first, once each — never a package
/// it declares itself.
#[test]
fn used_identities_are_what_a_file_names_across_files() {
    let fa = build_fa_from_source(
        "package My::App;\nuse parent -norequire, 'Base::Thing';\nuse Foo::Bar;\n\
         sub go { Other::Class->new; My::App->x; require Req::Mod; Foo::Bar->y }\n1;\n",
    );
    let used = fa.used_identities();
    for name in ["Foo::Bar", "Base::Thing", "Other::Class", "Req::Mod"] {
        assert!(used.iter().any(|u| u == name), "{name} missing from {used:?}");
    }
    assert!(!used.iter().any(|u| u == "My::App"), "a declared package is not demand: {used:?}");
    let mut once = used.clone();
    once.sort();
    once.dedup();
    assert_eq!(once.len(), used.len(), "each identity once: {used:?}");
    assert_eq!(used.first().map(String::as_str), Some(fa.imports[0].module_name.as_str()), "imports first");

    // It survives every strip: the warm stub and a stripped copy ask the same.
    let mut stripped = fa.clone();
    stripped.evict_refs();
    stripped.evict_symbols();
    stripped.evict_witness_bag();
    assert_eq!(stripped.used_identities(), used);
}

/// A class only a value's type names is demand too: nothing in the file
/// spells `DBIx::Class::ResultSet`, and `->search` is looked up on it.
#[test]
fn a_class_a_values_type_names_is_demand() {
    let fa = build_fa_from_source("my $rs = $schema->resultset('Product');\n$rs->search({});\n");
    let used = fa.used_identities();
    assert!(used.iter().any(|u| u == "DBIx::Class::ResultSet"), "{used:?}");
}

// ---- Call-bound hash-key owners ----

#[test]
fn call_arg_key_owner_comes_from_its_call_and_a_nested_deref_stays_out() {
    let fa = build_fa_from_source("use Foo;\nmy $h = { name => 1 };\nmy $f = Foo->new(name => $h->{name});\n");
    let keys: Vec<&Ref> = fa
        .refs()
        .iter()
        .filter(|r| matches!(r.kind, RefKind::HashKeyAccess { .. }) && r.target_name == "name" && r.span.start.row == 2)
        .collect();
    let (arg, deref): (Vec<&Ref>, Vec<&Ref>) = keys.into_iter().partition(|r| r.arg_key_call().is_some());
    assert_eq!((arg.len(), deref.len()), (1, 1), "one call-bound arg key, one deref");
    assert_eq!(
        fa.deferred_hash_key_owner(arg[0], None).single().cloned(),
        Some(HashKeyOwner::named_input(Some("Foo".into()), "new")),
    );
    // The deref only sits inside the call's arguments; it is `$h`'s key.
    assert_eq!(fa.deferred_hash_key_owner(deref[0], None).single().cloned(), Some(HashKeyOwner::Variable { name: "$h".into(), def_scope: ScopeId(0) }));
}

// ---- Named arguments: a call's keys are what the callee takes ----

/// `Foo->new(name => …)` reaches where `new` takes `name`, the read of its
/// collecting `%args`, not the slot `new` returns; a key `new` never reads
/// reaches nothing (`docs/adr/named-arguments.md`).
#[test]
fn call_keys_reach_the_collecting_read_not_the_returned_slot() {
    let src = "package Foo;\nsub new { my ($class, %args) = @_; return bless { name => $args{name}, age => 0 }, $class; }\npackage main;\nFoo->new(name => 'x', age => 3);\n";
    let fa = build_fa_from_source(src);
    let line1 = src.lines().nth(1).unwrap();
    let read_col = line1.find("$args{name}").unwrap() + "$args{".len();
    let call = src.lines().nth(3).unwrap();
    let def = fa.find_definition(Point::new(3, call.find("name").unwrap()), None).expect("name at the call has a def");
    assert_eq!((def.start.row, def.start.column), (1, read_col), "name goes to the $args{{name}} read");

    let slot_col = line1.find("age").unwrap();
    let age = fa.find_definition(Point::new(3, call.find("age").unwrap()), None);
    assert!(
        age.is_none_or(|d| (d.start.row, d.start.column) != (1, slot_col)),
        "age never reaches the slot `new` returns: {age:?}"
    );
}

/// A plain call above its `sub` links like one below it, and reaches the
/// key the sub takes, never the identically named key it returns.
#[test]
fn a_plain_call_reaches_what_its_sub_takes_not_what_it_returns() {
    let src = "connect(timeout => 30);\nsub connect { my %o = @_; return { timeout => $o{timeout} } }\n";
    let fa = build_fa_from_source(src);
    let line1 = src.lines().nth(1).unwrap();
    let read_col = line1.find("$o{timeout}").unwrap() + "$o{".len();
    let def = fa.find_definition(Point::new(0, 8), None).expect("timeout at the call has a def");
    assert_eq!((def.start.row, def.start.column), (1, read_col));
}

/// What a callable takes and what it returns are two key sets, and the
/// cross-file view keeps them apart.
#[test]
fn a_callable_takes_one_key_set_and_returns_another() {
    let fa = build_fa_from_source("sub cfg { my %o = @_; my $v = $o{verbose}; return { host => 1 } }\n");
    let info = fa.sub_info_view("cfg").unwrap();
    assert_eq!(info.input_keys(), ["verbose".to_string()]);
    let returned = HashKeyOwner::Sub { package: Some("main".into()), name: "cfg".into() };
    assert_eq!(fa.hash_key_defs_for_owner(&returned).iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["host"]);
}

/// A package-qualified call names the callee by its own name in its own
/// package, so `Foo::new(name => …)` reaches what `Foo::new` takes.
#[test]
fn a_qualified_call_reaches_what_its_sub_takes() {
    let src = "package Foo;\nsub new { my ($class, %a) = @_; $a{name} }\npackage main;\nFoo::new(name => 1);\n";
    let fa = build_fa_from_source(src);
    let call = src.lines().nth(3).unwrap();
    let def = fa.find_definition(Point::new(3, call.find("name").unwrap()), None).expect("def");
    assert_eq!(def.start.row, 1);
}

/// `sub f(:$name)` declares `name` twice over, the variable the body reads
/// and the key a call passes: a call key goes to the parameter, and a
/// rename from either side rewrites both, never a same-named attr of the
/// package.
#[test]
fn a_named_parameter_is_its_call_keys() {
    let src = "package Foo;\nuse v5.40;\nuse Moo;\nhas name => (is => 'ro');\nsub greet($self, :$name) { return $name }\nFoo->new(name => 1)->greet(name => 2);\n";
    let fa = build_fa_from_source(src);
    let sig = src.lines().nth(4).unwrap();
    let call = src.lines().nth(5).unwrap();
    let key_col = call.rfind("name").unwrap();
    let def = fa.find_definition(Point::new(5, key_col), None).expect("call key has a def");
    assert_eq!((def.start.row, def.start.column), (4, sig.find(":$name").unwrap() + 2));

    let edits = fa.rename_at(Point::new(4, sig.rfind("$name").unwrap() + 1), "who").expect("renames");
    let mut at: Vec<(usize, usize)> = edits.iter().map(|(s, _)| (s.start.row, s.start.column)).collect();
    at.sort();
    assert_eq!(
        at,
        [(4, sig.find(":$name").unwrap() + 2), (4, sig.rfind("$name").unwrap() + 1), (5, key_col)],
        "the parameter, its read and the greet key; not the attr or the constructor key"
    );
    assert!(edits.iter().all(|(_, t)| t == "who"));
    let from_key = fa.rename_at(Point::new(5, key_col), "who").expect("renames from the key");
    let mut at2: Vec<(usize, usize)> = from_key.iter().map(|(s, _)| (s.start.row, s.start.column)).collect();
    at2.sort();
    assert_eq!(at, at2);
}

/// A blessed hash's keys are slots of the class it is blessed INTO: a
/// method of `Foo` that makes a `Meta` gives `Meta` its `name` slot, and
/// `Foo` none, so `Foo`'s subclasses never inherit a `name` attr from it.
#[test]
fn a_bless_into_another_class_slots_that_class() {
    let src = "package Foo;\nsub meta { my $c = shift; bless({ name => $c }, 'Meta') }\nsub new { my $c = shift; bless({ size => 1 }, $c) }\n1;\n";
    let fa = build_fa_from_source(src);
    let slotted = |class: &str, key: &str| fa.attr_projections.has_slot(class, key);
    assert!(slotted("Meta", "name") && slotted("Foo", "size"));
    assert!(!slotted("Foo", "name") && !slotted("Meta", "size"));
    assert!(fa.field_projections_named("name", "Foo").is_none());
}

/// A call a framework's pattern reads (DBIC's `__PACKAGE__->has_many`) is
/// no callable taking names: its keys never bind to the call, so the
/// framework's own facts at those tokens keep the cursor.
#[test]
fn a_framework_read_call_binds_no_keys() {
    let src = "package My::Row;\nuse base 'DBIx::Class::Core';\n__PACKAGE__->has_many( widgets => 'Widget', 'row_id' );\nMy::Other->frob( speed => 1 );\n1;\n";
    let fa = build_fa_from_source(src);
    let keys: Vec<&str> = fa
        .refs()
        .iter()
        .filter(|r| matches!(r.kind, RefKind::HashKeyAccess { .. }))
        .map(|r| r.target_name.as_str())
        .collect();
    assert_eq!(keys, ["speed"], "an unread call elsewhere still binds its keys");
}

/// Every ref, symbol and witness holds these inline, and an analysis is
/// mostly refs and witnesses: a wider variant in one of them is paid by
/// every row of every file (16 bytes on `HashKeyOwner` is 9% of a whole
/// analysis). A variant that needs more room boxes its payload; raising a
/// bound here is a measured decision, not a fix for a red test.
#[test]
#[cfg(target_pointer_width = "64")]
fn row_types_keep_their_size() {
    use crate::model::witnesses::{Witness, WitnessAttachment};
    use std::mem::size_of;
    assert!(size_of::<HashKeyOwner>() <= 48, "HashKeyOwner: {}", size_of::<HashKeyOwner>());
    assert!(size_of::<WitnessAttachment>() <= 72, "WitnessAttachment: {}", size_of::<WitnessAttachment>());
    assert!(size_of::<InferredType>() <= 160, "InferredType: {}", size_of::<InferredType>());
    assert!(size_of::<Witness>() <= 336, "Witness: {}", size_of::<Witness>());
    assert!(size_of::<Ref>() <= 376, "Ref: {}", size_of::<Ref>());
    assert!(size_of::<SymbolDetail>() <= 88, "SymbolDetail: {}", size_of::<SymbolDetail>());
    assert!(size_of::<Symbol>() <= 416, "Symbol: {}", size_of::<Symbol>());
}

/// Every hint in `src`, as `line: label` (1-based lines).
fn render_type_hints(src: &str) -> Vec<String> {
    let fa = build_fa_from_source(src);
    fa.type_hints(Point { row: 0, column: 0 }..=Point { row: usize::MAX, column: usize::MAX }, None).into_iter().map(|h| format!("{}: {}", h.at.row + 1, h.label)).collect()
}

/// A hint writes a shape as its keys alone: an editor cuts a hint at a
/// few dozen characters, and hover on the same name carries the values.
#[test]
fn type_hints_write_shapes_as_their_keys() {
    let src = "\
package main;
sub totals { my $s = 1; return { subtotal => $s, discount => 0, total => $s } }
sub chain { my $n = { job => 'a', next => undef }; $n = { job => 'b', next => $n }; return $n }
sub wide { return { a => 1, b => 2, c => 3, d => 4, e => 5 } }
my $t = totals();
";
    assert_eq!(
        render_type_hints(src),
        vec![
            "2: → { discount, subtotal, total }",
            "3: → { job, next }",
            "4: → { a, b, c, d, … }",
            "5: : { discount, subtotal, total }",
        ],
    );
}

/// A hint shows only what the declaration doesn't already spell
/// (docs/adr/inlay-hints.md).
#[test]
fn type_hints_skip_what_the_declaration_spells() {
    let src = "\
package Cart;
sub new { my ($class, %a) = @_; return bless {%a}, $class }
sub add { my ($self, $x) = @_; push @{$self->{l}}, $x; return $self }
sub with_tax { my ($self) = @_; return ref($self)->new(%$self) }
sub reset { my ($self) = @_; return Cart->new }
sub nothing_known { return $_[0]{x} }
package main;
my $cart = Cart->new;
my $cfg = { port => 8080 };
my $cb = sub { 1 };
my $n = -1;
my $label = $ENV{X} ? 'a' : 'b';
my $other = $cart->reset;
my %flags;
sub f { die \"bad: @_\" }
for my $x (1) { $_ for 1 }
";
    assert_eq!(
        render_type_hints(src),
        vec![
            "2: → Self",
            "3: → $self",
            "4: → Self",
            "5: → Cart",
            "13: : Cart",
        ],
    );
}

/// `→ $self` only when the callable hands back its own receiver, unwritten.
#[test]
fn type_hints_fluent_needs_the_untouched_own_receiver() {
    let src = "\
package Node;
sub up { my $self = shift; $self = $self->{parent} while $self->{parent}; return $self }
sub cb { my ($self) = @_; return sub { return $self } }
sub me { my ($self) = @_; return ($self) }
package main;
my $x = (Node->new);
my $b = 1 == 2;
";
    let hints = render_type_hints(src);
    assert!(!hints.iter().any(|h| h.ends_with("→ $self") && !h.starts_with("4:")), "{hints:?}");
    assert!(!hints.iter().any(|h| h.starts_with("6:") || h.starts_with("7:")), "{hints:?}");
}

/// Fluent and `Self` follow the receiver through calls: handing back what
/// a fluent call returns is fluent, a construction on the receiver's class
/// (inline or through a variable) is `Self`.
#[test]
fn type_hints_receiver_relation_composes_through_calls() {
    let src = "\
package Foo;
sub new { my $class = shift; bless {}, $class }
sub f { my $s = shift; return $s }
sub a { my $self = shift; return $self->f }
sub c { my $self = shift; return $self->new }
sub e { my $self = shift; my $o = bless {}, ref $self; return $o }
sub reset { return Foo->new }
sub d { my $self = shift; my $c = ref $self; return $c->new }
package Foo::Bar;
our @ISA = ('Foo');
package main;
my $x = Foo::Bar->new->d;
";
    let hints = render_type_hints(src);
    for want in ["2: → Self", "3: → $s", "4: → $self", "5: → Self", "6: → Self", "7: → Foo", "8: → Self", "12: : Foo::Bar"] {
        assert!(hints.iter().any(|h| h == want), "{want} missing from {hints:?}");
    }
}

/// A Corinna `method`'s implicit `$self` is the receiver, so it gets no
/// hint of its own.
#[test]
fn type_hints_skip_corinna_implicit_self() {
    let src = "\
use v5.38;
use experimental 'class';
class Order;
method total { return 1 }
";
    assert_eq!(render_type_hints(src), vec!["4: → Numeric"]);
}

/// The owner a `$v->{key}` access resolves to, read the way every verb reads it.
fn key_owner_of(fa: &FileAnalysis, key: &str, row: usize, idx: Option<&dyn CrossFileLookup>) -> Option<HashKeyOwner> {
    let r = fa
        .refs()
        .iter()
        .find(|r| matches!(r.kind, RefKind::HashKeyAccess { .. }) && r.target_name == key && r.span.start.row == row)
        .unwrap_or_else(|| panic!("no access to key {key} on row {row}"));
    fa.key_owner(r, idx).iter().next().cloned()
}

fn sub_owner(package: &str, name: &str) -> Option<HashKeyOwner> {
    Some(HashKeyOwner::Sub { package: Some(package.into()), name: name.into() })
}

/// `my $t = $cart->totals; $t->{total}` — the keys come from the method the
/// receiver dispatches to in another file, not from anything spelled `$t`.
#[test]
fn method_bound_keys_resolve_through_the_callee_cross_file() {
    use crate::index::module_index::ModuleIndex;
    use std::sync::Arc;
    let producer = "package Shop::Cart;\nsub new { return bless {}, shift }\nsub totals {\n    my ($self) = @_;\n    return { total => 1, subtotal => 2 };\n}\n1;\n";
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(std::path::PathBuf::from("/tmp/Shop/Cart.pm"), Arc::new(build_fa_from_source(producer)));
    let consumer = build_fa_from_source(
        "use Shop::Cart;\nmy $cart = Shop::Cart->new;\nmy $totals = $cart->totals;\nprint $totals->{total};\nmy $k = $totals->{};\n",
    );
    assert_eq!(key_owner_of(&consumer, "total", 3, Some(&idx)), sub_owner("Shop::Cart", "totals"));
    let keys: std::collections::HashSet<String> = consumer
        .complete_hash_keys("$totals", Point::new(4, 18), Some(&idx))
        .into_iter()
        .map(|c| c.label)
        .collect();
    assert!(keys.contains("total") && keys.contains("subtotal"), "got {keys:?}");
}

/// A package-qualified call binds its callee by the qualified name.
#[test]
fn qualified_call_bound_keys_resolve_cross_file() {
    use crate::index::module_index::ModuleIndex;
    use std::sync::Arc;
    let producer = "package Shop::Util;\nsub split_tax { return { net => 1, tax => 2 }; }\n1;\n";
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(std::path::PathBuf::from("/tmp/Shop/Util.pm"), Arc::new(build_fa_from_source(producer)));
    let consumer = build_fa_from_source("use Shop::Util;\nmy $s = Shop::Util::split_tax(3);\nprint $s->{net};\n");
    assert_eq!(key_owner_of(&consumer, "net", 2, Some(&idx)), sub_owner("Shop::Util", "split_tax"));
}

/// Two declarations spelled `$c` hold two different calls' values; each
/// access reads the call its own declaration was assigned from.
#[test]
fn call_bound_keys_follow_the_declaration_not_the_spelling() {
    let fa = build_fa_from_source(
        "package main;\nsub a { return { x => 1 }; }\nsub b { return { y => 1 }; }\nmy $c = a();\n{\n    my $c = b();\n    print $c->{y};\n}\nprint $c->{x};\n",
    );
    assert_eq!(key_owner_of(&fa, "y", 6, None), sub_owner("main", "b"));
    assert_eq!(key_owner_of(&fa, "x", 8, None), sub_owner("main", "a"));
}

/// `sub chain { return get_config() }` hands back get_config's hash, so its
/// caller's keys are get_config's.
#[test]
fn returned_call_delegates_key_ownership_to_its_callee() {
    let fa = build_fa_from_source(
        "package main;\nsub get_config { return { host => 'h' }; }\nsub chain { return get_config(); }\nmy $c = chain();\nprint $c->{host};\n",
    );
    assert_eq!(key_owner_of(&fa, "host", 4, None), sub_owner("main", "get_config"));
}

/// The class token a route's MethodCall reads off its `->to(...)` value's
/// marks at query time.
fn marked_token(fa: &FileAnalysis, r: &Ref, idx: &crate::index::module_index::ModuleIndex) -> Option<String> {
    match &r.kind {
        RefKind::MethodCall { invocant: crate::model::conventions::Invocant::Marked(m), .. } => {
            fa.mark_at(m.value, &m.plugin, &m.key, Some(idx))
        }
        _ => None,
    }
}

/// A sub that returns a lexical returns its keys: the literal's and the
/// later write's, by `return` or as the last statement, and each key's first
/// site is its def.
#[test]
fn returned_variable_keys_are_the_subs() {
    let fa = build_fa_from_source(
        "package main;\nsub cfg { my $conf = { port => 1 }; $conf->{host} = 'h'; return $conf }\nsub tail { my %c = (a => 1); $c{b} = 2; %c }\nmy $y = cfg();\nprint $y->{host};\n",
    );
    assert_eq!(key_owner_of(&fa, "host", 4, None), sub_owner("main", "cfg"));
    let keys = |sub: &str| {
        let mut ks: Vec<String> =
            fa.hash_key_defs_for_owner(&sub_owner("main", sub).unwrap()).iter().map(|s| s.name.clone()).collect();
        ks.sort();
        ks
    };
    assert_eq!(keys("cfg"), ["host", "port"]);
    assert_eq!(keys("tail"), ["a", "b"]);
}

/// A scope answers a fact about a file with its index's answer: another
/// file's stored system for a key. A scope that answered for the index would
/// never use a stored answer and would decode instead.
#[test]
fn a_scope_asks_its_index_for_facts_the_same_whoever_asks() {
    use std::sync::Arc;
    struct Holds;
    impl CrossFileLookup for Holds {
        crate::model::file_analysis::lookup_defaults!(
            identity, resolution_epoch, callable_ends, callable_never_completes, member_ends, get_cached_scoped,
            def_candidates, leaf_def_candidates, module_member_target, visible_def_candidates,
            visible_def_candidates_widening, candidate_defining_sub,
            candidate_defining_sub_in_package, bag_present, enriched_present, serves_enriched,
            whole_present, symbols_present, sweep_consult_answer, remember_sweep_consult,
            candidate_may_declare, candidate_bag_may_answer, refs_present, ref_candidate_paths,
            ref_indexed_paths, cached_by_path, parents_cached, module_has_symbol,
            search_roots, file_role, workspace_root_path, module_path_cached, is_scoped,
            visibility_scope, flat_scope, for_each_cached_file, for_each_class_name, for_each_workspace_file,
            for_each_entity_bridged_to_named, for_each_handler_bridged_to,
            direct_specializations_of, includers_of, visible_defs_with_prefix,
        );
        fn stored_row(
            &self,
            _path: &std::path::Path,
            stamp: u64,
            _key: &crate::model::witnesses::solver::stored::StoredKey,
        ) -> Option<Arc<crate::model::witnesses::solver::stored::StoredRow>> {
            (stamp == 9).then(|| Arc::new(crate::model::witnesses::solver::stored::StoredRow::Nothing))
        }
        fn reserve_stored_row(&self, _path: &std::path::Path, _stamp: u64, _key: &crate::model::witnesses::solver::stored::StoredKey) -> bool {
            false
        }
        fn record_stored_row(
            &self,
            _path: &std::path::Path,
            _stamp: u64,
            _key: &crate::model::witnesses::solver::stored::StoredKey,
            _row: crate::model::witnesses::solver::stored::StoredRow,
        ) {
        }
        fn complete_module_names(&self, _prefix: &str) -> Vec<(String, Option<FileRole>)> {
            vec![("Shop::Cart".into(), Some(FileRole::Dependency))]
        }
        fn get_cached(&self, _m: &str, _acquire: Acquire) -> Option<Arc<CachedModule>> {
            None
        }
        fn modules_with_symbol(&self, _n: &str) -> Vec<String> {
            Vec::new()
        }
        fn find_exporters(&self, _n: &str) -> Vec<String> {
            Vec::new()
        }
        fn defining_module_cached(&self, _e: &str, _n: &str) -> Option<Arc<CachedModule>> {
            None
        }
        fn module_declaring_method_in_package(&self, _n: &str, _c: &str) -> Option<String> {
            None
        }
        fn for_each_cached(&self, _f: &mut dyn FnMut(&str, &Arc<CachedModule>)) {}
        fn for_each_reexport_module(
            &self,
            _s: Vec<String>,
            _v: &mut dyn FnMut(&Arc<CachedModule>) -> std::ops::ControlFlow<()>,
        ) {
        }
        fn for_each_entity_bridged_to(
            &self,
            _c: &str,
            _f: &mut dyn FnMut(&str, &Arc<CachedModule>, &Symbol) -> std::ops::ControlFlow<()>,
        ) {
        }
        fn direct_children_of(&self, _c: &str) -> Vec<(String, String)> {
            Vec::new()
        }
        fn for_each_loader_shape(&self, _f: &mut dyn FnMut(&str, &InferredType)) {}
    }
    let fa = build_fa_from_source("package Shop::Order;\nsub total { $_[0]->{cart}->total }\n");
    let scope = ScopedLookup::for_origin(&Holds, &fa, None, PackVisibility::Host);
    let other = std::path::Path::new("/lib/Shop/Cart.pm");
    let key = crate::model::witnesses::solver::stored::StoredKey {
        key: crate::model::witnesses::ConclusionKey::returns_of("Shop::Cart", "total"),
        receiver: true,
        nargs: 0,
        gives: Vec::new(),
        arity: crate::model::witnesses::ArgCount::NoCall,
        demand: None,
    };
    assert!(scope.stored_row(other, 9, &key).is_some(), "another file's stored system");
    assert_eq!(scope.complete_module_names("Shop"), vec![("Shop::Cart".to_string(), Some(FileRole::Dependency))]);
}

/// The key accesses a `HashKeyDef`'s occurrences reach (its references,
/// owner read at query time).
fn key_access_refs(fa: &FileAnalysis, def: SymbolId) -> Vec<usize> {
    let at = fa.symbol(def).selection_span.start;
    let spans: std::collections::HashSet<Span> = fa.find_occurrences(at, None).into_iter().map(|(s, _)| s).collect();
    fa.refs()
        .iter()
        .enumerate()
        .filter(|(_, r)| matches!(r.kind, RefKind::HashKeyAccess { .. }) && spans.contains(&r.span))
        .map(|(i, _)| i)
        .collect()
}

#[test]
fn where_a_list_is_a_map_a_list_joins_a_keyed_shape() {
    struct Php;
    impl TypeOrder for Php {
        fn isa(&self, child: &str, ancestor: &str) -> bool {
            child == ancestor
        }
        fn common_class(&self, classes: &[&str]) -> Option<String> {
            Unordered.common_class(classes)
        }
        fn holds(&self, rule: Subsumption) -> bool {
            rule == Subsumption::ListIntoMap
        }

        fn withholds(&self) -> bool {
            false
        }

        fn note_early_cut(&self) {}
    }
    let list = tuple(ListForm::Ref, &[InferredType::Numeric]);
    let map = InferredType::HashWithKeys {
        keys: SharedKeys::new(vec![("k".to_string(), Some(Held::new(InferredType::String)))]),
        rest: None,
        form: ListForm::Ref,
    };
    // `[1]` is `[0 => 1]`: one array holding both keys, each hoped for.
    let joined = join(&list, &map, &Php);
    assert_eq!(format_type_shape(&joined), "{ 0: Hopefully<Numeric>, k: Hopefully<String> }");
    // Elsewhere a list and a map stay two arms.
    assert!(matches!(join(&list, &map, &Unordered), InferredType::Union(_)));
}

/// The levels on a deep write's path are autovivified, never read: each
/// fills its key while the key holds nothing, so the first write of a new
/// top-level key is no read of a key the shape lacks (FHEM 24_TPLinkHS110).
/// A plain read of a missing key still is.
#[test]
fn a_deep_write_fills_the_levels_on_its_path() {
    let fa = build_fa_from_source(
        "sub f { my %m = (); $m{'1.0'}{sys}{info} = 'a'; $m{'2.0'}{sys} = 1; return $m{'3.0'} }\n",
    );
    let typos: Vec<String> = fa.closed_shape_key_typos(None).into_iter().map(|t| t.key).collect();
    assert_eq!(typos, ["3.0"]);
}

/// An escape inside a loop opens what the loop head settles to, though the
/// head is still being solved when the body is read.
#[test]
fn an_escape_in_a_loop_reaches_past_it() {
    for body in [
        "for (0,1) { perform(1, $d) }",
        "for (0,1) { push @R::x, $d; $d = $d }",
        "while (rand) { perform(1, $d) }",
    ] {
        let src = format!("sub perform {{ my ($s, $d) = @_; $d->{{ok}} = 1; return 0; }}\nsub lo {{\n    my $d = {{}};\n    {body}\n    return $d->{{ok}};\n}}\n1;\n");
        let fa = build_fa_from_source(&src);
        let t = fa.inferred_type_via_bag_ctx("$d", crate::model::witnesses::ReadPoint::position(Point { row: 4, column: 12 }), None);
        assert!(t.as_ref().is_some_and(|t| t.closed_keys_lacking("ok").is_none()), "{body}: {t:?}");
    }
}

/// `defined` on a value still being solved is the solver's to strip: kept
/// whole, the strip was lost once the loop head read `Optional`, and the
/// answer depended on which read solved the loop first.
#[test]
fn a_guard_on_a_loop_value_strips_alike_whichever_read_comes_first() {
    let src = "my $r;\nfor (my $i = 0; $i < 9; $i += 1) {\n    if ($r || ($r = ($i eq 'x'))) { f() }\n    my $z = $r;\n}\n";
    let at = |row, column| crate::model::witnesses::ReadPoint::position(Point { row, column });
    let after_if_first = {
        let fa = build_fa_from_source(src);
        let _pass = fa.query_pass(None);
        fa.inferred_type_via_bag_ctx("$r", at(3, 13), None)
    };
    let head_first = {
        let fa = build_fa_from_source(src);
        let _pass = fa.query_pass(None);
        let _ = fa.inferred_type_via_bag_ctx("$r", at(2, 4), None);
        fa.inferred_type_via_bag_ctx("$r", at(3, 13), None)
    };
    assert_eq!(after_if_first, Some(InferredType::Bool));
    assert_eq!(head_first, after_if_first);
}

/// A wrapper over what a rewrite made a wrapped value is one wrapper:
/// a held name inside `Open` solved to an open value is `Open(T)`, never
/// `Open(Open(T))`, so an answer's spelling never says which read solved
/// the name first.
#[test]
fn a_rewrite_into_a_wrapper_spells_one_wrapper() {
    let held = InferredType::Open(Box::new(InferredType::pending(7, None)));
    let solved = InferredType::Open(Box::new(InferredType::String));
    let out = held
        .rewrite(&Unordered, &mut |_| None, &mut |t| matches!(t, InferredType::Pending { pass: 7, .. }).then(|| solved.clone()))
        .expect("the name was rewritten");
    assert_eq!(out, solved);
    let maybe = InferredType::Optional(Box::new(InferredType::pending(7, None)));
    let out = maybe
        .rewrite(&Unordered, &mut |_| None, &mut |t| matches!(t, InferredType::Pending { pass: 7, .. }).then(|| InferredType::Optional(Box::new(InferredType::String))))
        .expect("the name was rewritten");
    assert_eq!(out, InferredType::Optional(Box::new(InferredType::String)));
}

/// A question asked first answers with every name it opened closed: a
/// string eval's write join over a file lexical that a `||= do {}` grows
/// leaves no pass behind, asked alone or after the rest.
#[test]
fn a_string_eval_write_join_asked_alone_names_no_pass() {
    let src = "package T;\nmy $b;\nsub perlcode { $b ||= do { my $t = 1; $t } }\nsub build {\n\tif ( $_[0] ) { return eval \"$_[0]\"; }\n\tif ( $_[1] ) { return eval \"$_[1]\"; }\n\treturn eval \"\\$b\";\n}\n1;\n";
    let fa = build_fa_from_source(src);
    let joins: Vec<_> = fa
        .witnesses
        .attachments()
        .filter(|a| matches!(a, crate::model::witnesses::WitnessAttachment::Join { of, .. } if of.start.row == 6))
        .collect();
    assert!(!joins.is_empty(), "the eval lays a write join");
    let reg = crate::model::witnesses::ReducerRegistry::with_defaults();
    let ctx = fa.bag_context(None);
    for att in joins {
        let _pass = fa.query_pass(None);
        let q = crate::model::witnesses::ReducerQuery::new(&att, Some(&ctx));
        if let crate::model::witnesses::ReducedValue::Type(t) = reg.query(&fa.witnesses, &q) {
            assert!(!t.names_a_pass(), "{att:?} answered {t:?}");
        }
    }
}

/// Two unknowns that name each other (a call on a recursion's own value,
/// and an operation on that call's answer) are solved in one system:
/// every question over the file ends with no unknown left unsolved (the
/// engine's scope asserts it in test builds).
#[test]
fn unknowns_that_name_each_other_are_solved_together() {
    let src = "package S;\nuse Mojo::Base -base;\nhas app => sub { shift->build_app('H') };\nsub build_app {\n  my ($self, $app) = (shift, shift);\n  return $self->app($app->new(@_))->app unless my $e = load_class $app;\n  die 'x';\n}\n1;\n";
    let fa = build_fa_from_source(src);
    let _ = fa.equivalence_dump();
}

/// A call on the loop's topic written back to the topic: every question
/// over the loop closes the call's unknowns (the engine's scope asserts
/// it in test builds).
#[test]
fn a_call_written_back_to_the_loop_topic_leaves_nothing_unsolved() {
    let src = "sub hidden {\n    my($self,@value) = @_;\n    for (@value) { $_ = $self->esc($_) }\n}\n";
    let fa = build_fa_from_source(src);
    let _ = fa.equivalence_dump();
}

/// An arm nothing types counts as untyped whether its chase met an outer
/// loop or the answer came from an earlier question: a ternary with a call
/// nothing resolves reads `String|…` asked alone or after the call.
#[test]
fn an_untyped_arm_counts_whichever_question_came_first() {
    let src = "sub hidden {\n    my($self,@value) = @_;\n    for (@value) {\n\t$_ = defined($_) ? $self->esc($_,1) : '';\n    }\n}\n";
    use crate::model::witnesses::{ReducedValue, ReducerQuery, ReducerRegistry, WitnessAttachment};
    let ask = |first: bool| {
        let fa = build_fa_from_source(src);
        let _pass = fa.query_pass(None);
        let reg = ReducerRegistry::with_defaults();
        let ctx = fa.bag_context(None);
        let atts: Vec<_> = fa.witnesses.attachments().collect();
        if first {
            for att in atts.iter().filter(|a| matches!(a, WitnessAttachment::Expression(_))) {
                let _ = reg.query(&fa.witnesses, &ReducerQuery::new(att, Some(&ctx)));
            }
        }
        let arm = atts.iter().find(|a| matches!(a, WitnessAttachment::BranchArm(_))).expect("the ternary's arms");
        let answer = match reg.query(&fa.witnesses, &ReducerQuery::new(arm, Some(&ctx))) {
            ReducedValue::Type(t) => Some(t),
            ReducedValue::Effects(_) | ReducedValue::None => None,
        };
        answer
    };
    let alone = ask(false);
    assert_eq!(alone, Some(InferredType::Open(Box::new(InferredType::String))));
    assert_eq!(ask(true), alone);
}

/// A statement-modifier loop's exit reads the place where its test ends,
/// not where the exit lands: read there, the exit was its own value, and
/// answered nothing when an enclosing join was asked first.
#[test]
fn a_modifier_loop_exit_reads_its_test_not_itself() {
    let src = "sub f {\n    my @p = split /\\//, $_[0];\n    if ($X) {\n        shift @p while @p && $p[0] =~ /^\\.\\.?$/;\n    }\n    return join(\"/\", @p);\n}\n";
    use crate::model::witnesses::{JoinRole, ReducedValue, ReducerQuery, ReducerRegistry, WitnessAttachment};
    let ask = |first: bool| {
        let fa = build_fa_from_source(src);
        let _pass = fa.query_pass(None);
        let reg = ReducerRegistry::with_defaults();
        let ctx = fa.bag_context(None);
        let atts: Vec<_> = fa.witnesses.attachments().collect();
        let role = |r: JoinRole| atts.iter().find(|a| matches!(a, WitnessAttachment::Join { role, .. } if *role == r)).cloned();
        if first {
            let after = role(JoinRole::After).expect("the if's after join");
            let _ = reg.query(&fa.witnesses, &ReducerQuery::new(&after, Some(&ctx)));
        }
        let exit = role(JoinRole::Exit).expect("the loop's exit join");
        let answer = match reg.query(&fa.witnesses, &ReducerQuery::new(&exit, Some(&ctx))) {
            ReducedValue::Type(t) => Some(t),
            ReducedValue::Effects(_) | ReducedValue::None => None,
        };
        answer
    };
    let alone = ask(false);
    assert!(alone.is_some(), "the exit holds what the loop leaves");
    assert_eq!(ask(true), alone);
}

/// `$h{k} ||= {}` is the left once it passed the test, or the fallback:
/// a left still being solved in a loop is stripped by the solver's term, so
/// the value reads alike whether or not the left was read first.
#[test]
fn a_fallback_on_a_loop_value_strips_alike_whichever_read_comes_first() {
    let src = "my %p;\nfor my $c (f()) {\n    if ($c) {\n        $p{cb} ||= {};\n        $p{cb} = { %{$p{cb}}, a => 1 };\n    }\n}\n";
    let lhs = Span { start: Point { row: 3, column: 8 }, end: Point { row: 3, column: 14 } };
    let whole = Span { start: Point { row: 3, column: 8 }, end: Point { row: 3, column: 21 } };
    let alone = {
        let fa = build_fa_from_source(src);
        let _pass = fa.query_pass(None);
        fa.expr_type_at_span(whole, None)
    };
    let left_first = {
        let fa = build_fa_from_source(src);
        let _pass = fa.query_pass(None);
        let _ = fa.expr_type_at_span(lhs, None);
        fa.expr_type_at_span(whole, None)
    };
    assert!(alone.as_ref().is_some_and(|t| !matches!(t, InferredType::Hopefully(_))), "{alone:?}");
    assert_eq!(alone, left_first);
}

/// `ProjectionStep::Constructed` builds each arm's object: an object keeps
/// its class, a `ref` string builds the class it spells.
#[test]
fn a_constructed_value_is_each_arms_new_object() {
    use crate::model::witnesses::{ProjectionStep, Witness, WitnessAttachment, WitnessPayload, WitnessSource};
    let mut fa = build_fa_from_source("sub t { }\n");
    let sid = fa.symbols().iter().find(|s| s.name == "t").map(|s| s.id).expect("t");
    let at = Point::new(5, 0);
    let class_of = Span { start: at, end: at };
    let tag = InferredType::RefTagOf {
        subject: None,
        site: class_of,
        via: RefTagFn::Ref,
        of: None,
        names: Some(Box::new(InferredType::ClassName("B".into()))),
    };
    let arms = [InferredType::ClassName("A".into()), tag]
        .into_iter()
        .reduce(|a, b| join(&a, &b, &Perl))
        .expect("arms");
    fa.witnesses.push(Witness {
        attachment: WitnessAttachment::Expr(class_of),
        source: WitnessSource::Builder("test".into()),
        payload: WitnessPayload::InferredType(crate::model::witnesses::BagType(arms)),
        span: class_of,
    });
    fa.witnesses.push(Witness {
        attachment: WitnessAttachment::Symbol(sid),
        source: WitnessSource::Builder("test".into()),
        payload: WitnessPayload::Projected { base: WitnessAttachment::Expr(class_of), step: ProjectionStep::Constructed },
        span: class_of,
    });
    let t = fa.sub_return_type_at_arity("t", None).expect("typed");
    assert_eq!(crate::model::file_analysis::format_type_shape(&t), "A|B");
}

/// `ref $x` of a value a loop writes, read inside the loop: the string
/// spells the class the loop's value is once it is solved, not the class
/// of whatever the loop held when the string was asked.
#[test]
fn a_ref_of_a_loop_value_spells_its_class() {
    let fa = build_fa_from_source(
        "package A;\nsub new { my $c = shift; bless {}, $c }\nsub walk {\n    my $x = A->new;\n    while (@_) {\n        my $class = ref $x;\n        $x = $class->new;\n    }\n    return $x;\n}\n1;\n",
    );
    let t = fa.inferred_type_via_bag("$class", Point::new(6, 8)).expect("typed");
    match t {
        // The loop's value is `A|…`, so the string names `A` open.
        InferredType::RefTagOf { names: Some(c), .. } => {
            assert_eq!(c.receiver_arms().iter().filter_map(InferredType::class_name).collect::<Vec<_>>(), vec!["A"], "{c:?}")
        }
        other => panic!("not a tag naming A: {other:?}"),
    }
}

/// A list op over a loop-written value is a solver step: `grep` over
/// `keys` of a slot the loop writes reads a list whichever question is
/// asked first.
#[test]
fn a_list_op_over_a_loop_value_reads_a_list_in_any_order() {
    let src = "package Y;\nsub like {\n  my ($arg, $re) = @_;\n  while ($re) {\n    my @exports  = keys %{ $arg->{c} };\n    my @matching = grep { $_ =~ $re } @exports;\n    push @{ $arg->{i} }, [ @matching ];\n  }\n  1;\n}\n1;\n";
    let alone = build_fa_from_source(src);
    let first = alone.inferred_type_via_bag("@matching", Point::new(6, 24)).expect("typed alone");
    let after = build_fa_from_source(src);
    let _ = after.inferred_type_via_bag("$arg", Point::new(6, 14));
    let _ = after.inferred_type_via_bag("@exports", Point::new(5, 40));
    let second = after.inferred_type_via_bag("@matching", Point::new(6, 24)).expect("typed after");
    assert!(matches!(first.without_hope(), InferredType::Sequence(_)), "not a list: {first:?}");
    assert_eq!(first, second);
}

/// A bare sigil completes Perl's own variables too (`perlvar`), in the forms
/// that sigil takes them, as the built-in tier below the file's own: `$`
/// offers `$_`, `$ENV{` and `$ARGV[`; `@` offers `@ARGV` and the slice
/// `@ENV{`; a braced caret name keeps its braces. English.pm's aliases need
/// `use English` and are not offered. A variable the file declares itself
/// (`our @ISA`) is offered once, as the file's.
#[test]
fn bare_sigil_completes_runtime_variables_below_the_files_own() {
    let fa = build_fa_from_source("package Kid;\nour @ISA = ('Base');\nmy $x = 1;\n");
    let point = Point::new(2, 11);
    let scalar = {
        let declared = fa.complete_variables(point, '$');
        let runtime = fa.complete_runtime_variables('$', &declared);
        (declared, runtime)
    };
    let labels = |c: &[CompletionCandidate]| c.iter().map(|c| c.label.clone()).collect::<Vec<_>>();
    let runtime = labels(&scalar.1);
    for want in ["$_", "$0", "$1", "$!", "$@", "$ENV{}", "$ARGV[]", "$ARGV", "$+[]", "$+{}", "${^MATCH}", "$^W"] {
        assert!(runtime.iter().any(|l| l == want), "{want} offered after $; got {runtime:?}");
    }
    assert!(!runtime.iter().any(|l| l == "$ERRNO"), "English aliases need use English; got {runtime:?}");
    assert!(!runtime.iter().any(|l| l == "$ISA[]"), "the file's own @ISA is not offered twice; got {runtime:?}");
    assert!(labels(&scalar.0).iter().any(|l| l == "$ISA[]"), "@ISA stays offered as the file's own");
    assert!(scalar.1.iter().all(|c| c.sort_priority >= PRIORITY_BUILTIN), "runtime variables rank at the built-in tier");
    let own = scalar.0.iter().find(|c| c.label == "$x").expect("$x offered");
    assert!(own.sort_priority < PRIORITY_BUILTIN, "the file's own outrank Perl's");

    let array = labels(&fa.complete_runtime_variables('@', &[]));
    for want in ["@ARGV", "@_", "@INC", "@ENV{}"] {
        assert!(array.iter().any(|l| l == want), "{want} offered after @; got {array:?}");
    }
    assert!(!array.iter().any(|l| l == "@0" || l == "@!"), "no scalar after @; got {array:?}");
}

/// A read through a level vivifies it, as perl does (each row's last column
/// is what `Data::Dumper` printed of `%h` after the line under perl 5, run
/// offline): the level becomes the container the access takes, a container
/// already there stays, and an rvalue read of a whole deref (`join`,
/// `reverse`) dies instead, leaving the hash as it was.
#[test]
fn a_read_through_a_level_vivifies_it() {
    let rows: &[(&str, &str, &str)] = &[
        ("my $t = exists $h{n}{m}", "{ k: Numeric, n: {  } }", "{k=>1,n=>{}}"),
        ("my $t = $h{n}{m}", "{ k: Numeric, n: {  } }", "{k=>1,n=>{}}"),
        ("if ($h{n}{m}) {}", "{ k: Numeric, n: {  } }", "{k=>1,n=>{}}"),
        ("my $t = defined $h{n}{m}", "{ k: Numeric, n: {  } }", "{k=>1,n=>{}}"),
        ("my $x = $h{n}{a}{b}", "{ k: Numeric, n: { a: {  } } }", "{k=>1,n=>{a=>{}}}"),
        ("f($h{n}{m})", "{ k: Numeric, n: {  } }", "{k=>1,n=>{}}"),
        ("f($h{n}{a}{b})", "{ k: Numeric, n: { a: {  } } }", "{k=>1,n=>{a=>{}}}"),
        ("f($h{n}->[0])", "{ k: Numeric, n: Sequence<> }", "{k=>1,n=>[]}"),
        ("my $r = $h{n}->[0]", "{ k: Numeric, n: Sequence<> }", "{k=>1,n=>[]}"),
        ("my $e = exists $h{n}->[0]", "{ k: Numeric, n: Sequence<> }", "{k=>1,n=>[]}"),
        ("for (@{$h{n}}) {}", "{ k: Numeric, n: Sequence<> }", "{k=>1,n=>[]}"),
        ("my @a = map { $_ } @{$h{n}}", "{ k: Numeric, n: Sequence<> }", "{k=>1,n=>[]}"),
        ("my @k = keys %{$h{n}}", "{ k: Numeric, n: {  } }", "{k=>1,n=>{}}"),
        ("my @k = keys $h{n}->%*", "{ k: Numeric, n: {  } }", "{k=>1,n=>{}}"),
        ("my $c = $#{$h{n}}", "{ k: Numeric, n: Sequence<> }", "{k=>1,n=>[]}"),
        ("my @s = @{$h{n}}[0,1]", "{ k: Numeric, n: Sequence<> }", "{k=>1,n=>[]}"),
        ("my @s = @{$h{n}}{qw(a)}", "{ k: Numeric, n: {  } }", "{k=>1,n=>{}}"),
        ("my @s = $h{n}->@{qw(a b)}", "{ k: Numeric, n: {  } }", "{k=>1,n=>{}}"),
        ("f(@{$h{n}})", "{ k: Numeric, n: Sequence<> }", "{k=>1,n=>[]}"),
        ("chomp(@{$h{n}})", "{ k: Numeric, n: ArrayRef }", "{k=>1,n=>[]}"),
        ("@{$h{n}} = ()", "{ k: Numeric, n: Sequence<> }", "{k=>1,n=>[]}"),
        ("my $t = $h{n}", "{ k: Numeric }", "{k=>1}"),
        ("my $t = join ',', @{$h{n}}", "{ k: Numeric }", "dies: Can't use an undefined value as an ARRAY reference"),
        ("my @x = reverse @{$h{n}}", "{ k: Numeric }", "dies: Can't use an undefined value as an ARRAY reference"),
    ];
    let mut wrong = Vec::new();
    for (line, want, _perl) in rows {
        let src = format!("sub f {{}}\nsub t {{\n    my %h = (k => 1);\n    {line};\n    my $p = %h;\n}}\n");
        let fa = build_fa_from_source(&src);
        let t = fa.inferred_type_via_bag_ctx("%h", crate::model::witnesses::ReadPoint::position(Point { row: 4, column: 13 }), None);
        let got = t.as_ref().map(format_type_shape).unwrap_or_default();
        if got != *want {
            wrong.push(format!("{line}: {got}, want {want}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// A key that may be missing is there once an escape goes through it: Perl
/// made it on the way down. Only the place handed over (`m` in
/// `f($h{n}{m})`) stays unmade.
#[test]
fn an_escape_through_a_maybe_missing_key_makes_it() {
    let rows: &[(&str, &str, &str)] = &[
        ("f($h{n}{m})", "{ k: Numeric, n: { c: Hopefully<Numeric> } }", "{k=>1,n=>{}} or {k=>1,n=>{c=>1}}"),
    ];
    let mut wrong = Vec::new();
    for (line, want, _perl) in rows {
        let src = format!("sub f {{}}\nsub t {{\n    my %h = (k => 1);\n    $h{{n}} = {{ c => 1 }} if $_[0];\n    {line};\n    my $p = %h;\n}}\n");
        let fa = build_fa_from_source(&src);
        let t = fa.inferred_type_via_bag_ctx("%h", crate::model::witnesses::ReadPoint::position(Point { row: 5, column: 13 }), None);
        let got = t.as_ref().map(format_type_shape).unwrap_or_default();
        if got != *want {
            wrong.push(format!("{line}: {got}, want {want}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

/// `no autovivification` leaves a read through a level reading nothing.
#[test]
fn no_autovivification_keeps_a_read_from_vivifying() {
    let src = "sub t {\n    no autovivification;\n    my %h = (k => 1);\n    my $t = exists $h{n}{m};\n    my $p = %h;\n}\n";
    let fa = build_fa_from_source(src);
    let t = fa.inferred_type_via_bag_ctx("%h", crate::model::witnesses::ReadPoint::position(Point { row: 4, column: 13 }), None);
    assert_eq!(t.as_ref().map(format_type_shape).as_deref(), Some("{ k: Numeric }"));
}

/// A scalar a read goes through is vivified for good: past the block that
/// held the read it is the container, not the undef it was declared as.
#[test]
fn a_vivified_scalar_stays_a_container_past_its_block() {
    let src = "sub t {\n    my $x;\n    { my $t = $x->{a}; }\n    my $p = $x;\n}\n";
    let fa = build_fa_from_source(src);
    let t = fa.inferred_type_via_bag_ctx("$x", crate::model::witnesses::ReadPoint::position(Point { row: 3, column: 13 }), None);
    assert_eq!(t.as_ref().map(format_type_shape).as_deref(), Some("{  }"));
}

/// Closing a name group and then a place group drops each one's own copy
/// escape and no other write: the push below once vanished because the
/// second group's escape was found by a position the first group's
/// removal had shifted. Perl 5 (run offline) leaves `%h` as `{k=>1,n=>[1]}`.
#[test]
fn closing_alias_groups_drops_only_their_own_escapes() {
    let src = "sub t {\n    my $x; my $q = $x;\n    my %y; my $u = $y{a};\n    my %h = (k => 1);\n    push @{$h{n}}, 1;\n    my $p = %h;\n}\n";
    let fa = build_fa_from_source(src);
    let t = fa.inferred_type_via_bag_ctx("%h", crate::model::witnesses::ReadPoint::position(Point { row: 5, column: 13 }), None);
    assert_eq!(t.as_ref().map(format_type_shape).unwrap_or_default(), "{ k: Numeric, n: Sequence<Numeric> }");
}

/// `delete` takes the element out of its container, as perl does (each
/// row's last column is what `Data::Dumper` printed under perl 5, run
/// offline): a static key leaves the shape, a computed one may be any key,
/// and the levels above it vivify, since a delete reads through them.
#[test]
fn delete_takes_the_element_out() {
    let rows: &[(&str, &str, &str, &str)] = &[
        ("my %h = (k => 1, n => 2); delete $h{n}", "%h", "{ k: Numeric }", "{k=>1}"),
        ("my %h = (k => 1); delete $h{n}{m}", "%h", "{ k: Numeric, n: {  } }", "{k=>1,n=>{}}"),
        ("my %h = (k => 1); delete $h{n}{m}{o}", "%h", "{ k: Numeric, n: { m: {  } } }", "{k=>1,n=>{m=>{}}}"),
        ("my %h = (k => 1, n => {m => 1, z => 'a'}); delete $h{n}{m}", "%h", "{ k: Numeric, n: { z: String } }", "{k=>1,n=>{z=>'a'}}"),
        ("my %h = (k => 1, n => 2); if ($c) { delete $h{n} }", "%h", "{ k: Numeric, n: Hopefully<Numeric> }", "{k=>1} ($c true), {k=>1,n=>2} ($c false)"),
        ("my %h = (k => 1, n => 2); delete $h{$q}", "%h", "{ k: Hopefully<Numeric>, n: Hopefully<Numeric> }", "{k=>1} ($q = 'n')"),
        ("my $r = {k => 1}; delete $r->{n}{m}", "$r", "{ k: Numeric, n: {  } }", "{k=>1,n=>{}}"),
        ("my $r; delete $r->{n}", "$r", "{  }", "{}"),
        ("my @a = (1, 'x', 2); delete $a[1]", "@a", "Sequence<Numeric, Maybe<Numeric|String>…>", "[1,undef,2]"),
    ];
    let mut wrong = Vec::new();
    for (line, var, want, _perl) in rows {
        let src = format!("sub t {{\n    my ($c, $q) = @_;\n    {line};\n    my $p = 0;\n}}\n");
        let fa = build_fa_from_source(&src);
        let t = fa.inferred_type_via_bag_ctx(var, crate::model::witnesses::ReadPoint::position(Point { row: 3, column: 4 }), None);
        let got = t.as_ref().map(format_type_shape).unwrap_or_default();
        if got != *want {
            wrong.push(format!("{line}: {got}, want {want}"));
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn a_guard_takes_a_guessed_invocant_away_on_its_own_side() {
    // No caller is in hand in a sub's body, so its first argument is
    // guessed to be the invocant. `ref $e eq 'ARRAY'` says what one branch
    // holds, and nothing of the rest of the body.
    let src = "package T;\nsub new { bless {}, shift }\n\
         sub meth { my ($s) = @_; return $s->{x} }\n\
         sub guarded { my ($e) = @_; if (ref $e eq 'ARRAY') { $e; 1 } else { $e; 2 } $e; 3 }\n1;\n";
    let fa = build_fa_from_source(src);
    let class_before = |mark: &str, row: usize, var: &str| {
        let line = src.lines().nth(row).unwrap();
        let col = line[..line.find(mark).unwrap()].rfind(var).unwrap();
        let t = fa.inferred_type_via_bag_ctx(var, crate::model::witnesses::ReadPoint::position(Point { row, column: col }), None);
        t.and_then(|t| t.class_name().map(str::to_string))
    };
    assert_eq!(class_before("->{x}", 2, "$s").as_deref(), Some("T"));
    assert_eq!(class_before("; 1", 3, "$e"), None, "the array side");
    assert_eq!(class_before("; 2", 3, "$e").as_deref(), Some("T"), "the other side");
    assert_eq!(class_before("; 3", 3, "$e").as_deref(), Some("T"), "past the guard");
}

#[test]
fn a_reftype_test_keeps_an_object_on_every_way_past_it() {
    // An object is made of something, so `reftype` answering 'HASH' rules
    // none out, read under the test or past a statement that leaves
    // without it.
    let forms = [
        "if (reftype($o) eq 'HASH') { $o; 1 }",
        "return 1 unless reftype($o) eq 'HASH'; $o; 1",
        "die if !(reftype($o) eq 'HASH'); $o; 1",
        "unless (reftype($o) eq 'HASH') { return 1 } $o; 1",
        "reftype($o) eq 'HASH' or return 1; $o; 1",
    ];
    let mut src = String::from("package T; use Scalar::Util 'reftype';\nsub new { bless {}, shift }\n");
    for (i, form) in forms.iter().enumerate() {
        src.push_str(&format!("sub f{i} {{ my $o = T->new; {form} }}\n"));
    }
    let fa = build_fa_from_source(&src);
    for (row, line) in src.lines().enumerate().skip(2) {
        let column = line.rfind("$o; 1").unwrap();
        let t = fa.inferred_type_via_bag_ctx("$o", crate::model::witnesses::ReadPoint::position(Point { row, column }), None);
        assert_eq!(t.as_ref().and_then(|t| t.class_name()), Some("T"), "{line}: {t:?}");
    }
}

#[test]
fn a_guessed_head_shows_as_the_invocant() {
    // Outline, signature help and the receiver flag answer as the head's
    // type does: a guard in the body changes none of them, and a sub the
    // file only calls plainly has no invocant.
    let src = "package T;\nsub new { bless {}, shift }\n\
               sub meth { my ($s, $y) = @_; return $s->{x} }\n\
               sub guarded { my ($g, $y) = @_; return 1 if ref $g eq 'ARRAY'; $g }\n\
               sub plain { my ($e, $y) = @_; $e }\nplain(1, 2);\n1;\n";
    let fa = build_fa_from_source(src);
    let names = |sub: &str| {
        let sym = fa.symbols().iter().find(|s| s.name == sub).expect(sub);
        fa.params_of(sym).iter().filter(|p| !p.is_invocant()).map(|p| p.name.clone()).collect::<Vec<_>>()
    };
    assert_eq!(names("meth"), ["$y"]);
    assert_eq!(names("guarded"), ["$y"]);
    assert_eq!(names("plain"), ["$e", "$y"]);
    let receiver = |name: &str, row: usize| {
        let col = src.lines().nth(row).unwrap().find(name).unwrap();
        fa.is_receiver_at(name, Point::new(row, col))
    };
    assert!(receiver("$s", 2));
    assert!(receiver("$g", 3));
    assert!(!receiver("$e", 4));
    let arity = |sub: &str| fa.param_arity(fa.symbols().iter().find(|s| s.name == sub).unwrap()).unwrap().total;
    assert_eq!((arity("meth"), arity("guarded"), arity("plain")), (1, 1, 2));
}

#[test]
fn a_package_is_a_class_only_as_the_file_shows_it() {
    // `package T` blesses in one file; another adds `helper` to it. The
    // guess reads only what the sub's own file says of T, so no other
    // file's `bless` (one in a shared `package main`) turns its helpers
    // into methods.
    use std::sync::Arc;
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let class_src = "package T;\nsub new { bless {}, shift }\n1;\n";
    let mut parser = crate::build::builder::create_parser();
    let tree = parser.parse(class_src, None).unwrap();
    let class_fa = crate::build::builder::build(&tree, class_src.as_bytes());
    idx.register_workspace_module(std::path::PathBuf::from("/fake/guess/T.pm"), Arc::new(class_fa));
    let fa = build_fa_from_source("package T;\nsub helper { my ($s) = @_; return $s->{x} }\n1;\n");
    let at = |index| fa.inferred_type_via_bag_ctx("$s", crate::model::witnesses::ReadPoint::position(Point { row: 1, column: 28 }), index);
    assert_eq!(at(None), Some(InferredType::Unknown));
    assert_eq!(at(Some(&idx)), Some(InferredType::Unknown), "another file's `bless` does not count");
}
