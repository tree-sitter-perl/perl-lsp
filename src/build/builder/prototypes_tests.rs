use super::*;
use crate::build::builder::{build, create_parser, plugin_registry};
use crate::model::file_analysis::{FileAnalysis, SymKind};

/// The corrected tree of `src`, or the first tree when nothing is planned.
fn planned(src: &str) -> (Tree, Insertions) {
    planned_with(src, &[])
}

/// `planned`, with prototypes other files give the subs `src` calls.
fn planned_with(src: &str, imported: &[PrototypeRow]) -> (Tree, Insertions) {
    let mut parser = create_parser();
    let first = parser.parse(src, None).unwrap();
    let bytes = src.as_bytes();
    let mut survey = PrototypeSurvey::default();
    crate::build::builder::pipeline::survey(first.root_node(), |n| survey.visit(n, bytes));
    let ins = survey.plan(bytes, &plugin_registry(crate::model::conventions::PERL_LANGUAGE), imported);
    drop(survey);
    if ins.is_empty() {
        return (first, ins);
    }
    let corrected = parse_with_insertions(&mut parser, bytes, &ins, &first).unwrap();
    (corrected, ins)
}

/// The source with the planned parentheses written in.
fn rewritten(src: &str) -> String {
    rewritten_with(src, &[])
}

fn rewritten_with(src: &str, imported: &[PrototypeRow]) -> String {
    let (_, ins) = planned_with(src, imported);
    let mut out = String::new();
    let mut prev = 0;
    for (at, text) in ins {
        out.push_str(&src[prev..at]);
        out.push_str(text);
        prev = at;
    }
    out.push_str(&src[prev..]);
    out
}

fn methods(fa: &FileAnalysis) -> Vec<String> {
    let mut names: Vec<String> = fa
        .symbols()
        .iter()
        .filter(|s| matches!(s.kind, SymKind::Method | SymKind::Sub))
        .map(|s| s.name.to_string())
        .collect();
    names.sort();
    names.dedup();
    names
}

#[test]
fn a_declared_unary_sub_takes_one_argument() {
    assert_eq!(rewritten("sub one($) { $_[0] }\nmy @a = (one $x, 2);\n"), "sub one($) { $_[0] }\nmy @a = (one( $x), 2);\n");
    assert_eq!(
        rewritten("sub one :prototype($) { $_[0] }\nmy @a = (one $x, 2);\n"),
        "sub one :prototype($) { $_[0] }\nmy @a = (one( $x), 2);\n",
    );
    assert_eq!(rewritten("sub opt(;$) { 1 }\nmy @a = (opt $x, 2);\n"), "sub opt(;$) { 1 }\nmy @a = (opt( $x), 2);\n");
    assert_eq!(rewritten("sub top(_) { 1 }\nmy @a = (top $x, 2);\n"), "sub top(_) { 1 }\nmy @a = (top( $x), 2);\n");
}

#[test]
fn the_argument_stops_at_a_looser_operator() {
    assert_eq!(rewritten("sub one($) { 1 }\nprint one $x < 3;\n"), "sub one($) { 1 }\nprint one( $x) < 3;\n");
    assert_eq!(rewritten("sub one($) { 1 }\nmy $y = one $x || 2;\n"), "sub one($) { 1 }\nmy $y = one( $x) || 2;\n");
    assert_eq!(rewritten("sub one($) { 1 }\nmy $y = one $x ? 1 : 2;\n"), "sub one($) { 1 }\nmy $y = one( $x) ? 1 : 2;\n");
    // Arithmetic binds tighter: the sum is the argument.
    assert_eq!(rewritten("sub one($) { 1 }\nmy @a = (one $x + 1, 2);\n"), "sub one($) { 1 }\nmy @a = (one( $x + 1), 2);\n");
}

#[test]
fn a_call_that_swallowed_nothing_is_left_alone() {
    assert_eq!(planned("sub one($) { 1 }\nmy $y = one $x;\n").1, Vec::new());
    assert_eq!(planned("sub one($) { 1 }\nmy $y = one($x), 2;\n").1, Vec::new());
}

