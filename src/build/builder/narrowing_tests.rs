//! Tests for flow-sensitive narrowing + the `Optional`/`Undef` lattice
//! it drives (`src/builder/narrowing.rs`). A child of the `tests`
//! module so it shares `build_fa`.

use crate::model::file_analysis::ReceiverPolicy;
use super::*;
use crate::model::file_analysis::{
    Binding, FileAnalysis, InferredType, PathStep, Place, Slot, Slots, TypeProvenance,
};
use tree_sitter::Point;

// ── Flow-sensitive narrowing (docs/adr/flow-narrowing.md) ──

#[test]
fn narrow_block_if_isa() {
    let fa = build_fa(
        "package P;\nsub f {\n    my ($x) = @_;\n    if ($x->isa('Foo')) {\n        $x->go;\n    }\n    $x->go;\n}",
    );
    // Inside the then-block: narrowed to Foo.
    assert_eq!(
        fa.inferred_type_via_bag("$x", Point::new(4, 8)),
        Some(InferredType::ClassName("Foo".into())),
        "isa guard narrows inside the block",
    );
    // After the block: widened back (untyped param → None).
    assert_eq!(
        fa.inferred_type_via_bag("$x", Point::new(6, 4)),
        Some(InferredType::Unknown),
        "narrowing does not leak past the block",
    );
}

#[test]
fn narrow_block_ref_eq_reftype() {
    let fa = build_fa(
        "package P;\nsub f {\n    my ($x) = @_;\n    if (ref($x) eq 'HASH') {\n        my $v = $x;\n    }\n}",
    );
    assert_eq!(
        fa.inferred_type_via_bag("$x", Point::new(4, 16)),
        Some(InferredType::HashRef),
        "ref() eq 'HASH' narrows to HashRef",
    );
}

#[test]
fn narrow_early_return_unless() {
    let fa = build_fa(
        "package P;\nsub f {\n    my ($x) = @_;\n    return unless $x->isa('Widget');\n    $x->layout;\n}",
    );
    assert_eq!(
        fa.inferred_type_via_bag("$x", Point::new(4, 4)),
        Some(InferredType::ClassName("Widget".into())),
        "return-unless asserts the type over the remainder",
    );
}

#[test]
fn narrow_logical_or_exit() {
    let fa = build_fa(
        "package P;\nsub f {\n    my ($x) = @_;\n    $x->isa('Session') or die;\n    $x->go;\n}",
    );
    assert_eq!(
        fa.inferred_type_via_bag("$x", Point::new(4, 4)),
        Some(InferredType::ClassName("Session".into())),
        "`G or die` narrows the remainder",
    );
}

#[test]
fn narrow_block_form_exit_narrows_the_remainder() {
    // An `if`/`unless` with no other arm whose block ends in an exit is the
    // block spelling of `return unless G`: the rest of the block runs where
    // the block was not entered. What runs before the exit, a comment
    // included, ends there too.
    let widget = Some(InferredType::ClassName("Widget".into()));
    for (src, why) in [
        ("package P;\nsub f {\n    my ($x) = @_;\n    unless ($x->isa('Widget')) { return; }\n    $x->layout;\n}", "unless BLOCK return"),
        ("package P;\nsub f {\n    my ($x) = @_;\n    if (!$x->isa('Widget')) { die \"x\" }\n    $x->layout;\n}", "if !G BLOCK die"),
        ("package P;\nsub f {\n    my ($x) = @_;\n    unless ($x->isa('Widget')) { warn 'no'; return }\n    $x->layout;\n}", "work, then the exit"),
        ("package P;\nsub f {\n    my ($x) = @_;\n    unless ($x->isa('Widget')) {\n        # why\n        exit 1;\n    }\n    $x->layout;\n}", "a comment, then exit"),
    ] {
        let row = src.lines().position(|l| l.contains("$x->layout")).unwrap();
        assert_eq!(fa_type_at(src, "$x", Point::new(row, 4)), widget, "{why}");
    }
    let fa = build_fa(
        "package P;\nsub f {\n    my ($c) = @_;\n    my $x = $c ? Foo->new : undef;\n    if (!defined $x) { die \"x\" }\n    $x->go;\n}",
    );
    assert_eq!(invocant_class_of(&fa, "go").as_deref(), Some("Foo"), "`!defined` exit strips the undef");
}

#[test]
fn narrow_block_form_without_exit_narrows_nothing_after() {
    // A block that may fall through, or a chain with another arm, says
    // nothing about the rest of the block.
    for (src, why) in [
        ("package P;\nsub f {\n    my ($x) = @_;\n    unless ($x->isa('Widget')) { warn 'no'; }\n    $x->layout;\n}", "no exit"),
        ("package P;\nsub f {\n    my ($x, $y) = @_;\n    unless ($x->isa('Widget')) { return if $y; }\n    $x->layout;\n}", "a conditional exit"),
    ] {
        let row = src.lines().position(|l| l.contains("$x->layout")).unwrap();
        assert_eq!(fa_type_at(src, "$x", Point::new(row, 4)), Some(InferredType::Unknown), "{why}");
    }
}

#[test]
fn narrow_after_a_chain_follows_the_one_arm_that_falls_through() {
    // A block leaves where any of its statements does, and a chain leaves
    // where every arm does, an `else` among them. After a chain whose one
    // arm falls through, the rest of the block runs where that arm does.
    let widget = Some(InferredType::ClassName("Widget".into()));
    let narrows = [
        ("unless ($x->isa('Widget')) { return; warn 'x'; }", "an exit not in last position"),
        ("if ($x->isa('Widget')) { warn 'w'; } else { return; }", "an else-arm exit"),
        ("unless ($x->isa('Widget')) { return; } else { warn 'w'; }", "unless, then else"),
        ("if (!$x->isa('Widget')) { return; } elsif ($y) { die 'y'; } else { warn 'w'; }", "only the else falls"),
        ("if ($y) { return; } elsif ($x->isa('Widget')) { warn 'w'; } else { die 'n'; }", "only the elsif falls"),
        ("if ($x->isa('Widget')) { warn 'w'; } elsif ($y) { return; } else { die 'n'; }", "only the then falls"),
        ("unless ($x->isa('Widget')) { if ($y) { return; } else { die 'y'; } }", "a nested chain whose every arm leaves"),
        ("unless ($x->isa('Widget')) {\n        return; # why\n    }", "a comment after the exit"),
    ];
    for (chain, why) in narrows {
        let src = format!("package P;\nsub f {{\n    my ($x, $y) = @_;\n    {chain}\n    $x->layout;\n}}");
        let row = src.lines().position(|l| l.contains("$x->layout")).unwrap();
        assert_eq!(fa_type_at(&src, "$x", Point::new(row, 4)), widget, "{why}");
    }
    let nothing = [
        ("if ($x->isa('Widget')) { return; } else { die 'n'; }", "every arm leaves"),
        ("if ($x->isa('Widget')) { warn 'w'; } elsif ($y) { warn 'y'; } else { return; }", "two arms fall through"),
        ("unless ($x->isa('Widget')) { if ($y) { return; } }", "a nested chain with no else"),
    ];
    for (chain, why) in nothing {
        let src = format!("package P;\nsub f {{\n    my ($x, $y) = @_;\n    {chain}\n    $x->layout;\n}}");
        let row = src.lines().position(|l| l.contains("$x->layout")).unwrap();
        assert_eq!(fa_type_at(&src, "$x", Point::new(row, 4)), Some(InferredType::Unknown), "{why}");
    }
}

#[test]
fn narrow_looks_through_a_bare_block() {
    // A bare block runs where it stands, so it leaves where its statements
    // do, and the rest of it is a block for a statement-level guard. It is
    // a loop that runs once, so `last` in it lands right after it.
    let widget = Some(InferredType::ClassName("Widget".into()));
    let src_of = |chain: &str| format!("package P;\nsub f {{\n    my ($x, $y) = @_;\n    {chain}\n    $x->layout;\n}}");
    let narrows = [
        ("unless ($x->isa('Widget')) { warn 'x'; { return; } }", "a bare block that returns"),
        ("if ($x->isa('Widget')) { warn 'w'; } else { { { die 'n'; } } }", "nested bare blocks in an else"),
        ("unless ($x->isa('Widget')) { { return; last; } }", "a `last` only reached past the leave"),
        // Every path out of the blocks went past the guard.
        ("{ warn 'x'; { return unless $x->isa('Widget'); } }", "a guard in a bare block narrows past it"),
    ];
    for (chain, why) in narrows {
        let src = src_of(chain);
        let row = src.lines().position(|l| l.contains("$x->layout")).unwrap();
        assert_eq!(fa_type_at(&src, "$x", Point::new(row, 4)), widget, "{why}");
    }
    let nothing = [
        ("unless ($x->isa('Widget')) { { warn 'x'; } }", "a bare block that falls through"),
        ("unless ($x->isa('Widget')) { { last if $y; return; } }", "a bare block a `last` leaves"),
    ];
    for (chain, why) in nothing {
        let src = src_of(chain);
        let row = src.lines().position(|l| l.contains("$x->layout")).unwrap();
        assert_eq!(fa_type_at(&src, "$x", Point::new(row, 4)), Some(InferredType::Unknown), "{why}");
    }
    // The rest of a bare block is narrowed by a guard inside it.
    let src = "package P;\nsub f {\n    my ($x) = @_;\n    {\n        return unless $x->isa('Widget');\n        $x->layout;\n    }\n}";
    assert_eq!(fa_type_at(src, "$x", Point::new(5, 8)), widget, "the rest of the bare block");
}

#[test]
fn narrow_after_a_loop_whose_body_always_leaves() {
    // A loop is left where its test fails, and where a `last` aimed at it
    // runs. With no such `last`, every way out is a failed test, whatever
    // the body does: falls through, `next`s, or leaves.
    let widget = Some(InferredType::ClassName("Widget".into()));
    let src_of = |chain: &str| format!("package P;\nsub f {{\n    my ($x, $y) = @_;\n    {chain}\n    $x->layout;\n}}");
    let narrows = [
        ("while (!$x->isa('Widget')) { return; }", "while"),
        ("until ($x->isa('Widget')) { warn 'x'; die 'n'; }", "until"),
        ("while (!$x->isa('Widget')) { if ($y) { return; } else { die 'y'; } }", "a chain whose every arm leaves"),
        ("for (; !$x->isa('Widget'); ) { return; }", "a C-style for"),
        ("while (!$x->isa('Widget')) { warn 'x'; }", "a body that falls through"),
        ("while (!$x->isa('Widget')) { next if $y; return; }", "a `next` goes back to the test"),
        ("while (!$x->isa('Widget')) { for my $z (@$y) { last; } return; }", "a `last` an inner loop owns"),
        ("L: while (!$x->isa('Widget')) { return; }", "a labelled loop"),
    ];
    for (chain, why) in narrows {
        let src = src_of(chain);
        let row = src.lines().position(|l| l.contains("$x->layout")).unwrap();
        assert_eq!(fa_type_at(&src, "$x", Point::new(row, 4)), widget, "{why}");
    }
    let nothing = [
        ("while (!$x->isa('Widget')) { last if $y; return; }", "a `last` before the exit"),
        ("L: while (!$x->isa('Widget')) { for my $z (@$y) { last L; } }", "a `last` naming the loop"),
    ];
    for (chain, why) in nothing {
        let src = src_of(chain);
        let row = src.lines().position(|l| l.contains("$x->layout")).unwrap();
        assert_eq!(fa_type_at(&src, "$x", Point::new(row, 4)), Some(InferredType::Unknown), "{why}");
    }
}

#[test]
fn narrow_at_file_top_level() {
    // A script's top level is a block for the rest-of-block rule.
    let widget = Some(InferredType::ClassName("Widget".into()));
    for (guard, why) in [
        ("die unless $x->isa('Widget');", "a postfix exit"),
        ("$x->isa('Widget') or die;", "an `or die`"),
        ("unless ($x->isa('Widget')) { exit 1; }", "a block form"),
        ("while (!$x->isa('Widget')) { exit 1; }", "a loop that always leaves"),
    ] {
        let src = format!("my $x = shift;\n{guard}\n$x->layout;\n");
        assert_eq!(fa_type_at(&src, "$x", Point::new(2, 0)), widget, "{why}");
    }
    let src = "my $x = shift;\nwarn 'x' unless $x->isa('Widget');\n$x->layout;\n";
    assert_eq!(fa_type_at(src, "$x", Point::new(2, 0)), None, "no exit");
}

fn fa_type_at(src: &str, var: &str, at: Point) -> Option<InferredType> {
    build_fa(src).inferred_type_via_bag(var, at)
}

#[test]
fn narrow_observed_through_method_dispatch() {
    // The invocant of `$x->paint` inside the block resolves to Foo, so a
    // method call dispatches on the narrowed class (the query seam).
    let fa = build_fa(
        "package Foo;\nsub paint { my ($self) = @_; }\npackage P;\nsub f {\n    my ($x) = @_;\n    if ($x->isa('Foo')) {\n        $x->paint;\n    }\n}",
    );
    let r = fa
        .refs()
        .iter()
        .find(|r| r.target_name == "paint" && matches!(r.kind, RefKind::MethodCall { .. }))
        .expect("paint method-call ref");
    assert_eq!(
        fa.receiver_classes(r, None, ReceiverPolicy::Navigate).single().map(str::to_string).as_deref(),
        Some("Foo"),
        "narrowed invocant dispatches on Foo",
    );
}

#[test]
fn narrow_negative_else_not_applied() {
    // The else-branch knows `$x` is NOT Foo — no positive type to assert.
    let fa = build_fa(
        "package P;\nsub f {\n    my ($x) = @_;\n    if ($x->isa('Foo')) {\n        $x->a;\n    } else {\n        $x->b;\n    }\n}",
    );
    assert_eq!(
        fa.inferred_type_via_bag("$x", Point::new(4, 8)),
        Some(InferredType::ClassName("Foo".into())),
        "then-branch still narrows",
    );
    assert_eq!(
        fa.inferred_type_via_bag("$x", Point::new(6, 8)),
        Some(InferredType::Unknown),
        "else-branch is not narrowed (negative polarity, deferred)",
    );
}

#[test]
fn narrow_negated_guard_skips_then_block() {
    // `if (!G) { BODY }` proves NOT-Foo in BODY — negative, so no narrowing.
    let fa = build_fa(
        "package P;\nsub f {\n    my ($x) = @_;\n    if (!$x->isa('Foo')) {\n        $x->a;\n    }\n}",
    );
    assert_eq!(
        fa.inferred_type_via_bag("$x", Point::new(4, 8)),
        Some(InferredType::Unknown),
        "negated guard does not positively narrow its block",
    );
}

#[test]
fn narrow_truncated_at_reassignment() {
    let fa = build_fa(
        "package P;\nsub f {\n    my ($x) = @_;\n    if ($x->isa('Foo')) {\n        $x->before;\n        $x = bar();\n        $x->after;\n    }\n}",
    );
    assert_eq!(
        fa.inferred_type_via_bag("$x", Point::new(4, 8)),
        Some(InferredType::ClassName("Foo".into())),
        "narrowed before the reassignment",
    );
    assert_ne!(
        fa.inferred_type_via_bag("$x", Point::new(6, 8)),
        Some(InferredType::ClassName("Foo".into())),
        "reassignment truncates the narrowing region",
    );
}

// Truncation must recognize EVERY way Perl rebinds a scalar, not just
// `$x = …` / `my $x` — else a stale narrowing leaks past the rebind (an
// always-on false `undef-deref` for the `defined`-guard flavor). One test
// per binding shape; the cutoff (`rebind_index`) reads the
// FlowEdge set, so each shape must mint a `@flow` edge targeting the subject.

