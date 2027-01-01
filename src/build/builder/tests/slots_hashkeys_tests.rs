use crate::model::file_analysis::ReceiverPolicy;
use super::*;

// ---- ${@} block-interpolation token-stream bleed recovery (TASK-C / G1) ----
//
// `"${@}"` (the `@` sigil inside `${...}`) mis-lexes: the string's closing
// quote is swallowed, wrapping the rest of the file in an ERROR and dissolving
// every following `sub` into stray tokens — they survive NOWHERE in the tree.
// Source-text recovery inside the ERROR span restores them. See
// docs/parser-shortcomings.md (G1) and docs/adr/error-recovery.md.

fn sub_names(fa: &FileAnalysis) -> Vec<String> {
    fa.symbols()
        .iter()
        .filter(|s| matches!(s.kind, SymKind::Sub | SymKind::Method))
        .map(|s| s.name.clone())
        .collect()
}

#[test]
fn dollar_at_block_interp_bleed_recovers_following_subs() {
    let src = r#"package Foo;
my $x = "err ${@} more text here";
sub alpha { return 1; }
sub beta { return 2; }
sub gamma { my $self = shift; return $self; }
1;
"#;
    let fa = build_fa(src);
    // The bleed produces zero subroutine_declaration_statement nodes; without
    // text recovery this asserts 0 subs.
    let names = sub_names(&fa);
    for want in ["alpha", "beta", "gamma"] {
        assert!(
            names.iter().any(|n| n == want),
            "sub `{want}` must survive the ${{@}} bleed; recovered: {names:?}"
        );
    }
}

#[test]
fn dollar_at_block_interp_recovered_sub_has_correct_position() {
    let src = r#"package Foo;
my $x = "err ${@}";
sub alpha { return 1; }
1;
"#;
    let fa = build_fa(src);
    let alpha = fa
        .symbols()
        .iter()
        .find(|s| s.name == "alpha" && matches!(s.kind, SymKind::Sub))
        .expect("alpha recovered");
    // `sub alpha` is on row 2 (0-based), name token at column 4.
    assert_eq!(alpha.selection_span.start.row, 2, "alpha row");
    assert_eq!(alpha.selection_span.start.column, 4, "alpha name column");
    assert_eq!(alpha.package.as_deref(), Some("Foo"), "alpha package");
}

#[test]
fn dollar_at_block_interp_bleed_keeps_package() {
    // The package statement precedes the bleed and must still be indexed so the
    // recovered subs key under the right package.
    let src = r#"package Net::DNS::RR;
my $e = "${@}in $stmnt\n";
sub new { }
sub decode { }
sub encode { }
1;
"#;
    let fa = build_fa(src);
    assert!(
        fa.symbols()
            .iter()
            .any(|s| s.name == "Net::DNS::RR" && matches!(s.kind, SymKind::Package)),
        "package survives the bleed"
    );
    for want in ["new", "decode", "encode"] {
        assert!(
            fa.symbols().iter().any(|s| s.name == want
                && matches!(s.kind, SymKind::Sub | SymKind::Method)
                && s.package.as_deref() == Some("Net::DNS::RR")),
            "sub `{want}` recovered under Net::DNS::RR"
        );
    }
}

#[test]
fn normal_parse_unaffected_by_error_text_recovery() {
    // Regression: text recovery only runs inside ERROR spans, so a clean file
    // must produce exactly the structurally-parsed subs with no duplicates.
    let src = r#"package Foo;
sub one { 1 }
sub two { 2 }
1;
"#;
    let fa = build_fa(src);
    let mut names = sub_names(&fa);
    names.sort();
    assert_eq!(names, vec!["one".to_string(), "two".to_string()]);
}

#[test]
fn error_text_recovery_does_not_duplicate_a_recovered_sub() {
    // A sub inside an ERROR region must be recovered exactly once even when the
    // structural loop and the text scan could fire on overlapping spans (the
    // row-based dedup guards this). `if (` wraps the trailing sub in an ERROR;
    // the sub mis-parses, so the text scan recovers it — and must do so once.
    let src = "package Foo;\nif (\nsub kept { 1 }\n";
    let fa = build_fa(src);
    let kept: Vec<_> = fa
        .symbols()
        .iter()
        .filter(|s| s.name == "kept" && matches!(s.kind, SymKind::Sub | SymKind::Method))
        .collect();
    assert_eq!(kept.len(), 1, "no duplicate `kept`: {kept:?}");
}

// ---- Typed-slot witness (Field) ----
//
// These exercise the typed half of the hash-key-write seed in isolation:
// build a fixture, then query the `Member{owner, name, Holds}` attachment
// through the registry.

fn slot_type(fa: &FileAnalysis, class: &str, key: &str) -> Option<InferredType> {
    use crate::model::witnesses::{
        BagContext, ReducedValue, ReducerQuery, ReducerRegistry, WitnessAttachment,
    };
    let att = WitnessAttachment::holds_of(class.to_string(), crate::model::file_analysis::MemberSpaces::PER_FAMILY.values, key.to_string());
    let ctx = BagContext {
        file: None,
        asked_in: None,
        scopes: &fa.scopes,
        symbols: fa.symbols(),
        pack: &Default::default(),
        imports: &fa.imports,
        index: crate::model::witnesses::IndexReads::new(None),
        package_parents: &fa.packages,
        rails: &fa.plugin.rails,
        containers: &[],
        plugin_code: crate::model::file_analysis::PluginCode::NONE,
        stands_in: None,
        row_of: None,
        equations: None,
        lattice: crate::model::conventions::lattice_for(&fa.language),

        member_spaces: crate::model::conventions::member_spaces_for(&fa.language),

        variable_holds: crate::model::conventions::conventions_of(&fa.language).variable_holds,
        iteration: &crate::model::conventions::conventions_of(&fa.language).iteration,
    };
    let q = ReducerQuery::new(&att, Some(&ctx));
    let reg = ReducerRegistry::with_defaults();
    match reg.query(&fa.witnesses, &q) {
        ReducedValue::Type(t) => Some(t),
        ReducedValue::Effects(_) | ReducedValue::None => None,
    }
}

#[test]
fn slot_type_single_typed_write() {
    let src = "package Foo;\nsub init {\n  my $self = shift;\n  $self->{h} = Helper->new;\n}\n";
    let fa = build_fa(src);
    let t = slot_type(&fa, "Foo", "h").expect("Member{Foo, h, Holds} should fold");
    assert_eq!(t.class_name(), Some("Helper"), "got {t:?}");
}

#[test]
fn slot_type_two_agreeing_writes() {
    let src = "package Foo;\nsub a {\n  my $self = shift;\n  $self->{h} = Helper->new;\n}\nsub b {\n  my $self = shift;\n  $self->{h} = Helper->new;\n}\n";
    let fa = build_fa(src);
    let t = slot_type(&fa, "Foo", "h").expect("agreeing writes fold to the agreed type");
    assert_eq!(t.class_name(), Some("Helper"), "got {t:?}");
}

#[test]
fn slot_type_two_disagreeing_writes_union() {
    let src = "package Foo;\nsub a {\n  my $self = shift;\n  $self->{h} = Helper->new;\n}\nsub b {\n  my $self = shift;\n  $self->{h} = Other->new;\n}\n";
    let fa = build_fa(src);
    // Disagreeing writes → the union of the written classes.
    let t = slot_type(&fa, "Foo", "h").expect("disagreeing writes fold to their union");
    let InferredType::Union(arms) = &t else { panic!("expected a union, got {t:?}") };
    assert_eq!(arms.iter().filter_map(|a| a.class_name()).collect::<Vec<_>>(), ["Helper", "Other"]);
}

#[test]
fn slot_type_unknown_rhs_is_an_untyped_arm() {
    // `= $param` has no type the file can name, but it is still a write:
    // the build cannot tell it from `= $app->pg->db`, typed in another
    // file, so the edge is written and the slot holds an untyped value —
    // never a guess, and never nothing.
    let src = "package Foo;\nsub init {\n  my $self = shift;\n  my $param = shift;\n  $self->{h} = $param;\n}\n";
    let fa = build_fa(src);
    assert_eq!(slot_type(&fa, "Foo", "h"), Some(InferredType::Unknown));
}

#[test]
fn a_write_typed_elsewhere_still_writes_the_slot_edge() {
    // `$app->pg->db` types only with the index; the build writes the edge
    // anyway, so the slot answers once the reader holds the index.
    let src = "package Foo;\nsub init {\n  my ($self, $app) = @_;\n  $self->{db} = $app->pg->db;\n}\n";
    let fa = build_fa(src);
    // Without the index the write is still an arm: the slot is held, untyped.
    assert_eq!(slot_type(&fa, "Foo", "db"), Some(InferredType::Unknown), "the slot write's edge is in the bag");
}

#[test]
fn slot_type_keyed_by_owner_class() {
    // `$o->{h}` where `$o` is a typed local `Foo` keys the slot by the
    // OWNER's class, distinct from `$self->{h}` of the enclosing package.
    let src = "package Bar;\nsub mk {\n  my $self = shift;\n  my $o = Foo->new;\n  $o->{h} = Helper->new;\n  $self->{h} = Sidecar->new;\n}\n";
    let fa = build_fa(src);
    let foo_h = slot_type(&fa, "Foo", "h").expect("Field keyed by owner class Foo");
    assert_eq!(foo_h.class_name(), Some("Helper"), "got {foo_h:?}");
    // The enclosing-package write lands on Bar, not Foo — no cross-contamination.
    let bar_h = slot_type(&fa, "Bar", "h").expect("Member{Bar, h, Holds} from $self write");
    assert_eq!(bar_h.class_name(), Some("Sidecar"), "got {bar_h:?}");
}

// A hash literal that becomes the object is the object's first slot writes:
// each key of `bless { k => v }` (or of the literal a later-blessed variable
// holds) is read back off the class like `$self->{k} = v`.

#[test]
fn blessed_literal_keys_are_slot_writes() {
    let src = "package K;\nsub new {\n  my ($class) = @_;\n  return bless { name => 'x', items => [] }, $class;\n}\n";
    let fa = build_fa(src);
    let t = slot_type(&fa, "K", "name").expect("Member{K, name, Holds} from the blessed literal");
    assert_eq!(t, InferredType::text("x"), "got {t:?}");
    assert!(slot_type(&fa, "K", "items").is_some(), "the arrayref key is a slot write too");
}

#[test]
fn a_literal_blessed_through_its_variable_writes_the_slots() {
    let src = "package K;\nsub new {\n  my ($class) = @_;\n  my $self = { name => 'x' };\n  return bless $self, $class;\n}\n";
    let fa = build_fa(src);
    let t = slot_type(&fa, "K", "name").expect("Member{K, name, Holds} through $self");
    assert_eq!(t, InferredType::text("x"), "got {t:?}");
}

#[test]
fn a_blessed_literal_read_from_another_package_types_the_key() {
    let src = "package K;\nsub mk { return bless { name => 'x' }, 'K' }\npackage main;\nmy $k = K::mk();\nmy $n = $k->{name};\n";
    let fa = build_fa(src);
    let t = fa.inferred_type_via_bag("$n", Point::new(4, 20)).expect("$n typed off K's slot");
    // Open: a slot takes writes no file in hand makes.
    assert_eq!(t, InferredType::Open(Box::new(InferredType::text("x")), Beside::Anything), "got {t:?}");
}

#[test]
fn an_unblessed_literal_gives_no_class_slots() {
    let src = "package K;\nsub conf {\n  my $h = { name => 'x' };\n  return $h;\n}\n";
    let fa = build_fa(src);
    assert_eq!(slot_type(&fa, "K", "name"), None);
}


#[test]
fn test_braced_invocant_bless_is_receiver_poly() {
    // The braced spelling `${self}` / `${class}` must be recognized as the
    // receiver-polymorphic ctor idiom (canonical varname, not raw `$self` text).
    let fa = build_fa(
        "package Base;\nsub new { my $class = shift; bless {}, ref ${class} || ${class} }\npackage Child;\nuse parent -norequire, 'Base';\n",
    );
    assert_eq!(
        fa.find_method_return_type("Child", "new", None, Some(0)),
        Some(InferredType::ClassName("Child".into())),
        "braced-self inherited ctor must type Child->new as Child"
    );
    // a real deref `bless {}, ${$ref}` is NOT receiver-poly -> not Child
    let fa2 = build_fa(
        "package Base;\nsub new { my $ref = \\'X'; bless {}, ${$ref} }\npackage Child;\nuse parent -norequire, 'Base';\n",
    );
    assert_ne!(
        fa2.find_method_return_type("Child", "new", None, Some(0)),
        Some(InferredType::ClassName("Child".into())),
        "a sigil-deref bless target must NOT be treated as the receiver"
    );
}

#[test]
fn test_super_new_types_to_calling_class() {
    // `$self->SUPER::new` looks `new` up on the parent (`Base`), but `Base::new`
    // is receiver-polymorphic (`bless {}, ref $class || $class`), so it blesses
    // into the SUBCLASS — `Child::new` must return `Child`, not `Base`. And a
    // `clone` that calls `$self->new` composes through the SUPER hop back to
    // `Child`.
    let fa = build_fa(
        "package Base;\nsub new { my $class = shift; bless {}, ref $class || $class }\nsub parse { $_[0] }\npackage Child;\nuse parent -norequire, 'Base';\nsub new { my $self = shift; @_ > 1 ? $self->SUPER::new->parse(@_) : $self->SUPER::new }\nsub clone { my $self = shift; my $c = $self->new; @$c{qw(a)} = (1); return $c }\n",
    );
    assert_eq!(
        fa.find_method_return_type("Child", "new", None, Some(0)),
        Some(InferredType::ClassName("Child".into())),
        "SUPER::new on a receiver-polymorphic parent ctor blesses into the subclass"
    );
    assert_eq!(
        fa.find_method_return_type("Child", "clone", None, Some(0)),
        Some(InferredType::ClassName("Child".into())),
        "clone's $self->new composes through the SUPER hop back to the subclass"
    );
}

#[test]
fn test_fq_method_call_dispatches_from_named_class() {
    // `$obj->Maker::build()` is a fully-qualified method call: Perl dispatches
    // `build` from `Maker`, NOT from the invocant's class. `Maker::build` is
    // receiver-polymorphic (returns the invocant's class), so the FQ call types
    // to `Invoker` (the invocant). If we wrongly dispatched from the invocant's
    // class, we'd pick `Invoker::build` → `Numeric` — so asserting `Invoker`
    // also proves the named class won.
    let fa = build_fa(
        "package Maker;\nsub build { my $class = shift; return bless {}, ref $class || $class }\npackage Invoker;\nsub new { my $c = shift; return bless {}, ref $c || $c }\nsub build { return 42 }\npackage main;\nmy $obj = Invoker->new;\nmy $r = $obj->Maker::build();\n",
    );
    assert_eq!(
        fa.inferred_type_via_bag("$r", Point::new(7, 4)),
        Some(InferredType::ClassName(ObjectOf::exactly("Invoker"))),
        "FQ call dispatches build from Maker (receiver-poly → invocant), not from Invoker"
    );
}