#[test]
fn a_call_on_a_class_written_after_the_method_ends_at_the_comma() {
    assert_eq!(rewritten("use Foo;\nf(new Foo, $x);\n"), "use Foo;\nf(new( Foo), $x);\n");
    assert_eq!(rewritten("require Foo;\nf new Foo(1), $x;\n"), "require Foo;\nf new( Foo(1)), $x;\n");
    assert_eq!(rewritten("package Foo;\nsub one($) {}\none new Foo, 2;\n"), "package Foo;\nsub one($) {}\none( new( Foo)), 2;\n");
    // With no parentheses its arguments are the whole list.
    assert_eq!(rewritten("use Foo;\nmy $x = new Foo 1, 2;\n"), "use Foo;\nmy $x = new Foo 1, 2;\n");
    // A key, a name the file has a sub of, and one no package above has.
    assert_eq!(rewritten("use Foo;\nf(new Foo => 1);\n"), "use Foo;\nf(new Foo => 1);\n");
    assert_eq!(rewritten("use Foo;\nsub Foo { 1 }\nf(new Foo, 1);\n"), "use Foo;\nsub Foo { 1 }\nf(new Foo, 1);\n");
    assert_eq!(rewritten("f(new Foo, 1);\nuse Foo;\n"), "f(new Foo, 1);\nuse Foo;\n");
}

#[test]
fn an_object_made_before_a_comma_is_of_its_class() {
    // The file has a `new` of its own, which `new Foo, $x` does not call.
    let src = "package Mine;\nuse Foo;\nsub new { bless [], shift }\nsub go {\n    my ($made) = (new Foo, 5);\n    return;\n}\n";
    let fa = build(&create_parser().parse(src, None).unwrap(), src.as_bytes());
    let at = |v: &str| fa.inferred_type_via_bag(v, Point::new(5, 0)).and_then(|t| t.class_name().map(str::to_string));
    assert_eq!(at("$made").as_deref(), Some("Foo"));
}

#[test]
fn a_sub_with_no_unary_prototype_keeps_its_list() {
    assert_eq!(planned("sub all { @_ }\nmy @a = (all $x, 2);\n").1, Vec::new());
    assert_eq!(planned("sub two($$) { 1 }\nmy @a = (two $x, 2);\n").1, Vec::new());
    assert_eq!(planned("sub rest(@) { 1 }\nmy @a = (rest $x, 2);\n").1, Vec::new());
}

/// `sub f($)` is a prototype wherever the grammar read it as one, and a
/// named parameter is a signature: no `use` line is consulted.
#[test]
fn the_grammar_decides_prototype_or_signature() {
    assert_eq!(
        rewritten("use v5.36;\nsub one($) { 1 }\nmy @a = (one $x, 2);\n"),
        "use v5.36;\nsub one($) { 1 }\nmy @a = (one( $x), 2);\n",
    );
    assert_eq!(planned("sub one($v) { 1 }\nmy @a = (one $x, 2);\n").1, Vec::new());
    assert_eq!(
        rewritten("use v5.36;\nsub one :prototype($) ($v) { 1 }\nmy @a = (one $x, 2);\n"),
        "use v5.36;\nsub one :prototype($) ($v) { 1 }\nmy @a = (one( $x), 2);\n",
    );
}

#[test]
fn a_type_library_constraint_takes_its_parameter_only() {
    let src = "use Types::Standard qw(ArrayRef Str Maybe Undef);\nmy %o = (isa => ArrayRef[Str], lazy => 1);\n";
    assert_eq!(rewritten(src), "use Types::Standard qw(ArrayRef Str Maybe Undef);\nmy %o = (isa => ArrayRef([Str]), lazy => 1);\n");
    let nested = "use Types::Standard -types;\nmy %o = (isa => Maybe[ArrayRef[Str]], lazy => 1);\n";
    assert_eq!(rewritten(nested), "use Types::Standard -types;\nmy %o = (isa => Maybe([ArrayRef[Str]]), lazy => 1);\n");
    let union = "use Types::Standard -types;\nmy %o = (isa => ArrayRef[Str] | Undef, lazy => 1);\n";
    assert_eq!(rewritten(union), "use Types::Standard -types;\nmy %o = (isa => ArrayRef([Str]) | Undef, lazy => 1);\n");
    // Without the library the name is anyone's.
    assert_eq!(planned("my %o = (isa => ArrayRef[Str], lazy => 1);\n").1, Vec::new());
    // The file's own sub of that name is the callee.
    let own = "use Types::Standard -types;\nsub ArrayRef { @_ }\nmy %o = (isa => ArrayRef[Str], lazy => 1);\n";
    assert_eq!(planned(own).1, Vec::new());
}

