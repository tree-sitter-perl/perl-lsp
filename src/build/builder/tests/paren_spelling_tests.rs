//! An explicit paren group spells the same list as the bare one: `{ (a => 1) }`
//! is `{ a => 1 }`. Each test writes a list the builder reads in its paren
//! spelling.

use super::*;

fn has_method(fa: &FileAnalysis, name: &str) -> bool {
    fa.symbols().iter().any(|s| s.name == name && s.kind == SymKind::Method)
}

#[test]
fn class_tiny_hash_keys_in_parens() {
    let fa = build_fa("package Foo;\nuse Class::Tiny { (name => undef, age => 0) };\n");
    assert!(has_method(&fa, "name") && has_method(&fa, "age"));
}

#[test]
fn as_alias_in_parens() {
    let fa = build_fa("use ModX always_here => { (-as => 'here') };\nhere();\n");
    let renamed = fa
        .imports
        .iter()
        .flat_map(|i| i.imported_symbols().iter())
        .find(|s| s.local_name == "here");
    assert!(renamed.is_some_and(|s| s.remote() == "always_here"), "{:?}", fa.imports);
}

#[test]
fn hash_literal_type_in_parens() {
    let fa = build_fa("package Foo;\nsub f { my $h = { (a => 1, b => 'x') }; $h }\n1;\n");
    let t = fa.sub_return_type_at_arity("f", None);
    let Some(InferredType::HashWithKeys { keys, .. }) = t else { panic!("{t:?}") };
    let names: Vec<&str> = keys.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(names, ["a", "b"]);
}

#[test]
fn array_literal_type_in_parens() {
    let fa = build_fa("package Foo;\nsub f { my $a = [ (1, 'x') ]; $a }\n1;\n");
    // Returned, the list is moved to the caller, which leaves it closed.
    assert_eq!(
        fa.sub_return_type_at_arity("f", None),
        Some(InferredType::Sequence(crate::model::file_analysis::Seq::new(
            vec![crate::model::file_analysis::Held::new(InferredType::Numeric), crate::model::file_analysis::Held::new(InferredType::text("x"))],
            Vec::new(),
            crate::model::file_analysis::ListForm::Ref,
        )))
    );
}

#[test]
fn sub_exporter_generator_keys_in_parens() {
    let fa = build_fa(
        "package My::Exporter;\nuse Sub::Exporter -setup => { exports => { (delta => \\&_gen) } };\nsub _gen { sub { 4 } }\n1;\n",
    );
    assert!(fa.export_ok.contains(&"delta".to_string()), "{:?}", fa.export_ok);
}

#[test]
fn push_exports_in_parens() {
    let fa = build_fa("package Foo;\nuse Exporter 'import';\nour @EXPORT_OK = qw(foo);\npush(@EXPORT_OK, 'bar');\npush((@EXPORT_OK), 'baz');\n");
    assert_eq!(fa.export_ok, vec!["foo", "bar", "baz"]);
}

#[test]
fn importer_menu_single_pair_in_parens() {
    let fa = build_fa("package My::Menu;\nsub IMPORTER_MENU { return (export => [qw/foo/]) }\nsub foo { 1 }\n");
    assert!(fa.export_ok.contains(&"foo".to_string()), "{:?}", fa.export_ok);
}

#[test]
fn constant_hash_in_parens() {
    let fa = build_fa("package Foo;\nuse constant { (ALPHA => 1, BETA => 2) };\n");
    for c in ["ALPHA", "BETA"] {
        assert!(fa.symbols().iter().any(|s| s.name == c), "{c}");
    }
}


// A comment inside the braces sits beside the list, not in it.
#[test]
fn a_comment_in_a_hash_literal_is_not_a_key() {
    let fa = build_fa("package Foo;\nsub f { return {    # note\n    host => 'h',\n    port => 1,\n} }\n1;\n");
    let t = fa.sub_return_type_at_arity("f", None);
    let Some(InferredType::HashWithKeys { keys, .. }) = t else { panic!("{t:?}") };
    let names: Vec<&str> = keys.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(names, ["host", "port"]);
}