#[test]
fn narrow_truncated_at_list_assignment() {
    // `($x, $y) = …` rebinds BOTH targets. Narrow `$y` — the non-first
    // target — to prove every element of the list ends its own narrowing.
    let fa = build_fa(
        "package P;\nsub f {\n    my ($x, $y) = @_;\n    if ($y->isa('Bar')) {\n        $y->before;\n        ($x, $y) = pair();\n        $y->after;\n    }\n}",
    );
    assert_eq!(
        fa.inferred_type_via_bag("$y", Point::new(4, 8)),
        Some(InferredType::ClassName("Bar".into())),
        "narrowed before the list-assignment",
    );
    assert_ne!(
        fa.inferred_type_via_bag("$y", Point::new(6, 8)),
        Some(InferredType::ClassName("Bar".into())),
        "list-assignment rebinds $y (a non-first target) → truncates",
    );
}

#[test]
fn narrow_truncated_at_foreach_loop_var() {
    let fa = build_fa(
        "package P;\nsub f {\n    my ($x) = @_;\n    if ($x->isa('Foo')) {\n        $x->before;\n        for $x (@items) {\n            $x->after;\n        }\n    }\n}",
    );
    assert_eq!(
        fa.inferred_type_via_bag("$x", Point::new(4, 8)),
        Some(InferredType::ClassName("Foo".into())),
        "narrowed before the loop",
    );
    assert_ne!(
        fa.inferred_type_via_bag("$x", Point::new(6, 12)),
        Some(InferredType::ClassName("Foo".into())),
        "foreach loop variable rebinds $x → truncates",
    );
}

#[test]
fn narrow_conjunction_intersects() {
    let fa = build_fa(
        "package P;\nsub f {\n    my ($x) = @_;\n    if ($x->isa('Foo') && $x->can('m')) {\n        $x->go;\n    }\n}",
    );
    assert_eq!(
        fa.inferred_type_via_bag("$x", Point::new(4, 8)),
        Some(InferredType::ClassName("Foo".into())),
        "&&-chain narrows on the isa conjunct",
    );
}

// ── Optional types: `return undef` ──

#[test]
fn optional_return_undef_or_value() {
    let fa = build_fa(
        "package P;\nsub maybe_make {\n    my ($ok) = @_;\n    return undef unless $ok;\n    return Foo->new;\n}",
    );
    assert_eq!(
        fa.sub_return_type_at_arity("maybe_make", None),
        Some(InferredType::Optional(Box::new(InferredType::ClassName(ObjectOf::exactly("Foo"))))),
        "return undef + return Foo->new folds to Optional<Foo>",
    );
}

#[test]
fn optional_not_applied_without_undef_arm() {
    // No undef arm → plain ClassName, not Optional (existing behavior).
    let fa = build_fa(
        "package P;\nsub make {\n    my ($ok) = @_;\n    return Foo->new;\n}",
    );
    assert_eq!(
        fa.sub_return_type_at_arity("make", None),
        Some(InferredType::ClassName(ObjectOf::exactly("Foo"))),
    );
}

#[test]
fn optional_defined_narrows_to_inner() {
    // maybe() : Optional<Foo>; `defined $r` strips it so $r->go dispatches Foo.
    let fa = build_fa(
        "package P;\nsub maybe { return undef unless 1; return Foo->new; }\nsub use_it {\n    my $r = maybe();\n    return unless defined $r;\n    $r->go;\n}",
    );
    assert_eq!(invocant_class_of(&fa, "go").as_deref(), Some("Foo"));
}

#[test]
fn optional_blessed_narrows_to_inner() {
    let fa = build_fa(
        "package P; use Scalar::Util qw(blessed);\nsub maybe { return undef unless 1; return Foo->new; }\nsub use_it {\n    my $r = maybe();\n    return unless blessed $r;\n    $r->go;\n}",
    );
    assert_eq!(invocant_class_of(&fa, "go").as_deref(), Some("Foo"));
}

#[test]
fn a_failed_blessed_test_proves_nothing() {
    // An unblessed ref fails `blessed` too: the `else` arm is not `undef`.
    let fa = build_fa(
        "package P; use Scalar::Util qw(blessed);\nsub f {\n    my $r = Foo->new;\n    if (blessed $r) { 1 }\n    else { $r->go }\n}",
    );
    assert_eq!(invocant_class_of(&fa, "go").as_deref(), Some("Foo"));
}

/// A test proves something of the value it read. A write that runs after it,
/// in the rest of the condition or in one tried later, leaves another value.
#[test]
fn a_write_after_a_test_ends_what_it_proved() {
    let leaf = InferredType::ClassName(ObjectOf::exactly("Leaf"));
    let at_go = |body: &str| {
        let src = format!(
            "package Block;\nsub new {{ bless {{}}, shift }}\npackage Leaf;\nsub new {{ bless {{}}, shift }}\npackage P;\nsub f {{\n    my ($p, $h, $k) = @_;\n    {body}\n}}"
        );
        let fa = build_fa(&src);
        let ty = src.find("$p->go").and_then(|at| {
            let before = &src[..at];
            fa.inferred_type_via_bag("$p", Point::new(before.matches('\n').count(), at - before.rfind('\n').unwrap() - 1))
        });
        (ty, invocant_class_of(&fa, "go"))
    };
    let go = |body: &str| at_go(body).1;
    let is_leaf = [
        "if ($p->isa('Block') && ($p = Leaf->new)) { $p->go }",
        "if ($p->isa('Block') and $p = Leaf->new) { $p->go }",
        "if (ref($p) eq 'Block' && ($p = Leaf->new)) { $p->go }",
        "$p->isa('Block') && ($p = Leaf->new) && $p->go;",
        "my $q = $p->isa('Block') && ($p = Leaf->new) ? $p->go : 1;",
        "while ($p->isa('Block') && ($p = Leaf->new)) { $p->go }",
        "$p->go if $p->isa('Block') && ($p = Leaf->new);",
        "$p->go if $p->isa('Block') and $p = Leaf->new;",
        "return unless $p->isa('Block') && ($p = Leaf->new); $p->go;",
        "if (defined $p) { 1 } elsif (($p = Leaf->new) == $k) { $p->go }",
        "if (defined $p) { 1 } elsif (($p = Leaf->new) == $k) { 1 } else { $p->go }",
    ];
    for body in is_leaf {
        assert_eq!(at_go(body).0.as_ref(), Some(&leaf), "{body}");
    }
    let slot = "if ($h->{p}->isa('Block') && ($h->{p} = Leaf->new)) { $h->{p}->go }";
    assert_eq!(go(slot).as_deref(), Some("Leaf"), "another value than the one tested");
    let moved = "if ($h->{$k}->isa('Block') && ($k = 'q')) { $h->{$k}->go }";
    assert_eq!(go(moved), None, "another slot than the one tested");
    let tested_last = [
        "if (($p = g()) && $p->isa('Block')) { $p->go }",
        "if ($p = g() and $p->isa('Block')) { $p->go }",
        "$p = $p->go if $p->isa('Block');",
        "$p->isa('Block') and $p = $p->go;",
        "if ($p->isa('Block') && ($k = 1)) { $p->go }",
        "if ($p->isa('Leaf') && ($p = g()) && $p->isa('Block')) { $p->go }",
    ];
    for body in tested_last {
        assert_eq!(go(body).as_deref(), Some("Block"), "{body}");
    }
}

/// What a test sends control to starts from the place as the test left it
/// going that way: `A && B` holds only once `B` ran, so a write in `B` is
/// always made there, and what `A` proved before a call in `B` that may write
/// still stands under what the call leaves.
#[test]
fn an_arm_starts_from_the_way_its_test_went() {
    let leaf = InferredType::ClassName(ObjectOf::exactly("Leaf"));
    let (string, maybe) = (InferredType::text("s"), InferredType::Optional(Box::new(InferredType::text("s"))));
    let read = |body: &str| {
        let src = format!(
            "package Leaf;\nsub new {{ bless {{}}, shift }}\npackage P;\nsub ok {{ return $_[0] }}\nsub f {{\n    my ($h) = @_;\n    my $x;\n    $x = 's' if $h;\n    {body}\n}}"
        );
        let fa = build_fa(&src);
        let at = src.find("$x->go").expect("a read to type");
        let before = &src[..at];
        fa.inferred_type_via_bag("$x", Point::new(before.matches('\n').count(), at - before.rfind('\n').unwrap() - 1))
    };
    let cases = [
        // B ran on every way in.
        ("if ($h and ($x = Leaf->new)) { $x->go }", &leaf),
        ("if ($h and ($x = Leaf->new) and $h->{y}) { $x->go }", &leaf),
        ("$x->go if $h and ($x = Leaf->new);", &leaf),
        ("while ($h->{a} and ($x = Leaf->new)) { $x->go }", &leaf),
        ("until (!$h->{a} or !($x = Leaf->new)) { $x->go }", &leaf),
        ("if ($h or ($x = Leaf->new)) { 1 } else { $x->go }", &leaf),
        ("if (!$h) { 1 } elsif ($h->{a} and ($x = Leaf->new)) { $x->go }", &leaf),
        // A held, then a call that may write.
        ("if ($x and ok($x)) { $x->go }", &string),
        ("$x->go if $x and ok($x);", &string),
        ("$x and ok($x) and $x->go;", &string),
        ("while ($x and ok($x)) { $x->go }", &string),
        ("unless ($x and ok($x)) { return } $x->go;", &string),
        ("return if !$x or !ok($x); $x->go;", &string),
        // Either half may have failed.
        ("if ($x and ok($x)) { 1 } else { $x->go }", &maybe),
        ("unless ($x and ok($x)) { $x->go }", &maybe),
    ];
    for (body, want) in cases {
        assert_eq!(read(body).as_ref(), Some(want), "{body}");
    }
}

/// The type of the first `$x->go` after `body`'s setup, where `nx` gives a
/// Leaf or nothing and `r` anything.
fn leaf_or_nothing_at_go(body: &str) -> Option<String> {
    let src = format!(
        "package Leaf;\nsub new {{ bless {{}}, shift }}\npackage Block;\nsub new {{ bless {{}}, shift }}\npackage P;\nsub r {{ return $_[0] }}\nsub nx {{ return $_[0] ? Leaf->new : undef }}\nsub f {{\n    my ($h) = @_;\n    {body}\n}}"
    );
    let fa = build_fa(&src);
    let at = src.find("$x->go").expect("a read to type");
    let before = &src[..at];
    fa.inferred_type_via_bag("$x", Point::new(before.matches('\n').count(), at - before.rfind('\n').unwrap() - 1))
        .as_ref()
        .map(crate::model::file_analysis::format_inferred_type)
}

/// An arm that is itself a branch starts from the test sending control to it,
/// and its own last arm from its own test: two joins that begin at one node.
#[test]
fn an_arm_that_is_a_branch_starts_from_the_test_around_it() {
    for (body, want) in [
        ("my $x = Leaf->new; my $z = r() && ($x = Block->new) ? 1 : r() ? ($x = undef) : $x->go;", "Block|Leaf"),
        ("my $x = Leaf->new; my $z = r() && ($x = Block->new) ? 1 : r() ? ($x = undef) : 2; $x->go;", "Maybe<Block|Leaf>"),
    ] {
        assert_eq!(leaf_or_nothing_at_go(body).as_deref(), Some(want), "{body}");
    }
}

/// What runs after a test it is spelled away from starts from that test: the
/// body and the step of a C-style `for`, and a statement its modifier guards,
/// whichever part of the test wrote.
#[test]
fn an_arm_spelled_away_from_its_test_starts_from_it() {
    for body in [
        "my $x; for (my $i = 0; r() && ($x = Leaf->new); $i++) { $x->go }",
        "my $x; for (my $i = 0; r() && ($x = Leaf->new); $x->go) { 1 }",
        "my $x = Block->new; for (my $i = 0; ($x = Leaf->new) && r(); $i++) { $x->go }",
        "my $x; $x->go while r() && ($x = Leaf->new);",
        "my $x; $x->go if ($x = Leaf->new) && r();",
        "my $x; $x->go unless !($x = Leaf->new) || r();",
    ] {
        assert_eq!(leaf_or_nothing_at_go(body).as_deref(), Some("Leaf"), "{body}");
    }
}

/// A join lands on the variable it joins, where an inner one has its name: a
/// call handed an element of the outer list writes the list.
#[test]
fn a_join_never_lands_on_an_inner_variable_of_its_name() {
    let body = "my $x = [Leaf->new]; for my $x (@$x) { next if !r($x); next if !$x->{n}; $x->go }";
    assert_eq!(leaf_or_nothing_at_go(body).as_deref(), Some("HashRef|Leaf"));
}

/// Where a chain tests a place, writes it and tests it again, the later test
/// is what holds past the chain. One the write did not follow still does.
#[test]
fn a_test_after_a_write_holds_where_the_one_before_it_ended() {
    for body in [
        "my $x = nx(); if (!$x || !($x = nx())) { return } $x->go;",
        "my $x = nx(); unless ($x && ($x = nx())) { return } $x->go;",
        "my $x = nx(); if (!$x) { 1 } elsif (!($x = nx())) { 1 } else { $x->go }",
        "my $x = nx(); if (!defined $x || !defined($x = nx()) || r()) { return } $x->go;",
        "my $x = nx(); if (!$x || !$x->ok || !defined $x) { return } $x->go;",
        "my $x; if (r() && defined($x = nx())) { $x->go }",
        "my $x = r(); if (($x = r())->isa('Leaf')) { $x->go }",
    ] {
        assert_eq!(leaf_or_nothing_at_go(body).as_deref(), Some("Leaf"), "{body}");
    }
    for body in ["my $x = nx(); if (!$x || r($x = nx())) { return } $x->go;", "my $x = nx(); if (!($x = nx()) || r($x = nx())) { return } $x->go;", "my $x = nx(); if (!$x || !($x = nx())) { 1 } elsif (r($x = nx())) { 1 } else { $x->go }"] {
        assert_eq!(leaf_or_nothing_at_go(body).as_deref(), Some("Maybe<Leaf>"), "{body}");
    }
}

/// An arm spelled ahead of its test holds what the test left, and only it:
/// the test's own reads never come from there, whatever it starts from.
#[test]
fn a_test_written_after_its_arm_never_reads_the_arm() {
    // Each body with the type `$i` reads at each of its spellings, in order.
    for (body, want) in [
        ("return $i->{m} if $i && $i->{m};", ["HashRef", "unknown", "unknown"]),
        ("$h->{g} = $i->{m} if $i && exists $i->{m};", ["HashRef", "unknown", "unknown"]),
        ("return '' unless $h ? $i->{w} : ($i->{w} //= 1); $i->go;", ["unknown", "unknown", "{ w?: Numeric|…, … }"]),
    ] {
        let fa = build_fa(&format!("package P;\nour %INFO;\nsub f {{\n    my ($h) = @_;\n    my $i = $INFO{{$h}};\n{body}\n}}"));
        let reads: Vec<String> = body
            .match_indices("$i")
            .map(|(col, _)| {
                fa.inferred_type_via_bag("$i", Point::new(5, col))
                    .map_or("nothing".into(), |t| crate::model::file_analysis::format_inferred_type(&t))
            })
            .collect();
        assert_eq!(reads, want, "{body}");
    }
}

#[test]
fn a_defined_region_is_an_edge_to_its_read() {
    // The region holds the subject's read in the guard, stripped when
    // asked: no fold pass materializes the strip.
    use crate::model::witnesses::{ProjectionStep, WitnessAttachment, WitnessPayload};
    let fa = build_fa(
        "package P;\nsub maybe { return undef unless 1; return Foo->new; }\nsub use_it {\n    my $r = maybe();\n    return unless defined $r;\n    $r->go;\n}",
    );
    let read = fa
        .witnesses
        .all()
        .iter()
        .find_map(|w| match (&w.attachment, &w.payload) {
            (
                WitnessAttachment::Place(_) | WitnessAttachment::Join { .. },
                WitnessPayload::Projected { base: WitnessAttachment::Expr(read), step: ProjectionStep::Defined(_) },
            ) => Some(*read),
            _ => None,
        })
        .expect("what the guard proves past the exit is a Defined projection");
    assert_eq!((read.start.row, read.start.column), (4, 26), "its base is `$r` as `defined` reads it");
    assert!(
        fa.witnesses.for_attachment(&WitnessAttachment::Expr(read)).iter().next().is_some(),
        "the walk types that read",
    );
    assert!(
        !fa.witnesses.all().iter().any(|w| matches!(
            (&w.attachment, &w.payload),
            (WitnessAttachment::Place(_), WitnessPayload::InferredType(t)) if matches!(t.raw(), InferredType::ClassName(_))
        )),
        "no stripped value is materialized on the place",
    );
    assert_eq!(fa.inferred_type_via_bag("$r", Point::new(5, 4)), Some(InferredType::ClassName(ObjectOf::exactly("Foo"))));
}