/// Every node of the corrected tree sits where a parse of the rewritten
/// text puts it once the inserted bytes are taken out, bytes and points.
#[test]
fn the_corrected_tree_reads_in_the_files_coordinates() {
    let src = "use Moo;\nuse Types::Standard -types;\nsub first_of($) { 1 }\nhas tags => (\n    isa => ArrayRef[Str],\n    default => sub { [] },\n);\nmy @a = (first_of $x, 1);\nmy $after = 1;\n";
    let (back, ins) = planned(src);
    assert_eq!(ins.len(), 4);
    let text = rewritten(src);
    let plain = create_parser().parse(&text, None).unwrap();
    let to_orig = |t: usize| {
        let mut shift = 0;
        for (at, s) in &ins {
            let start = at + shift;
            if t >= start + s.len() {
                shift += s.len();
            } else if t >= start {
                return *at;
            }
        }
        t - shift
    };
    let point_at = |byte: usize| {
        let before = &src.as_bytes()[..byte];
        let row = before.iter().filter(|b| **b == b'\n').count();
        let column = byte - before.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
        Point { row, column }
    };
    let preorder = |tree: &Tree| {
        let mut out = Vec::new();
        crate::build::builder::pipeline::survey(tree.root_node(), |n| {
            out.push((n.kind().to_string(), n.start_byte(), n.end_byte(), n.start_position(), n.end_position()))
        });
        out
    };
    let (want, got) = (preorder(&plain), preorder(&back));
    assert_eq!(want.len(), got.len());
    for (w, g) in want.iter().zip(&got) {
        assert_eq!(w.0, g.0);
        assert_eq!((to_orig(w.1), to_orig(w.2)), (g.1, g.2), "{}", g.0);
        assert_eq!((point_at(g.1), point_at(g.2)), (g.3, g.4), "{} points", g.0);
    }
    assert!(!back.root_node().has_error());
}

#[test]
fn has_options_after_a_constraint_reach_the_attribute() {
    let fa = build(
        &create_parser()
            .parse(
                "package Shop::Customer;\nuse Moo;\nuse Types::Standard qw(ArrayRef Str InstanceOf Maybe Undef);\n\
                 has tags => (is => 'rw', isa => ArrayRef[Str], predicate => 'has_tags');\n\
                 has cart => (is => 'ro', isa => InstanceOf['Shop::Cart'], handles => [qw(totals)]);\n\
                 has note => (is => 'rw', isa => Maybe[ArrayRef[Str]], clearer => 'clear_note');\n\
                 has more => (is => 'rw', isa => ArrayRef[Str] | Undef, predicate => 'has_more');\n",
                None,
            )
            .unwrap(),
        b"package Shop::Customer;\nuse Moo;\nuse Types::Standard qw(ArrayRef Str InstanceOf Maybe Undef);\n\
          has tags => (is => 'rw', isa => ArrayRef[Str], predicate => 'has_tags');\n\
          has cart => (is => 'ro', isa => InstanceOf['Shop::Cart'], handles => [qw(totals)]);\n\
          has note => (is => 'rw', isa => Maybe[ArrayRef[Str]], clearer => 'clear_note');\n\
          has more => (is => 'rw', isa => ArrayRef[Str] | Undef, predicate => 'has_more');\n",
    );
    let names = methods(&fa);
    for want in ["tags", "has_tags", "cart", "totals", "note", "clear_note", "more", "has_more"] {
        assert!(names.iter().any(|n| n == want), "{want} missing from {names:?}");
    }
}