#[test]
fn test_bless_return_strands_class_arg_recovered() {
    // tree-sitter-perl strands the class arg of `return bless {BLOCK}, CLASS`
    // (the brace block greedily ends the parenless call). We splice it back, so
    // the foreign literal class is honored instead of falling to the enclosing
    // package.
    let lit = build_fa("package P;\nsub make { return bless {}, 'Widget' }\n");
    assert_eq!(
        lit.find_method_return_type("P", "make", None, Some(0)),
        Some(InferredType::ClassName(ObjectOf::exactly("Widget"))),
        "return bless {{}}, 'Widget' must type to Widget, not the enclosing package"
    );
    // The receiver-polymorphic spelling with `return` is the common inherited
    // ctor — recovery makes it ReceiverOr so a subclass types to itself.
    let poly = build_fa(
        "package Base;\nsub new { my $class = shift; return bless {}, ref $class || $class }\npackage Child;\nuse parent -norequire, 'Base';\nsub make { my $self = shift; return $self->new }\n",
    );
    assert_eq!(
        poly.find_method_return_type("Child", "make", None, Some(0)),
        Some(InferredType::ClassName("Child".into())),
        "inherited receiver-poly ctor (return bless {{}}, ref $class || $class) types to the subclass"
    );
}

#[test]
fn test_bless_positional_self_is_receiver() {
    // `$_[0]` is the positional spelling of the invocant — a receiver-poly ctor
    // written `bless {}, ref $_[0] || $_[0]` types to the calling subclass.
    let fa = build_fa(
        "package Base;\nsub new { return bless {}, ref $_[0] || $_[0] }\npackage Child;\nuse parent -norequire, 'Base';\nsub make { my $self = shift; return $self->new }\n",
    );
    assert_eq!(
        fa.find_method_return_type("Child", "make", None, Some(0)),
        Some(InferredType::ClassName("Child".into())),
        "bless {{}}, ref $_[0] || $_[0] is receiver-polymorphic via the positional self"
    );
}

/// `${sner}->thing` is `$sner->thing` — the grammar's `varname` child
/// excludes the braces, and the ref records the canonical sigiled name so
/// invocant-class resolution hits the variable's bag key. A deref block
/// (`${$ref}`) has no bare varname and must keep its raw text (no false
/// canonicalization).
#[test]
fn braced_scalar_invocant_canonicalizes_and_resolves() {
    let src = "\
package main;
my $sner = Foo->new;
${sner}->thing;
my $ref = \\$sner;
${$ref}->other;
";
    let fa = build_fa(src);
    let thing = fa
        .refs()
        .iter()
        .find(|r| r.target_name == "thing")
        .expect("MethodCall ref for thing");
    let RefKind::MethodCall { ref invocant, .. } = thing.kind else {
        panic!("expected MethodCall, got {:?}", thing.kind);
    };
    assert_eq!(invocant.as_name().unwrap(), "$sner");
    assert_eq!(
        fa.receiver_classes(thing, None, ReceiverPolicy::Navigate).single().map(str::to_string).as_deref(),
        Some("Foo"),
        "braced spelling resolves through the variable's type",
    );

    let other = fa
        .refs()
        .iter()
        .find(|r| r.target_name == "other")
        .expect("MethodCall ref for other");
    let RefKind::MethodCall { ref invocant, .. } = other.kind else {
        panic!("expected MethodCall, got {:?}", other.kind);
    };
    assert_eq!(*invocant, crate::model::conventions::Invocant::Expr, "a deref block is no name");
}

/// `my $c = 'Counter'; $c->bump` — a scalar invocant holding a const-folded
/// string dispatches on that class (the same fold dynamic method names use,
/// on the other slot of the arrow). Walk-time `invocant_class` pins it, so
/// class-scoped refs/rename see the call without inference.
#[test]
fn const_folded_scalar_invocant_pins_class() {
    let src = "\
package Counter;
sub bump { 1 }
package main;
my $c = 'Counter';
$c->bump;
";
    let fa = build_fa(src);
    let bump = fa
        .refs()
        .iter()
        .find(|r| r.target_name == "bump" && matches!(r.kind, RefKind::MethodCall { .. }))
        .expect("MethodCall ref for bump");
    assert_eq!(
        fa.receiver_classes(bump, None, ReceiverPolicy::Navigate).single().map(str::to_string).as_deref(),
        Some("Counter"),
        "const-folded invocant should dispatch on Counter",
    );
}

/// `field $x :param :reader` is one renameable entity: the field variable,
/// the constructor key, and the reader-method calls rewrite together,
/// from WHICHEVER spelling the cursor is on — and the `$` sigil survives
/// (edits cover only the bare name).
#[test]
fn corinna_field_group_rename_ties_all_spellings() {
    let src = "\
use v5.38;
class Point {
    field $x :param :reader;
    field $y :param;
    method magnitude () { return sqrt($x**2 + $y**2); }
}
my $p = Point->new(x => 3, y => 4);
my $val = $p->x;
";
    let fa = build_fa(src);
    let find = |row: usize, col: usize| {
        fa.rename_at(Point::new(row, col), "coord")
            .map(|mut v| {
                v.sort_by_key(|(s, _)| (s.start.row, s.start.column));
                v
            })
            .expect("rename produces edits")
    };
    // Expected spellings of `x`: field decl (2), body use (4), ctor key (6),
    // reader call (7).
    let from_decl = find(2, 11);
    let rows: Vec<usize> = from_decl.iter().map(|(s, _)| s.start.row).collect();
    assert_eq!(rows, vec![2, 4, 6, 7], "decl rename covers all spellings: {:?}", from_decl);
    // Sigil survives: the decl edit starts AFTER the `$`.
    assert_eq!(from_decl[0].0.start.column, 11);
    assert!(from_decl.iter().all(|(_, t)| t == "coord"));

    // Same union from the constructor key and from the body use.
    assert_eq!(find(6, 19), from_decl, "ctor-key rename == decl rename");
    assert_eq!(find(4, 39), from_decl, "body-use rename == decl rename");

    // `$y` is untouched by `$x`'s group.
    assert!(
        !from_decl.iter().any(|(s, _)| s.start.row == 3),
        "y's decl must not be in x's group"
    );

    // A `:param`-less field still renames as a plain group (no keys).
    let src2 = "\
use v5.38;
class Q {
    field $label = \"q\";
    method tag () { return $label; }
}
my $q = Q->new();
";
    let fa2 = build_fa(src2);
    let edits = fa2.rename_at(Point::new(2, 11), "name").expect("plain field renames");
    assert_eq!(edits.len(), 2, "decl + body use only: {:?}", edits);
}

/// Moo `has name` is the same one-entity story as a Corinna field: the
/// decl token, accessor calls, and constructor keys rename together from
/// whichever spelling the cursor is on.
#[test]
fn moo_attr_group_rename_ties_all_spellings() {
    let src = "\
package Widget;
use Moo;
has size => (is => 'ro');
sub describe { my ($self) = @_; return $self->size; }
package main;
my $w = Widget->new(size => 3);
my $s = $w->size;
";
    let fa = build_fa(src);
    let find = |row: usize, col: usize| {
        fa.rename_at(Point::new(row, col), "extent")
            .map(|mut v| {
                v.sort_by_key(|(s, _)| (s.start.row, s.start.column));
                v
            })
            .expect("rename produces edits")
    };
    // Spellings of `size`: has decl (2), accessor call in describe (3),
    // ctor key (5), accessor call (6).
    let from_decl = find(2, 5);
    let rows: Vec<usize> = from_decl.iter().map(|(s, _)| s.start.row).collect();
    assert_eq!(rows, vec![2, 3, 5, 6], "decl rename covers all spellings: {:?}", from_decl);

    assert_eq!(find(5, 21), from_decl, "ctor-key rename == decl rename");
    assert_eq!(find(3, 47), from_decl, "accessor-call rename == decl rename");
}

/// Plugin-enrolled mapped members: `predicate => 1` synthesizes
/// `has_size`, whose name DERIVES from the attr. Renaming the attr from
/// any spelling re-derives the predicate (`has_size` → `has_extent`) at
/// its call sites, and references include them. A name-mapped member
/// never double-edits the shared decl token.
#[test]
fn moo_mapped_predicate_joins_group_rename() {
    let src = "\
package Widget;
use Moo;
has size => (is => 'ro', predicate => 1);
package main;
my $w = Widget->new(size => 3);
if ($w->has_size) { print $w->size; }
";
    let fa = build_fa(src);
    let edits = fa
        .rename_at(Point::new(2, 5), "extent")
        .expect("rename produces edits");
    // The predicate call site is re-derived, not bare-replaced.
    let predicate_edit = edits
        .iter()
        .find(|(s, _)| s.start.row == 5 && s.start.column == 8)
        .expect("has_size call edited");
    assert_eq!(predicate_edit.1, "has_extent");
    // Everything else gets the bare name (decl, ctor key, accessor call).
    assert!(
        edits.iter().filter(|(_, t)| t == "extent").count() >= 3,
        "bare spellings renamed too: {:?}",
        edits,
    );
    // No span is edited twice.
    let mut spans: Vec<_> = edits.iter().map(|(s, _)| (s.start.row, s.start.column)).collect();
    spans.sort();
    spans.dedup();
    assert_eq!(spans.len(), edits.len(), "no duplicate-span edits: {:?}", edits);

    // References from the attr decl include the predicate call.
    let refs = fa.find_references(Point::new(2, 5), None);
    assert!(
        refs.iter().any(|s| s.start.row == 5 && s.start.column == 8),
        "references include has_size call: {:?}",
        refs,
    );
}

// ---- Tier 2 nested-hashkey: structurally-typed hash literals ----

/// `{ host => 'x', port => 5432 }` carries per-key types; `->{key}`
/// narrows through assignments and direct nesting; a spread flips the
/// shape open (unknown keys aren't claimable misses either way, but the
/// shape records it for future diagnostics).
#[test]
fn hash_literal_structural_typing_and_narrowing() {
    let src = "\
my $config = { db => { host => 'localhost', port => 5432 }, debug => 1 };
my $db = $config->{db};
my $host = $db->{host};
my $port = $config->{db}->{port};
my $open = { %$config, extra => 'x' };
";
    let fa = build_fa(src);

    // The literal's own structure.
    let cfg = fa
        .inferred_type_via_bag("$config", Point::new(1, 0))
        .expect("$config typed");
    let db_ty = cfg.key_value("db").expect("db key present").expect("db value typed");
    assert!(
        matches!(db_ty, InferredType::HashWithKeys { rest: None, .. }),
        "nested literal rides the value slot: {:?}",
        db_ty,
    );
    assert_eq!(cfg.key_value("typo"), Some(Some(InferredType::Undef)), "closed shape: an unknown key reads absent");

    // Narrowing through an assignment hop.
    let db = fa
        .inferred_type_via_bag("$db", Point::new(2, 0))
        .expect("$db typed from ->{db}");
    assert!(matches!(db, InferredType::HashWithKeys { .. }), "got {:?}", db);
    let host = fa
        .inferred_type_via_bag("$host", Point::new(3, 0))
        .expect("$host typed from ->{host}");
    // `$db` shares the hash `$config->{db}` holds and nothing else takes
    // it, so a write through either name lands on both and none was made.
    assert_eq!(host, InferredType::text("localhost"));

    // Direct double-drill, no intermediate variable.
    let port = fa
        .inferred_type_via_bag("$port", Point::new(4, 0))
        .expect("$port typed from ->{db}->{port}");
    assert_eq!(port, InferredType::Numeric);

    // A spread merges the keys of what it spreads.
    let merged = fa
        .inferred_type_via_bag("$open", Point::new(5, 0))
        .expect("$open typed");
    let InferredType::HashWithKeys { keys, rest: None, .. } = &merged else { panic!("a closed merge: {merged:?}") };
    let names: Vec<&str> = keys.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(names, ["db", "debug", "extra"]);
}

/// Mutation extension: a `$v->{k} = …` write EXTENDS a closed shape (the
/// key joins the list, value typed from the RHS, `open` preserved); past a
/// conditional write the join keeps the key as one some path holds; a
/// dynamic-key write opens the shape. Reads before the write keep the
/// original shape.
#[test]
fn mutation_extension_on_closed_shapes() {
    let src = "\
my $ext = { host => 'x' };
my $before = $ext->{host};
$ext->{added} = 42;
my $after = $ext->{added};
my $cond = { host => 'x' };
$cond->{maybe} = 1 if $ENV{X};
my $dyn = { host => 'x' };
$dyn->{$ENV{K}} = 1;
";
    let fa = build_fa(src);

    // Before the write: the literal's own closed single-key shape.
    let t0 = fa.inferred_type_via_bag("$ext", Point::new(1, 0)).expect("$ext typed");
    assert!(
        matches!(&t0, InferredType::HashWithKeys { keys, rest: None, .. } if keys.len() == 1),
        "pre-write shape: {:?}",
        t0,
    );

    // After: extended, still closed, value typed from the RHS.
    let t1 = fa.inferred_type_via_bag("$ext", Point::new(3, 0)).expect("$ext typed");
    let InferredType::HashWithKeys { keys, rest: None, .. } = &t1 else {
        panic!("post-write shape: {:?}", t1)
    };
    assert_eq!(keys.len(), 2, "{:?}", keys);
    assert_eq!(keys[0].0, "added");
    assert_eq!(keys[0].1.as_deref(), Some(&InferredType::Numeric));
    let after = fa.inferred_type_via_bag("$after", Point::new(4, 0)).expect("$after typed");
    assert_eq!(after, InferredType::Numeric, "read drills the extended key");

    // Conditional write → the key is one some path holds.
    let tc = fa.inferred_type_via_bag("$cond", Point::new(6, 0)).expect("$cond typed");
    assert!(matches!(tc, InferredType::HashWithKeys { rest: None, .. }), "conditional write: {:?}", tc);
    assert_eq!(tc.key_value("maybe"), Some(Some(InferredType::Hopefully(Box::new(InferredType::Numeric)))));

    // Dynamic key → open.
    let td = fa.inferred_type_via_bag("$dyn", Point::new(8, 0)).expect("$dyn typed");
    assert!(
        matches!(td, InferredType::HashWithKeys { rest: Some(_), .. }),
        "dynamic key opens: {:?}",
        td,
    );
}