// ── Evaluation order: a statement modifier runs before its statement ──

#[test]
fn a_postfix_guard_reads_the_value_it_tested() {
    // `defined $r` runs before the assignment it decides, so the strip
    // reads `maybe()`'s Optional<Foo>, not the string the write leaves.
    let fa = build_fa(
        "package P;\nsub maybe { return undef unless 1; return Foo->new; }\nsub f { return 'x' }\nsub use_it {\n    my $r = maybe();\n    $r = f($r) if defined $r;\n}",
    );
    assert_eq!(fa.inferred_type_via_bag("$r", Point::new(5, 11)), Some(InferredType::ClassName(ObjectOf::exactly("Foo"))));
}

#[test]
fn every_read_in_a_postfix_condition_runs_before_its_statement() {
    // Not only `defined`: the receiver of a call in the condition is the
    // object the statement has not yet replaced.
    let fa = build_fa("package P;\nsub u {\n    my $o = Foo->new;\n    $o = Bar->new if $o->alive;\n}");
    assert_eq!(invocant_class_of(&fa, "alive").as_deref(), Some("Foo"));
}

#[test]
fn a_postfix_for_list_runs_before_its_statement() {
    let fa = build_fa("package P;\nsub u {\n    my $o = Foo->new;\n    $o = 'gone' for $o->items;\n}");
    assert_eq!(invocant_class_of(&fa, "items").as_deref(), Some("Foo"));
}

#[test]
fn a_postfix_condition_sees_its_own_earlier_writes() {
    // The statement's write is skipped, the condition's own is not.
    let fa = build_fa(
        "package P;\nsub u {\n    my $z = Bar->new;\n    $z = 'gone' if ($z = Foo->new) && $z->ok;\n}",
    );
    assert_eq!(invocant_class_of(&fa, "ok").as_deref(), Some("Foo"));
}

#[test]
fn a_postfix_condition_key_is_owned_by_the_value_it_reads() {
    // The key read in the condition belongs to the object the statement
    // has not yet replaced.
    let fa = build_fa(
        "package P;\nsub u {\n    my $cfg = Foo->new;\n    $cfg = Other->new unless $cfg->{loaded};\n}",
    );
    let owner = fa
        .refs()
        .iter()
        .find(|r| matches!(r.kind, RefKind::HashKeyAccess { .. }) && r.target_name == "loaded")
        .and_then(|r| fa.key_owner(r, None).single().cloned());
    assert_eq!(owner, Some(HashKeyOwner::Class("Foo".into())));
}

#[test]
fn a_callable_in_a_postfix_condition_runs_when_called() {
    // The sub is made before the statement runs and its body runs when it
    // is called: before the statement's write (`first` calls it at once) or
    // after it (a callback kept for later).
    let fa = build_fa(
        "package P;\nsub u {\n    my $o = Foo->new;\n    $o = Bar->new if first(sub { $o->alive });\n}",
    );
    let read = fa.inferred_type_via_bag("$o", Point::new(3, 33));
    let names = |arms: &[InferredType]| arms.iter().filter_map(|a| a.class_name().map(str::to_string)).collect::<Vec<_>>();
    assert!(
        matches!(&read, Some(InferredType::Union(arms)) if names(arms) == ["Bar", "Foo"]),
        "got {read:?}"
    );
}

#[test]
fn a_read_in_injected_code_in_a_postfix_condition_runs_before_its_statement() {
    // `s///e` code is its own parse; its climb goes on through the host.
    let fa = build_fa(
        "package P;\nsub u {\n    my $o = Foo->new;\n    $o = Bar->new if $s =~ s/x/$o->alive/e;\n}",
    );
    assert_eq!(invocant_class_of(&fa, "alive").as_deref(), Some("Foo"));
}

#[test]
fn a_ref_cut_to_nothing_in_a_postfix_condition_keeps_its_order() {
    // `%::`'s tail is empty, so its span sits between the head and the `;`.
    let fa = build_fa("package P;\nsub u {\n    my $o = 1;\n    $o = 2 if \\%::;\n}");
    let r = fa.refs().iter().find(|r| r.target_name == "%::").expect("a ref for %::");
    assert_eq!(r.span.start, r.span.end);
    assert!(r.evaluated_before.is_some());
}

#[test]
fn a_do_while_condition_reads_after_its_block() {
    // `do BLOCK while G` runs the block first: G sees the block's write.
    let fa = build_fa(
        "package P;\nsub u {\n    my $y = 'Bar';\n    do { $y = 'Foo' } while ($y->more);\n}",
    );
    assert_eq!(invocant_class_of(&fa, "more").as_deref(), Some("Foo"));
}

#[test]
fn a_type_a_conjunct_proves_outranks_its_defined() {
    // `blessed($t) && $t->isa('Foo')` holds `Foo` past the exit: the proven
    // type is already defined, so the `blessed` adds nothing beside it.
    let fa = build_fa(
        "package P; use Scalar::Util qw(blessed);\nsub use_it {\n    my $t = make();\n    unless (blessed($t) && $t->isa('Foo')) {\n        die 'not a Foo';\n    }\n    $t->go;\n}",
    );
    assert_eq!(invocant_class_of(&fa, "go").as_deref(), Some("Foo"));
}

#[test]
fn a_defined_guard_on_an_untyped_value_keeps_what_its_reads_know() {
    // `defined $c` on a value nothing types narrows nothing: the deref
    // inside still says `$c` is a hash.
    let fa = build_fa(
        "package P;\nsub u {\n    my ($self, $c) = @_;\n    $c ||= $self->ctx;\n    if (defined $c) {\n        my $d = $c->{d};\n        return $c;\n    }\n}",
    );
    assert_eq!(fa.inferred_type_via_bag("$c", Point::new(6, 15)), Some(InferredType::HashRef));
}

#[test]
fn optional_dispatches_leniently_without_guard() {
    // An unguarded Optional<Foo> still resolves its method receiver to Foo
    // (lenient navigation — goto/hover/completion shouldn't go dark just
    // because a `defined` guard hasn't been written; a future deref
    // diagnostic owns the "might be undef" warning). The lattice keeps the
    // value typed Optional<Foo> — only the receiver projection peels.
    let fa = build_fa(
        "package P;\nsub maybe { return undef unless 1; return Foo->new; }\nsub use_it {\n    my $r = maybe();\n    $r->go;\n}",
    );
    assert_eq!(
        fa.inferred_type_via_bag("$r", Point::new(4, 4)),
        Some(InferredType::Optional(Box::new(InferredType::ClassName(ObjectOf::exactly("Foo"))))),
        "the value stays typed Optional<Foo> (the lattice is unchanged)",
    );
    assert_eq!(
        invocant_class_of(&fa, "go").as_deref(),
        Some("Foo"),
        "the receiver dispatches leniently to Foo without a guard",
    );
}

#[test]
fn optional_receiver_goto_def_resolves() {
    // The motivating case: goto-def on a method called on an unguarded
    // Optional<Foo> lands on Foo's method, via the stamped nav edge that
    // `resolve_receiver` now resolves leniently.
    let fa = build_fa(
        "package Foo;\nsub go { my ($self) = @_; }\npackage P;\nsub maybe { return undef unless 1; return Foo->new; }\nsub use_it {\n    my $r = maybe();\n    $r->go;\n}",
    );
    let foo_go = fa.symbols().iter().find(|s| s.name == "go").unwrap();
    // Cursor on the `go` token of `$r->go`.
    assert_eq!(
        fa.find_definition(Point::new(6, 8), None),
        Some(foo_go.selection_span),
        "goto-def lands on Foo::go through the optional receiver",
    );
}

#[test]
fn undef_receiver_does_not_dispatch() {
    // A provably-Undef receiver dispatches nowhere — you can't navigate the
    // methods of nothing. `Undef` peels to None, unlike `Optional`.
    let fa = build_fa(
        "package P;\nsub f {\n    my ($x) = @_;\n    return if defined $x;\n    $x->go;\n}",
    );
    assert_eq!(
        invocant_class_of(&fa, "go").as_deref(),
        None,
        "a definitely-Undef receiver stays dark",
    );
}

#[test]
fn optional_ternary_production() {
    let fa = build_fa(
        "package P;\nsub f {\n    my ($c) = @_;\n    my $x = $c ? Foo->new : undef;\n    $x;\n}",
    );
    assert_eq!(
        fa.inferred_type_via_bag("$x", Point::new(4, 4)),
        Some(InferredType::Optional(Box::new(InferredType::ClassName(ObjectOf::exactly("Foo"))))),
        "$c ? Foo->new : undef produces Optional<Foo>",
    );
}

#[test]
fn optional_ternary_empty_list_arm() {
    // `()` coerces to undef in scalar context, so it's an undef arm too.
    let fa = build_fa(
        "package P;\nsub f {\n    my ($c) = @_;\n    my $x = $c ? Foo->new : ();\n    $x;\n}",
    );
    assert_eq!(
        fa.inferred_type_via_bag("$x", Point::new(4, 4)),
        Some(InferredType::Optional(Box::new(InferredType::ClassName(ObjectOf::exactly("Foo"))))),
        "$c ? Foo->new : () produces Optional<Foo>",
    );
}

#[test]
fn optional_ternary_then_defined_narrows() {
    let fa = build_fa(
        "package P;\nsub f {\n    my ($c) = @_;\n    my $x = $c ? Foo->new : undef;\n    return unless defined $x;\n    $x->go;\n}",
    );
    assert_eq!(invocant_class_of(&fa, "go").as_deref(), Some("Foo"));
}

#[test]
fn optional_ternary_conflict_is_a_union() {
    // Two distinct concrete arms (no undef) are a union, not Optional.
    let fa = build_fa(
        "package P;\nsub f {\n    my ($c) = @_;\n    my $x = $c ? Foo->new : Bar->new;\n    $x;\n}",
    );
    assert_eq!(
        fa.inferred_type_via_bag("$x", Point::new(4, 4)),
        Some(crate::model::file_analysis::join(
            &InferredType::ClassName(ObjectOf::exactly("Foo")),
            &InferredType::ClassName(ObjectOf::exactly("Bar")),
            &crate::model::file_analysis::Unordered,
        )),
        "Foo vs Bar is a union, not Optional",
    );
}

// ── Negative lattice: Undef on the `defined` family ──

#[test]
fn negative_return_if_defined_is_undef() {
    let fa = build_fa(
        "package P;\nsub f {\n    my ($x) = @_;\n    return if defined $x;\n    my $y = $x;\n}",
    );
    assert_eq!(
        fa.inferred_type_via_bag("$x", Point::new(4, 12)),
        Some(InferredType::Undef),
        "after `return if defined $x`, $x is undef",
    );
}

#[test]
fn negative_unless_defined_block_is_undef() {
    let fa = build_fa(
        "package P;\nsub f {\n    my ($x) = @_;\n    unless (defined $x) {\n        my $y = $x;\n    }\n}",
    );
    assert_eq!(
        fa.inferred_type_via_bag("$x", Point::new(4, 16)),
        Some(InferredType::Undef),
        "inside `unless (defined $x)`, $x is undef",
    );
}

#[test]
fn negative_defined_then_else_split() {
    // then-branch strips Optional<Foo> → Foo; else-branch → Undef.
    let fa = build_fa(
        "package P;\nsub maybe { return undef unless 1; return Foo->new; }\nsub f {\n    my $r = maybe();\n    if (defined $r) {\n        $r->a;\n    } else {\n        my $y = $r;\n    }\n}",
    );
    assert_eq!(invocant_class_of(&fa, "a").as_deref(), Some("Foo"));
    assert_eq!(
        fa.inferred_type_via_bag("$r", Point::new(7, 16)),
        Some(InferredType::Undef),
        "else-branch: $r is undef",
    );
}

#[test]
fn negative_isa_else_stays_wide() {
    // `isa` has no representable complement, so the else is NOT narrowed.
    let fa = build_fa(
        "package P;\nsub f {\n    my ($x) = @_;\n    if ($x->isa('Foo')) {\n        $x->a;\n    } else {\n        my $y = $x;\n    }\n}",
    );
    assert_eq!(invocant_class_of(&fa, "a").as_deref(), Some("Foo"));
    assert_eq!(
        fa.inferred_type_via_bag("$x", Point::new(6, 16)),
        Some(InferredType::Unknown),
        "isa else has no positive target — stays wide, not Undef",
    );
}

// ── elsif-chain cumulative negation ──

#[test]
fn narrow_elsif_else_defined_is_undef() {
    // The `else` of an `if (defined) / elsif / else` chain asserts the
    // negation of every preceding condition — `!defined $x` → Undef.
    let fa = build_fa(
        "package P;\nsub f {\n    my ($x, $c) = @_;\n    if (defined $x) {\n        my $a = $x;\n    } elsif ($c) {\n        my $b = $x;\n    } else {\n        my $z = $x;\n    }\n}",
    );
    assert_eq!(
        fa.inferred_type_via_bag("$x", Point::new(8, 16)),
        Some(InferredType::Undef),
        "elsif-chain else: !defined $x → Undef",
    );
    // The intervening elsif block also runs only when !defined $x.
    assert_eq!(
        fa.inferred_type_via_bag("$x", Point::new(6, 16)),
        Some(InferredType::Undef),
        "elsif block: prior !defined $x → Undef",
    );
    // The then-block still strips to the inner (defined holds there).
    assert_ne!(
        fa.inferred_type_via_bag("$x", Point::new(4, 16)),
        Some(InferredType::Undef),
        "then-block is not Undef (defined holds)",
    );
}

/// A write in one arm ends what the test said of the variable there and
/// nowhere else: the next arm runs only when the first did not.
#[test]
fn a_rebind_in_one_arm_leaves_the_later_arms_their_fact() {
    let fa = build_fa(
        "package P;\nsub f {\n    my ($x, $c) = @_;\n    if (defined $x) {\n        $x = 1;\n    } elsif ($c) {\n        $x = 'a';\n        my $b = $x;\n    } else {\n        my $z = $x;\n    }\n}",
    );
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(7, 16)), Some(InferredType::text("a")), "rebound in this arm");
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(9, 16)), Some(InferredType::Undef), "neither write ran");
}

#[test]
fn narrow_elsif_else_isa_stays_wide() {
    // `isa` has no representable complement, so an elsif-chain else over an
    // isa guard stays wide (no false Undef).
    let fa = build_fa(
        "package P;\nsub f {\n    my ($x, $c) = @_;\n    if ($x->isa('Foo')) {\n        my $a = $x;\n    } elsif ($c) {\n        my $b = $x;\n    } else {\n        my $z = $x;\n    }\n}",
    );
    assert_eq!(
        fa.inferred_type_via_bag("$x", Point::new(8, 16)),
        Some(InferredType::Unknown),
        "isa has no positive complement — elsif else stays wide",
    );
}

// ── Place narrowing: `$self->{x}` ──

/// Class an invocant resolves to for the method-call ref named `method`.
fn invocant_class_of(fa: &FileAnalysis, method: &str) -> Option<String> {
    let r = fa
        .refs()
        .iter()
        .find(|r| r.target_name == method && matches!(r.kind, RefKind::MethodCall { .. }))
        .unwrap_or_else(|| panic!("no method-call ref for {method}"));
    fa.receiver_classes(r, None, ReceiverPolicy::Navigate).single().map(str::to_string)
}

/// The place under the lexical `root` (declared once in the source) at `path`.
fn lexical_place(fa: &FileAnalysis, root: &str, path: Vec<PathStep>) -> Place {
    let sym = fa.symbols().iter().find(|s| s.name == root).unwrap_or_else(|| panic!("no symbol {root}"));
    Place { root: Binding::Lexical(sym.id), path }
}