/// A half-typed constraint leaves an ERROR in either tree; the build takes
/// whichever has no more of them and carries on.
#[test]
fn a_half_typed_constraint_still_builds() {
    let src = "package P;\nuse Moo;\nuse Types::Standard -types;\nhas tags => (isa => ArrayRef[Str], predicate => 'has_tags');\nsub after_it { 1 }\nhas x => (isa => ArrayRef[\n";
    let fa = build(&create_parser().parse(src, None).unwrap(), src.as_bytes());
    assert!(methods(&fa).iter().any(|n| n == "after_it"), "{:?}", methods(&fa));
}

fn row(package: &str, name: &str, prototype: &str) -> PrototypeRow {
    PrototypeRow { package: package.into(), name: name.into(), prototype: prototype.into() }
}

#[test]
fn another_files_prototype_reads_the_calls_of_its_package() {
    let src = "package A;\nuse Lib;\nmy @a = (one $x, 2);\ncv { $x = 1 } 'n';\npackage B;\nmy @b = (one $x, 2);\n";
    assert_eq!(
        rewritten_with(src, &[row("A", "cv", "&;$"), row("A", "one", "$")]),
        "package A;\nuse Lib;\nmy @a = (one( $x), 2);\ncv sub { $x = 1 }, 'n';\npackage B;\nmy @b = (one $x, 2);\n",
    );
    // A package statement lasts to the end of its block.
    assert_eq!(
        rewritten_with("{ package A; one $x, 2; }\none $x, 2;\n", &[row("A", "one", "$")]),
        "{ package A; one( $x), 2; }\none $x, 2;\n",
    );
    assert_eq!(
        rewritten_with("package A { one $x, 2; }\none $x, 2;\n", &[row("A", "one", "$")]),
        "package A { one( $x), 2; }\none $x, 2;\n",
    );
    // A call by full name is of that sub wherever it is written.
    assert_eq!(rewritten_with("Lib::cv { $x = 1 };\n", &[row("main", "Lib::cv", "&")]), "Lib::cv sub { $x = 1 };\n");
}

#[test]
fn the_files_own_sub_then_a_plugin_come_before_another_files_prototype() {
    // Its own `one` takes a list.
    let own = "sub one { 1 }\nmy @a = (one $x, 2);\n";
    assert_eq!(rewritten_with(own, &[row("main", "one", "$")]), own);
    // The plugin says `blessed` is unary.
    assert_eq!(
        rewritten_with("use Scalar::Util qw(blessed);\nmy @a = (blessed $x, 2);\n", &[row("main", "blessed", "$$")]),
        "use Scalar::Util qw(blessed);\nmy @a = (blessed( $x), 2);\n",
    );
}

/// Which of these calls Perl reads so was checked with perl 5.38.
#[test]
fn a_glob_given_a_sub_gives_its_name_the_prototype() {
    let read = |given: &str, call: &str, as_perl: &str| assert_eq!(rewritten(&format!("{given}\n{call}")), format!("{given}\n{as_perl}"));
    read("BEGIN { *info = sub (&) { 1 } }", "info { 'a' };\n", "info sub { 'a' };\n");
    read("BEGIN { *info = sub :prototype(&) { 1 } }", "info { 'a' };\n", "info sub { 'a' };\n");
    read("BEGIN { if ($x) { *info = sub { 1 } } else { *info = sub (&) { 2 } } }", "info { 'a' };\n", "info sub { 'a' };\n");
    read("BEGIN { *info = $x ? sub (&) { 1 } : sub (&) { 2 } }", "info { 'a' };\n", "info sub { 'a' };\n");
    read("BEGIN { (*warned, *info) = (sub { 1 }, sub (&) { 2 }) }", "info { 'a' };\n", "info sub { 'a' };\n");
    read("sub body (&) { 1 }\nBEGIN { *info = \\&body }", "info { 'a' };\n", "info sub { 'a' };\n");
    read("sub body (&) { 1 }\nBEGIN { *mid = \\&body; *info = *mid }", "info { 'a' };\n", "info sub { 'a' };\n");
    read("package P; sub body (&) { 1 }\npackage main;\nBEGIN { *info = \\&P::body }", "info { 'a' };\n", "info sub { 'a' };\n");
    read("package P; BEGIN { *{'main::info'} = sub (&) { 1 } }\npackage main;", "info { 'a' };\n", "info sub { 'a' };\n");
    read("BEGIN { *one = sub ($) { 1 } }", "my @a = (one $x, 2);\n", "my @a = (one( $x), 2);\n");
    read("BEGIN { *kept = sub (\\@) { 1 } }", "kept(@l);\n", "kept(\\@l);\n");
    // The last sub the name was given while the file compiled.
    read("BEGIN { *one = sub (&) { 1 } }\nsub one ($) { 2 }", "my @a = (one $x, 2);\n", "my @a = (one( $x), 2);\n");
    // Given as the program runs, after the calls below it were read.
    read("*kept = sub (\\@) { 1 };", "kept(@l);\n", "kept(@l);\n");
    read("BEGIN { sub later { *kept = sub (\\@) { 1 } } }", "kept(@l);\n", "kept(@l);\n");
    // A call above the `BEGIN`.
    let above = "kept(@l);\nBEGIN { *kept = sub (\\@) { 1 } }\n";
    assert_eq!(rewritten(above), above);
}

