//! What reaches a program from outside is text: the command line, the
//! environment, what a handle reads, what a pattern captured.

use super::*;
use crate::model::file_analysis::format_type_shape;

/// What each body returns, each the body of a sub in one file.
fn each_returns(bodies: &[(&str, &str)]) {
    let subs: String = bodies.iter().enumerate().map(|(i, (body, _))| format!("sub probe_{i} {{ my ($fh) = @_; {body} }}\n")).collect();
    let fa = build_fa(&subs);
    for (i, (body, gives)) in bodies.iter().enumerate() {
        let given = fa.sub_return_type_at_arity(&format!("probe_{i}"), None).as_ref().map_or_else(|| "-".into(), format_type_shape);
        assert_eq!(given, *gives, "{body}");
    }
}

#[test]
fn the_languages_own_variables_hold_text() {
    each_returns(&[
        ("my $v = $ARGV[0]; return $v", "Hopefully<String>"),
        ("my $v = shift @ARGV; return $v", "Hopefully<String>"),
        ("for my $v (@ARGV) { return $v } return 'x'", "String"),
        ("my $v = $ENV{HOME}; return $v", "Hopefully<String>"),
        ("my $v = $ENV{HOME} // 'x'; return $v", "String"),
        ("return $0", "String"),
        // A number the runtime keeps.
        ("my $v = $$; return $v", "Numeric"),
        // Written by the file, `@ARGV` keeps what it was given.
        ("local @ARGV = (3); return $ARGV[0]", "Numeric"),
        // The environment makes a string of whatever is stored in it.
        ("$ENV{X} = [1]; return $ENV{X}", "Hopefully<String>"),
    ]);
}

#[test]
fn a_capture_is_text_or_undef() {
    each_returns(&[
        ("$fh =~ /(a)/; return $1", "Maybe<String>"),
        ("$fh =~ /(?<n>a)/; my $v = $+{n}; return $v", "Hopefully<String>"),
        ("my ($v) = $fh =~ /(a)|b/; return $v", "Hopefully<Maybe<String>>"),
        // No group: a match in a list gives `1`.
        ("my ($v) = $fh =~ /(?:a)/; return $v", "Hopefully<Numeric>"),
        ("my $v = $fh =~ /(a)/; return $v", "Bool"),
        ("my $v = $fh =~ s/a/b/r; return $v", "String"),
    ]);
}

#[test]
fn a_read_gives_lines_of_text() {
    each_returns(&[
        ("my $v = <$fh>; return $v", "Maybe<String>"),
        ("my @v = <$fh>; return $v[0]", "Hopefully<String>"),
        ("my @v = <$fh>; chomp @v; return $v[0]", "Hopefully<String>"),
        ("my $v = readline $fh; return $v", "Maybe<String>"),
        ("my $v = readdir $fh; return $v", "Maybe<String>"),
        ("my $v = `ls`; return $v", "Maybe<String>"),
        ("my @v = glob '*'; return $v[0]", "Hopefully<String>"),
        ("my @v = split /,/, $fh; return $v[0]", "Hopefully<String>"),
        // A group in the separator is given too, undef where it took no part.
        ("my @v = split /(,)|;/, $fh; return $v[0]", "Hopefully<Maybe<String>>"),
    ]);
}

/// `while (<$fh>)` is `while (defined($_ = <$fh>))` (perlop).
#[test]
fn a_loop_that_only_reads_puts_each_line_in_the_topic() {
    each_returns(&[
        ("while (<$fh>) { return $_ } return 'x'", "String"),
        ("while (<$fh>) { chomp; return $_ } return 'x'", "String"),
        ("while (readdir $fh) { return $_ } return 'x'", "String"),
        ("for (; <$fh>;) { return $_ } return 'x'", "String"),
        // It ends on the read that gave undef, unless something left it.
        ("while (<$fh>) { } return $_", "Undef"),
        ("while (<$fh>) { last if /q/ } return $_", "Maybe<String>"),
        // These assign nothing.
        ("$_ = 5; until (<$fh>) { } return $_", "Numeric"),
        ("$_ = 5; while ($fh && <$fh>) { } return $_", "Numeric"),
        ("$_ = 5; if (<$fh>) { } return $_", "Numeric"),
    ]);
}

/// A match answers yes or no where one value is asked, and gives what it
/// captured, or `1`, where a list is, through the call of a sub that ends in
/// one too.
#[test]
fn a_sub_that_ends_in_a_match_gives_what_its_caller_asks() {
    let fa = build_fa(concat!(
        "sub is { my ($x) = @_; return $x =~ /a/ }\n",
        "sub either { my ($x) = @_; return $x eq 'b' || $x =~ /a/ }\n",
        "sub count { my ($x) = @_; my @l = (1, 2); return $x eq 'b' || @l }\n",
        "sub picked { my ($x) = @_; $x =~ /(a)/ }\n",
        "sub one { my $v = is('a'); return $v }\n",
        "sub one_either { my $v = either('a'); return $v }\n",
        "sub one_count { my $v = count('a'); return $v }\n",
        "sub one_picked { my $v = picked('a'); return $v }\n",
        "sub first { my ($v) = is('a'); return $v }\n",
        "sub first_picked { my ($v) = picked('a'); return $v }\n",
    ));
    let ret = |n: &str| fa.sub_return_type_at_arity(n, None).as_ref().map_or_else(|| "-".into(), format_type_shape);
    for (sub, gives) in [
        // Asked of the sub alone, whether it matched.
        ("is", "Bool"),
        ("either", "Bool|…"),
        ("picked", "Bool"),
        ("one", "Bool"),
        ("one_either", "Bool|…"),
        // The count, beside a `Bool`, which is a number. Whatever `eq`
        // may give besides, an object may overload it.
        ("one_count", "Numeric|…"),
        ("one_picked", "Bool"),
        ("first", "Hopefully<Numeric>"),
        ("first_picked", "Hopefully<Maybe<String>>"),
    ] {
        assert_eq!(ret(sub), gives, "{sub}");
    }
}

/// With the record separator undef, a read in a list is one string, or no
/// value where nothing is left.
#[test]
fn a_whole_read_is_one_value() {
    for (body, one) in [
        ("local $/; return <$fh>", true),
        ("local $/ = undef; return <$fh>", true),
        ("local ($/, @ARGV) = (undef, 'x'); return <$fh>", true),
        ("local (@ARGV, $/) = 'x'; return <$fh>", true),
        ("$/ = undef; { return <$fh> }", true),
        ("undef $/; return <$fh>", true),
        ("return <$fh>", false),
        ("local $/ = ''; return <$fh>", false),
        ("local $/; $/ = \"\\n\"; return <$fh>", false),
        ("{ local $/; } return <$fh>", false),
        ("my $was = $/; return <$fh>", false),
    ] {
        let fa = build_fa(&format!("sub text {{ my ($fh) = @_; {body} }}\nsub second {{ my @l = text(1); return $l[1] }}\n"));
        let second = fa.sub_return_type_at_arity("second", None).as_ref().map_or_else(|| "-".into(), format_type_shape);
        assert_eq!(second, if one { "Undef" } else { "Hopefully<String>" }, "{body}");
    }
}