fn key(k: &str) -> PathStep {
    PathStep::Hash(Slots::One(Slot::Const(k.to_string())))
}

#[test]
fn narrow_place_block_if_isa() {
    let fa = build_fa(
        "package P;\nsub f {\n    my ($self) = @_;\n    if ($self->{h}->isa('Foo')) {\n        $self->{h}->go;\n    }\n}",
    );
    assert_eq!(
        fa.place_type_at(&lexical_place(&fa, "$self", vec![PathStep::Deref, key("h")]), crate::model::witnesses::ReadPoint::position(Point::new(4, 8)), None),
        Some(InferredType::ClassName("Foo".into())),
        "place isa guard narrows the slot inside the block",
    );
    assert_eq!(invocant_class_of(&fa, "go").as_deref(), Some("Foo"));
}

#[test]
fn narrow_place_early_return() {
    let fa = build_fa(
        "package P;\nsub f {\n    my ($self) = @_;\n    return unless $self->{cfg}->isa('Cfg');\n    $self->{cfg}->load;\n}",
    );
    assert_eq!(invocant_class_of(&fa, "load").as_deref(), Some("Cfg"));
}

#[test]
fn narrow_place_method_on_value_keeps_slot() {
    // A method call on the slot's VALUE doesn't disturb the slot, so both
    // uses stay narrowed.
    let fa = build_fa(
        "package P;\nsub f {\n    my ($self) = @_;\n    return unless $self->{db}->isa('Schema');\n    $self->{db}->connect;\n    $self->{db}->disconnect;\n}",
    );
    assert_eq!(invocant_class_of(&fa, "connect").as_deref(), Some("Schema"));
    assert_eq!(invocant_class_of(&fa, "disconnect").as_deref(), Some("Schema"));
}

#[test]
fn narrow_place_truncated_by_slot_write() {
    let fa = build_fa(
        "package P;\nsub f {\n    my ($self) = @_;\n    return unless $self->{x}->isa('Foo');\n    $self->{x}->before;\n    $self->{x} = other();\n    $self->{x}->after;\n}",
    );
    assert_eq!(invocant_class_of(&fa, "before").as_deref(), Some("Foo"));
    assert_ne!(
        invocant_class_of(&fa, "after").as_deref(),
        Some("Foo"),
        "writing the slot truncates the narrowing",
    );
}

#[test]
fn narrow_place_truncated_by_opaque_root_op() {
    let fa = build_fa(
        "package P;\nsub f {\n    my ($self) = @_;\n    return unless $self->{x}->isa('Foo');\n    $self->{x}->before;\n    $self->reset;\n    $self->{x}->after;\n}",
    );
    assert_eq!(invocant_class_of(&fa, "before").as_deref(), Some("Foo"));
    assert_ne!(
        invocant_class_of(&fa, "after").as_deref(),
        Some("Foo"),
        "an opaque op on the root ($self->reset) truncates the narrowing",
    );
}

#[test]
fn narrow_place_dynamic_key() {
    // A plain-scalar key names one slot while the scalar is unchanged
    // (`$self->{$k}`), so it narrows like a constant-key place.
    let fa = build_fa(
        "package P;\nsub f {\n    my ($self, $k) = @_;\n    return unless $self->{$k}->isa('Foo');\n    $self->{$k}->go;\n}",
    );
    assert_eq!(
        invocant_class_of(&fa, "go").as_deref(),
        Some("Foo"),
        "a plain-scalar key is a stable place and narrows",
    );
}

#[test]
fn narrow_place_dynamic_key_truncated_by_key_reassign() {
    // Reassigning the key scalar `$k` breaks the place identity, so the
    // narrowing ends there.
    let fa = build_fa(
        "package P;\nsub f {\n    my ($self, $k) = @_;\n    return unless $self->{$k}->isa('Foo');\n    $self->{$k}->before;\n    $k = 'other';\n    $self->{$k}->after;\n}",
    );
    assert_eq!(invocant_class_of(&fa, "before").as_deref(), Some("Foo"));
    assert_ne!(
        invocant_class_of(&fa, "after").as_deref(),
        Some("Foo"),
        "reassigning the key scalar truncates the dynamic-key narrowing",
    );
}

#[test]
fn narrow_place_dynamic_key_truncated_by_slot_write() {
    // Writing the same dynamic slot truncates.
    let fa = build_fa(
        "package P;\nsub f {\n    my ($self, $k) = @_;\n    return unless $self->{$k}->isa('Foo');\n    $self->{$k}->before;\n    $self->{$k} = other();\n    $self->{$k}->after;\n}",
    );
    assert_eq!(invocant_class_of(&fa, "before").as_deref(), Some("Foo"));
    assert_ne!(
        invocant_class_of(&fa, "after").as_deref(),
        Some("Foo"),
        "writing the dynamic slot truncates the narrowing",
    );
}

#[test]
fn narrow_place_multihop_isa() {
    let fa = build_fa(
        "package P;\nsub f {\n    my ($self) = @_;\n    return unless $self->{a}{b}->isa('Foo');\n    $self->{a}{b}->go;\n}",
    );
    assert_eq!(invocant_class_of(&fa, "go").as_deref(), Some("Foo"));
}

#[test]
fn narrow_place_multihop_method_on_value_keeps_slot() {
    // A method call on the deep slot's value doesn't disturb it.
    let fa = build_fa(
        "package P;\nsub f {\n    my ($self) = @_;\n    return unless $self->{a}{b}->isa('Foo');\n    $self->{a}{b}->one;\n    $self->{a}{b}->two;\n}",
    );
    assert_eq!(invocant_class_of(&fa, "one").as_deref(), Some("Foo"));
    assert_eq!(invocant_class_of(&fa, "two").as_deref(), Some("Foo"));
}

#[test]
fn narrow_place_multihop_truncated_by_intermediate_prefix_op() {
    // A method call on the intermediate prefix ($self->{a}) could mutate the
    // object holding {b}, so it truncates the deeper narrowing.
    let fa = build_fa(
        "package P;\nsub f {\n    my ($self) = @_;\n    return unless $self->{a}{b}->isa('Foo');\n    $self->{a}{b}->before;\n    $self->{a}->mutate;\n    $self->{a}{b}->after;\n}",
    );
    assert_eq!(invocant_class_of(&fa, "before").as_deref(), Some("Foo"));
    assert_ne!(
        invocant_class_of(&fa, "after").as_deref(),
        Some("Foo"),
        "an op on the intermediate prefix truncates the deep narrowing",
    );
}

#[test]
fn narrow_place_multihop_sibling_write_keeps_slot() {
    // Writing a sibling slot ($self->{a}{c}) doesn't disturb $self->{a}{b}.
    let fa = build_fa(
        "package P;\nsub f {\n    my ($self) = @_;\n    return unless $self->{a}{b}->isa('Foo');\n    $self->{a}{c} = 1;\n    $self->{a}{b}->after;\n}",
    );
    assert_eq!(
        invocant_class_of(&fa, "after").as_deref(),
        Some("Foo"),
        "a sibling-slot write does not truncate",
    );
}

#[test]
fn narrow_place_ref_eq() {
    let fa = build_fa(
        "package P;\nsub f {\n    my ($self) = @_;\n    return unless ref($self->{cfg}) eq 'HASH';\n    my $v = $self->{cfg};\n}",
    );
    assert_eq!(
        fa.place_type_at(&lexical_place(&fa, "$self", vec![PathStep::Deref, key("cfg")]), crate::model::witnesses::ReadPoint::position(Point::new(4, 12)), None),
        Some(InferredType::HashRef),
        "ref(place) eq 'HASH' narrows the slot",
    );
}

// ── Place identity: a place is its root's binding plus its path ──

#[test]
fn narrow_place_package_alias_spellings_share_the_place() {
    // `our %h` in `P` and `%P::h` are one variable, so a guard on one
    // spelling narrows a use through the other, and a write through either
    // disturbs it.
    let fa = build_fa(
        "package P;\nour %h;\nsub f {\n    return unless $P::h{cfg}->isa('Cfg');\n    $h{cfg}->load;\n    %P::h = ();\n    $h{cfg}->after;\n}",
    );
    assert_eq!(invocant_class_of(&fa, "load").as_deref(), Some("Cfg"));
    assert_ne!(
        invocant_class_of(&fa, "after").as_deref(),
        Some("Cfg"),
        "a write through the qualified spelling disturbs the place",
    );
}

#[test]
fn narrow_place_implicit_and_explicit_arrow_are_one_place() {
    let fa = build_fa(
        "package P;\nsub f {\n    my ($self) = @_;\n    return unless $self->{a}{b}->isa('Foo');\n    $self->{a}->{b}->go;\n    $$self{a}{b}->again;\n}",
    );
    assert_eq!(invocant_class_of(&fa, "go").as_deref(), Some("Foo"));
    assert_eq!(invocant_class_of(&fa, "again").as_deref(), Some("Foo"), "a sigil deref is the arrow");
}

#[test]
fn narrow_place_quoted_and_bare_keys_are_one_key() {
    let fa = build_fa(
        "package P;\nsub f {\n    my ($self) = @_;\n    return unless $self->{'cfg'}->isa('Cfg');\n    $self->{cfg}->load;\n    $self->{\"cfg\"}->again;\n}",
    );
    assert_eq!(invocant_class_of(&fa, "load").as_deref(), Some("Cfg"));
    assert_eq!(invocant_class_of(&fa, "again").as_deref(), Some("Cfg"));
}

#[test]
fn narrow_place_slice_disturbs_only_the_slots_it_names() {
    let fa = build_fa(
        "package P;\nsub f {\n    my %h = @_;\n    return unless $h{a}->isa('Foo');\n    @h{qw(b c)} = (1, 2);\n    $h{a}->kept;\n    @h{'a', 'b'} = (1, 2);\n    $h{a}->gone;\n}",
    );
    assert_eq!(invocant_class_of(&fa, "kept").as_deref(), Some("Foo"), "a slice of sibling slots keeps the slot");
    assert_ne!(invocant_class_of(&fa, "gone").as_deref(), Some("Foo"), "a slice naming the slot disturbs it");
}

#[test]
fn narrow_place_shadowing_variable_is_another_place() {
    // The inner `$self` is another variable: writing its slot leaves the
    // outer one narrowed.
    let fa = build_fa(
        "package P;\nsub f {\n    my ($self) = @_;\n    return unless $self->{x}->isa('Foo');\n    {\n        my $self = {};\n        $self->{x} = 1;\n    }\n    $self->{x}->after;\n}",
    );
    assert_eq!(invocant_class_of(&fa, "after").as_deref(), Some("Foo"));
}

#[test]
fn narrow_place_truncated_by_computed_key_write() {
    // A computed key may name any slot.
    let fa = build_fa(
        "package P;\nsub f {\n    my ($self, $k) = @_;\n    return unless $self->{x}->isa('Foo');\n    $self->{$k . 'y'} = 1;\n    $self->{x}->after;\n}",
    );
    assert_ne!(invocant_class_of(&fa, "after").as_deref(), Some("Foo"));
}

#[test]
fn narrow_place_ends_at_delete_undef_and_local() {
    // Each leaves the slot without the guarded value; `exists` reads it.
    for reset in ["delete $self->{x};", "undef $self->{x};", "undef($self->{x});", "local $self->{x};", "delete local $self->{x};"] {
        let fa = build_fa(&format!(
            "package P;\nsub f {{\n    my ($self) = @_;\n    return unless $self->{{x}}->isa('Foo');\n    $self->{{x}}->before;\n    {reset}\n    $self->{{x}}->after;\n}}",
        ));
        assert_eq!(invocant_class_of(&fa, "before").as_deref(), Some("Foo"), "{reset}");
        assert_ne!(invocant_class_of(&fa, "after").as_deref(), Some("Foo"), "{reset}");
    }
    let fa = build_fa(
        "package P;\nsub f {\n    my ($self) = @_;\n    return unless $self->{x}->isa('Foo');\n    exists $self->{x};\n    $self->{x}->after;\n}",
    );
    assert_eq!(invocant_class_of(&fa, "after").as_deref(), Some("Foo"), "exists only reads");
}

// ── Place narrowing: direct element form (`$h{k}` / `$a[0]`) ──

#[test]
fn narrow_place_direct_hash_isa() {
    // Direct hash element — base is `%h`, not a scalar deref.
    let fa = build_fa(
        "package P;\nsub f {\n    my %h = @_;\n    return unless $h{cfg}->isa('Cfg');\n    $h{cfg}->load;\n}",
    );
    assert_eq!(
        fa.place_type_at(&lexical_place(&fa, "%h", vec![key("cfg")]), crate::model::witnesses::ReadPoint::position(Point::new(4, 4)), None),
        Some(InferredType::ClassName("Cfg".into())),
        "direct hash-element isa guard narrows the slot",
    );
    assert_eq!(invocant_class_of(&fa, "load").as_deref(), Some("Cfg"));
}

#[test]
fn narrow_place_direct_array_isa() {
    // Direct array element — base is `@a`.
    let fa = build_fa(
        "package P;\nsub f {\n    my @a = @_;\n    return unless $a[0]->isa('Widget');\n    $a[0]->paint;\n}",
    );
    assert_eq!(invocant_class_of(&fa, "paint").as_deref(), Some("Widget"));
}

#[test]
fn narrow_place_direct_truncated_by_whole_container_write() {
    // Reassigning the whole `%h` truncates the slot narrowing.
    let fa = build_fa(
        "package P;\nsub f {\n    my %h = @_;\n    return unless $h{x}->isa('Foo');\n    $h{x}->before;\n    %h = ();\n    $h{x}->after;\n}",
    );
    assert_eq!(invocant_class_of(&fa, "before").as_deref(), Some("Foo"));
    assert_ne!(
        invocant_class_of(&fa, "after").as_deref(),
        Some("Foo"),
        "reassigning the whole hash truncates the narrowing",
    );
}

#[test]
fn narrow_place_direct_slot_read_keeps_slot() {
    // Reading the slot value doesn't disturb it — both uses stay narrowed.
    let fa = build_fa(
        "package P;\nsub f {\n    my %h = @_;\n    return unless $h{db}->isa('Schema');\n    $h{db}->connect;\n    $h{db}->disconnect;\n}",
    );
    assert_eq!(invocant_class_of(&fa, "connect").as_deref(), Some("Schema"));
    assert_eq!(invocant_class_of(&fa, "disconnect").as_deref(), Some("Schema"));
}

#[test]
fn optional_bare_return_then_defined() {
    // The dominant idiom: `return unless …; return Obj->new` is Optional,
    // and a `defined` guard at the call site recovers the class.
    let fa = build_fa(
        "package P;\nsub maybe { return unless 1; return Foo->new; }\nsub use_it {\n    my $r = maybe();\n    return unless defined $r;\n    $r->go;\n}",
    );
    assert_eq!(invocant_class_of(&fa, "go").as_deref(), Some("Foo"));
}

#[test]
fn optional_return_provenance() {
    // --dump-package should explain an Optional return via the join.
    let fa = build_fa("package P;\nsub maybe { return undef unless 1; return Foo->new; }\n");
    let sid = fa.symbols().iter().find(|s| s.name == "maybe").unwrap().id;
    match fa.return_type_provenance(sid, None) {
        TypeProvenance::ReducerFold { evidence, .. } => assert!(
            evidence.iter().any(|e| e == "optional_join"),
            "evidence should record the optional join, got {evidence:?}",
        ),
        other => panic!("expected ReducerFold provenance, got {other:?}"),
    }
}

#[test]
fn optional_maybe_isa_scalar() {
    let fa = build_fa("package P;\nuse Moo;\nhas x => (is => 'ro', isa => 'Maybe[Int]');\n");
    assert_eq!(
        fa.sub_return_type_at_arity("x", Some(0)),
        Some(InferredType::Optional(Box::new(InferredType::Numeric))),
        "Maybe[Int] accessor returns Optional<Numeric>",
    );
}