/// Which of these is the block's next argument was checked with perl 5.38.
#[test]
fn what_follows_a_block_argument_is_the_next_one() {
    let read = |call: &str| rewritten(&format!("use Log::Contextual::Easy::Default ':dlog';\n{call}\n")).split_once('\n').unwrap().1.trim_end().to_string();
    assert_eq!(read("my $d = DlogS_trace { \"add $_\" } +{ a => 1 };"), "my $d = DlogS_trace sub { \"add $_\" }, +{ a => 1 };");
    assert_eq!(read("Dlog_info { \"n\" } %h;"), "Dlog_info sub { \"n\" }, %h;");
    assert_eq!(read("Dlog_info { \"n\" } && f();"), "Dlog_info sub { \"n\" } && f();");
    assert_eq!(read("Dlog_info { \"n\" };"), "Dlog_info sub { \"n\" };");
}

/// The file's row for another file is the sub its glob ends up with, and a
/// call of a glob given an imported sub asks for that sub's prototype.
#[test]
fn a_file_tells_others_of_the_prototypes_its_globs_were_given() {
    let src = "package P;\nuse Lib;\nsub body (&) { 1 }\n*late = sub (&) { 1 };\n*Q::named = \\&body;\nBEGIN { *lent = \\&once }\nlent { 1 };\n1;\n";
    let tree = create_parser().parse(src, None).unwrap();
    let fa = crate::build::builder::build_with_prototypes(&tree, src.as_bytes(), &[]);
    assert_eq!(fa.prototypes.declared, vec![row("P", "body", "&"), row("P", "late", "&"), row("Q", "named", "&")]);
    let calls: Vec<(&str, Vec<&str>)> =
        fa.prototypes.calls.iter().map(|p| (p.package.as_str(), p.names.iter().map(|c| &*c.name).collect())).collect();
    assert_eq!(calls, vec![("P", vec!["once"])]);
    assert_eq!(rewritten_with(src, &[row("P", "once", "&")]), src.replace("lent {", "lent sub {"));
}

/// Two packages of one file may each have a sub of the name.
#[test]
fn a_prototype_is_of_its_packages_sub() {
    assert_eq!(
        rewritten("package A;\nsub f ($) { 1 }\npackage B;\nsub f { 2 }\nmy @b = (f $x, 2);\npackage A;\nmy @a = (f $x, 2);\nmy @q = (A::f $x, 2);\n"),
        "package A;\nsub f ($) { 1 }\npackage B;\nsub f { 2 }\nmy @b = (f $x, 2);\npackage A;\nmy @a = (f( $x), 2);\nmy @q = (A::f( $x), 2);\n",
    );
}

