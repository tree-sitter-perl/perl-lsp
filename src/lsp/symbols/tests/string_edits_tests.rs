//! `s///`, `tr///`, `chomp` and `chop` write the string they are run on:
//! past one the place no longer holds the text it was given.

use super::diagnostics_tests::parse_analysis;

/// The type `return $v` hovers with in `sub f { BODY; return $v }`.
fn returned(body: &str) -> String {
    let src = format!("sub f {{ {body}; return $v }}\n");
    let fa = parse_analysis(&src);
    let at = tree_sitter::Point::new(0, src.rfind("$v").expect("the read") + 1);
    let text = fa.hover_info(at, &src, None).unwrap_or_default();
    text.split("*type: ").nth(1).and_then(|t| t.split("*").next()).unwrap_or_default().replace("&lt;", "<")
}

#[test]
fn an_edit_in_place_leaves_a_string_and_not_the_old_text() {
    for (body, ty) in [
        ("my $v = 'a'; $v =~ s/a/b/", "String"),
        ("my $v = 'a'; $v =~ tr/a/b/", "String"),
        ("my $v = 'a'; $v =~ tr/a//d", "String"),
        ("my $v = 'a'; $v =~ s/a/b/ if rand", "String"),
        // A number no match changes is still one.
        ("my $v = 5; $v =~ s/a/b/", "Numeric|String"),
        // These make a new string, or only count.
        ("my $v = 'a'; my $n = $v =~ s/a/b/r", "'a'"),
        ("my $v = 'a'; my $n = $v =~ tr/a/b/r", "'a'"),
        ("my $v = 'a'; my $n = $v =~ tr/a//", "'a'"),
        ("my $v = 'a'; my $n = $v =~ tr/a-z/a-z/", "'a'"),
        // What is edited is the variable the assignment gave.
        ("my $m = 'a'; (my $v = $m) =~ s/a/b/", "String"),
        ("my $v = 'a'; (my $n = $v) =~ s/a/b/", "'a'"),
    ] {
        assert_eq!(returned(body), ty, "{body}");
    }
}

#[test]
fn an_edit_reaches_the_hash_or_array_slot_it_names() {
    for (body, ty) in [
        ("my $v = { k => 'a', l => 'a' }; $v->{k} =~ s/a/b/", "{ k: String, l: 'a' }"),
        ("my $v = ['a', 'a']; $v->[1] =~ tr/a/b/", "Sequence<'a', String>"),
    ] {
        assert_eq!(returned(body), ty, "{body}");
    }
}

/// An edit that names nothing is of `$_`, which a loop or `map` lends each
/// thing it runs over.
#[test]
fn an_edit_of_the_topic_reaches_what_the_loop_runs_over() {
    for (body, ty) in [
        ("my $v = 'a'; for ($v) { s/a/b/ }", "String"),
        ("my $v = 'a'; for ($v) { s/a/b/; print }", "String"),
        ("my $v = 'a'; for my $x ($v) { $x =~ s/a/b/ }", "String"),
        ("my $v = 'a'; my @n = map { s/a/b/; $_ } $v", "String"),
        ("my $v = 'a'; my @n = map { s/a/b/r } $v", "'a'"),
        ("my $v = ['a']; for ($v->[0]) { tr/a/b/ }", "Sequence<String>"),
        ("my $v = 'a'; for ($v) { chomp }", "String"),
    ] {
        assert_eq!(returned(body), ty, "{body}");
    }
}

/// A closure edits the variable whenever it is called.
#[test]
fn an_edit_inside_a_closure_reaches_the_variable_outside() {
    for (body, ty) in [
        ("my $v = 'a'; my $c = sub { $v =~ s/a/b/; 1 }; $c->()", "String"),
        ("my $v = 'a'; my $c = sub { chomp $v; 1 }; $c->()", "String"),
        ("my $v = 'a'; my $c = sub { read(STDIN, $v, 4); 1 }; $c->()", "String"),
    ] {
        assert_eq!(returned(body), ty, "{body}");
    }
}

/// An `s///e` runs its replacement and edits its target. A variable the
/// replacement only reads is left alone.
#[test]
fn what_an_evaluated_replacement_reads_is_not_edited() {
    assert_eq!(returned("my $v = 'q'; my $m = 'a'; $m =~ s/a/$v->go/e"), "'q'");
    assert_eq!(returned("my $v = 'a'; my $m = 'q'; $v =~ s/a/$m->go/e"), "String");
}

/// The edited string decides the test, not the text it had: perl returns 5
/// for the first two.
#[test]
fn a_test_past_an_edit_may_go_either_way() {
    for (body, ty) in [
        ("my $m = 'xread'; $m =~ s/x//; my $v = $m eq 'read' ? 5 : 'no'", "Numeric|'no'"),
        ("my $m = 'xread'; for ($m) { s/x// } my $v = $m eq 'read' ? 5 : 'no'", "Numeric|'no'"),
        ("my $m = 'xread'; my $v = $m eq 'read' ? 5 : 'no'", "'no'"),
    ] {
        assert_eq!(returned(body), ty, "{body}");
    }
}