#[test]
fn optional_maybe_isa_instance() {
    let fa = build_fa(
        "package P;\nuse Moo;\nhas thing => (is => 'ro', isa => 'Maybe[InstanceOf[\"Foo\"]]');\n",
    );
    assert_eq!(
        fa.sub_return_type_at_arity("thing", Some(0)),
        Some(InferredType::Optional(Box::new(InferredType::ClassName("Foo".into())))),
        "Maybe[InstanceOf['Foo']] accessor returns Optional<Foo>",
    );
}

// ── cst reuse: grouping peel + plain-literal strictness flow through
//    the shared `cst` primitives (cst::peel_groups /
//    cst::first_named_child_where / cst::string_content_text) ──


#[test]
fn narrow_isa_const_folded_class_arg() {
    // `my $C = 'Foo'; $x->isa($C)` — the fold pins $C to one class, so the
    // guard narrows just like a literal class name.
    let fa = build_fa(
        "package P;\nsub f {\n    my ($x) = @_;\n    my $C = 'Foo';\n    return unless $x->isa($C);\n    $x->go;\n}",
    );
    assert_eq!(
        invocant_class_of(&fa, "go").as_deref(),
        Some("Foo"),
        "a const-folded class name narrows the isa guard",
    );
}

#[test]
fn narrow_isa_interpolated_arg_stays_wide() {
    // string_content_text rejects interpolation, so `isa("$cls")`
    // is NOT a literal class-name guard and must not narrow.
    let fa = build_fa(
        "package P;\nsub f {\n    my ($x, $cls) = @_;\n    return unless $x->isa(\"$cls\");\n    $x->go;\n}",
    );
    assert_eq!(
        invocant_class_of(&fa, "go").as_deref(),
        None,
        "interpolated isa arg is not a literal class name",
    );
}

#[test]
fn narrow_ref_eq_paren_wrapped_arg() {
    // first_named_child_where peels the `(...)` around the ref() operand.
    let fa = build_fa(
        "package P;\nsub f {\n    my ($x) = @_;\n    return unless ref(($x)) eq 'Foo';\n    $x->go;\n}",
    );
    assert_eq!(invocant_class_of(&fa, "go").as_deref(), Some("Foo"));
}

// ---- `Unknown`: a write nothing can type still happened ----

#[test]
fn a_rebind_nothing_can_type_retires_the_prior_belief() {
    // Temporal ordering alone reads the stale belief here: the write's RHS
    // has no type, so without an `Unknown` witness the fold falls back on
    // the newest belief it can read — the one the write replaced.
    let fa = build_fa("sub f {\n  my $ct = undef;\n  $ct = unknown_fn();\n  return defined $ct;\n}");
    assert_eq!(
        fa.inferred_type_via_bag("$ct", Point::new(3, 20)),
        Some(InferredType::Unknown),
        "the untypeable write must land as Unknown, not leave Undef standing",
    );
}

#[test]
fn a_write_inside_a_loop_body_widens_the_read_after_it() {
    // The write's own witness sits on the loop body's scope, which the read
    // after the loop never walks through. The body may not have run, so the
    // binding scope gets `Unknown` at the write — old-or-new is all that
    // can be said there, and it is enough to stop `defined $ct` reading as
    // a guard that can never pass.
    let fa = build_fa(
        "sub f {\n  my $ct = undef;\n  for my $x (1,2) { $ct = unknown_fn($x); }\n  return defined $ct;\n}",
    );
    assert_eq!(fa.inferred_type_via_bag("$ct", Point::new(3, 20)), Some(InferredType::Unknown));
}

#[test]
fn a_typed_write_in_a_block_types_the_block_and_widens_what_follows() {
    // Inside the block, after the write, the value IS the RHS. Past the
    // `if` it is either: the join of the arm's Foo and the bypass's 'str'.
    let fa = build_fa(
        "package P;\nsub m {\n  my $x = 'str';\n  if (c()) {\n    $x = Foo->new;\n    my $i = $x;\n  }\n  my $o = $x;\n}\n1;\n",
    );
    assert_eq!(
        fa.inferred_type_via_bag("$x", Point::new(5, 13)),
        Some(InferredType::ClassName(ObjectOf::exactly("Foo"))),
        "a read in the block after the write sees the write",
    );
    assert_eq!(
        fa.inferred_type_via_bag("$x", Point::new(7, 11)),
        crate::model::file_analysis::join_all(
            &[InferredType::ClassName(ObjectOf::exactly("Foo")), InferredType::text("str")],
            &crate::model::file_analysis::Unordered,
        ),
        "a read past the `if` is the old 'str' or the arm's Foo",
    );
}

#[test]
fn a_conditional_write_widens_instead_of_asserting() {
    // `$x = undef if COND` may not happen, so its belief is old-or-new on
    // both sides of the statement: the guard's own condition must not read
    // an undef the write has not produced, and the successor must not read
    // one it may never produce.
    let fa = build_fa(
        "sub f {\n  my $isbn = get_isbn();\n  $isbn = undef if $isbn && !$isbn->is_valid;\n  return $isbn;\n}",
    );
    // Read where the code reads it: the condition's `$isbn` and the
    // returned one, each an expression.
    // With an index, as every reader asks: alone, a file reads its params
    // as nothing yet, which the undef arm would then stand in for.
    let idx = crate::index::module_index::ModuleIndex::new_for_cli();
    let read = |row, col| fa.expr_type_at_span(Span { start: Point::new(row, col), end: Point::new(row, col + 5) }, Some(&idx));
    for (label, (row, col)) in [("inside the guard condition", (2, 19)), ("after the statement", (3, 9))] {
        assert!(
            !matches!(read(row, col), Some(InferredType::Undef)),
            "{label}: a conditional write must not assert its value: {:?}",
            read(row, col),
        );
    }
}

#[test]
fn a_shadowed_rebind_neither_erases_the_outer_belief_nor_borrows_it() {
    // The inner `$x` is a different variable. Its untypeable write must not
    // touch the outer belief — and, its own belief gone, the inner read must
    // stop at `Unknown` rather than walk out and answer with the outer's.
    let fa = build_fa(
        "package P;\nsub m {\n    my $x = 'str';\n    my $c = sub {\n        my $x = 42;\n        $x = unknown_fn();\n        my $i = $x;\n    };\n    my $o = $x;\n}\n1;\n",
    );
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(8, 13)), Some(InferredType::text("str")), "outer untouched");
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(6, 17)), Some(InferredType::Unknown), "inner stops on Unknown");
}

#[test]
fn a_later_plain_write_retires_an_earlier_class_identity() {
    // The class axis used to answer ahead of the plain axis with no
    // temporal order between them, so this read Foo after the rebind.
    let fa = build_fa("package P;\nsub m {\n  my $x = Foo->new;\n  $x = 'str';\n  my $o = $x;\n}\n1;\n");
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(4, 11)), Some(InferredType::text("str")));
    let fa = build_fa("package P;\nsub m {\n  my $x = Foo->new;\n  $x = unknown_fn();\n  my $o = $x;\n}\n1;\n");
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(4, 11)), Some(InferredType::Unknown));
    // Identity-over-rep is untouched: a deref reveals representation, not a
    // new value, and the class still answers.
    let fa = build_fa("package P;\nsub m {\n  my $x = Foo->new;\n  my $k = $x->{k};\n  my $o = $x;\n}\n1;\n");
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(4, 11)), Some(InferredType::ClassName(ObjectOf::exactly("Foo"))));
}

#[test]
fn a_rebind_to_a_bare_ref_retires_an_object() {
    // The class-over-rep rule protects a DEREF (`$x->{k}` reveals the
    // object's representation); an assignment of a bare ref is a new value,
    // and only the reset marker tells the two apart — a subsumption test on
    // the types cannot.
    for (rhs, want) in [
        // `my $o = $x` hands the container to a second lexical, and
        // nothing else ever takes either: a closed alias group, which
        // opens nothing.
        ("{}", super::empty_hash_shape()),
        ("[]", super::empty_list_shape()),
        ("$h", super::empty_hash_shape()),
    ] {
        let src = format!(
            "package P;\nsub m {{\n  my $h = {{}};\n  my $x = Foo->new;\n  $x = {rhs};\n  my $o = $x;\n}}\n1;\n"
        );
        let fa = build_fa(&src);
        assert_eq!(
            fa.inferred_type_via_bag("$x", Point::new(5, 11)),
            Some(want),
            "`$x = {rhs}` after `Foo->new` must read the ref, not Foo",
        );
    }
}

#[test]
fn evidence_after_an_untypable_rebind_revives_the_variable() {
    // The reset has supremacy over its PAST only: a deref after it is new
    // evidence, and the variable reads through it.
    let fa = build_fa(
        "package P;\nsub m {\n  my $x = Foo->new;\n  $x = unknown_fn();\n  my $k = $x->{k};\n  my $o = $x;\n}\n1;\n",
    );
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(5, 11)), Some(InferredType::HashRef));
    // With nothing after the reset the reset IS the answer.
    let fa = build_fa("package P;\nsub m {\n  my $x = Foo->new;\n  $x = unknown_fn();\n  my $o = $x;\n}\n1;\n");
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(4, 11)), Some(InferredType::Unknown));
}

#[test]
fn a_declaration_nothing_can_type_stays_absent() {
    // A first binding retires nothing, so its untypable RHS is absence (let
    // enrichment or usage fill it), never a reset.
    let fa = build_fa("package P;\nsub m {\n  my $x = unknown_fn();\n  my $o = $x;\n}\n1;\n");
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(3, 11)), None);
    let fa = build_fa("package P;\nsub m {\n  my $x = unknown_fn();\n  my $k = $x->{k};\n  my $o = $x;\n}\n1;\n");
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(4, 11)), Some(InferredType::HashRef));
}

#[test]
fn a_redeclaration_is_a_fresh_binding() {
    // A redeclaration binds a new variable: a read after it sees only the
    // new one's value, and an untypable one is absence, as for any first
    // binding.
    let fa = build_fa("package P;\nsub m {\n  my $x = Foo->new;\n  my $x = 'str';\n  my $o = $x;\n}\n1;\n");
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(4, 11)), Some(InferredType::text("str")));
    let fa = build_fa("package P;\nsub m {\n  my $x = Foo->new;\n  my $x = unknown_fn();\n  my $o = $x;\n}\n1;\n");
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(4, 11)), None);
}

#[test]
fn a_declaration_is_in_force_after_its_statement() {
    // `my $x = $x` reads the `$x` the new one shadows; the new one is in
    // force from the next statement on, and holds the value it was given.
    let fa = build_fa("package P;\nsub m {\n  my $r = [];\n  {\n    my $r = $r;\n    my $o = $r;\n  }\n}\n1;\n");
    // `my $r = $r` hands the outer list to the inner name only, so the
    // two are a closed alias group and the list stays closed.
    assert_eq!(fa.inferred_type_via_bag("$r", Point::new(4, 13)), Some(super::empty_list_shape()));
    assert_eq!(fa.inferred_type_via_bag("$r", Point::new(5, 13)), Some(super::empty_list_shape()));
    // The same in one scope: a redeclaration's RHS reads the first binding.
    let fa = build_fa("package P;\nsub m {\n  my $x = {};\n  my $x = $x->{k};\n  my $o = $x;\n}\n1;\n");
    assert!(matches!(fa.inferred_type_via_bag("$x", Point::new(3, 11)), Some(InferredType::HashWithKeys { .. })));
    // A key `{}` lacks reads absent.
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(4, 11)), Some(InferredType::Undef));
    // The read binds to the outer declaration, so goto-def agrees.
    let outer = fa.symbols().iter().find(|s| s.name == "$x").unwrap().id;
    let rhs = fa.refs().iter().find(|r| r.target_name == "$x" && r.span.start == Point::new(3, 10)).unwrap();
    assert_eq!(rhs.resolved_symbol(), Some(outer));
    // A control header's declaration is in force from its block on.
    let fa = build_fa("package P;\nsub m {\n  my $l = [];\n  while (my $l = $l->[0]) {\n    my $o = $l;\n  }\n}\n1;\n");
    assert_eq!(fa.inferred_type_via_bag("$l", Point::new(3, 17)), Some(super::empty_list_shape()));
}

#[test]
fn a_signature_parameter_is_in_force_past_its_own_default() {
    // A default reads earlier parameters, and its own name reads the
    // binding the parameter shadows.
    let fa = build_fa("use v5.36;\nmy $x = 'outer';\nsub f ($x, $y = $x) { return $y }\nsub h ($x = $x) { return $x }\n");
    let def = |row, col| {
        fa.refs().iter().find(|r| r.target_name == "$x" && r.span.start == Point::new(row, col)).and_then(|r| r.resolved_symbol())
    };
    let decl = |row, col| fa.symbols().iter().find(|s| s.name == "$x" && s.span.start == Point::new(row, col)).map(|s| s.id);
    assert_eq!(def(2, 16), decl(2, 7), "a default reads the earlier parameter");
    assert_eq!(def(3, 12), decl(1, 0), "a parameter's own default reads the outer binding");
    assert_eq!(def(3, 25), decl(3, 7), "the body reads the parameter");
}

#[test]
fn a_parameter_assertion_survives_its_own_declaration() {
    // The first-param claim is anchored at the `$self` token, so the
    // declaration's marker (which retires what lies strictly before it)
    // leaves it standing — for the `@_` unpack and the `shift` idiom alike.
    for src in [
        "package P;\nsub m {\n  my ($self, $x) = @_;\n  my $o = $self;\n}\n1;\n",
        "package P;\nsub m {\n  my $self = shift;\n  my $o = $self;\n}\n1;\n",
    ] {
        let fa = build_fa(src);
        assert_eq!(
            fa.inferred_type_via_bag("$self", Point::new(3, 14)),
            Some(InferredType::ClassName("P".into())),
            "{src}"
        );
    }
}

#[test]
fn a_guard_narrows_every_arm_it_decides() {
    // A ternary's branches and a logical operator's right side are arms
    // like any block: each narrows by its guard at the polarity it runs on.
    let fa = build_fa(
        "package P;\nsub f {\n    my ($x, $y) = @_;\n    my $a = $x->isa('Foo') ? $x->go : $x->stop;\n    my $b = defined $y ? $y : $y;\n    my $c = $x->isa('Foo') && $x->go;\n    my $d = defined $y || $y;\n    $x->isa('Foo') and $x->go;\n    $x->go;\n}",
    );
    let at = |row, column| fa.inferred_type_via_bag("$x", Point::new(row, column));
    let at_y = |row, column| fa.inferred_type_via_bag("$y", Point::new(row, column));
    let foo = Some(InferredType::ClassName("Foo".into()));
    assert_eq!(at(3, 29), foo, "the branch a ternary takes when the guard holds");
    assert_eq!(at(3, 38), Some(InferredType::Unknown), "isa has no complement: the other branch stays wide");
    assert_eq!(at_y(4, 31), Some(InferredType::Undef), "the branch taken when `defined` fails");
    assert_eq!(at(5, 30), foo, "the right of `&&`");
    assert_eq!(at_y(6, 26), Some(InferredType::Undef), "the right of `||` runs where the guard fails");
    assert_eq!(at(7, 24), foo, "the right of `and`");
    assert_eq!(at(8, 4), Some(InferredType::Unknown), "nothing after");
}

#[test]
fn a_loop_guard_narrows_its_body() {
    // A loop tests its condition before every run of its body, so the body
    // is an arm of the guard; `do BLOCK while G` runs once untested.
    let fa = build_fa(
        "package P;\nsub f {\n    my ($x, $y) = @_;\n    while ($x->isa('Foo')) { $x->go; }\n    until (defined $y) { my $u = $y; }\n    $x->go while $x->isa('Foo');\n    do { $x->go } while $x->isa('Foo');\n    for (my $i = 0; $x->isa('Foo'); $i++) { $x->go; }\n    $x->go;\n}",
    );
    let at = |row, column| fa.inferred_type_via_bag("$x", Point::new(row, column));
    let foo = Some(InferredType::ClassName("Foo".into()));
    assert_eq!(at(3, 29), foo, "a while body");
    assert_eq!(
        fa.inferred_type_via_bag("$y", Point::new(4, 34)),
        Some(InferredType::Undef),
        "an until body runs where the guard fails",
    );
    assert_eq!(at(5, 4), foo, "a statement a while modifier repeats");
    assert_eq!(at(6, 9), Some(InferredType::Unknown), "a do block runs before its first test");
    assert_eq!(at(7, 46), foo, "a C-style for body");
    assert_eq!(at(8, 4), Some(InferredType::Unknown), "nothing after: `last` leaves with the guard unchanged");
}