/// What a file says of prototypes is off its text, whatever it was read with.
#[test]
fn a_file_says_the_same_of_prototypes_however_it_was_read() {
    let src = "package P;\nsub mine($) { 1 }\nsub plain { 2 }\nmine 1, 2;\nplain 1, 2;\ncv { 1 } 'n';\nother(3);\nLib::one $x, 2;\n1;\n";
    let tree = create_parser().parse(src, None).unwrap();
    let with = [row("P", "cv", "&;$")];
    let fa = crate::build::builder::build_with_prototypes(&tree, src.as_bytes(), &with);
    assert_eq!(fa.prototypes.declared, vec![row("P", "mine", "$")]);
    let calls: Vec<(&str, Vec<&str>)> =
        fa.prototypes.calls.iter().map(|p| (p.package.as_str(), p.names.iter().map(|c| &*c.name).collect())).collect();
    assert_eq!(calls, vec![("P", vec!["Lib::one", "cv"])]);
    assert_eq!(fa.prototypes.read_with, with);
}

/// An XS module's prototypes are in no Perl source; its plugin states them.
#[test]
fn an_xs_modules_unary_subs_come_from_its_table() {
    assert_eq!(
        rewritten("use Scalar::Util qw(blessed refaddr);\nmy $ok = blessed $x && $x->isa('Foo');\nmy $same = refaddr $l == refaddr $r;\n"),
        "use Scalar::Util qw(blessed refaddr);\nmy $ok = blessed( $x) && $x->isa('Foo');\nmy $same = refaddr( $l) == refaddr $r;\n",
    );
    // Without the module the name is anyone's.
    assert_eq!(planned("my $ok = blessed $x && $x->isa('Foo');\n").1, Vec::new());
}

/// With the call read as Perl reads it, the guard is `blessed($x)` and the
/// right-hand side sees `$x` as an object.
#[test]
fn a_blessed_guard_narrows_past_the_conjunction() {
    let src = "package A;\nuse Scalar::Util qw(blessed);\nsub f { my ($x) = @_; if (blessed $x && $x->isa('Foo')) { return $x } return; }\n1;\n";
    let mut parser = create_parser();
    let tree = parser.parse(src, None).unwrap();
    let with = build(&tree, src.as_bytes());
    let bare = src.replace("blessed $x &&", "blessed($x) &&");
    let tree = parser.parse(&bare, None).unwrap();
    let written = build(&tree, bare.as_bytes());
    assert_eq!(with.guard_sites.len(), written.guard_sites.len());
    assert!(!with.guard_sites.is_empty());
}

#[test]
fn a_block_first_prototype_reads_the_block_as_a_sub() {
    // Declared here.
    assert_eq!(
        rewritten("sub try_me(&;@) { 1 }\ntry_me { $x = 1 } 'name';\n"),
        "sub try_me(&;@) { 1 }\ntry_me sub { $x = 1 }, 'name';\n",
    );
    // Declared by the module the file uses.
    let v0 = [row("main", "lives", "&"), row("main", "try_ok", "&;$"), row("main", "warns", "&"), row("main", "fork_call", "&@")];
    assert_eq!(rewritten_with("ok lives { $x = 1 };\n", &v0), "ok lives sub { $x = 1 };\n");
    assert_eq!(rewritten_with("try_ok { $c = 2 } 'made';\n", &v0), "try_ok sub { $c = 2 }, 'made';\n");
    // Perl skips a `;` ahead of the first slot.
    assert_eq!(rewritten("sub cv(;&) { 1 }\ncv { $x = 1 };\n"), "sub cv(;&) { 1 }\ncv sub { $x = 1 };\n");
    // Declared by a plugin.
    assert_eq!(rewritten("use AnyEvent;\nAE::cv { $x = 1 };\n"), "use AnyEvent;\nAE::cv sub { $x = 1 };\n");
    assert_eq!(
        rewritten_with("fork_call { $x = 1 } @a, sub { 2 };\n", &v0),
        "fork_call sub { $x = 1 }, @a, sub { 2 };\n",
    );
    // Braces the grammar reads as statements, not a hash.
    assert_eq!(rewritten_with("warns { return; $x = 1 };\n", &v0), "warns sub { return; $x = 1 };\n");
    // Its full name says which sub it is, whichever `use` loaded it.
    assert_eq!(rewritten("AE::cv { $x = 1 };\n"), "AE::cv sub { $x = 1 };\n");
    // Not in force where nothing declares it.
    assert_eq!(rewritten("ok lives { $x = 1 };\n"), "ok lives { $x = 1 };\n");
}