// A comment before a `has`'s closing paren sits beside its options, not in
// them, wherever it falls (#268).
#[test]
fn a_comment_before_a_has_options_close_paren_keeps_the_attribute() {
    let fa = build_fa(
        "package Foo;\nuse Moose;\n\
         has trailing => (\n    is => 'ro',    # after the last value\n);\n\
         has own_line => (\n    is => 'ro',\n    # on its own line\n);\n\
         has no_comma => (\n    is => 'ro'    # no trailing comma\n);\n\
         has typed => (\n    is => 'rw',  # first\n    isa => 'Int',\n    # last\n);\n\
         has after => ( is => 'ro' );\n1;\n",
    );
    for name in ["trailing", "own_line", "no_comma", "typed", "after"] {
        assert!(has_method(&fa, name), "{name}");
    }
    assert_eq!(fa.sub_return_type_at_arity("typed", Some(0)), Some(InferredType::Numeric));
}

// A comment between pairs is not an element: the pairs after it stay aligned.
#[test]
fn a_comment_between_hash_pairs_keeps_the_pairing() {
    let fa = build_fa("package Foo;\nsub f { return {\n    host => 'h',  # note\n    port => 1,\n} }\n1;\n");
    let t = fa.sub_return_type_at_arity("f", None);
    let Some(InferredType::HashWithKeys { keys, .. }) = t else { panic!("{t:?}") };
    let names: Vec<&str> = keys.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(names, ["host", "port"]);
}

// A string literal is one shape however it is quoted.
#[test]
fn as_alias_on_a_double_quoted_name() {
    let fa = build_fa("use ModX \"always_here\" => { -as => 'here' };\nhere();\n");
    let renamed = fa
        .imports
        .iter()
        .flat_map(|i| i.imported_symbols().iter())
        .find(|s| s.local_name == "here");
    assert!(renamed.is_some_and(|s| s.remote() == "always_here"), "{:?}", fa.imports);
}

/// `f`'s return in `body`, which must have one.
fn returns(body: &str) -> InferredType {
    let fa = build_fa(&format!("package A;\nsub new {{ bless {{}}, shift }}\nsub f {{ {body} }}\n1;\n"));
    fa.sub_return_type_at_arity("f", None).unwrap_or_else(|| panic!("`{body}` has no return type"))
}

/// A redundant paren around a value changes nothing a reader sees: each
/// pair is one program spelled with and without it. The slots are the ones
/// the paren census wraps (a scalar assignment's value, a return, a ternary
/// arm, a call argument) and the reads around them: a query capture, a
/// climb to the assignment, where a value ends.
#[test]
fn a_redundant_paren_reads_as_its_value() {
    let pairs = [
        ("my $o = A->new; $o", "my $o = (A->new); $o"),
        ("my $h = { a => 1 }; $h", "my $h = ({ a => 1 }); $h"),
        ("return A->new;", "return (A->new);"),
        ("return $_[0] ? A->new : undef;", "return $_[0] ? (A->new) : (undef);"),
        ("my $c = 0; $c = A->new if $_[0]; $c", "my $c = (0); $c = (A->new) if $_[0]; $c"),
        ("my $s = shift; $s or $s = $_[0] || 'x'; $s", "my $s = shift; $s or $s = ($_[0] || 'x'); $s"),
        ("my $i = A->new; $i = undef if $i && $_[0]; $i", "my $i = A->new; $i = (undef) if $i && $_[0]; $i"),
        ("my $r = $_[0] ? 1 : do { 'x' }; $r", "my $r = $_[0] ? (1) : (do { 'x' }); $r"),
    ];
    for (plain, grouped) in pairs {
        assert_eq!(returns(plain), returns(grouped), "`{plain}` against `{grouped}`");
    }
}