#[test]
fn a_failed_conjunction_proves_nothing_about_either_side() {
    // `!(A && B)` is `!A || !B`: neither side alone is known false, so no
    // region where a conjunction fails narrows its conjuncts.
    let fa = build_fa(
        "package P;\nsub f {\n    my ($x, $y) = @_;\n    if (defined($x) && $y) { 1 } else { my $e = $x; }\n    my $t = (defined($x) && $y) ? 1 : $x;\n    (defined($x) && $y) || print $x;\n    unless (defined($x) and $y) { my $u = $x; }\n    if (!(defined($x) && $y)) { my $n = $x; }\n    return if (defined($x) && $y eq 'f');\n    my $after = $x;\n}",
    );
    let at = |row, column| fa.inferred_type_via_bag("$x", Point::new(row, column));
    assert_eq!(at(3, 50), Some(InferredType::Unknown), "the else of a conjunction");
    assert_eq!(at(4, 38), Some(InferredType::Unknown), "the false arm of a ternary on a conjunction");
    assert_eq!(at(5, 33), Some(InferredType::Unknown), "the right of `||` after a conjunction");
    assert_eq!(at(6, 43), Some(InferredType::Unknown), "the body of `unless` on an `and`");
    assert_eq!(at(7, 41), Some(InferredType::Unknown), "a negated conjunction");
    assert_eq!(at(9, 16), Some(InferredType::Unknown), "after `return if (defined($x) && ...)`");
}

#[test]
fn a_failed_disjunction_proves_both_sides_false() {
    // `!(A || B)` is `!A && !B`, so where a disjunction fails each side
    // narrows at its own false polarity; where it holds, neither does.
    let fa = build_fa(
        "package P;\nsub f {\n    my ($x, $y) = @_;\n    if (defined($x) || defined($y)) { my $o = $x; } else { my $e = $x; my $f = $y; }\n    return if !defined($x) or !defined $y;\n    my $after = $x;\n}",
    );
    let at = |var, row, column| fa.inferred_type_via_bag(var, Point::new(row, column));
    assert_eq!(at("$x", 3, 47), Some(InferredType::Unknown), "a disjunction that holds proves no side");
    assert_eq!(at("$x", 3, 67), Some(InferredType::Undef), "the else of `||`: $x undef");
    assert_eq!(at("$y", 3, 78), Some(InferredType::Undef), "the else of `||`: $y undef");
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(5, 16)), Some(InferredType::Unknown), "untyped param: strip leaves it wide");
}

#[test]
fn a_low_precedence_not_and_and_narrow_like_their_symbols() {
    let fa = build_fa(
        "package P;\nsub f {\n    my ($x, $y) = @_;\n    if (not defined $x) { my $u = $x; }\n    if ($x->isa('Foo') and $y) { $x->go; }\n    return if not $x->isa('Foo');\n    $x->go;\n}",
    );
    let at = |row, column| fa.inferred_type_via_bag("$x", Point::new(row, column));
    let foo = Some(InferredType::ClassName("Foo".into()));
    assert_eq!(at(3, 34), Some(InferredType::Undef), "`not defined`");
    assert_eq!(at(4, 33), foo, "an `and` condition");
    assert_eq!(at(6, 4), foo, "`return if not` narrows the remainder");
}

/// What an exit leaves standing reaches past the block it sits in, one
/// construct at a time: the branch around it joins only the arms that come
/// out, and the top level of a file narrows like any block.
#[test]
fn an_exit_narrows_past_its_block_through_each_join() {
    let maybe = "sub maybe { return undef unless 1; return Foo->new; }\n";
    let foo = Some(InferredType::ClassName(ObjectOf::exactly("Foo")));
    let nested = format!(
        "package P;\n{maybe}sub f {{\n    my ($c) = @_;\n    my $r = maybe();\n    if ($c) {{ return unless defined $r; }} else {{ die 'no'; }}\n    $r->go;\n}}"
    );
    assert_eq!(fa_type_at(&nested, "$r", Point::new(6, 4)), foo, "both ways out of the `if` leave $r defined");
    let one_way = format!(
        "package P;\n{maybe}sub f {{\n    my ($c) = @_;\n    my $r = maybe();\n    if ($c) {{ return unless defined $r; }}\n    $r->go;\n}}"
    );
    assert_ne!(fa_type_at(&one_way, "$r", Point::new(6, 4)), foo, "the untaken `if` keeps the undef");
    let top = format!("package P;\n{maybe}my $r = maybe();\ndie 'no' unless defined $r;\n$r->go;\n");
    assert_eq!(fa_type_at(&top, "$r", Point::new(4, 0)), foo, "a file's top level is a block like any other");
}

/// The path a statement modifier skips carries what its test proves, so
/// a default written where the value is missing leaves no missing value.
#[test]
fn the_untaken_path_carries_what_the_test_proves() {
    let fa = build_fa(
        "package P;\nsub maybe { return undef unless 1; return Foo->new; }\nsub f {\n    my $r = maybe();\n    $r = Foo->new unless defined $r;\n    $r->go;\n}",
    );
    assert_eq!(fa.inferred_type_via_bag("$r", Point::new(5, 4)), Some(InferredType::ClassName(ObjectOf::exactly("Foo"))));
}

/// An arm that leaves is no way into the join past its branch.
#[test]
fn a_leaving_arm_is_no_arm_of_the_join() {
    let fa = build_fa("sub f {\nmy ($c) = @_;\nmy $x = 1;\nif ($c) { $x = 'a' } else { return }\nreturn $x;\n}\n");
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(4, 7)), Some(InferredType::text("a")));
    let fa = build_fa("sub f {\nmy ($c) = @_;\nmy $x = 1;\nif ($c) { $x = 'a' } elsif ($x) { die 'x' }\nreturn $x;\n}\n");
    let x = fa.inferred_type_via_bag("$x", Point::new(4, 7));
    assert!(matches!(&x, Some(InferredType::Union(u)) if u.len() == 2), "the implicit else still comes out: {x:?}");
}

/// A place's exit narrowing is a join too, and holds past the branch
/// around it where every way out narrows it.
#[test]
fn a_place_narrows_past_its_block_through_each_join() {
    let fa = build_fa(
        "package P;\nsub f {\n    my ($self, $c) = @_;\n    if ($c) { return unless $self->{h}->isa('Foo'); } else { return; }\n    $self->{h}->go;\n}",
    );
    assert_eq!(invocant_class_of(&fa, "go").as_deref(), Some("Foo"));
}

/// The test of `return … if G` runs before its arm, so it reads what the
/// arm's own narrowing never reaches: the write ahead of the statement.
#[test]
fn a_postfix_guard_closing_an_arm_reads_the_write_before_it() {
    let src = "package P;\nsub f {\n    my ($h) = @_;\n    my $buf;\n    if ($h) {\n        $buf = 1;\n    } else {\n        $buf = bar($h);\n        return 1 if !defined($buf);\n    }\n    $buf;\n}";
    assert_ne!(fa_type_at(src, "$buf", Point::new(8, 29)), Some(InferredType::Undef));
}

/// A file whose last sub ends it, with no newline after: the write still
/// binds the sub's lexical, so the join past it holds the untouched value.
#[test]
fn a_write_in_a_file_with_no_trailing_newline_still_joins() {
    let src = "package P;\nsub f {\n    my ($c) = @_;\n    my $x = 1;\n    $x = 'a' if $c;\n    $x;\n}";
    assert_ne!(fa_type_at(src, "$x", Point::new(5, 4)), Some(InferredType::String));
}

/// A list assignment rebinds each variable it lists, so a join after the
/// construct holding it takes what each arm left.
#[test]
fn a_list_assignment_in_each_arm_joins_after() {
    let src = "package P;\nsub f {\n    my ($c, $x);\n    if ($_[0]) { ($c, $x) = (1, 'a'); } else { ($c, $x) = (2, [1]); }\n    $x;\n}";
    let read = fa_type_at(src, "$x", Point::new(4, 4));
    assert!(matches!(read, Some(InferredType::Union(_))), "both arms: {read:?}");
}

/// A `my` inside a list assignment's targets is assigned, not declared bare.
#[test]
fn a_declaration_in_a_list_assignment_is_not_bare() {
    let src = "package P;\nsub f {\n    my $file;\n    while ((my $pack, $file) = caller(0)) {\n        $pack;\n    }\n}";
    assert_ne!(fa_type_at(src, "$pack", Point::new(4, 8)), Some(InferredType::Undef));
}

/// A `return` inside a callable written in an arm leaves that callable, not
/// the arm: the write beside it reaches the join after.
#[test]
fn a_return_in_a_closure_does_not_leave_the_arm_around_it() {
    let src = "package P;\nsub f {\n    my ($p) = @_;\n    my $m;\n    if ($p) { $m = P->new(h => sub { return 1 }); }\n    $m;\n}";
    assert_ne!(fa_type_at(src, "$m", Point::new(5, 4)), Some(InferredType::Undef));
}

/// An arm closed by `X = … if G` comes out written or untouched: where G
/// fails, the value read is the one from before the statement.
#[test]
fn an_arm_closed_by_a_postfix_write_may_come_out_untouched() {
    let src = "package P;\nsub f {\n    my ($c, $x, $y) = @_;\n    my $ret;\n    if ($c) {\n        $ret = 'a' if $x;\n    } else {\n        $ret = 'b' if $y;\n    }\n    $ret;\n}";
    assert_ne!(fa_type_at(src, "$ret", Point::new(9, 4)), Some(InferredType::String));
}

/// A path where `defined` failed carries the value the test read, though
/// nothing says what it is: the join is then no type, never the other arm.
#[test]
fn a_defined_path_of_an_untyped_value_keeps_the_join_untyped() {
    let src = "package P;\nsub f {\n    my ($s) = @_;\n    my $j = $s->read;\n    if (!defined $j) {\n        $j = undef if $s;\n    }\n    $j;\n}";
    let idx = crate::index::module_index::ModuleIndex::new_for_cli();
    let read = build_fa(src).inferred_type_via_bag_ctx("$j", crate::model::witnesses::ReadPoint::position(Point::new(7, 4)), Some(&idx));
    assert_ne!(read, Some(InferredType::Undef));
}

/// A write in one arm of a chain never reaches a later arm, whatever closes
/// the arm it sits in.
#[test]
fn a_write_in_an_arm_closed_by_a_branch_stays_out_of_later_arms() {
    let src = "package P;\nsub f {\n  my ($name, $v) = @_;\n  if ($name eq 'a') {\n    $v = '' if !defined($v);\n    if ($v eq '1') {\n      foo(1);\n    } else {\n      foo(2);\n    }\n  } elsif ($name eq 'b') {\n    if (defined $v) {\n        foo(3);\n    }\n  }\n  return;\n}";
    assert_ne!(fa_type_at(src, "$v", Point::new(11, 8)), Some(InferredType::String));
}

/// A bare call word still holds what it calls: `\&{"$m\::f"}` reads `$m`.
#[test]
fn a_bare_call_word_keeps_the_refs_inside_it() {
    let fa = build_fa("sub s {\n my $module = shift;\n *{\"JSON::is_bool\"} = \\&{\"$module\\::is_bool\"};\n}\n");
    assert!(fa.refs().iter().any(|r| r.span.start == Point::new(2, 26)), "the `$module` inside the code deref has a ref");
}


/// A body that runs later reads a captured variable as it may stand when
/// it runs: the narrowing at its creation is one path, a later write another.
#[test]
fn a_closure_read_sees_writes_after_its_creation() {
    let src = "package P;\nsub f {\n    my ($p) = @_;\n    if (ref $p eq 'HASH') {\n        my $c = sub { $p };\n        $p = [];\n        $c->();\n    }\n}";
    let t = fa_type_at(src, "$p", Point::new(4, 22));
    assert_ne!(t, Some(InferredType::HashRef), "{t:?}");
}

#[test]
fn a_closure_read_sees_a_rebinding_after_its_creation() {
    let src = "package P;\nsub f {\n    my $x = 'a';\n    my $c = sub { $x };\n    $x = 42;\n    $c->();\n}";
    let t = fa_type_at(src, "$x", Point::new(3, 18));
    assert_ne!(t, Some(InferredType::String), "{t:?}");
    assert!(t.is_some(), "both paths are typed: {t:?}");
}

/// Nothing can change a capture nobody writes after the body is made, so
/// the body reads it as it stood, narrowing included.
#[test]
fn a_closure_read_of_an_unwritten_capture_keeps_its_narrowing() {
    let src = "package P;\nsub f {\n    my ($p) = @_;\n    if (ref $p eq 'HASH') {\n        my $c = sub { $p };\n        $c->();\n    }\n}";
    assert_eq!(fa_type_at(src, "$p", Point::new(4, 22)), Some(InferredType::HashRef));
}

/// A closure's write reaches the variable wherever the closure is called,
/// so past its making the variable may hold either value, never no type.
#[test]
fn a_closure_write_joins_the_outer_value() {
    let src = "package P;\nsub f {\n    my $x = 'a';\n    my $c = sub { $x = 42 };\n    $c->();\n    my $y = $x;\n}";
    let t = fa_type_at(src, "$x", Point::new(5, 13));
    assert!(matches!(t, Some(InferredType::Union(_))), "{t:?}");
    // Before the closure is made nothing can have run it.
    assert_eq!(fa_type_at(src, "$x", Point::new(3, 4)), Some(InferredType::text("a")));
}

/// Inside the body its own writes stand in order.
#[test]
fn a_closure_reads_its_own_write() {
    let src = "package P;\nsub f {\n    my $x = 'a';\n    my $c = sub { $x = 42; my $z = $x; };\n    $c->();\n}";
    assert_eq!(fa_type_at(src, "$x", Point::new(3, 35)), Some(InferredType::Numeric));
}

/// A named sub exists before its text runs: its writes reach the variable
/// from the binding on, and it reads every write.
#[test]
fn a_named_sub_reaches_its_variable_from_the_binding() {
    let src = "package P;\nmy $x = 'a';\nmy $y = $x;\nsub set { $x = 42 }\nsub get { return $x }\n1;";
    let t = fa_type_at(src, "$x", Point::new(2, 8));
    assert!(matches!(t, Some(InferredType::Union(_))), "read before the sub's text: {t:?}");
    let t = fa_type_at(src, "$x", Point::new(4, 17));
    assert!(matches!(t, Some(InferredType::Union(_))), "read in another sub: {t:?}");
}

/// A value a loop changes on every pass is every value the passes reach,
/// not only the first pass's: `$n = $n->next` round a cycle of three
/// classes holds all three past the loop.
#[test]
fn a_loop_carried_value_reaches_its_fixed_point() {
    let src = "package A;\nsub new { bless {}, shift }\nsub next { return B->new }\npackage B;\nsub new { bless {}, shift }\nsub next { return C->new }\npackage C;\nsub new { bless {}, shift }\nsub next { return A->new }\npackage P;\nsub f {\n    my ($k) = @_;\n    my $n = A->new;\n    while ($k--) {\n        $n = $n->next;\n    }\n    return $n;\n}\n";
    let t = fa_type_at(src, "$n", Point::new(16, 11));
    let InferredType::Union(arms) = t.clone().expect("typed") else { panic!("{t:?}") };
    let names: Vec<_> = arms.iter().filter_map(|a| a.class_name().map(str::to_string)).collect();
    assert!(["A", "B", "C"].iter().all(|c| names.iter().any(|n| n == c)), "{t:?}");
}