#[test]
fn a_modules_try_is_a_call_given_subs() {
    let tiny = [row("main", "try", "&;@"), row("main", "catch", "&;@"), row("main", "finally", "&;@")];
    assert_eq!(
        rewritten_with("use Try::Tiny;\ntry { a() } catch { b($_) } finally { c() };\n", &tiny),
        "use Try::Tiny;\n::try sub { a() }, catch sub { b($_) }, finally sub { c() };\n",
    );
    // The grammar's statement ends at the first typed `catch`; the clauses
    // past it are still this call's.
    assert_eq!(
        rewritten("use Error qw(:try);\ntry { a(); } catch E::A with { b(); } # one\ncatch E::B with { c(); } otherwise { d(); };\n"),
        "use Error qw(:try);\n::try sub { a(); }, catch E::A with sub { b(); }, # one\ncatch E::B with sub { c(); }, otherwise sub { d(); };\n",
    );
    // One `try` inside another, and a statement that is no clause.
    assert_eq!(
        rewritten_with("use Try::Tiny;\ntry { try { a() } catch { b() }; } catch { c() };\nd { 1 };\n", &tiny),
        "use Try::Tiny;\n::try sub { ::try sub { a() }, catch sub { b() }; }, catch sub { c() };\nd { 1 };\n",
    );
    // Where a value is wanted.
    assert_eq!(
        rewritten_with("use Try::Tiny;\nmy $r = try { a() } catch { b() };\n", &tiny),
        "use Try::Tiny;\nmy $r = try sub { a() }, catch sub { b() };\n",
    );
    // Perl's own `try`, with the module in the file and without it.
    let own = "use Try::Tiny;\ntry { a() } catch ($e) { b($e) }\n";
    assert_eq!(rewritten_with(own, &tiny), own);
    let bare = "try { a() } catch { b() };\n";
    assert_eq!(rewritten(bare), bare);
}

#[test]
fn a_catch_block_shifts_what_was_thrown_not_the_subs_argument() {
    let src = "package Shop;\nuse Error qw(:try);\nsub sell {\n  my ($self) = @_;\n  $self->sell;\n  try { sold(); } catch E::A with { my $e = shift;\n$e->text; } otherwise { my $o = shift;\n$o->text; };\n}\n1;\n";
    let fa = build(&create_parser().parse(src, None).unwrap(), src.as_bytes());
    let at = |name: &str, row| fa.inferred_type_via_bag(name, Point::new(row, 0)).as_ref().map(crate::model::file_analysis::format_type_shape);
    assert_eq!(at("$self", 4).as_deref(), Some("Shop"));
    assert_eq!(at("$e", 6).as_deref(), Some("unknown"));
    assert_eq!(at("$o", 7).as_deref(), Some("unknown"));
}

#[test]
fn a_write_in_a_block_first_argument_reaches_past_the_call() {
    // The block's `sub` is written in at zero width, so the sub and its body
    // share a span: the body is found from the sub's node, not its span.
    let src = "sub t(&;$) { $_[0]->() }\nmy $c;\nt { $c = Foo->new } 'made';\n$c->bar;\n";
    let tree = create_parser().parse(src, None).unwrap();
    let fa = build(&tree, src.as_bytes());
    let past = fa.inferred_type_via_bag("$c", Point::new(3, 0)).as_ref().map(crate::model::file_analysis::format_type_shape);
    assert_eq!(past.as_deref(), Some("Maybe<Foo>"));
}

/// Stands `use Clove::Test` for `use Clove::Tools`, as a house kit does.
struct CloveKit;

