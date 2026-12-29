//! A list read as pairs names the keys its strings say
//! (`docs/adr/structural-shapes.md` §Keys a list names).

use super::*;

fn given(body: &str) -> String {
    let fa = build_fa(&format!("{PRELUDE}sub probe {{ {body} }}\n1;\n"));
    fa.sub_return_type_at_arity("probe", None).map(|t| fa.render_type(&t)).unwrap_or_else(|| "-".into())
}

const PRELUDE: &str = "\
package Dog;
sub new { bless {}, shift }
package main;
sub opts { my %o = @_; return \\%o }
sub made { return {@_} }
sub kind { my %o = @_; return $o{kind} }
sub after { my ($first, %o) = @_; return $o{kind} }
sub rest { my ($first, @o) = @_; return \\@o }
sub allof { my ($first, %o) = @_; return \\%o }
sub shifted { my $first = shift; my %o = @_; return $o{kind} }
sub on { return kind(@_) }
";

/// What a call passes as pairs is read by the keys it writes, the last of two
/// alike standing.
#[test]
fn a_list_of_pairs_names_the_keys_its_strings_say() {
    for (body, gives) in [
        ("return opts(kind => Dog->new, n => 1)", "{ kind: Dog, n: Numeric }"),
        ("return opts('kind', Dog->new, 'n', 1)", "{ kind: Dog, n: Numeric }"),
        ("return made(kind => Dog->new)", "{ kind: Dog }"),
        ("return kind(kind => Dog->new, n => 1)", "Dog"),
        ("return on(kind => Dog->new, n => 1)", "Dog"),
        ("return kind(kind => 1, kind => Dog->new)", "Dog"),
        ("my $k = 'kind'; return kind($k => Dog->new)", "Dog"),
        ("my @l = (kind => Dog->new, n => 1); return kind(@l)", "Dog"),
        ("return kind(n => 1)", "Undef"),
    ] {
        assert_eq!(given(body), gives, "{body}");
    }
}

/// `my ($first, %o) = @_`: the hash is what is left, read as pairs.
#[test]
fn a_hash_takes_what_a_list_assignment_leaves_it() {
    for (body, gives) in [
        ("return after(1, kind => Dog->new)", "Dog"),
        ("return allof(1, kind => Dog->new)", "{ kind: Dog }"),
        ("return shifted(1, kind => Dog->new)", "Dog"),
        ("return rest(1, kind => Dog->new)", "Sequence<'kind', Dog>"),
    ] {
        assert_eq!(given(body), gives, "{body}");
    }
}

/// A key nothing names may be any of the named ones, and past a list of any
/// length either place may hold a key. A key left last is never a value.
#[test]
fn a_key_nothing_names_may_be_any_key() {
    for (body, gives) in [
        ("return kind($main::k => 1, kind => Dog->new)", "Numeric|Dog"),
        ("return kind(kind => Dog->new, $main::k => 1)", "Numeric|Dog"),
        ("return kind(kind => Dog->new, 'n')", "Dog"),
        ("return kind(kind => Dog->new, @main::rest)", "Dog|…"),
        ("my %h = (kind => Dog->new); return kind(%h, n => 1)", "Hopefully<Dog>"),
    ] {
        assert_eq!(given(body), gives, "{body}");
    }
}