/// A read inside the loop that the recurrence runs through reaches the
/// same fixed point as a read past it.
#[test]
fn a_read_inside_a_loop_reaches_the_fixed_point() {
    let src = "package A;\nsub new { bless {}, shift }\nsub next { return B->new }\npackage B;\nsub new { bless {}, shift }\nsub next { return C->new }\npackage C;\nsub new { bless {}, shift }\nsub next { return A->new }\npackage P;\nsub f {\n    my ($k) = @_;\n    my $n = A->new;\n    while ($k--) {\n        my $m = $n->next;\n        $n = $m;\n    }\n    return $n;\n}\n";
    let t = fa_type_at(src, "$m", Point::new(15, 13));
    let InferredType::Union(arms) = t.clone().expect("typed") else { panic!("{t:?}") };
    let names: Vec<_> = arms.iter().filter_map(|a| a.class_name().map(str::to_string)).collect();
    assert!(["A", "B", "C"].iter().all(|c| names.iter().any(|n| n == c)), "{t:?}");
}

// ── Type::Tiny check functions (frameworks/type-tiny.rhai `type_check_functions`) ──

#[test]
fn type_check_function_narrows_its_arm() {
    let fa = build_fa(
        "package P;\nuse Types::Standard qw(is_ArrayRef);\nsub f {\n    my ($x) = @_;\n    if (is_ArrayRef($x)) {\n        my $v = $x;\n    }\n    my $w = $x;\n}",
    );
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(5, 16)), Some(InferredType::ArrayRef));
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(7, 13)), Some(InferredType::Open(Box::new(InferredType::ArrayRef), Beside::Anything)), "past the arm, what it proved or anything else");
}

#[test]
fn type_check_function_composes_with_exits() {
    // `unless`, `die unless`, `or die` and the bare paren-less call all come
    // from the guard machinery the atom plugs into.
    let fa = build_fa(
        "package P;\nuse Types::Standard -all;\nsub f {\n    my ($x, $y) = @_;\n    return unless is_HashRef($x);\n    is_Str($y) or die;\n    my $v = $x;\n}",
    );
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(6, 13)), Some(InferredType::HashRef));
    assert_eq!(fa.inferred_type_via_bag("$y", Point::new(6, 13)), Some(InferredType::String));
}

/// A house type library, built the two ways Type::Tiny documents, and a
/// consumer of its check functions, registered in one index.
fn house_library_index() -> crate::index::module_index::ModuleIndex {
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    idx.register_workspace_module(
        std::path::PathBuf::from("/tmp/My/Types.pm"),
        std::sync::Arc::new(build_fa(
            "package My::Types;\nuse Type::Library -base, -declare => qw(Name Label Widget);\nuse Type::Utils -all;\nuse Types::Standard qw(Str InstanceOf);\nmy $meta = __PACKAGE__->meta;\n$meta->add_type(name => Name, parent => Str, constraint => sub { length });\n__PACKAGE__->add_type({ name => 'Label', parent => Name });\ndeclare Widget, as InstanceOf['My::Widget'], where { 1 };\n1;\n",
        )),
    );
    idx
}

#[test]
fn check_function_reads_the_constraint_its_library_declares() {
    let idx = house_library_index();
    let fa = build_fa(
        "package P;\nuse My::Types qw(is_Name assert_Label is_Widget);\nsub f {\n    my ($x, $y, $z) = @_;\n    if (is_Name($x)) {\n        my $v = $x;\n    }\n    assert_Label($y);\n    return unless is_Widget($z);\n    my $w = $y;\n}",
    );
    let at = |var: &str, row, col| {
        fa.inferred_type_via_bag_ctx(var, crate::model::witnesses::ReadPoint::position(Point::new(row, col)), Some(&idx))
    };
    assert_eq!(at("$x", 5, 16), Some(InferredType::String), "add_type's parent is what `Name` constrains");
    assert_eq!(at("$y", 9, 13), Some(InferredType::String), "a parent named by the library's own constant chains through it");
    assert_eq!(at("$z", 9, 13), Some(InferredType::ClassName("My::Widget".into())), "Type::Utils `declare … as`");
    assert_eq!(at("$x", 7, 4), Some(InferredType::Open(Box::new(InferredType::String), Beside::Anything)), "past the arm, what it proved or anything else");
}

#[test]
fn a_library_declared_check_dispatches_the_narrowed_receiver() {
    let idx = house_library_index();
    let fa = build_fa(
        "package P;\nuse My::Types qw(is_Widget);\nsub f {\n    my ($z) = @_;\n    if (is_Widget($z)) {\n        $z->frob;\n    }\n}",
    );
    let frob = fa.refs().iter().find(|r| r.target_name == "frob").expect("the call is a ref");
    assert_eq!(
        fa.receiver_classes(frob, Some(&idx), ReceiverPolicy::Navigate).single(),
        Some("My::Widget"),
    );
}

#[test]
fn check_function_of_an_unknown_library_proves_nothing() {
    // No library declares `Thing`: the guard reads an honest unknown, never
    // the vocabulary's guess and never a wide type it did not have.
    let idx = house_library_index();
    let fa = build_fa(
        "package P;\nuse Elsewhere qw(is_Thing);\nsub f {\n    my $x = [];\n    if (is_Thing($x)) {\n        my $v = $x;\n    }\n}",
    );
    assert_eq!(
        fa.inferred_type_via_bag_ctx("$x", crate::model::witnesses::ReadPoint::position(Point::new(5, 16)), Some(&idx)).map(|t| fa.render_type(&t)).as_deref(),
        Some("ArrayRef"),
    );
}

#[test]
fn bool_check_leaves_undef_possible() {
    // Type::Tiny's Bool passes undef, so a passed check proves no definedness.
    let fa = build_fa(
        "package P;\nuse Types::Standard qw(is_Bool);\nsub f {\n    my ($x) = @_;\n    if (is_Bool($x)) {\n        my $v = $x;\n    }\n}",
    );
    let t = fa.inferred_type_via_bag("$x", Point::new(5, 16));
    assert!(t.as_ref().is_some_and(|t| t.may_be_undef()), "{t:?}");
}

#[test]
fn assert_function_narrows_the_rest_of_the_block() {
    let fa = build_fa(
        "package P;\nuse Types::Standard qw(assert_Int assert_ArrayRef);\nsub f {\n    my ($x, $y) = @_;\n    assert_Int($x);\n    assert_ArrayRef $y;\n    my $v = $x;\n}",
    );
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(6, 13)), Some(InferredType::Numeric));
    assert_eq!(fa.inferred_type_via_bag("$y", Point::new(6, 13)), Some(InferredType::ArrayRef));
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(4, 4)), Some(InferredType::Unknown), "nothing before the assert");
}

#[test]
fn assert_under_a_modifier_narrows_nothing_after_it() {
    // `assert_Int($x) if $c` dies only where `$c` held: the rest of the
    // block is not where the check passed.
    let fa = build_fa(
        "package P;\nuse Types::Standard qw(assert_Int);\nsub f {\n    my ($x, $c) = @_;\n    assert_Int($x) if $c;\n    my $v = $x;\n}",
    );
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(5, 13)), Some(InferredType::Unknown));
}

#[test]
fn check_function_needs_the_import() {
    // A file's own `is_ArrayRef` is just a sub; a qualified call reaches the
    // library's without an import.
    let fa = build_fa(
        "package P;\nsub is_ArrayRef { 1 }\nsub f {\n    my ($x) = @_;\n    if (is_ArrayRef($x)) {\n        my $v = $x;\n    }\n    if (Types::Standard::is_HashRef($x)) {\n        my $w = $x;\n    }\n}",
    );
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(5, 16)), Some(InferredType::Unknown));
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(8, 16)), Some(InferredType::HashRef));
}

#[test]
fn check_without_an_expressible_constraint_narrows_nothing() {
    let fa = build_fa(
        "package P;\nuse Types::Standard qw(is_Object);\nsub f {\n    my ($x) = @_;\n    if (is_Object($x)) {\n        my $v = $x;\n    }\n}",
    );
    // Nothing narrows it; a call to code this file cannot see may have
    // written it, which leaves it open.
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(5, 16)), Some(InferredType::Unknown));
}

#[test]
fn check_function_from_types_common() {
    let fa = build_fa(
        "package P;\nuse Types::Common qw(is_CodeRef);\nsub f {\n    my ($x) = @_;\n    if (is_CodeRef($x)) {\n        my $v = $x;\n    }\n}",
    );
    assert!(
        matches!(fa.inferred_type_via_bag("$x", Point::new(5, 16)), Some(InferredType::CodeRef { .. })),
        "{:?}",
        fa.inferred_type_via_bag("$x", Point::new(5, 16))
    );
}

#[test]
fn constraint_value_check_narrows_to_what_it_constrains() {
    // The receiver's TYPE answers: a constant, a variable holding one, and a
    // parameterized constructor all reach `TypeConstraintOf(T)`. The parens
    // are Perl's: `InstanceOf['Foo']->check($z)` calls `InstanceOf` on the
    // result of `['Foo']->check($z)`.
    let fa = build_fa(
        "package P;\nuse Types::Standard qw(ArrayRef HashRef InstanceOf);\nsub f {\n    my ($x, $y, $z) = @_;\n    my $t = HashRef;\n    if (ArrayRef->check($x)) {\n        my $v = $x;\n    }\n    if ($t->check($y)) {\n        my $v = $y;\n    }\n    if ((InstanceOf['Foo'])->check($z)) {\n        my $v = $z;\n    }\n}",
    );
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(6, 16)), Some(InferredType::ArrayRef));
    assert_eq!(fa.inferred_type_via_bag("$y", Point::new(9, 16)), Some(InferredType::HashRef));
    assert_eq!(
        fa.inferred_type_via_bag("$z", Point::new(12, 16)),
        Some(InferredType::ClassName("Foo".into()))
    );
}

#[test]
fn check_on_something_that_is_no_constraint_proves_nothing() {
    let fa = build_fa(
        "package P;\nsub f {\n    my ($x) = @_;\n    my $v = Validator->new;\n    if ($v->check($x)) {\n        my $w = $x;\n    }\n}",
    );
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(5, 16)), Some(InferredType::Unknown));
}

#[test]
fn check_on_a_value_that_may_be_no_constraint_proves_nothing() {
    // One arm proving nothing voids the proof: `$t` may be the Validator.
    let fa = build_fa(
        "package P;\nuse Types::Standard qw(Int);\nsub f {\n    my ($c, $x) = @_;\n    my $t = $c ? Int : Validator->new;\n    if ($t->check($x)) {\n        my $w = $x;\n    }\n}",
    );
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(6, 16)), Some(InferredType::Unknown));
}

#[test]
fn assert_valid_narrows_the_rest_of_the_block() {
    let fa = build_fa(
        "package P;\nuse Types::Standard qw(Str);\nsub f {\n    my ($x) = @_;\n    Str->assert_valid($x);\n    my $v = $x;\n}",
    );
    assert_eq!(fa.inferred_type_via_bag("$x", Point::new(5, 13)), Some(InferredType::String));
}

/// A join where one path holds a value nothing names keeps what the other
/// path holds as a possibility (`String|…`), never the whole answer and
/// never nothing at all.
#[test]
fn a_join_with_an_untyped_path_keeps_the_typed_one_open() {
    let src = "package P;\nsub f {\n    my ($s) = @_;\n    my $x = 'a';\n    if ($s) {\n        $x = $s->read;\n    }\n    $x;\n}";
    assert_eq!(fa_type_at(src, "$x", Point::new(7, 4)), Some(InferredType::Open(Box::new(InferredType::text("a")), Beside::Anything)));
}

#[test]
fn a_truth_test_strips_undef_where_it_holds() {
    // `undef` is false whatever an overload says, so a true `$r` is
    // defined; a false one may be `0` or `''`, so the else proves nothing.
    let fa = build_fa(
        "package P;\nsub maybe { return undef unless 1; return Foo->new; }\nsub use_it {\n    my $r = maybe();\n    die 'x' unless $r;\n    $r->go;\n}\nsub other {\n    my $r = maybe();\n    if ($r && 1) {\n        $r->a;\n    } else {\n        my $y = $r;\n    }\n}",
    );
    assert_eq!(invocant_class_of(&fa, "go").as_deref(), Some("Foo"));
    assert_eq!(invocant_class_of(&fa, "a").as_deref(), Some("Foo"));
    assert_ne!(
        fa.inferred_type_via_bag("$r", Point::new(12, 17)),
        Some(InferredType::Undef),
        "a false value may be defined",
    );
}

/// An open value carries no undef arm of its own (the `…` may be undef as
/// much as anything), and a `defined` guard or a `// die` keeps the `…`.
#[test]
fn narrow_an_open_maybe_keeps_its_unknown_part() {
    let fa = build_fa(
        "package Foo;\n\
         sub new { bless {}, shift }\n\
         sub parse {\n\
         \x20   my ($class, $t) = @_;\n\
         \x20   return undef unless $t;\n\
         \x20   return $class->new if $t eq 'a';\n\
         \x20   return mystery();\n\
         }\n\
         package main;\n\
         my $p = Foo->parse($ARGV[0]);\n\
         print $p if defined $p;\n\
         my $q = Foo->parse($ARGV[0]) // die;\n\
         print $q;\n",
    );
    let open = |t: InferredType| Some(InferredType::Open(Box::new(t), Beside::Anything));
    assert_eq!(
        fa.inferred_type_via_bag("$p", Point::new(9, 3)),
        open(InferredType::ClassName(ObjectOf::exactly("Foo"))),
        "unguarded, what may be undef is the part nothing names",
    );
    assert_eq!(fa.inferred_type_via_bag("$p", Point::new(10, 6)), open(InferredType::ClassName(ObjectOf::exactly("Foo"))), "`defined` guard");
    assert_eq!(fa.inferred_type_via_bag("$q", Point::new(12, 6)), open(InferredType::ClassName(ObjectOf::exactly("Foo"))), "`// die`");
}

#[test]
fn an_untyped_return_arm_keeps_a_recursive_sub_open() {
    // `$configs->[0]` types nothing; with the recursion's own name and an
    // `undef` arm beside it, dropping it closed `get` to `Undef`.
    let src = "package T;\nsub mk { my $x = shift; return $x if ref($x) eq 'ARRAY'; return undef; }\nsub get {\n    my ($self, $org) = @_;\n    my $configs = mk($self->{q});\n    if (@$configs) {\n        return $configs->[0];\n    } elsif ($org) {\n        return $self->get($org - 1);\n    }\n    return undef;\n}\nsub use_it {\n    my ($self) = @_;\n    my $c = $self->get(1);\n    $c;\n}";
    let t = build_fa(src).inferred_type_via_bag("$c", Point::new(15, 4));
    assert!(t.as_ref().is_none_or(|t| !t.is_undef()), "the untyped arm may be any value, not only `undef`: {t:?}");
}

#[test]
fn a_loop_whose_test_ends_it_leaves_its_value() {
    // The test of `… while COND` ends where the loop's exit lands: reading
    // past it read the exit itself, a value with no entry (nothing).
    let src = "package P;\nsub f {\n    my $body = [];\n    shift @$body while $body->[0];\n    $body;\n}";
    let t = build_fa(src).inferred_type_via_bag("$body", Point::new(4, 4));
    assert!(t.is_some_and(|t| !t.is_never()), "past the loop `$body` holds its list");
}

#[test]
fn a_topic_loop_gives_the_topic_back() {
    // `for` binds `$_` for its passes only: past the inner loop the outer
    // pass's element is back.
    let src = "package P;\nsub f {\n    my ($list) = @_;\n    for (@$list) {\n        for (0 .. 3) { print $_ }\n        my $v = $_;\n    }\n}";
    let t = build_fa(src).inferred_type_via_bag("$_", Point::new(5, 17));
    assert_ne!(t, Some(InferredType::Numeric), "the inner loop's element is gone past it");
}

#[test]
fn an_exported_sub_takes_no_invocant() {
    // A sub its package exports is called unqualified: its first argument
    // is whatever the caller hands it, not the class.
    let exported = "package P;\nour @ISA = ('Exporter');\nour @EXPORT_OK = qw(f);\nsub f {\n    my $o = shift;\n    return $o;\n}";
    let the_class = |t: &Option<InferredType>| {
        matches!(t, Some(InferredType::FirstParam { .. })) || *t == Some(InferredType::ClassName("P".into()))
    };
    let t = build_fa(exported).inferred_type_via_bag("$o", Point::new(5, 11));
    assert!(!the_class(&t), "exported: {t:?}");
    let pushed = exported.replace("our @EXPORT_OK = qw(f);", "push @EXPORT_OK, 'f';");
    let t = build_fa(&pushed).inferred_type_via_bag("$o", Point::new(5, 11));
    assert!(!the_class(&t), "pushed: {t:?}");
    let method = exported.replace("our @EXPORT_OK = qw(f);", "");
    let t = build_fa(&method).inferred_type_via_bag("$o", Point::new(5, 11));
    assert!(the_class(&t), "not exported: {t:?}");
}