/// Writes that are not a plain `$v->{k} = …` still land their key: `++`, a
/// list-assignment target, a deref Perl autovivifies through, and a nested
/// write, which extends the inner shape it lands in (an object's slot
/// included, which no longer reads as just its literal).
#[test]
fn in_place_and_nested_writes_extend_shapes() {
    let src = "\
package T;
sub a {
    my $h = { a => { x => 1 } };
    $h->{a}{y} = 'v';
    push @{$h->{list}}, 1;
    $h->{n}++;
    ($h->{o}) = (1);
    @{$h->{arr}} = ();
    return $h;
}
sub b {
    my $self = shift;
    $self->{s} = { x => 1 };
    $self->{s}{z} = 1;
    return $self->{s};
}
";
    let fa = build_fa(src);
    let t = fa.inferred_type_via_bag("$h", Point::new(8, 0)).expect("$h typed");
    let InferredType::HashWithKeys { keys, rest: None, .. } = &t else { panic!("shape: {:?}", t) };
    let names: Vec<&str> = keys.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(names, ["a", "arr", "list", "n", "o"]);
    let Some(InferredType::HashWithKeys { keys: inner, rest: None, .. }) = keys[0].1.as_deref() else {
        panic!("inner shape: {:?}", keys[0].1)
    };
    assert_eq!(inner.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>(), ["x", "y"]);
    assert_eq!(inner[1].1.as_deref(), Some(&InferredType::text("v")));
    let slot = fa
        .sub_return_type_local("b")
        .expect("slot typed");
    assert!(slot.closed_keys_lacking("z").is_none(), "slot still closed without z: {:?}", slot);
}

#[test]
fn list_assignment_slots_bind_element_targets() {
    // Each target of a list assignment takes its own slot: an element
    // target before `$x` doesn't shift `$x` onto its value, and the
    // element's key gets the slot's value, from a literal list or from
    // element N of any other right-hand side.
    let src = "\
package T;
sub pair { return (1, 'w') }
sub a {
    my $h = {};
    my ($x, $y);
    ($h->{a}, $x) = (1, 'str');
    ($h->{b}, $h->{c}) = pair();
    (my @all, $h->{d}) = (1, 2);
    $y = $h->{c};
    return $h;
}
";
    let fa = build_fa(src);
    let at = |v: &str| fa.inferred_type_via_bag(v, Point::new(9, 0));
    assert_eq!(at("$x"), Some(InferredType::text("str")));
    assert_eq!(at("$y"), Some(InferredType::text("w")));
    let t = at("$h").expect("$h typed");
    let InferredType::HashWithKeys { keys, .. } = &t else { panic!("shape: {:?}", t) };
    let got: Vec<(&str, Option<&InferredType>)> = keys.iter().map(|(k, v)| (k.as_str(), v.as_deref())).collect();
    assert_eq!(
        got,
        [
            ("a", Some(&InferredType::Numeric)),
            ("b", Some(&InferredType::Numeric)),
            ("c", Some(&InferredType::text("w"))),
            ("d", None),
        ]
    );
}

#[test]
fn nested_writes_descend_mixed_hash_and_array_hops() {
    // A write path walks hash keys and static indexes alike: each hop
    // extends the shape it lands in, whether a keyed hash or a tuple slot,
    // and a missing level autovivifies as a closed shape of just the path.
    let src = "\
package T;
sub a {
    my $h = { list => [ { n => 1 } ], tail => [ 1 ] };
    $h->{list}[0]{m} = 'x';
    $h->{new}{deep} = 'z';
    $h->{rows}[0]{id} = 1;
    my $v = [ { a => 1 }, 2 ];
    $v->[0]{b} = 'y';
    $v->[2] = 3;
    $h->{cells}[0] = opaque();
    $v->[3] = opaque();
    $h->{sparse}[2] = 1;
    $h->{tail}[4] = 1;
    return;
}
";
    let fa = build_fa(src);
    let at = |v: &str| fa.inferred_type_via_bag(v, Point::new(13, 0));
    let keys_of = |t: &InferredType| match t {
        InferredType::HashWithKeys { keys, .. } => keys.iter().map(|(k, _)| k.clone()).collect::<Vec<_>>(),
        other => panic!("not a keyed hash: {:?}", other),
    };
    let h = at("$h").expect("$h typed");
    let InferredType::HashWithKeys { keys, .. } = &h else { panic!("$h: {:?}", h) };
    let key = |name: &str| keys.iter().find(|(k, _)| k == name).and_then(|(_, v)| v.as_deref());
    let Some(InferredType::Sequence(list)) = key("list") else { panic!("list: {:?}", key("list")) };
    assert_eq!(keys_of(&list.slots()[0]), ["m", "n"]);
    let new = key("new").expect("new vivified");
    assert_eq!(new.closed_keys_lacking("deep"), None, "{:?}", new);
    let InferredType::HashWithKeys { keys: deep, rest: None, .. } = new else { panic!("new: {:?}", new) };
    assert_eq!(deep[0].1.as_deref(), Some(&InferredType::text("z")));
    let Some(InferredType::Sequence(rows)) = key("rows") else { panic!("rows: {:?}", key("rows")) };
    assert_eq!(keys_of(&rows.slots()[0]), ["id"]);
    // An untyped value still makes the slot: a tuple has no untyped slot,
    // so it holds `Unknown`.
    assert_eq!(key("cells"), Some(&InferredType::Sequence(crate::model::file_analysis::Seq::tuple(vec![InferredType::Unknown].into(), crate::model::file_analysis::ListForm::Ref))));
    // A write past the end of a list keeps every slot it held, and its
    // tail repeats the value and the undef padding.
    let padded = InferredType::Sequence(crate::model::file_analysis::Seq::new(
        vec![Held::new(InferredType::Numeric)],
        vec![Held::new(InferredType::Optional(Box::new(InferredType::Numeric)))],
        crate::model::file_analysis::ListForm::Ref,
    ));
    // Made by the write, a list of what it holds.
    assert_eq!(key("sparse"), Some(&InferredType::list_of(InferredType::Numeric, crate::model::file_analysis::ListForm::Ref)));
    assert_eq!(key("tail"), Some(&padded));
    let v = at("$v").expect("$v typed");
    let InferredType::Sequence(seq) = &v else { panic!("$v: {:?}", v) };
    let slots = seq.slots();
    assert_eq!(slots.len(), 4, "{:?}", slots);
    assert_eq!(keys_of(&slots[0]), ["a", "b"]);
    assert_eq!(slots[2], InferredType::Numeric);
    assert_eq!(slots[3], InferredType::Unknown);
}

/// The literal-hash spelling: `my %h = (k => v)` types through the
/// same shape builder as the hashref literal, `$h{k}` projects off
/// `%h` (the canonical container name), mutation extension applies,
/// and spreads — arrays included (`@_`) — flip the shape open.
#[test]
fn literal_hash_structural_typing() {
    let src = "\
my %config = (host => 'x', port => 5432);
my $v = $config{host};
$config{added} = 42;
my $a = $config{added};
my %spread = (default => 1, @_);
";
    let fa = build_fa(src);
    let t = fa.inferred_type_via_bag("%config", Point::new(1, 0)).expect("%config typed");
    assert!(
        matches!(&t, InferredType::HashWithKeys { keys, rest: None, .. } if keys.len() == 2),
        "literal-list shape: {:?}",
        t,
    );
    let v = fa.inferred_type_via_bag("$v", Point::new(2, 0)).expect("$v typed");
    assert_eq!(v, InferredType::text("x"), "container-form read projects");
    let t2 = fa.inferred_type_via_bag("%config", Point::new(3, 0)).expect("%config typed");
    assert!(
        matches!(&t2, InferredType::HashWithKeys { keys, rest: None, .. } if keys.len() == 3),
        "write extends: {:?}",
        t2,
    );
    let a = fa.inferred_type_via_bag("$a", Point::new(4, 0)).expect("$a typed");
    assert_eq!(a, InferredType::Numeric, "extended key value type");
    let sp = fa.inferred_type_via_bag("%spread", Point::new(5, 0)).expect("%spread typed");
    assert!(
        matches!(sp, InferredType::HashWithKeys { rest: Some(_), .. }),
        "array spread opens: {:?}",
        sp,
    );
}

/// Slice writes — sigil (`@h{…}`), postfix deref (`$r->@{…}`), and
/// sigil deref (`@$s{…}`) — land several keys at once: each records an
/// open-switching KeyWrite, so the closed shape widens instead of
/// claiming the written keys as misses.
#[test]
fn slice_writes_open_closed_shapes() {
    let src = "\
my %h = (a => 1);
@h{qw(b c)} = (1, 2);
my $r = { a => 1 };
$r->@{qw(d e)} = (3, 4);
my $s = { a => 1 };
@$s{qw(f g)} = (5, 6);
";
    let fa = build_fa(src);
    for (var, line) in [("%h", 2), ("$r", 4), ("$s", 6)] {
        let t = fa
            .inferred_type_via_bag(var, Point::new(line, 0))
            .unwrap_or_else(|| panic!("{var} typed"));
        assert!(
            matches!(t, InferredType::HashWithKeys { rest: Some(_), .. }),
            "slice write opens {var}: {:?}",
            t,
        );
    }
}

/// Sequence slot writes: a direct `$v->[N] = …` retypes the in-bounds slot
/// from the RHS; a write at exactly `len` appends; past a conditional write
/// the slot holds what either path left there: two lists of one length
/// join slot by slot.
#[test]
fn sequence_index_writes_retype_and_append() {
    let src = "\
my $t = [1, 'x'];
$t->[0] = 'str';
$t->[2] = 99;
my $a = $t->[0];
my $b = $t->[2];
my $c = [1];
$c->[0] = 'maybe' if $ENV{X};
";
    let fa = build_fa(src);
    let t = fa.inferred_type_via_bag("$t", Point::new(3, 0)).expect("$t typed");
    let InferredType::Sequence(seq) = &t else { panic!("{:?}", t) };
    let elems = seq.slots();
    assert_eq!(
        elems.as_slice(),
        &[InferredType::text("str"), InferredType::text("x"), InferredType::Numeric],
        "slot 0 retyped, slot 2 appended",
    );
    let a = fa.inferred_type_via_bag("$a", Point::new(4, 0)).expect("$a typed");
    assert_eq!(a, InferredType::text("str"));
    let b = fa.inferred_type_via_bag("$b", Point::new(5, 0)).expect("$b typed");
    assert_eq!(b, InferredType::Numeric);
    let c = fa.inferred_type_via_bag("$c", Point::new(7, 0)).expect("$c typed");
    assert_eq!(crate::model::file_analysis::format_type_shape(&c), "Sequence<Numeric|'maybe'>", "both paths");
}

/// Sub-return literals narrow at call sites: `cfg()->{host}` → String.
#[test]
fn hash_literal_narrows_through_sub_return() {
    let src = "\
sub cfg { return { host => 'x', port => 1 } }
my $h = cfg()->{host};
";
    let fa = build_fa(src);
    let h = fa
        .inferred_type_via_bag("$h", Point::new(2, 0))
        .expect("$h typed through cfg()->{host}");
    assert_eq!(h, InferredType::text("x"));
}

// ---- Tier 3 nested-hashkey: array element narrowing + mixed drill ----

/// `->[N]` projects array-literal element types (tuple semantics — the
/// heterogeneous case answers per index, better than bailing), and the
/// mixed drill `$obj->{users}->[0]->{name}` chains hash narrowing →
/// element projection → hash narrowing end-to-end.
#[test]
fn array_element_narrowing_and_mixed_drill() {
    let src = "\
my $x = [1, 'a'];
my $n = $x->[0];
my $s = $x->[1];
my $obj = { users => [ { name => 'A', id => 1 } ] };
my $name = $obj->{users}->[0]->{name};
my $id = $obj->{users}->[0]->{id};
";
    let fa = build_fa(src);
    assert_eq!(
        fa.inferred_type_via_bag("$n", Point::new(2, 0)),
        Some(InferredType::Numeric),
        "heterogeneous tuple projects per index",
    );
    assert_eq!(
        fa.inferred_type_via_bag("$s", Point::new(3, 0)),
        Some(InferredType::text("a")),
    );
    assert_eq!(
        fa.inferred_type_via_bag("$name", Point::new(5, 0)),
        Some(InferredType::text("A")),
        "mixed drill end-to-end",
    );
    assert_eq!(
        fa.inferred_type_via_bag("$id", Point::new(6, 0)),
        Some(InferredType::Numeric),
    );
}

/// Out-of-range and unknown-element honesty: `->[7]` of a 2-tuple is
/// None; a literal with an untypable element degrades to plain ArrayRef
/// (no per-slot claims).
#[test]
fn array_element_narrowing_negative_space() {
    let src = "\
my $x = [1, 'a'];
my $oob = $x->[7];
my $mixed = [1, some_call()];
";
    let fa = build_fa(src);
    assert_eq!(
        fa.inferred_type_via_bag("$oob", Point::new(2, 0)),
        Some(InferredType::Undef),
        "past the end of an exact tuple reads undef",
    );
    let m = fa.inferred_type_via_bag("$mixed", Point::new(3, 0));
    let InferredType::Sequence(seq) = m.expect("typed") else {
        panic!("a literal is a sequence")
    };
    // The call is one entry at build, measured at the read; an untyped
    // element is an unknown slot, never the end of the literal's type.
    assert_eq!(
        seq.slots()
            .iter()
            .map(|h| h.open().into_owned())
            .collect::<Vec<_>>(),
        [InferredType::Numeric, InferredType::Unknown]
    );
}

/// `with map "Prefix::$_", qw/A B/` — the string-template map over a
/// literal list folds statically: role parents land (resolution walks
/// them) with per-word spans (goto-def on each qw word). The crm
/// role-graph idiom.
#[test]
fn map_built_role_parents() {
    let src = "\
package My::Class;
use Moo;
with map \"My::Roles::$_\", qw/Alpha Beta/;
";
    let fa = build_fa(src);
    let parents = fa.declared_parents("My::Class");
    assert_eq!(
        parents,
        &["My::Roles::Alpha".to_string(), "My::Roles::Beta".to_string(), "Moo::Object".to_string()],
    );
}