impl crate::build::plugin::FrameworkPlugin for CloveKit {
    fn id(&self) -> &str {
        "clove-kit-test"
    }
    fn triggers(&self) -> &[crate::build::plugin::Trigger] {
        &[]
    }
    fn on_use(&self, ctx: &crate::build::plugin::UseContext) -> Vec<crate::build::plugin::EmitAction> {
        if ctx.module_name != "Clove::Test" {
            return Vec::new();
        }
        vec![crate::build::plugin::EmitAction::SyntheticUse { module: "Clove::Tools".into(), args: vec![], span: ctx.span }]
    }
    fn on_signature_help(&self, _: &crate::build::plugin::SigHelpQueryContext) -> Option<crate::build::plugin::PluginSigHelpAnswer> {
        None
    }
    fn on_completion(&self, _: &crate::build::plugin::CompletionQueryContext) -> Option<crate::build::plugin::PluginCompletionAnswer> {
        None
    }
}

#[test]
fn a_kits_use_brings_its_modules_prototypes() {
    // The kit's `use Clove::Tools` arrives during the walk, after the reparse
    // phase read the tree: the file is read again with it in force.
    let tools = r#"
        fn id() { "clove-tools" }
        fn api() { 2 }
        fn language() { "perl" }
        fn triggers() { [] }
        fn stubs() { ["package Clove::Tools; sub made(&;$);"] }
    "#;
    let engine = std::sync::Arc::new(crate::build::plugin::rhai_host::make_engine());
    let mut reg = crate::build::plugin::PluginRegistry::new();
    reg.register(Box::new(crate::build::plugin::rhai_host::RhaiPlugin::from_source(tools, engine).expect("plugin compiles")));
    reg.register(Box::new(CloveKit));
    let src = "use Clove::Test;\nmy $c;\nmade { $c = Foo->new } 'made';\n$c->bar;\n";
    let tree = create_parser().parse(src, None).unwrap();
    let fa = crate::build::builder::build_with_plugins(&tree, src.as_bytes(), std::sync::Arc::new(reg));
    let past = fa.inferred_type_via_bag("$c", Point::new(3, 0)).as_ref().map(crate::model::file_analysis::format_type_shape);
    assert_eq!(past.as_deref(), Some("Maybe<Foo>"));
}

/// Each argument perl passes by reference in a `\` slot, and a value, which
/// such a slot refuses.
#[test]
fn a_reference_slot_takes_whatever_has_a_sigil() {
    for (prototype, written, read) in [
        ("\\@", "f(@l)", "f(\\@l)"),
        ("\\@", "f(my @l)", "f(\\my @l)"),
        ("\\%", "f($h->%*)", "f(\\$h->%*)"),
        ("\\$", "f($h{k})", "f(\\$h{k})"),
        ("\\$", "f($r->[0])", "f(\\$r->[0])"),
        ("\\$", "f(my $x)", "f(\\my $x)"),
        ("\\&", "f(&g)", "f(\\&g)"),
        ("\\&", "f(&$g)", "f(\\&$g)"),
        ("\\*", "f(*g)", "f(\\*g)"),
        ("+", "f(@l)", "f(\\@l)"),
        ("+", "f($h{k})", "f($h{k})"),
        ("\\&", "f(&g())", "f(&g())"),
        ("$", "f(@l)", "f(@l)"),
    ] {
        let imported = [row("main", "f", prototype)];
        assert_eq!(rewritten_with(&format!("{written};\n"), &imported), format!("{read};\n"), "sub f({prototype})");
    }
}

/// What a file's calls are written with says which prototypes of another
/// file it must be read again for.
#[test]
fn a_call_with_a_sigil_is_read_again_for_a_reference_prototype() {
    use crate::model::file_analysis::CallForms;
    for (call, forms) in [
        ("f(@l)", CallForms::CONTAINER),
        ("f($h{k})", CallForms::SCALAR),
        ("f(&g)", CallForms::SUB_OR_GLOB),
    ] {
        let src = format!("{call};\n");
        let tree = create_parser().parse(&src, None).unwrap();
        let fa = build(&tree, src.as_bytes());
        let called = &fa.prototypes.calls[0].names[0];
        assert_eq!((&*called.name, called.forms), ("f", forms), "{call}");
        assert!(called.forms.read_by("\\[$@&]"), "{call}");
    }
}