#[test]
fn a_localized_element_holds_what_its_assignment_wrote() {
    // `local $h{k} = v` writes `$h{k}` as `$h{k} = v` does; the localizing
    // only saves the old value for the dynamic scope's end.
    let src = "package P;\nmy %g;\nsub f {\n    local $g{guards} = [1, 2];\n    my $x = $g{guards};\n    return $x;\n}";
    let t = build_fa(src).inferred_type_via_bag("$x", Point::new(5, 11));
    assert!(format!("{t:?}").contains("Numeric"), "the written list: {t:?}");
}

#[test]
fn a_loop_list_reads_the_name_the_loop_variable_shadows() {
    // `for my $n (@$n)`: the list is read before the loop's `$n` exists,
    // so it reads the outer `$n`, and each element is one of its values.
    let src = "package P;\nsub f {\n    my $n = [1, 2];\n    for my $n (@$n) {\n        my $y = $n;\n    }\n}";
    let t = build_fa(src).inferred_type_via_bag("$y", Point::new(4, 20));
    assert!(format!("{t:?}").contains("Numeric"), "an element of the outer list: {t:?}");
}

#[test]
fn a_topic_loop_over_the_topics_list_binds_its_elements() {
    // `for (@$_)`: the list is the outer element's. In the body `$_` is one
    // of its elements, and no name for the list.
    let src = "package P;\nsub f {\n    for ([1, 2]) {\n        for (@$_) { my $y = $_; }\n        my $z = $_;\n    }\n}";
    let fa = build_fa(src);
    let element = InferredType::Open(Box::new(InferredType::Numeric), Beside::Anything);
    assert_eq!(fa.inferred_type_via_bag("$y", Point::new(3, 31)), Some(element));
    let z = fa.inferred_type_via_bag("$z", Point::new(4, 19));
    assert!(z.as_ref().is_some_and(|t| t.is_array_shaped()), "past the inner loop, the list again: {z:?}");
}

#[test]
fn an_escape_in_one_arm_opens_no_shape_in_another() {
    // The escape of `$o->{$k}` (handed to `f`) stands past the loop, but the
    // hash the first arm narrowed `$o` to is no base the `elsif` reads.
    let src = "package P;\nsub f {\n    my $o = shift;\n    if (ref $o eq 'HASH') {\n        for my $k (1) { $o->{$k} = f($o->{$k}); }\n    } elsif (ref $o eq 'ARRAY') {\n        my $z = $o;\n    }\n    return $o;\n}";
    let t = build_fa(src).inferred_type_via_bag("$z", Point::new(6, 19));
    let s = format!("{t:?}");
    assert!(!s.contains("Never") && s.contains("Array"), "the arm's guard on the untyped param: {t:?}");
}

#[test]
fn a_call_on_the_invocant_takes_every_override() {
    // `$self` may be a `B0::File`, whose `open` answers an object.
    let src = "package B0;\nsub new { bless {}, shift }\nsub open { undef; }\nsub as_lines {\n    my $self = shift;\n    my $io = $self->open('r');\n    return $io;\n}\npackage B0::File;\nour @ISA = ('B0');\nsub open { return IO::File->new; }\n1;";
    let t = build_fa(src).inferred_type_via_bag("$io", Point::new(6, 14));
    assert!(format!("{t:?}").contains("IO::File"), "the override's answer: {t:?}");
}

/// What `$o` holds at each `$o->rN` of `body`, in order: `P1` and `P2` name
/// two classes, `$x` is unknown and `f` is not declared.
fn reads_of_o(body: &str) -> Vec<String> {
    let src = format!(
        "package P1; sub new {{ bless {{}}, shift }}\npackage P2; sub new {{ bless {{}}, shift }}\npackage M;\nsub g {{\n    my ($o, $x) = @_;\n{body}\n}}\n1;\n"
    );
    let fa = build_fa(&src);
    let mut out = Vec::new();
    for (row, line) in src.lines().enumerate() {
        for (column, _) in line.match_indices("$o->r") {
            let t = fa.inferred_type_via_bag("$o", Point::new(row, column)).unwrap_or(InferredType::Unknown);
            out.push(crate::model::file_analysis::format_inferred_type(&t));
        }
    }
    out
}

#[test]
fn a_failed_conjunction_carries_no_conjunct_out_of_the_test() {
    let is = "$o->isa('P1')";
    // A write past the test makes the next arm start over from the value
    // entering it, which is not what `isa` proved over `$x` alone.
    let open = "P1|…";
    for test in [format!("{is} && $x"), format!("{is} and $x"), format!("$x && {is} && f()"), format!("{is} && ($x && f())")] {
        assert_eq!(reads_of_o(&format!("if ({test}) {{ 1 }} else {{ $o->r1; f($o); }}")), [open], "{test}: else");
        assert_eq!(reads_of_o(&format!("if ({test}) {{ 1 }} elsif ($o->r1) {{ $o->r2 }} elsif (f($o)) {{ }}")), [open; 2], "{test}: elsif");
        assert_eq!(reads_of_o(&format!("if({test}){{ $o = P2->new; }}\n$o->r1;")), ["P1|P2|…"], "{test}: past it");
        assert_eq!(reads_of_o(&format!("while({test}){{ $o = P2->new; }}\n$o->r1;")), ["P1|P2|…"], "{test}: past the loop");
    }
    // Nor is a use a conjunct makes: past the test `$o` is a plain value, or
    // the short array that failed the second half, or what the arm wrote.
    for test in ["ref $o and @$o > 3", "ref($o) && @$o > 3", "!!(ref $o && @$o > 3)"] {
        assert_eq!(reads_of_o(&format!("if ({test}) {{ $o = P2->new; }}\n$o->r1;")), ["Hopefully<Maybe<ArrayRef|Numeric|String|P2>>"], "{test}");
    }
    // The path past the test, whatever spells it, when the arm that ran wrote.
    for stmt in [
        "unless (!$o->isa('P1') || $x) { $o = P2->new }",
        "($o->isa('P1') && $x) ? ($o = P2->new) : 0;",
        "$o->isa('P1') && $x and $o = P2->new;",
    ] {
        assert_eq!(reads_of_o(&format!("{stmt}\n$o->r1;")), ["P1|P2|…"], "{stmt}");
    }
    // A ternary's operand is no different.
    assert_eq!(reads_of_o(&format!("if (!{is} ? f() : $x) {{ 1 }} else {{ $o->r1; f($o); }}")), [open]);
}

#[test]
fn a_test_that_decides_still_says_so_past_a_write() {
    // The test failing proves both halves of a disjunction.
    assert_eq!(reads_of_o("if (!$o->isa('P1') || $x) { 1 } else { $o->r1; $o = P2->new; }"), ["P1"]);
    // A write in the test is seen on the paths that ran it.
    assert_eq!(reads_of_o("if (($o = P2->new) && $x) { 1 } else { $o->r1; f($o); }"), ["P2"]);
    // One made of the test's halves comes after every way out of them, as
    // does one a later operand makes.
    for (test, want) in [
        ("$o = ($x && f())", "unknown"),
        ("($x && f()) == ($o = P2->new)", "P2"),
        ("g($x && f(), $o = P2->new)", "P2"),
        ("($o = P2->new) == ($x && f())", "P2"),
    ] {
        assert_eq!(reads_of_o(&format!("$o = 'old';\nif ({test}) {{ 1 }} else {{ $o->r1; $o = 1; }}")), [want], "{test}");
    }
    // Where the test held, every half of it ran.
    assert_eq!(reads_of_o("return unless $x && ($o = P2->new);\n$o->r1;"), ["P2"]);
    assert_eq!(reads_of_o("unless ($x and ($o = P2->new)) { 1 } else { $o->r1; f($o); }"), ["P2"]);
    // … and where it failed, the last may not have.
    assert_eq!(reads_of_o("if ($x && ($o = P2->new)) { 1 } else { $o->r1; f($o); }"), ["P2|…"]);
}

/// A false value is no reference: past `$o = 5 if $o` the hash `$o` held is
/// gone whichever way the test went, however it is spelled. An object may be
/// the class's name and an empty array is false, so those stay.
#[test]
fn a_failed_truth_test_drops_the_references() {
    let fa = build_fa(
        "package A;
sub new { bless {}, shift }
sub postfix { my $o = {}; $o = 5 if $o; return $o }
sub block { my $o = []; if ($o) { $o = 5 } return $o }
sub word { my $o = sub { 1 }; $o and $o = 5; return $o }
sub other { my $o = {}; if (!$o) { return $o } return 5 }
sub object { my $o = A->new; $o = 5 if $o; return $o }
sub list { my @l = f(); if (!@l) { return \\@l } return 5 }
",
    );
    let cases = [("postfix", "Numeric"), ("block", "Numeric"), ("word", "Numeric"), ("other", "Numeric"), ("object", "Numeric|A"), ("list", "ArrayRef|Numeric")];
    for (sub, want) in cases {
        let got = fa.sub_return_type_at_arity(sub, None).as_ref().map(crate::model::file_analysis::format_inferred_type);
        assert_eq!(got.as_deref(), Some(want), "{sub}");
    }
}

/// Two unrelated classes, each with a method of its own and one they share.
const READER_AND_WRITER: &str = "package Reader;
sub fetch { 1 }
sub both { 1 }
sub me { $_[0] }
package Writer;
sub put { [] }
sub both { 'w' }
package main;
";

/// The types of `$r` in `body`, run where `$x` is a parameter.
fn after_tests(body: &str) -> Option<String> {
    let src = format!("{READER_AND_WRITER}sub f {{\n    my ($x) = @_;\n    {body}\n    1;\n}}\n");
    let (row, line) = src.lines().enumerate().find(|(_, l)| l.contains("$r;")).expect("a read of $r");
    let fa = build_fa(&src);
    fa.inferred_type_via_bag("$r", Point::new(row, line.find("$r;").unwrap())).as_ref().map(crate::model::file_analysis::format_inferred_type)
}

fn assert_after_tests(body: &str, answer: &str) {
    assert_eq!(after_tests(body).as_deref(), Some(answer), "{body}");
}

#[test]
fn two_class_tests_in_one_condition_prove_both() {
    assert_after_tests("if ($x->isa('Reader') && $x->isa('Writer')) { my $r = $x; $r; }", "Reader&Writer");
}

#[test]
fn nested_class_tests_prove_both() {
    assert_after_tests("if ($x->isa('Reader')) { if ($x->DOES('Writer')) { my $r = $x; $r; } }", "Reader&Writer");
}

#[test]
fn successive_exits_prove_both() {
    assert_after_tests("return unless $x->isa('Reader'); die unless $x->isa('Writer'); my $r = $x; $r;", "Reader&Writer");
}

#[test]
fn a_tag_test_around_a_class_test_keeps_the_tags_class() {
    assert_after_tests("my $t = ref $x; if ($t eq 'Reader') { if ($x->isa('Reader')) { my $r = $x; $r; } }", "Reader");
}

#[test]
fn a_test_past_the_inner_block_proves_its_own_class_alone() {
    assert_after_tests("if ($x->isa('Reader')) { if ($x->isa('Writer')) { 1; } my $r = $x; $r; }", "Reader");
}

#[test]
fn an_assignment_between_the_tests_forgets_the_first() {
    assert_after_tests("if ($x->isa('Reader')) { $x = shift; if ($x->isa('Writer')) { my $r = $x; $r; } }", "Writer");
}

#[test]
fn a_call_on_both_runs_the_class_that_has_the_method() {
    let on_both = |call: &str| format!("if ($x->isa('Reader') && $x->isa('Writer')) {{ my $r = $x->{call}; $r; }}");
    assert_after_tests(&on_both("fetch"), "Numeric");
    assert_after_tests(&on_both("put"), "ArrayRef");
    assert_after_tests(&on_both("both"), "Numeric|'w'");
    assert_after_tests(&on_both("me"), "Reader&Writer");
}

#[test]
fn a_guard_that_narrows_its_value_between_two_class_tests_is_no_class() {
    assert_after_tests("if ($x->isa('Reader')) { if (defined $x) { if ($x->isa('Writer')) { my $r = $x; $r; } } }", "Reader&Writer");
}

#[test]
fn a_tag_test_in_the_else_of_another_leaves_a_plain_array() {
    // `$f` is guessed to be a `Reader`, which `ref $f ne 'HASH'` leaves standing.
    let src = "package Reader;\nsub new { bless {}, shift }\nsub f { my ($f) = @_; if (ref $f eq 'HASH') { 1 } elsif (ref $f eq 'ARRAY') { my $r = $f; $r; } }\n";
    let fa = build_fa(src);
    let at = Point::new(2, src.lines().nth(2).unwrap().find("$r;").unwrap());
    assert_eq!(fa.inferred_type_via_bag("$r", at).as_ref().map(crate::model::file_analysis::format_inferred_type).as_deref(), Some("ArrayRef"));
}

#[test]
fn an_exit_unless_both_class_tests_pass_proves_both() {
    assert_after_tests("die unless $x->isa('Reader') && $x->isa('Writer'); my $r = $x; $r;", "Reader&Writer");
    assert_after_tests("return if !$x->isa('Reader') || !$x->isa('Writer'); my $r = $x; $r;", "Reader&Writer");
}

// ── Number guards: `ref $x` failed, `looks_like_number $x` held ──

#[test]
fn number_guards_narrow_an_unknown_value() {
    let bodies = [
        ("die if ref $n; return $n", "Hopefully<Maybe<Numeric|String>>"),
        ("die unless looks_like_number($n); return $n", "Numeric|…"),
        ("die unless Scalar::Util::looks_like_number($n); return $n", "Numeric|…"),
        ("die if ref $n || !looks_like_number($n); return $n", "Numeric"),
        ("die if !looks_like_number($n) || ref $n; return $n", "Numeric"),
        ("die if ref $n; die unless looks_like_number($n); return $n", "Numeric"),
        // The value the second statement reads is `Numeric|…`, which does not
        // say its open part is an object, so `ref` leaves any plain scalar.
        ("die unless looks_like_number($n); die if ref $n; return $n", "Maybe<Numeric|String>"),
        // Text that reads as a number is used as one from there on.
        ("$n = \"$n\"; die unless looks_like_number($n); return $n", "Numeric"),
        // An object may overload its number; `ref` rules it out.
        ("$n = A->new; die unless looks_like_number($n); return $n", "A"),
        // Truth is no `ref`: an object may overload it.
        ("die if $n; return $n", "unknown"),
        ("my @l = @$n; die if grep { !looks_like_number($_) } @l; return $l[0]", "Numeric|…"),
        ("my @l = @$n; die if grep { ref $_ || !looks_like_number($_) } @l; return $l[0]", "Hopefully<Numeric>"),
    ];
    let mut bad = Vec::new();
    for (body, gives) in bodies {
        let src = format!("package A; sub new {{ bless {{}}, shift }}\npackage main;\nuse Scalar::Util 'looks_like_number';\nsub f {{ my ($n) = @_; {body} }}\n");
        let fa = build_fa(&src);
        let given = fa.sub_return_type_at_arity("f", None).as_ref().map_or_else(|| "-".into(), crate::model::file_analysis::format_type_shape);
        if given != gives { bad.push(format!("{body}: {given}, not {gives}")); }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// A sub of the file's own by that name says nothing.
#[test]
fn a_number_test_is_the_librarys_own() {
    let fa = build_fa("sub looks_like_number { 1 }\nsub f { my ($n) = @_; die unless looks_like_number($n); return $n }\n");
    assert!(fa.sub_return_type_at_arity("f", None).is_none_or(|t| !t.is_known()));
}