/// `map BLOCK LIST` — the block spelling of the same template map (at
/// least as idiomatic as the expression form). The callback is a real
/// `block` node; the fold descends to its tail expression, and a tail
/// scalar bound exactly once by `my $x = TEMPLATE` chases to the
/// template. A re-assigned binding is an honest miss — no fold beats a
/// wrong parent.
#[test]
fn map_block_built_role_parents() {
    let src = "\
package My::Class;
use Moo;
with map { \"My::Roles::$_\" } qw/Alpha Beta/;
";
    let fa = build_fa(src);
    assert_eq!(
        fa.declared_parents("My::Class"),
        &["My::Roles::Alpha".to_string(), "My::Roles::Beta".to_string(), "Moo::Object".to_string()],
    );

    let src = "\
package My::Stmt;
use Moo;
with map { my $n = \"My::Roles::$_\"; $n } qw/Alpha Beta/;
";
    let fa = build_fa(src);
    assert_eq!(
        fa.declared_parents("My::Stmt"),
        &["My::Roles::Alpha".to_string(), "My::Roles::Beta".to_string(), "Moo::Object".to_string()],
    );

    let src = "\
package My::Reassigned;
use Moo;
with map { my $n = \"My::Roles::$_\"; $n = lc $n; $n } qw/Alpha Beta/;
";
    let fa = build_fa(src);
    assert_eq!(
        fa.declared_parents("My::Reassigned"),
        &["Moo::Object".to_string()],
        "re-assigned tail binding must not fold to a wrong parent",
    );
}

/// `require Foo::Bar;` — the bareword module form gets the same
/// PackageRef the `use` path emits (rule #7) plus a binds-nothing
/// Import row so @INC resolution sees the module. `require VERSION`
/// is a different node kind and must emit neither.
#[test]
fn require_bareword_module_ref() {
    let src = "\
package My::User;
require Some::Module;
require 5.010;
require v5.36;
";
    let fa = build_fa(src);
    assert!(
        fa.refs()
            .iter()
            .any(|r| r.target_name == "Some::Module" && matches!(r.kind, RefKind::PackageRef)),
        "bareword require emits a PackageRef",
    );
    let imp: Vec<_> =
        fa.imports.iter().filter(|i| i.module_name == "Some::Module").collect();
    assert_eq!(imp.len(), 1, "one Import row for the required module");
    assert!(imp[0].empty_import, "require binds nothing — the `use Foo ()` shape");
    assert!(imp[0].imported_symbols().is_empty());
    assert!(
        !fa.refs().iter().any(|r| r.target_name.contains("5.010")
            || r.target_name.contains("v5.36")),
        "version asserts must not mint module refs",
    );
}

/// A bareword naming an in-scope sub IS a call (Perl prefers the
/// defined sub over the class-name reading), so value-position
/// barewords get the full function treatment: a FunctionCall ref per
/// site — hover/goto-def/references/rename ride it. The declaration
/// name slot gets none, and a bareword nothing declares is recorded
/// but calls nothing.
#[test]
fn bareword_promotes_to_function_ref() {
    let src = "\
sub get_config { return { host => 1 } }
my $a = get_config;
my $b = get_config->{host};
my @l = (get_config, 1);
my $f = UNRESOLVED_BAREWORD_FH;
";
    let fa = build_fa(src);
    let call_refs: Vec<_> = fa
        .refs()
        .iter()
        .filter(|r| r.target_name == "get_config" && fa.is_function_call(r, None))
        .collect();
    assert_eq!(
        call_refs.len(),
        3,
        "three value-position barewords promote; the decl name does not",
    );
    assert!(call_refs.iter().all(|r| r.kind == RefKind::Bareword), "each is a word");
    let unresolved: Vec<_> = fa.refs().iter().filter(|r| r.target_name == "UNRESOLVED_BAREWORD_FH").collect();
    assert!(
        !unresolved.is_empty() && unresolved.iter().all(|r| r.kind == RefKind::Bareword && !fa.is_function_call(r, None)),
        "an unresolvable bareword is recorded and calls nothing: {unresolved:?}",
    );
}

/// Perl decides a bare word as it compiles it: a sub this file declares
/// counts only once its declaration is complete. Under `strict` the first
/// `later` and the `f` in its own body are "Bareword not allowed".
#[test]
fn bareword_sees_only_subs_declared_before_it() {
    let src = "\
use strict;
my $x = later;
sub later { 1 }
my $y = later;
sub f { my $z = f; 1 }
sub fwd;
my $w = fwd;
sub fwd { 1 }
";
    let fa = build_fa(src);
    let calls = |name: &str| -> Vec<(usize, bool)> {
        fa.refs()
            .iter()
            .filter(|r| r.target_name == name && r.kind == RefKind::Bareword)
            .map(|r| (r.span.start.row, fa.is_function_call(r, None)))
            .collect()
    };
    assert_eq!(calls("later"), vec![(1, false), (3, true)]);
    assert_eq!(calls("f"), vec![(4, false)]);
    // A forward declaration makes the word a call, as Perl reads it.
    assert_eq!(calls("fwd"), vec![(6, true)]);
    assert!(fa.find_definition(tree_sitter::Point::new(1, 9), None).is_none(), "the word before `sub later` names nothing");
    assert!(fa.find_definition(tree_sitter::Point::new(3, 9), None).is_some());
}

/// Mojolicious::Lite topic routes: `under(...)->to('ctrl#…')` sets the
/// implicit base, `group { }` scopes it (an inner `under` applies only
/// within, the outer base restores after), and `->to('#action')`
/// partials on lite verb calls inherit the controller. Every name in
/// the mechanism comes from the mojo-lite plugin's topic_route_dsl
/// manifest; the base write is the plugin's SetRouteBase emission.
#[test]
fn lite_group_under_route_inheritance() {
    let src = "\
use Mojolicious::Lite;
under('/auth')->to('login#check');
group {
  under('/n')->to('notifications#under');
  get('/x')->to('#missing_fnsku');
};
get('/y')->to('#after_group');
";
    let fa = {
        let mut parser = super::create_parser();
        let tree = parser.parse(src, None).unwrap();
        super::build_with_plugins(&tree, src.as_bytes(), super::plugin_registry(crate::model::conventions::PERL_LANGUAGE))
    };
    // The lite verbs are Route's own methods imported as functions, so
    // a route's value reads its class (and the marks its `->to` adds)
    // only through an index that holds Route.
    let idx = crate::index::module_index::stub_index::with_mojo_stubs();
    let invocant_of = |action: &str| -> String {
        fa.refs()
            .iter()
            .find_map(|r| {
                if r.target_name != action {
                    return None;
                }
                // The controller is read off the route value's marks at
                // query time.
                let RefKind::MethodCall { invocant: crate::model::conventions::Invocant::Marked(ref m), .. } = r.kind else { return None };
                Some(format!("{:?}", fa.mark_at(m.value, &m.plugin, &m.key, Some(&idx))))
            })
            .unwrap_or_else(|| panic!("no MethodCall ref for {action}"))
    };
    assert!(
        invocant_of("missing_fnsku").contains("Notifications"),
        "in-group partial inherits the group's under (camelized)",
    );
    assert!(
        invocant_of("after_group").contains("Login"),
        "post-group partial inherits the OUTER under — the group frame popped",
    );
}

/// `plugin 'Thing'` emits a register-anchored MethodCall ref whose
/// bridged token is the plugin name camelized to a class key (already
/// CamelCase here, so it passes through), resolved by `::`-tail +
/// ownership of `register` — namespace-agnostic (Mojolicious::Plugin::*
/// and app-specific namespaces both land).
#[test]
fn lite_plugin_name_emits_register_ref() {
    let src = "\
use Mojolicious::Lite;
plugin 'WasLoaded';
plugin 'Foo::BarBaz';
";
    let fa = {
        let mut parser = super::create_parser();
        let tree = parser.parse(src, None).unwrap();
        super::build_with_plugins(&tree, src.as_bytes(), super::plugin_registry(crate::model::conventions::PERL_LANGUAGE))
    };
    let invocants: Vec<String> = fa
        .refs()
        .iter()
        .filter(|r| r.target_name == "register")
        .filter_map(|r| {
            let RefKind::MethodCall { ref invocant, .. } = r.kind else { return None };
            Some(format!("{:?}", invocant))
        })
        .collect();
    assert_eq!(invocants.len(), 2, "{:?}", invocants);
    assert!(invocants[0].contains("WasLoaded"), "{:?}", invocants);
    assert!(invocants[1].contains("Foo::BarBaz"), "{:?}", invocants);
}

/// Framework-assigned Mojo attrs (`has [qw(app tx)]` with no default —
/// the framework sets them at dispatch) type via plugin overrides, and
/// a plugin's `register($self, $app, $conf)` gets `$app: Mojolicious`
/// via the param_types manifest — with or without an indexed Mojo
/// source tree.
#[test]
fn mojo_framework_assigned_attrs_type() {
    let src = "\
package My::App::Plugin::Demo;
use Mojo::Base 'Mojolicious::Plugin';
sub register {
  my ($self, $app, $conf) = @_;
  return $app;
}
1;
";
    let fa = {
        let mut parser = super::create_parser();
        let tree = parser.parse(src, None).unwrap();
        super::build_with_plugins(&tree, src.as_bytes(), super::plugin_registry(crate::model::conventions::PERL_LANGUAGE))
    };
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    let t = fa.inferred_type_via_bag_ctx("$app", crate::model::witnesses::ReadPoint::position(Point::new(4, 10)), Some(&idx));
    assert_eq!(
        t,
        Some(InferredType::ClassName("Mojolicious".into())),
        "register's $app is the application",
    );
}

/// Interpolation deref `${ EXPR }` — `scalar > block` with no varname
/// wrapper — carries real code in strings AND regex patterns:
/// `s/_to_${\ $self->filetype }$//` holds a method call that must get
/// refs (the crm GenericCo::Converter idiom). The outer scalar emits
/// nothing (its text is not a variable name).
#[test]
fn interpolation_deref_code_gets_refs() {
    let src = "\
package T;
sub filetype { 'csv' }
sub run {
  my $self = shift;
  my @m;
  grep {s/_to_${\\$self->filetype}$//} @m;
  my $y = \"x_${\\$self->filetype}_z\";
  return $y;
}
1;
";
    let fa = build_fa(src);
    let calls = fa
        .refs()
        .iter()
        .filter(|r| {
            r.target_name == "filetype" && matches!(r.kind, RefKind::MethodCall { .. })
        })
        .count();
    assert_eq!(calls, 2, "regex-pattern and string interpolations both ref");
    assert!(
        !fa.refs().iter().any(|r| r.target_name.contains("${")),
        "no junk ref for the outer interpolation scalar",
    );
}

#[test]
fn test_plugin_declared_role_maker_marks_consumer_as_role() {
    // The role-maker set is OPEN: core holds no list (the base engines
    // live in frameworks/moo.rhai's manifest), and any plugin can
    // declare another engine. A registry with ONLY this plugin proves
    // the manifest alone carries the fact.
    let plugin_src = r#"
        fn id() { "house-role-kit" }
        fn api() { 2 }
        fn language() { "perl" }
        fn triggers() { [ #{ UsesModule: "My::CustomRole" } ] }
        fn role_makers() { ["My::CustomRole"] }
    "#;
    let engine = std::sync::Arc::new(crate::build::plugin::rhai_host::make_engine());
    let plugin = crate::build::plugin::rhai_host::RhaiPlugin::from_source(plugin_src, engine)
        .expect("plugin compiles");
    let mut reg = crate::build::plugin::PluginRegistry::new();
    reg.register(Box::new(plugin));

    let source = "package House::Role;\nuse My::CustomRole;\n1;\n";
    let mut parser = create_parser();
    let tree = parser.parse(source, None).unwrap();
    let fa = build_with_plugins(&tree, source.as_bytes(), std::sync::Arc::new(reg));
    assert!(
        fa.is_role_package("House::Role"),
        "plugin-declared role maker must mark the consumer as a role",
    );
    assert!(
        !fa.is_role_package("My::CustomRole"),
        "the maker module itself is not thereby a role",
    );
}

#[test]
fn test_bundled_moo_manifest_carries_base_role_engines() {
    // Regression net for the core-list deletion: the four base engines
    // ride frameworks/moo.rhai's role_makers() manifest through the
    // default registry. If the manifest breaks (rhai parse error, a
    // renamed fn), this is the test that says so directly.
    let source = "package R1;\nuse Moo::Role;\npackage R2;\nuse Moose::Role;\n\
                  package R3;\nuse Mouse::Role;\npackage R4;\nuse Role::Tiny;\n\
                  package C1;\nuse Moo;\npackage C2;\nuse Role::Tiny::With;\n1;\n";
    let mut parser = create_parser();
    let tree = parser.parse(source, None).unwrap();
    let fa = build(&tree, source.as_bytes());
    for role in ["R1", "R2", "R3", "R4"] {
        assert!(fa.is_role_package(role), "{role} should be a role");
    }
    for class in ["C1", "C2"] {
        assert!(!fa.is_role_package(class), "{class} should NOT be a role");
    }
}

#[test]
fn mouse_has_gets_both_native_accessor_and_plugin_predicate() {
    // Drift pin: the Moo-family module vocabulary is ONE declaration
    // (moo.rhai's framework_mode_makers(), which also derives triggers()).
    // The old split — core match arms without Mouse, plugin triggers with
    // it — gave Mouse `has` the plugin predicate but no base accessor.
    // Both halves must synthesize from the one manifest.
    let src = "\
package Pet;
use Mouse;
has name => (is => 'ro', isa => 'Str', predicate => 'has_name');
1;
";
    let fa = build_fa(src);
    let method = |n: &str| {
        fa.symbols()
            .iter()
            .any(|s| s.name == n && s.kind == crate::model::file_analysis::SymKind::Method)
    };
    assert!(method("name"), "Mouse `has` synthesizes the native accessor");
    assert!(method("has_name"), "Mouse `has` synthesizes the plugin predicate");
    assert_eq!(
        fa.package_framework("Pet").as_ref(),
        Some(&crate::model::witnesses::FrameworkFact::Moose),
        "Mouse packages carry the Moose-flavor framework fact",
    );
}

#[test]
fn test_plugin_declared_framework_mode_maker_grants_has_semantics() {
    // The framework-mode set is OPEN: core holds no module list, and any
    // plugin can declare another Moo re-exporter. A registry with ONLY
    // this plugin proves the manifest alone carries the fact.
    let plugin_src = r#"
        fn id() { "house-oo-kit" }
        fn api() { 2 }
        fn language() { "perl" }
        fn triggers() { [ #{ UsesModule: "My::OO" } ] }
        fn framework_mode_makers() {
            [ #{ "module": "My::OO", flavor: "Moo", imports: ["has", "with", "extends"] } ]
        }
    "#;
    let engine = std::sync::Arc::new(crate::build::plugin::rhai_host::make_engine());
    let plugin = crate::build::plugin::rhai_host::RhaiPlugin::from_source(plugin_src, engine)
        .expect("plugin compiles");
    let mut reg = crate::build::plugin::PluginRegistry::new();
    reg.register(Box::new(plugin));

    let source = "package House::Thing;\nuse My::OO;\nhas 'size' => (is => 'ro');\n1;\n";
    let mut parser = create_parser();
    let tree = parser.parse(source, None).unwrap();
    let fa = build_with_plugins(&tree, source.as_bytes(), std::sync::Arc::new(reg));
    assert!(
        fa.symbols().iter().any(|s| {
            s.name == "size" && s.kind == crate::model::file_analysis::SymKind::Method
        }),
        "plugin-declared maker must grant native `has` accessor synthesis",
    );
    assert!(
        fa.imports.keyword_names().contains("has") && fa.imports.keyword_names().contains("with"),
        "the maker's declared keyword surface lands as keyword rows",
    );
}

/// `around` in a package whose Moo-like module another plugin declares wraps
/// as Moo's does.
#[test]
fn a_declared_moo_like_modules_around_wraps_the_method() {
    let plugin_src = r#"
        fn id() { "house-oo-kit" }
        fn api() { 2 }
        fn language() { "perl" }
        fn triggers() { [ #{ UsesModule: "My::OO" } ] }
        fn framework_mode_makers() {
            [ #{ "module": "My::OO", flavor: "Moo", imports: ["has", "around"] } ]
        }
    "#;
    let engine = std::sync::Arc::new(crate::build::plugin::rhai_host::make_engine());
    let mut reg = crate::build::plugin::PluginRegistry::new();
    for src in [include_str!("../../../../frameworks/moo.rhai"), plugin_src] {
        reg.register(Box::new(crate::build::plugin::rhai_host::RhaiPlugin::from_source(src, engine.clone()).expect("plugin compiles")));
    }
    let source = "package Folk; sub new { bless {}, shift }
package House; use My::OO; sub make { 5 }
around make => sub { my ($orig, $self) = @_; $self; return Folk->new };
package main;
sub made { return House->make }
";
    let tree = create_parser().parse(source, None).unwrap();
    let fa = build_with_plugins(&tree, source.as_bytes(), std::sync::Arc::new(reg));
    let made = fa.sub_return_type_at_arity("made", None).map(|t| fa.render_type(&t));
    assert_eq!(made.as_deref(), Some("Folk"));
    let object = fa.inferred_type_via_bag("$self", Point::new(2, 47)).map(|t| fa.render_type(&t));
    assert_eq!(object.as_deref(), Some("House"));
}

#[test]
fn plugin_loads_recorded_trigger_independent_and_multivalue() {
    use crate::model::file_analysis::SymKind;
    // A Mojolicious::Plugin file (NO Mojo app trigger) loading other
    // plugins three ways: literal, qw-loop topic, folded constant.
    let src = "package My::Plugin::All;\n\
        use Mojo::Base 'Mojolicious::Plugin';\n\
        use constant EXTRA => 'Gizmos';\n\
        sub register {\n\
          my ($self, $app, $conf) = @_;\n\
          $app->plugin('FeatureFlags');\n\
          $app->plugin($_) for qw/SheetReaders ImportTasks ExportTasks/;\n\
          $app->plugin(EXTRA);\n\
        }\n\
        1;\n";
    let mut parser = create_parser();
    let tree = parser.parse(src, None).unwrap();
    let fa = build(&tree, src.as_bytes());
    let mut loads: Vec<String> = fa.plugin.loads.iter().map(|f| f.name.clone()).collect();
    loads.sort();
    assert_eq!(
        loads,
        vec!["ExportTasks", "FeatureFlags", "Gizmos", "ImportTasks", "SheetReaders"],
        "all three forms (literal, qw-loop, folded constant) recorded; got {:?}",
        fa.plugin.loads,
    );
    let _ = SymKind::Sub;
}

/// A load names its module (the verb's namespace over a bare name), and
/// that module is the loading file's demand: Mojolicious.pm's own
/// `$self->plugin($_) for qw(...)` is what fetches DefaultHelpers.
#[test]
fn a_plugin_load_is_the_loading_files_demand() {
    let src = "package Mojolicious;\n\
        use Mojo::Base -base;\n\
        sub new {\n\
          my $self = shift->SUPER::new(@_);\n\
          $self->plugin($_) for qw(HeaderCondition DefaultHelpers);\n\
          $self->plugin('My::Own::Plugin');\n\
        }\n\
        package main;\n\
        Mojolicious::Commands->start_app('Shop::Web');\n\
        1;\n";
    let mut parser = create_parser();
    let tree = parser.parse(src, None).unwrap();
    let fa = build(&tree, src.as_bytes());
    let used = fa.used_identities();
    for module in ["Mojolicious::Plugin::HeaderCondition", "Mojolicious::Plugin::DefaultHelpers", "My::Own::Plugin", "Shop::Web"] {
        assert!(used.iter().any(|u| u == module), "{module} missing from {used:?}");
    }

    // The lite DSL's function form states its loads the same way.
    let lite = "use Mojolicious::Lite;\nplugin 'Minion';\nplugin $_ for qw(Config My::Lite::Plugin);\napp->start;\n";
    let tree = parser.parse(lite, None).unwrap();
    let used = build(&tree, lite.as_bytes()).used_identities();
    for module in ["Mojolicious::Plugin::Minion", "Mojolicious::Plugin::Config", "My::Lite::Plugin"] {
        assert!(used.iter().any(|u| u == module), "lite: {module} missing from {used:?}");
    }
}

#[test]
fn list_assign_literal_types_each_slot() {
    // `my ($a, $b) = (10, "str")` types BOTH slots (was first-var-only/None).
    // Each var edges to its own list element's span via a FlowEdge.
    let src = "package T;
sub f {
    my ($a, $b) = (10, \"str\");
}
1;
";
    let fa = build_fa(src);
    let p = tree_sitter::Point::new(3, 0);
    assert_eq!(
        fa.inferred_type_via_bag("$a", p),
        Some(crate::model::file_analysis::InferredType::Numeric),
        "first slot ($a) types from element 0"
    );
    assert_eq!(
        fa.inferred_type_via_bag("$b", p),
        Some(crate::model::file_analysis::InferredType::text("str")),
        "second slot ($b) types from element 1"
    );
}

#[test]
fn flow_query_pass_mints_with_builder_scope() {
    // The declarative @flow query (queries/perl/flow.scm), run inside build(),
    // mints a FlowEdge for $x with the builder's OWN scope. The Perl-on-query-
    // engine path: shape captured in .scm, scope + mint in the builder.
    let fa = build_fa("package T;
sub f {
  my $x = 42;
}
1;
");
    assert!(
        fa.flow_edges.iter().any(|fe| fe.target_name == "$x"),
        "@flow query pass should mint a FlowEdge for $x: {:?}",
        fa.flow_edges
    );
}

#[test]
fn array_destructure_types_each_slot() {
    // `my @arr=(…); my ($x,$y)=@arr` — the array types as a Sequence and each
    // destructured slot projects `element_at`.
    use crate::solver::value::Value::{Numeric, Sequence};
    let fa = build_fa("package T;
sub f {
  my @list = (1, 2, 3);
  my ($t, $s) = @list;
}
1;
");
    let p = tree_sitter::Point::new(4, 0);
    assert_eq!(fa.inferred_type_via_bag("@list", p), Some(Sequence(crate::model::file_analysis::Seq::tuple(vec![Numeric, Numeric, Numeric].into(), crate::model::file_analysis::ListForm::Values))));
    assert_eq!(fa.inferred_type_via_bag("$t", p), Some(Numeric));
    assert_eq!(fa.inferred_type_via_bag("$s", p), Some(Numeric));
}

#[test]
fn bind_shapes_mint_flow_edges() {
    // Every bind shape records a FlowEdge for the narrowing cutoff: bare
    // `my`/`local` + `foreach` var all mint a `Rebind`. (The scalar-clear
    // Undef TYPING lands with the narrowing tier — see Extraction::Cleared.)
    use crate::model::file_analysis::Extraction;
    let fa = build_fa("package T;
sub f {
  my $x;
  local $y;
  for my $i (1, 2) { g($i); }
}
1;
");
    for v in ["$x", "$y", "$i"] {
        assert!(fa.flow_edges.iter().any(|fe| fe.target_name == v
            && matches!(fe.extraction, Extraction::Rebind)), "{v} rebind edge");
    }
}

#[test]
fn levels_on_a_write_path_are_not_read_as_drills() {
    // `$m{a}{x}{k0}{k1} = …` autovivifies `$m{a}{x}`: the levels a write
    // passes through are its path, not reads that the shape must already
    // have, however deep the write goes.
    let fa = build_fa(
        "package Foo;\nsub hw {\n my %m = ();\n $m{'1.0'}{'system'}{'k0'}{'k1'}{'k2'} = 1;\n $m{'1.0'}{'emeter'}{'k0'}{'k1'}{'k2'} = 2;\n return %m;\n}\n1;\n",
    );
    let typos: Vec<String> = fa.projected_key_typos(None).into_iter().map(|t| t.key).collect();
    assert!(typos.is_empty(), "{:?}", typos);
    let m = fa.inferred_type_via_bag("%m", Point::new(5, 0)).expect("%m typed");
    let InferredType::HashWithKeys { keys, .. } = &m else { panic!("%m: {:?}", m) };
    let Some(InferredType::HashWithKeys { keys: inner, .. }) = keys[0].1.as_deref() else { panic!("1.0: {:?}", keys[0]) };
    let names: Vec<&str> = inner.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(names, ["emeter", "system"]);
}

/// Escapes and reassignments belong to a variable, not to its spelling:
/// one sub handing its `$p` to a call must not use up another sub's escape
/// (the FHEM HttpUtils false unknown-hash-key), and one sub reassigning its
/// `$q` must not silence another sub's typo.
#[test]
fn escapes_and_reassignments_are_per_variable() {
    let src = "\
package Foo;
sub a1 { my $p = { url => 1 }; fetch($p); }
sub a2 { my $p = { url => 1 }; fetch($p); print $p->{header}; }
sub b1 { my $q = { url => 1 }; $q = {}; }
sub b2 { my $q = { url => 1 }; print $q->{typo}; }
1;
";
    let fa = build_fa(src);
    let typos: Vec<(String, u32)> =
        fa.closed_shape_key_typos(None).into_iter().map(|t| (t.key, t.span.start.row as u32)).collect();
    assert_eq!(typos, vec![("typo".to_string(), 4)]);
}

/// An escape inside an arm that always leaves goes with the arm (the join
/// past it drops what the arm did), so an escape after it stands on its
/// own: FHEM Meta.pm's `if (…) { $ret{web} = …; return \\%ret }` then
/// `__FindForumBoard($q, \\%ret)`, whose writes the later `$ret{boardId}`
/// reads. A read no escape reaches still reports.
#[test]
fn an_escape_after_a_leaving_arm_still_opens() {
    let src = "\
package Foo;
sub fill { my ($q, $r) = @_; $r->{boardId} = 3; }
sub f { my ($q) = @_; my %ret; if ($q) { $ret{web} = $q; return \\%ret; } fill($q, \\%ret); $ret{forum} = 1; return $ret{boardId}; }
sub g { my ($q) = @_; my $r = {}; if ($q) { $r->{web} = $q; return $r; } fill($q, $r); $r->{forum} = 1; return $r->{boardId}; }
sub h { my %h = ( a => 1 ); fill(1, \\%h); fill(2, \\%h); return $h{b}; }
sub k { my %h = ( a => 1 ); if ($_[0]) { $h{x} = 1; fill(1, \\%h); return; } return $h{typo}; }
sub m { my %h = ( a => 1 ); if ($_[0]) { if ($_[1]) { fill(1, \\%h); } return; } fill(2, \\%h); return $h{b}; }
sub n { my %h = ( a => 1 ); if ($_[0]) { $h{x} = 1; } else { fill(1, \\%h); return; } fill(2, \\%h); return $h{b}; }
sub p { my %h = ( a => 1 ); if ($_[0]) { if ($_[1]) { fill(1, \\%h); return; } fill(2, \\%h); return $h{c}; } return; }
1;
";
    let fa = build_fa(src);
    let typos: Vec<(String, u32)> =
        fa.closed_shape_key_typos(None).into_iter().map(|t| (t.key, t.span.start.row as u32)).collect();
    // `m`: the escape's own arm runs on, but the arm around it leaves.
    // `n`: an `else` is an arm too. `p`: past the inner leaving arm, the
    // second escape still opens what the outer arm reads.
    assert_eq!(typos, vec![("typo".to_string(), 5)]);
}

/// A qualified global and a special variable are variables too: their
/// writes bind to one identity whatever package the use is written in
/// (Foswiki's `local %Foswiki::cfg = (…)` then `%Foswiki::cfg = %$upper`).
/// Being package variables, neither reports a missing key.
#[test]
fn qualified_and_special_globals_are_reassigned_by_binding() {
    let src = "\
package Foswiki::Configure::Query;
sub load { local %Foswiki::cfg = ( Engine => 1 ); %Foswiki::cfg = %$upper; print $Foswiki::cfg{BOOTSTRAPDIRS}; }
sub env { %ENV = ( PATH => 1 ); %ENV = %$saved; print $ENV{HOME}; }
package main;
sub q { my $q = { url => 1 }; print $q->{typo}; }
1;
";
    let fa = build_fa(src);
    let typos: Vec<(String, u32)> =
        fa.closed_shape_key_typos(None).into_iter().map(|t| (t.key, t.span.start.row as u32)).collect();
    assert_eq!(typos, vec![("typo".to_string(), 4)], "only the never-reassigned lexical reports");
    // One identity per global, wherever it is spelled, and none of them is
    // this file's own outline entry.
    let cfg: Vec<_> = fa.symbols().iter().filter(|s| s.name == "%cfg").collect();
    assert_eq!(cfg.len(), 1);
    assert_eq!(cfg[0].package.as_deref(), Some("Foswiki"));
    let env = fa.symbols().iter().find(|s| s.name == "%ENV").expect("%ENV binds");
    assert_eq!(env.package.as_deref(), Some("main"), "a special variable lives in main");
    assert!(fa.document_symbols().iter().all(|o| o.name != "%cfg" && o.name != "%ENV" && o.children.iter().all(|c| c.name != "%cfg" && c.name != "%ENV")));
}

/// A package variable's shape is never the whole story: any file can write
/// it. Webmin's bare `our %config;` is filled by `init_config` in another
/// file, and `$Foswiki::cfg{X}` is written by `LocalSite.cfg`, so neither
/// an `our`, an undeclared global nor a qualified spelling reports a key
/// its literal lacks. A lexical still does.
#[test]
fn package_variables_have_no_closed_shape() {
    let src = "\
package Foswiki;
our %cfg;
our %init = ( A => 1 );
my %lex = ( A => 1 );
sub a { return $cfg{Unq} . $Foswiki::cfg{Qual} . $init{B} . $Foswiki::init{C} }
sub b { %undeclared = ( A => 1 ); return $undeclared{B} }
sub c { our $ref = { A => 1 }; return $ref->{B} }
sub d { return $lex{typo} }
1;
";
    let fa = build_fa(src);
    let typos: Vec<(String, u32)> =
        fa.closed_shape_key_typos(None).into_iter().map(|t| (t.key, t.span.start.row as u32)).collect();
    assert_eq!(typos, vec![("typo".to_string(), 7)], "only the lexical reports");
}

/// A write inside a nested block lands on the variable, wherever the block
/// is: the read after the block sees the shape the write opened (Foswiki
/// Register.pm's `try { … $data->{$k} = … }`). The write's own access in the
/// block is no home for the variable's shape.
#[test]
fn key_writes_in_nested_blocks_reach_the_variable() {
    let src = "\
package Foo;
sub s1 { my ($k) = @_; my $d = {}; { $d->{$k} = 1; } print $d->{Name}; }
sub s2 { my $d = {}; for my $x (@_) { $d->{$x} = 1; } print $d->{Name}; }
sub s3 { my $d = {}; if ($_[0]) { $d->{Name} = 1; } print $d->{Name}; }
sub s4 { my $d = {}; while (shift) { $d->{Name} = 1; } print $d->{Name}; }
sub s5 { my $d = {}; eval { $d->{Name} = 1; }; print $d->{Name}; }
sub s6 { my $d = {}; { $d->{Name} = 1; } print $d->{Name}; }
sub s7 { my $d; { $d = {}; $d->{Name} = 1; print $d->{Name}; } }
sub s8 { my $d = {}; { my $d = {}; $d->{Name} = 1; } print $d->{Name}; }
sub s9 { my $d = { Name => 1 }; print $d->{typo}; }
sub s10 { my $d = {}; run(sub { $d->{Name} = 1; }); print $d->{Name}; }
1;
";
    let fa = build_fa(src);
    let typos: Vec<(String, u32)> =
        fa.closed_shape_key_typos(None).into_iter().map(|t| (t.key, t.span.start.row as u32)).collect();
    assert_eq!(typos, vec![("Name".to_string(), 8), ("typo".to_string(), 9)]);
}

/// A reference to one element escapes that place only: the slot exists
/// (taking `\$h{k}` vivifies it) and its value is open, while every other
/// key stays closed. `GetOptions('help' => \$opt{'help'})` then
/// `$opt{'help'}` is clean, and a typo beside it still reports.
#[test]
fn an_element_reference_escapes_only_its_place() {
    let src = "\
package Foo;
sub a { my %opt; GetOptions('help' => \\$opt{'help'}, 'cfg=s' => \\$opt{cfg}); return $opt{help} . $opt{cfg} . $opt{hlep} }
sub b { my $o = {}; my $r = \\$o->{k}; return $o->{k}{deep} . $o->{typo} }
1;
";
    let fa = build_fa(src);
    let typos: Vec<(String, u32)> =
        fa.closed_shape_key_typos(None).into_iter().map(|t| (t.key, t.span.start.row as u32)).collect();
    assert_eq!(typos, vec![("hlep".to_string(), 1), ("typo".to_string(), 2)]);
}

/// An open shape may already hold a key it does not list, so a write below
/// that key knows only its own path: what it vivifies is open too (Znuny's
/// `$p->{Config}->{$n} = …` in a loop, then `$p->{Config}->{Scope} //= …`).
/// Below a closed shape the key is new, and the vivified shape is closed.
#[test]
fn a_write_below_an_open_shapes_unlisted_key_vivifies_open() {
    let src = "\
package Foo;
sub a { my $p = {}; for my $n (qw(A B)) { $p->{C}->{$n} = 1; } $p->{C}->{A} //= 1; print $p->{C}->{B}; }
sub b { my $p = {}; $p->{C}->{A} = 1; print $p->{C}->{typo}; }
1;
";
    let fa = build_fa(src);
    let typos: Vec<(String, u32)> =
        fa.projected_key_typos(None).into_iter().map(|t| (t.key, t.span.start.row as u32)).collect();
    assert_eq!(typos, vec![("typo".to_string(), 2)]);
}

/// The fold runs until no witness changes, not until the bag's length
/// stops: the call binding below is re-emitted at the same count when the
/// producer's shape opens, and the `defined $q` narrowing, which ran
/// earlier in that iteration, must see the open shape (openfoodfacts
/// Packaging.pm's `shape`).
#[test]
fn the_fold_settles_on_content_not_on_bag_length() {
    let src = "\
package T;
sub producer { my ($a, $b) = @_; my $r = {}; return undef if !$b; if ($a) { $r->{x} = 1; } return $r; }
sub consumer { my ($p) = @_; my $q = producer($p, 1); if (defined $q) { if (not defined $q->{shape}) { $q->{shape} = 'u'; } } }
1;
";
    let fa = build_fa(src);
    let typos: Vec<String> = fa.closed_shape_key_typos(None).into_iter().map(|t| t.key).collect();
    assert!(typos.is_empty(), "{:?}", typos);
}

/// A call that only asks what `$q` is hands it to nobody: past `ref $q` the
/// hash is still as it was written, as it is with no such call. Handed to any
/// other, it may have gained any key.
#[test]
fn a_call_that_only_asks_leaves_a_shape_closed() {
    let typos = |before: &str| -> Vec<String> {
        let fa = build_fa(&format!("package T;\nuse Scalar::Util qw(blessed reftype);\nsub reader {{ my $q = {{ x => 1 }}; {before} return $q->{{shape}} }}\n1;\n"));
        fa.closed_shape_key_typos(None).into_iter().map(|t| t.key).collect()
    };
    for asks in ["", "return if ref $q ne 'HASH';", "return if blessed($q);", "my $kind = reftype $q;"] {
        assert_eq!(typos(asks), ["shape"], "{asks}");
    }
    for hands in ["fill($q);", "$q->fill;", "push @main::kept, $q;", "my $s = [$q];"] {
        assert!(typos(hands).is_empty(), "{hands}");
    }
}

/// A fallback floor written against a value nothing types says what kind
/// of value the author expects, not that it is the empty literal: `$o->{y}
/// // {}` may hold any keys (98_Modbus.pm, TablePlugin Core.pm).
#[test]
fn a_floor_against_an_unseen_value_is_an_open_shape() {
    let src = "\
package Foo;
sub a { my ($o) = @_; my $x = $o->{y} // {}; print $x->{k}; }
sub b { my ($o) = @_; my $x = $o->{y} || {}; print $x->{k}; }
sub c { my $x = {}; print $x->{typo}; }
1;
";
    let fa = build_fa(src);
    let typos: Vec<(String, u32)> =
        fa.closed_shape_key_typos(None).into_iter().map(|t| (t.key, t.span.start.row as u32)).collect();
    assert_eq!(typos, vec![("typo".to_string(), 3)]);
}

/// A read through a value that may be one nothing names may be one too:
/// the first of `calls`' list is a recorded call or a `params` value
/// nothing types, so no key is missing from it (BMO feed-stories.t).
#[test]
fn a_read_through_an_open_value_stays_open() {
    let src = "\
package C;
sub new { bless { calls => [] }, shift }
sub add { my ($self, $p) = @_; push @{$self->{calls}}, { method => 'x', params => $p }; }
sub calls {
  my ($self, $method) = @_;
  return @{$self->{calls}} unless defined $method;
  return map { $_->{params} } grep { $_->{method} eq $method } @{$self->{calls}};
}
package main;
my ($r) = C->new->calls('p');
print $r ? $r->{policy} : 0;
";
    let fa = build_fa(src);
    let typos: Vec<String> = fa.closed_shape_key_typos(None).into_iter().map(|t| t.key).collect();
    assert!(typos.is_empty(), "{:?}", typos);
}

/// A value call's keys are the input of the callable the value holds: an
/// anonymous sub's own (never another anonymous sub's in the package), or
/// a named sub's through `\&f`.
#[test]
fn a_value_calls_keys_reach_the_callable_it_holds() {
    let src = "use strict;
my $f = sub { my %a = @_; $a{timeout} };
my $o = sub { my %a = @_; $a{timeout} };
sub g { my %a = @_; $a{retries} }
my $h = \\&g;
$f->(timeout => 1);
$h->(retries => 2);
";
    let fa = build_fa(src);
    let def = |row: usize, col: usize| fa.find_definition(Point::new(row, col), None).map(|s| (s.start.row, s.start.column));
    assert_eq!(def(5, 5), Some((1, 29)), "$f's anon sub, not $o's");
    assert_eq!(def(6, 5), Some((3, 23)), "\\&g's sub");
}

/// A hash handed to a call is that call's argument. What the sub returns is
/// the call's value, so the hash's keys are no keys of the sub's return.
#[test]
fn a_hash_passed_to_a_returned_call_is_not_the_subs_return() {
    let fa = build_fa(
        "package P;\nsub passes { my $q = shift; return $q->enqueue(task => [], { priority => 5 }) }\nsub returns { return { priority => 5 } }\nsub blesses { my $c = shift; return bless({ priority => 5 }, $c) }\n",
    );
    let owners: Vec<&str> = fa
        .symbols()
        .iter()
        .filter(|s| s.name == "priority")
        .filter_map(|s| match &s.detail {
            SymbolDetail::HashKeyDef { owner: HashKeyOwner::Sub { name, .. }, .. } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(owners, vec!["returns", "blesses"]);
}

fn keys_of(t: &InferredType) -> Vec<&str> {
    let InferredType::HashWithKeys { keys, .. } = t else { panic!("{t:?}") };
    keys.iter().map(|(k, _)| k.as_str()).collect()
}

/// A node built round a loop from the node before it, by subs that call
/// each other, is a recursive type: the answer holds itself by name, and a
/// drill opens it one level per step, as deep as the read goes.
#[test]
fn a_shape_wrapping_its_own_recurrence_is_a_recursion() {
    let fa = build_fa(
        "package P;\nsub new { bless {}, shift }\n\
         sub prim {\n    my $self = shift;\n\
         \x20   if ($self->{a}) { return { type => 'complement', of => $self->prim } }\n\
         \x20   if ($self->{c}) { return $self->expr }\n\
         \x20   return { type => 'primary' };\n}\n\
         sub expr {\n    my $self = shift;\n    my $lhs = $self->prim;\n\
         \x20   while ($self->{d}) {\n        my $rhs = $self->prim;\n\
         \x20       $lhs = { type => 'expression', lhs => $lhs, rhs => $rhs };\n    }\n\
         \x20   return $lhs;\n}\n1;\n",
    );
    let t = fa.sub_return_type_at_arity("expr", None).expect("typed");
    assert_eq!(keys_of(&t), ["lhs", "of", "rhs", "type"], "{t:?}");
    // Each turn stores the node before into the next, which escapes it:
    // the stored nodes read opened. The newest node is stored nowhere yet,
    // so its own `type` stays what it was written as.
    assert_eq!(t.key_value("type").flatten().map(|t| format_type_shape(&t)).as_deref(), Some("'complement'|'expression'|'primary'"));
    // The node under `lhs` is the node itself, however far down it is read.
    // The answer itself is one escape weaker than the nodes it holds (each
    // turn's store escapes the node before), so the fixed point starts one
    // level down.
    // An opened node is spelled with and without `|…` round a shape whose
    // rest is already open; both mean the same.
    let peel = |t: &InferredType| match t {
        InferredType::Open(inner, _) => (**inner).clone(),
        t => t.clone(),
    };
    let first = peel(t.key_value("lhs").flatten().expect("held").without_hope());
    let mut node = first.clone();
    for _ in 0..40 {
        // `lhs` is one arm's key only, so it is hoped for.
        node = peel(node.key_value("lhs").flatten().expect("held").without_hope());
        assert_eq!(node, first);
    }
    let shape = crate::model::file_analysis::format_type_shape(&t);
    assert!(shape.starts_with("μT1. { lhs?: μT2. { lhs?: μT3. { lhs?: T3, of?: μT4. { "), "{shape}");
    assert!(shape.len() < 1000, "{shape}");
    // What `prim` returns holds `expr`'s nodes and its own alike, the nodes
    // `expr` stored opened as in `expr`'s own answer.
    let prim = fa.sub_return_type_at_arity("prim", None).expect("typed");
    assert_eq!(
        crate::model::file_analysis::format_type_shape(&prim),
        "μT1. { lhs?: μT2. { lhs?: μT3. { lhs?: T3, of?: μT4. { lhs?: T2, of?: T1, rhs?: T2, type: 'complement'|'expression'|'primary' }|…, rhs?: T3, type?: 'complement'|'expression'|'primary'|…, … }|…, of?: T4, rhs?: T3, type?: 'complement'|'expression'|'primary'|…, … }, of?: T1, rhs?: T2, type: 'complement'|'expression'|'primary' }"
    );
    // `of` holds what `prim` returns, itself a recursion read as deep as asked.
    let mut of = t.key_value("of").flatten().expect("held").without_hope().clone();
    for _ in 0..40 {
        assert_eq!(of.key_value("type").flatten().map(|t| format_type_shape(&t)).as_deref(), Some("'complement'|'expression'|'primary'"));
        of = of.key_value("of").flatten().expect("held").without_hope().clone();
    }
}

/// A sub that holds what it returns holds itself: the hold is a
/// back-reference, a drill reads through it as far as the read goes, and a
/// rendering writes the binder, never a level of it.
#[test]
fn a_sub_holding_its_own_return_is_a_recursion() {
    let fa = build_fa(
        "package L;\nsub new { bless {}, shift }\n\
         sub list {\n    my $self = shift;\n\
         \x20   return { head => 1, tail => $self->list } if $self->{more};\n\
         \x20   return { head => 0 };\n}\n\
         sub probe { my $self = shift; my $l = $self->list; return $l->{tail}{tail}{tail}{tail}{head}; }\n1;\n",
    );
    let t = fa.sub_return_type_at_arity("list", None).expect("typed");
    assert_eq!(
        crate::model::file_analysis::format_type_shape(&t),
        "μT1. { head: Numeric, tail?: T1 }"
    );
    assert_eq!(
        fa.sub_return_type_at_arity("probe", None),
        Some(InferredType::hoped(InferredType::Numeric))
    );
    // The wire carries the binder as it is.
    let back: InferredType = bincode::deserialize(&bincode::serialize(&t).expect("serializes")).expect("deserializes");
    assert_eq!(back, t);
}

/// A sub that writes what it returns under a key of what it returns holds
/// itself: the hold is a back-reference, a drill reads through it as far as
/// the read goes, and two subs that hold each other are one recursion.
#[test]
fn a_sub_writing_its_own_return_under_a_key_is_a_recursion() {
    use crate::model::file_analysis::format_type_shape;
    let fa = build_fa(
        "package L;\nsub new { bless {}, shift }\n\
         sub list { my $self = shift; my $n = { head => 1 }; $n->{tail} = $self->list; return $n }\n\
         sub ping { my $self = shift; my $n = { n => 1 }; $n->{pong} = $self->pong; return $n }\n\
         sub pong { my $self = shift; my $n = { s => 'x' }; $n->{ping} = $self->ping; return $n }\n\
         sub probe { my $self = shift; my $l = $self->list; return $l->{tail}{tail}{tail}{tail}{head}; }\n\
         sub ring { my $self = shift; return $self->ping->{pong}{ping}{pong}{s} }\n1;\n",
    );
    let shape = |sub: &str| format_type_shape(&fa.sub_return_type_at_arity(sub, None).expect("typed"));
    assert_eq!(shape("list"), "μT1. { head: Numeric, tail: T1 }");
    assert_eq!(shape("ping"), "μT1. { n: Numeric, pong: { ping: T1, s: 'x' } }");
    assert_eq!(shape("pong"), "μT1. { ping: { n: Numeric, pong: T1 }, s: 'x' }");
    assert_eq!(fa.sub_return_type_at_arity("probe", None), Some(InferredType::Numeric));
    assert_eq!(fa.sub_return_type_at_arity("ring", None), Some(InferredType::text("x")));
    // The wire carries the recursion as it is.
    let t = fa.sub_return_type_at_arity("ping", None).expect("typed");
    let back: InferredType = bincode::deserialize(&bincode::serialize(&t).expect("serializes")).expect("deserializes");
    assert_eq!(back, t);
}

/// The lattice over recursions: equal recursions are one, a recursion and
/// a shape join as the shape it is one level out, and two unlike
/// recursions join as the one recursion both fit.
#[test]
fn recursions_join_without_unrolling() {
    use crate::model::file_analysis::{format_type_shape, join, Unordered};
    let fa = build_fa(
        "package L;\nsub new { bless {}, shift }\n\
         sub list { my $self = shift; my $n = { head => 1 }; $n->{tail} = $self->list; return $n }\n\
         sub names { my $self = shift; my $n = { name => 'a' }; $n->{tail} = $self->names; return $n }\n\
         sub finite { my $n = { tail => 1 }; $n->{tail} = { extra => 'x' }; return $n }\n1;\n",
    );
    let list = fa.sub_return_type_at_arity("list", None).expect("typed");
    let names = fa.sub_return_type_at_arity("names", None).expect("typed");
    let finite = fa.sub_return_type_at_arity("finite", None).expect("typed");
    assert_eq!(join(&list, &list, &Unordered), list);
    // One level out, a list is a shape whose tail is the list.
    assert_eq!(list.key_value("tail"), Some(Some(list.clone())));
    let both = join(&list, &names, &Unordered);
    assert_eq!(
        format_type_shape(&both),
        "μT1. { head?: Numeric, name?: 'a', tail: T1 }"
    );
    assert_eq!(both.key_value("tail"), Some(Some(both.clone())));
    // A finite shape beside a recursion is joined level by level until it ends.
    let joined = join(&list, &finite, &Unordered);
    let under = joined.key_value("tail").flatten().expect("held");
    assert_eq!(keys_of(&under), ["extra", "head", "tail"]);
    // `finite`'s inner shape has no `tail`, so below it the list is hoped for.
    assert_eq!(
        under.key_value("tail"),
        Some(Some(InferredType::hoped(list.clone())))
    );
}

/// A shape read twice is held twice, but it is one shape: a chain of subs
/// each holding the next one's answer under two keys is as long as the
/// chain, whole, and every walk of it is.
#[test]
fn a_chain_of_shapes_held_twice_is_shared() {
    let mut src = String::from("package C;\nsub new { bless {}, shift }\n");
    for i in 0..28 {
        src.push_str(&format!(
            "sub f{i} {{ my $self = shift; my $r = {{ z => 1 }}; $r->{{a}} = $self->f{}; $r->{{b}} = $self->f{}; return $r }}\n",
            i + 1,
            i + 1
        ));
    }
    src.push_str("sub f28 { my $r = { z => 1 }; $r->{leaf} = 1; return $r }\n1;\n");
    let fa = build_fa(&src);
    let t = fa.sub_return_type_at_arity("f0", None).expect("typed");
    assert_chain_is_whole(&t, &["a", "b", "z"], &["leaf", "z"]);
}

/// The same chain spelled as literals, which are assembled at the read.
#[test]
fn a_chain_of_literal_shapes_held_twice_is_shared() {
    let mut src = String::from("package C;\nsub new { bless {}, shift }\n");
    for i in 0..28 {
        src.push_str(&format!("sub f{i} {{ my $self = shift; return {{ a => $self->f{}, b => $self->f{} }} }}\n", i + 1, i + 1));
    }
    src.push_str("sub f28 { return { leaf => 1 } }\n1;\n");
    let fa = build_fa(&src);
    let t = fa.sub_return_type_at_arity("f0", None).expect("typed");
    assert_chain_is_whole(&t, &["a", "b"], &["leaf"]);
}

/// `t` is 28 links of `link` keys down to a `leaf`, by either key, and its
/// walks (equality, the wire, a rendering) are linear in the links.
fn assert_chain_is_whole(t: &InferredType, link: &[&str], leaf: &[&str]) {
    let (mut a, mut b) = (t.clone(), t.clone());
    for depth in 0..28 {
        assert_eq!(keys_of(&a), link, "at {depth}");
        assert_eq!(a, b, "at {depth}");
        a = a.key_value("a").flatten().expect("held");
        b = b.key_value("b").flatten().expect("held");
    }
    assert_eq!(keys_of(&a), leaf);
    assert_eq!(keys_of(&b), leaf);
    let wire = bincode::serialize(t).expect("serializes");
    assert!(wire.len() < 4_000, "{} bytes", wire.len());
    let back: InferredType = bincode::deserialize(&wire).expect("deserializes");
    assert_eq!(&back, t);
    let shape = crate::model::file_analysis::format_type_shape(t);
    assert!(shape.len() < 4_000, "{shape}");
    assert!(shape.contains("a: S1, b: S1"), "{shape}");
    assert!(format!("{t:?}").len() < 20_000);
    // A rewrite and a join of two unlike chains go through each link once.
    let other = t
        .rewrite(&crate::model::file_analysis::Unordered, &mut |t| matches!(t, InferredType::Numeric).then_some(InferredType::String), &mut |_| None)
        .expect("rewritten");
    assert_ne!(&other, t);
    let mut joined = crate::model::file_analysis::join(t, &other, &crate::model::file_analysis::Unordered);
    let mut sorted = link.to_vec();
    sorted.sort();
    for depth in 0..28 {
        assert_eq!(keys_of(&joined), sorted, "at {depth}");
        joined = joined.key_value("b").flatten().expect("held");
    }
}

/// A shape that only flows round a loop keeps its keys.
#[test]
fn a_shape_flowing_round_a_loop_keeps_its_keys() {
    let fa = build_fa(
        "package Foo;\n\
         sub f {\n    my $h = { a => 1, b => 'x' };\n\
         \x20   while (more()) { $h = more() ? $h : { a => 2 }; }\n    return $h;\n}\n1;\n",
    );
    let t = fa.sub_return_type_at_arity("f", None).expect("typed");
    assert_eq!(keys_of(&t), ["a", "b"], "{t:?}");
}

/// A hash stored into itself holds itself: the read of the place inside its
/// own write's right-hand side is the value being solved, so the store is a
/// recursion, read through as deep as the read goes.
#[test]
fn a_hash_stored_into_itself_is_a_recursion() {
    use crate::model::file_analysis::format_type_shape;
    let fa = build_fa(
        "sub mk { my $n = { head => 1 }; $n->{tail} = $n; return $n }\n\
         my $t = mk()->{tail};\n\
         sub deep { return mk()->{tail}{tail}{tail}{head} }\n\
         sub nested { my $n = { x => 1 }; $n->{me}{again} = $n; return $n }\n",
    );
    let mk = fa.sub_return_type_at_arity("mk", None).expect("typed");
    assert_eq!(format_type_shape(&mk), "{ head?: Numeric|…, tail?: μT1. { head?: Numeric|…, tail?: T1, … }|…, … }");
    // `$n` is stored into itself, so the store escapes it: the hold is the
    // hash itself, hoped and open.
    assert_eq!(mk.key_value("tail"), Some(Some(InferredType::Hopefully(Box::new(InferredType::Open(Box::new(mk.clone()), Beside::Anything))))));
    let t = fa.inferred_type_via_bag("$t", Point::new(2, 0)).expect("typed");
    assert_eq!(format_type_shape(&t), "μT1. { head?: Numeric|…, tail?: T1, … }|…");
    // Every level read is the escaped hash, so `head` is open.
    assert_eq!(
        fa.sub_return_type_at_arity("deep", None),
        Some(InferredType::Open(Box::new(InferredType::Numeric), Beside::Anything))
    );
    // Stored a level down, the hold is a level down.
    let nested = fa.sub_return_type_at_arity("nested", None).expect("typed");
    assert_eq!(format_type_shape(&nested), "μT1. { me?: { again: T1 }|…, x?: Numeric|…, … }");
}

/// A label writes a reference back to a recursion's shape by what the shape
/// is the value of — the variable that stores into itself, the sub that
/// returns itself — and hover keeps the formal binder a line below. Written
/// whole, the binder stays.
#[test]
fn a_label_names_a_recursion_by_what_it_is_the_value_of() {
    use crate::model::file_analysis::format_type_shape;
    let fa = build_fa(
        "sub tree { return { val => 1, kids => [ tree(), tree() ] } }\n\
         my $n = { head => 1 };\n$n->{tail} = $n;\n\
         sub w { my $h = { leaf => 1 }; for my $i (1..3) { $h = { prev => $h, i => $i }; } return $h }\n",
    );
    let tree = fa.sub_return_type_at_arity("tree", None).expect("typed");
    assert_eq!(fa.render_type(&tree), "{ kids: Sequence<tree(), tree()>, val: Numeric }");
    assert_eq!(fa.render_type_brief(&tree).to_string(), "{ kids, val }");
    assert_eq!(fa.render_type_formal(&tree).as_deref(), Some("μT1. { kids: Sequence<T1, T1>, val: Numeric }"));
    assert_eq!(format_type_shape(&tree), "μT1. { kids: Sequence<T1, T1>, val: Numeric }");
    let n = fa.inferred_type_via_bag("$n", Point::new(3, 0)).expect("typed");
    assert_eq!(fa.render_type(&n), "{ head?: Numeric|…, tail?: μT1. { head?: Numeric|…, tail?: T1, … }|…, … }");
    assert_eq!(format_type_shape(&n), "{ head?: Numeric|…, tail?: μT1. { head?: Numeric|…, tail?: T1, … }|…, … }");
    // Each turn copies `$h` into the new node, which escapes it where it is
    // read, so the nodes below the newest read opened and are not `$h`'s
    // value: nothing names them.
    // TODO(escape-own-read): an escape holding from the end of its read
    // leaves the copy unopened, and the recurrence is `$h` again.
    let w = fa.sub_return_type_at_arity("w", None).expect("typed");
    assert_eq!(
        fa.render_type(&w),
        "{ i?: Numeric, leaf?: Numeric, prev?: { i?: Numeric|…, leaf?: Numeric|…, prev?: …, … } }"
    );
    // A type with no recursion has no formal line.
    assert_eq!(fa.render_type_formal(&InferredType::Numeric), None);
}

/// A shape that joins recursions closed on different names has no one name
/// to write, so its label keeps the binder; and the names never make two
/// equal recursions unequal.
#[test]
fn a_recursion_with_no_one_name_keeps_its_binder() {
    use std::hash::{BuildHasher, BuildHasherDefault};
    let fa = build_fa(
        "my $a = { x => 1 }; $a->{s} = $a;\n\
         my $b = { y => 1 }; $b->{s} = $b;\n\
         my $c = { x => 1 }; $c->{s} = $c;\n\
         my $flag = 1;\n\
         my $x = $flag ? $a : $b;\n",
    );
    let read = |v: &str| fa.inferred_type_via_bag(v, Point::new(5, 0)).expect("typed");
    let (a, c) = (read("$a"), read("$c"));
    assert_eq!(fa.render_type(&a), "{ s?: μT1. { s?: T1, x?: Numeric|…, … }|…, x?: Numeric|…, … }");
    assert_eq!(fa.render_type(&c), "{ s?: μT1. { s?: T1, x?: Numeric|…, … }|…, x?: Numeric|…, … }");
    // Equal shapes closed on different variables are one type.
    assert_eq!(a, c);
    let hash = |t: &InferredType| BuildHasherDefault::<std::collections::hash_map::DefaultHasher>::default().hash_one(t);
    assert_eq!(hash(&a), hash(&c));
    assert_eq!(a.cmp(&c), std::cmp::Ordering::Equal);
    // Unlike recursions join into one that is neither variable's value.
    assert_eq!(
        fa.render_type(&read("$x")),
        "{ s?: μT1. { s?: T1, x?: Numeric|…, y?: Numeric|…, … }|…, x?: Numeric|…, y?: Numeric|…, … }"
    );
}

/// An inlay label's pieces name what they name: a back-reference the
/// declaration its recursion was closed on (in the file the analysis is
/// of), a class the class. Its text is the label's text.
#[test]
fn a_hint_label_names_its_declarations() {
    use crate::model::file_analysis::{DeclSite, LabelPart, LabelTarget, TypeLabel};
    let src = "sub tree { return $ENV{DEEP} ? [ 1, tree() ] : [] }\n\
               sub mk { my $n = { head => 1 }; $n->{tail} = $n; return [$n->{tail}, $n->{tail}] }\n\
               package Shop::Item;\nsub new { bless {}, shift }\npackage main;\n\
               sub item { return Shop::Item->new }\n";
    let hints = |fa: &FileAnalysis| -> Vec<TypeLabel> {
        fa.type_hints(Point::new(0, 0)..=Point::new(99, 0), None).into_iter().map(|h| h.label).collect()
    };
    let file = std::path::Path::new("/w/lib/Foo.pm");
    let site = |row, column, len| {
        LabelTarget::Site(DeclSite {
            file: file.to_path_buf(),
            span: Span { start: Point::new(row, column), end: Point::new(row, column + len) },
        })
    };
    let named = |text: &str, target| LabelPart::Named { text: text.into(), target };
    let text = |t: &str| LabelPart::Text(t.into());
    let mut fa = build_fa(src);
    fa.set_origin(Some(file));
    let labels = hints(&fa);
    let texts: Vec<String> = labels.iter().map(TypeLabel::to_string).collect();
    assert_eq!(texts, ["→ Sequence<>|Sequence<Numeric, tree()>", "→ Sequence<μT1. { head?, tail?, … }|…, T1>", "→ Self", "→ Shop::Item"]);
    assert_eq!(labels[0].parts(), [text("→ Sequence<>|Sequence<Numeric, "), named("tree()", site(0, 4, 4)), text(">")]);
    // The store escapes `$n`, so the cycle runs through the escaped copy
    // (`$n` opened), which no name holds: the back-reference is `T1`.
    assert_eq!(labels[1].parts(), [text("→ Sequence<μT1. { head?, tail?, … }|…, T1>")]);
    let class = LabelTarget::Class("Shop::Item".into());
    assert_eq!(labels[3].parts(), [text("→ "), named("Shop::Item", class)]);

    // An analysis that does not know its file names no site: the same
    // text, the back-references plain.
    let fa = build_fa(src);
    let labels = hints(&fa);
    assert_eq!(labels.iter().map(TypeLabel::to_string).collect::<Vec<_>>(), texts);
    assert_eq!(labels[0].parts(), [text("→ Sequence<>|Sequence<Numeric, tree()>")]);
    assert!(labels[3].names_any());
}

/// A recursion a loop's solver system closes is named by the variable it
/// is the value of, as one a frame closes is.
#[test]
fn a_loop_recursion_names_its_variable() {
    use crate::model::file_analysis::{LabelPart, LabelTarget};
    let mut fa = build_fa("sub lp { my $n = { v => 1 }; while (c()) { $n = { next => $n, v => 2 } } return [$n->{next}, $n->{next}] }\n");
    fa.set_origin(Some(std::path::Path::new("/w/lib/Foo.pm")));
    let hints = fa.type_hints(Point::new(0, 0)..=Point::new(99, 0), None);
    let texts: Vec<String> = hints.iter().map(|h| h.label.to_string()).collect();
    let site = hints.iter().flat_map(|h| h.label.parts()).find_map(|p| match p {
        LabelPart::Named { text, target: LabelTarget::Site(site) } if text == "$n" => Some(site.clone()),
        _ => None,
    });
    // TODO(escape-own-read): the copy of `$n` into each new node escapes
    // it where it is read, so `$n->{next}` is an opened node, not `$n`'s
    // value, and nothing names it yet. Holding the escape from the end of
    // its read brings back `Hopefully<$n>`, named at the declaration.
    assert_eq!(site.map(|s| s.span.start), None);
    assert_eq!(texts, ["→ Sequence<Maybe<{ next?, v?, … }>, Maybe<{ next?, v?, … }>>"]);
}

/// A recursion closed in another file names its declaration there.
#[test]
fn a_hint_back_reference_names_the_file_it_closed_in() {
    use crate::model::file_analysis::{LabelPart, LabelTarget};
    let mut lib = build_fa(
        "package Foo;\nuse Exporter 'import';\nour @EXPORT_OK = qw(tree);\n\
         sub tree { return $ENV{DEEP} ? [ 1, tree() ] : [] }\n1;\n",
    );
    lib.set_origin(Some(std::path::Path::new("/w/lib/Foo.pm")));
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    idx.register_workspace_module(std::path::PathBuf::from("/w/lib/Foo.pm"), std::sync::Arc::new(lib));
    let mut app = build_fa("use Foo qw(tree);\nmy $y = tree();\n");
    app.set_origin(Some(std::path::Path::new("/w/app.pl")));
    let hints = app.type_hints(Point::new(0, 0)..=Point::new(99, 0), Some(&idx));
    let [hint] = &hints[..] else { panic!("one hint: {hints:?}") };
    assert_eq!(hint.label.to_string(), ": Sequence<>|Sequence<Numeric, tree()>");
    let site = hint.label.parts().iter().find_map(|p| match p {
        LabelPart::Named { text, target: LabelTarget::Site(site) } if text == "tree()" => Some(site),
        _ => None,
    });
    let site = site.expect("`tree()` names its declaration");
    assert_eq!(site.file, std::path::Path::new("/w/lib/Foo.pm"));
    assert_eq!(site.span.start, Point::new(3, 4));
}

/// A call round a loop on a value that starts as the invocant dispatches on
/// the invocant's class as on any class: every class the loop can reach
/// answers.
#[test]
fn a_call_round_a_loop_dispatches_on_the_invocant() {
    let fa = build_fa(
        "package Leaf;\nsub new { bless {}, shift }\nsub more { 0 }\nsub next { $_[0] }\n\
         package Node;\nsub new { bless {}, shift }\nsub more { 1 }\nsub next { Leaf->new }\n\
         sub last { my $self = shift; my $n = $self; while ($n->more) { $n = $n->next } return $n }\n1;\n",
    );
    let t = fa.sub_return_type_at_arity("last", None).expect("typed");
    assert_eq!(crate::model::file_analysis::format_type_shape(&t), "Leaf|Node");
}

/// A slot written in a loop with the result of a call on another slot,
/// read back by a method of the same name: the frame the slot's writer
/// asks closes before its answer leaves the query.
#[test]
fn a_slot_filled_by_a_same_named_call_in_a_loop_closes() {
    let fa = build_fa(
        "package F;\nsub skip { my $this = shift; while ($this->{iterator}->hasNext()) { $this->{next} = $this->{iterator}->next(); } }\n\
         sub next { my $this = shift; return $this->{next}; }\n1;\n",
    );
    // nothing writes `iterator`, so its `next` is nothing known
    let t = fa.sub_return_type_at_arity("next", None).expect("typed");
    assert_eq!(crate::model::file_analysis::format_type_shape(&t), "unknown");
}

/// A list assignment reading the variable it assigns, after a branch that
/// wrote it: the join's arms are terms of the frame the read closes,
/// never dropped to wait for a round.
#[test]
fn a_list_assignment_reading_its_own_target_after_a_branch() {
    let fa = build_fa("package C;\nsub p { my ($x, $v) = @_; if ($x) { $v = 1 } my $c; ($c, $v) = ($v); return $v; }\n1;\n");
    let t = fa.sub_return_type_at_arity("p", None).expect("typed");
    // TODO(scalar-entry-one-value): `($v)` is one value by its syntax
    // whatever `$v` holds, so slot 1 is `Undef`; an open or untyped
    // scalar entry counts as a list of unknown length today.
    assert_eq!(crate::model::file_analysis::format_type_shape(&t), "unknown");
}


/// A push adds the values it is given: `push @a, @b` with `@b` still
/// growing in the loop splices `@b`'s elements into `@a`, never `@b` as
/// one element (a list of lists).
#[test]
fn a_push_of_a_list_growing_in_the_same_loop_splices() {
    for (src, want) in [
        ("package C;\nsub p { my (@a, @b); for my $x (1, 2) { push @a, @b; push @b, $x; } return \\@a; }\n1;\n", "Sequence<Numeric…>"),
        ("package C;\nsub p { my (@a, @b); while (rand) { push @a, @b; push @b, 'x'; } return \\@a; }\n1;\n", "Sequence<'x'…>"),
        ("package C;\nsub p { my (@a, @b); while (rand) { unshift @a, @b; push @b, 'x'; } return \\@a; }\n1;\n", "Sequence<'x'…>"),
    ] {
        let fa = build_fa(src);
        let t = fa.sub_return_type_at_arity("p", None).expect("typed");
        assert_eq!(crate::model::file_analysis::format_type_shape(&t), want, "{src}");
    }
}

/// A value that is a list or one other value splices its list and pushes
/// the other as one value, in the engine's spread as in the solver: never
/// the whole value as one element.
#[test]
fn a_push_of_a_list_or_a_scalar_splices_the_list() {
    let fa = build_fa("package C;\nsub p { my @a = (1); my @l = ('x'); my @b = (rand() ? @l : 2); push @a, @b; return $a[1]; }\n1;\n");
    let t = fa.sub_return_type_at_arity("p", None).expect("typed");
    assert_eq!(crate::model::file_analysis::format_type_shape(&t), "Numeric|'x'");
}

/// `@$r` / `%$r` read whole with `$r` maybe undef (or not there) give the
/// empty list or hash in that case, so the push may add nothing and slot 1
/// may be missing: the list is `[1]` or `[1, 'x']`, and slot 1 of the exact
/// `[1]` reads undef. A write through the same deref vivifies the container
/// instead, so its element is there.
#[test]
fn a_deref_of_a_maybe_undef_ref_reads_the_empty_container_there() {
    for (src, want) in [
        ("package C;\nsub p { my @a = (1); my $r = rand() ? ['x'] : undef; push @a, @$r; return $a[1]; }\n1;\n", "Hopefully<'x'>"),
        ("package C;\nsub p { my %h = (k => 1); my $r = rand() ? { j => 'x' } : undef; my %g = (%h, %$r); return $g{j}; }\n1;\n", "Hopefully<'x'>"),
        ("package C;\nsub p { my $r = rand() ? [] : undef; push @$r, 'x'; return $r->[0]; }\n1;\n", "'x'"),
    ] {
        let fa = build_fa(src);
        let t = fa.sub_return_type_at_arity("p", None).expect("typed");
        assert_eq!(crate::model::file_analysis::format_type_shape(&t), want, "{src}");
    }
}



/// A loop's writes each reach the head round the back edge: past a guarded
/// write the place holds the head joined with that write (its aux unknown),
/// and the next write grows that join too; an inner loop's head set aside
/// for the outer loop's system keeps its writes until that system solves.
#[test]
fn every_write_in_a_loop_reaches_the_head_past_guards_and_inner_loops() {
    for (src, want) in [
        (
            "package C;\nsub p { my ($fh) = @_; my %m; while (<$fh>) { $m{A} = 1 if /a/; $m{B} = 2 if /b/; $m{C} = 3 if /c/; } return \\%m; }\n1;\n",
            "{ A?: Numeric, B?: Numeric, C?: Numeric }",
        ),
        (
            "package C;\nsub p { my ($a, $b) = @_; my %rgb; for my $x (@$a) { for (@$b) { $rgb{$1} = 1 if $x =~ /(\\w+)/; } } return $rgb{red}; }\n1;\n",
            "Hopefully<Numeric>",
        ),
    ] {
        let fa = build_fa(src);
        let t = fa.sub_return_type_at_arity("p", None).expect("typed");
        assert_eq!(crate::model::file_analysis::format_type_shape(&t), want, "{src}");
    }
}

/// A write evaluates the value it stores before it stores it, so a read of
/// the written variable's contents inside that value sees the variable as
/// it was; a bare reference to the variable hands on the place written,
/// which holds the write by the time anything reads through it.
#[test]
fn a_write_reads_its_own_variable_as_it_was_but_hands_on_the_place() {
    use crate::model::file_analysis::format_type_shape;
    let fa = build_fa(
        "sub grow { my $h = { l => [] }; $h->{l} = [ @{$h->{l}}, 1 ]; return $h->{l} }\n\
         sub count { my $h = { c => 1 }; $h->{c} = $h->{c} + 1; return $h->{c} }\n\
         sub kids { my $h = {}; $h->{kids} = [ $h ]; return $h }\n",
    );
    let shape = |name| format_type_shape(&fa.sub_return_type_at_arity(name, None).expect("typed"));
    assert_eq!(shape("grow"), "Sequence<Numeric>");
    assert_eq!(shape("count"), "Numeric");
    assert_eq!(shape("kids"), "μT1. { kids?: Sequence<T1>|…, … }");
}

/// Only what may give the reference, or hold it, stores the variable in
/// itself: what an operator or `ref` makes of it is a value of its own.
#[test]
fn a_stored_value_holds_its_variable_only_where_it_may_give_it() {
    use crate::model::file_analysis::format_type_shape;
    let stored = |value: &str| {
        let fa = build_fa(&format!("sub f {{ my $c = shift; my $h = {{}}; $h->{{k}} = {value}; return $h }}\n"));
        format_type_shape(&fa.sub_return_type_at_arity("f", None).expect("typed"))
    };
    for value in ["$h", "+$h", "($h)", "[ $h ]", "{ h => $h }", "$h // 1", "$c ? $h : 1", "do { $h }", "[ ($h) x 3 ]"] {
        assert!(stored(value).contains('μ'), "{value}: {}", stored(value));
    }
    for value in ["ref $h", "!$h", "\"$h\"", "$h == $c", "$h + 1", "$h . ''", "-$h", "$h & 1", "$h ? 1 : 2", "($h && $c) ? 1 : 2", "g($h)", "$c->m($h)"] {
        assert!(!stored(value).contains('μ'), "{value}: {}", stored(value));
    }
}

/// `$$s{a}` and `${$s}{a}` are `$s->{a}`: a write, an edit, a delete or a
/// guard spelled one way is seen by a read spelled any other.
#[test]
fn a_sigil_deref_and_an_arrow_name_one_place() {
    let cases = [
        ("{ l => 1 }", "@{a} = 'x';", "@{a}"),
        ("{ l => 1 }", "@{a}{b} = 'x' if $g;", "@{a}{b}"),
        ("{ l => 1 }", "@{a}{b} = 'x' if $g;", "@{a}"),
        ("{ l => 1 }", "@{a}[0]{b} = 'x';", "@{a}[0]{b}"),
        ("[ 1 ]", "@[1]{b} = 'x';", "@[1]{b}"),
        ("{ l => 1 }", "push @{@{a}{b}}, 'x';", "@{a}{b}"),
        ("{ a => 1 }", "delete @{a};", "@{a}"),
        ("{ a => 1 }", "@{a} .= 'x';", "@{a}"),
        ("{ a => $g }", "return unless @{a}->isa('Foo');", "@{a}"),
        ("$g", "@{a} = 'x';", "@{a}"),
    ];
    // Only a subject's `@{` or `@[` with no container before it is spelled.
    let spell = |code: &str, base: &str| code.replace("@{@{", "PUSH{@{").replace("@{", &format!("{base}{{")).replace("@[", &format!("{base}[")).replace("PUSH{", "@{");
    for (init, write, read) in cases {
        let ask = |w: &str, r: &str| {
            let read = spell(read, r);
            let line = format!("my $t = {read};");
            let fa = build_fa(&format!("sub f {{\nmy ($g) = @_;\nmy $s = {init};\n{}\n{line}\nreturn $t;\n}}\n", spell(write, w)));
            fa.inferred_type_via_bag("$t", Point::new(4, line.len()))
        };
        let arrow = ask("$s->", "$s->");
        for (w, r) in [("$$s", "$s->"), ("$s->", "$$s"), ("$$s", "$$s"), ("${$s}", "$s->"), ("$s->", "${$s}")] {
            assert_eq!(ask(w, r), arrow, "{write} by {w}, {read} by {r}, over {init}");
        }
    }
}

/// A level reached through a block (`${$s->{a}}{b}`) is the level itself.
#[test]
fn a_block_deref_of_a_level_writes_below_it() {
    let ask = |write: &str| {
        let fa = build_fa(&format!("sub f {{\nmy $s = {{ l => 1 }};\n{write} = 'x';\nmy $t = $s->{{a}}{{b}};\nreturn $t;\n}}\n"));
        fa.inferred_type_via_bag("$t", Point::new(4, 0)).expect("typed")
    };
    assert_eq!(ask("${$s->{a}}{b}"), ask("$s->{a}{b}"));
}

/// Keys written as `$$s{a}{b}` are in the shape a later read asks.
#[test]
fn a_key_written_through_a_sigil_deref_is_no_typo() {
    let fa = build_fa("sub f {\nmy ($g) = @_;\nmy $s = { l => 1 };\n$$s{a}{b} = $g if $g;\n$$s{a}{b} .= join ' ', $$s{a}{b}, 1;\nprint $$s{typo};\nreturn $s;\n}\n");
    let keys = |sites: Vec<crate::model::file_analysis::KeyTypoSite>| sites.into_iter().map(|t| t.key).collect::<Vec<_>>();
    assert_eq!(keys(fa.projected_key_typos(None)), Vec::<String>::new());
    assert_eq!(keys(fa.closed_shape_key_typos(None)), ["typo"]);
}