/// `f`'s return in `body` as it is shown, `-` for none.
fn shape(body: &str) -> String {
    let fa = build_fa(&format!("package A;\nsub new {{ bless {{}}, shift }}\nsub f {{ {body} }}\n1;\n"));
    fa.sub_return_type_at_arity("f", None).as_ref().map_or_else(|| "-".into(), crate::model::file_analysis::format_type_shape)
}

/// A unary plus changes nothing: the value is the one it stands before, in
/// every place a value is read.
#[test]
fn a_unary_plus_gives_the_value_it_stands_before() {
    for (body, gives) in [
        ("return +{ a => 1 };", "{ a: Numeric }"),
        ("+{ a => 1 }", "{ a: Numeric }"),
        ("my %d = (b => 'x'); return +{ %d, a => 1 };", "{ a: Numeric, b: 'x' }"),
        ("my $h = +{ a => 1 }; $h->{a}", "Numeric"),
        ("my $h = +(+{ a => 1 }); $h->{a}", "Numeric"),
        ("my $n = +'x'; $n", "'x'"),
        ("return +A->new;", "A"),
        ("my ($h) = map +{ a => 'x' }, 1; $h->{a}", "'x'"),
        ("my ($h) = map { +{ a => 'x' } } 1; $h->{a}", "'x'"),
        ("my @l = +('x'); $l[0]", "'x'"),
        ("my %h = +(a => 'x'); $h{a}", "'x'"),
        ("return - 'x';", "unknown"),
    ] {
        assert_eq!(shape(body), gives, "{body}");
    }
}

/// `(@_)` is `@_`: the same params, and each takes its own argument.
#[test]
fn a_paren_around_the_argument_array_binds_the_same_params() {
    let params = |src: &str| {
        let fa = build_fa(src);
        let f = fa.symbols().iter().find(|s| s.name == "f").expect("f");
        assert!(matches!(f.detail, SymbolDetail::Sub { .. }), "f is a sub");
        fa.params_of(f).iter().map(|p| (p.name.clone(), p.is_invocant())).collect::<Vec<_>>()
    };
    let plain = params("package A;\nsub f { my ($self, $x) = @_; $x }\n1;\n");
    assert_eq!(plain.len(), 2);
    assert_eq!(plain, params("package A;\nsub f { my ($self, $x) = (@_); $x }\n1;\n"));
}

/// In a list-context assignment the paren is the list it stores, so it is
/// read as one: `@a = ('x')` holds a one-element list, where the scalar
/// assignment `$a = ('x')` holds the string.
#[test]
fn a_list_assignments_paren_is_its_list() {
    // Returned, `\\@a` is moved to the caller: nothing else holds it.
    let one = crate::model::file_analysis::Seq::new(
        vec![crate::model::file_analysis::Held::new(InferredType::text("x"))],
        Vec::new(),
        crate::model::file_analysis::ListForm::Ref,
    );
    assert_eq!(returns("my @a = ('x'); \\@a"), InferredType::Sequence(one), "a one-element list");
    let fa = build_fa("package A;\nsub f { my ($n) = (5); $n }\nsub g { my $n = (5); $n }\n1;\n");
    assert_eq!(fa.sub_return_type_at_arity("f", None), Some(InferredType::Numeric));
    assert_eq!(fa.sub_return_type_at_arity("g", None), Some(InferredType::Numeric));
}

/// A modifier's test in parens is still the head that runs first: the read
/// in it is evaluated before the statement the source writes ahead of it.
#[test]
fn a_parenthesized_modifier_test_still_runs_first() {
    let order = |src: &str| {
        let fa = build_fa(src);
        let reads: Vec<bool> = fa.refs().iter().filter(|r| r.target_name == "$n").map(|r| r.evaluated_before.is_some()).collect();
        reads
    };
    let plain = order("my $n = 1;\nprint 'x' if $n > 0;\n");
    assert!(plain.iter().any(|b| *b), "{plain:?}");
    assert_eq!(plain, order("my $n = 1;\nprint 'x' if ($n > 0);\n"));
}
