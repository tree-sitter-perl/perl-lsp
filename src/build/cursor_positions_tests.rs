use super::*;

/// The position at the `|` of `source`, and what it replaces.
fn at_bar(source: &str) -> Option<(CursorPosition, String)> {
    let at = source.find('|').expect("a cursor mark");
    let source = source.replacen('|', "", 1);
    let driver = crate::build::language_driver::LanguageRegistry::compiled().for_id("perl").unwrap();
    let doc = crate::build::language_driver::perl_cursor_positions().as_ref().expect("perl's cursor positions compile");
    let mut parser = driver.make_parser();
    let tree = parser.parse(&source, None).unwrap();
    let position = cursor_position(doc, &mut parser, &source, &tree, byte_to_point(&source, at))?;
    let typed = match &position {
        CursorPosition::Import { typed, .. }
        | CursorPosition::Argument { typed, .. }
        | CursorPosition::Version { typed }
        | CursorPosition::Caret { typed, .. }
        | CursorPosition::DocCommand { typed } => {
            source[point_to_byte(&source, typed.start)..point_to_byte(&source, typed.end)].to_string()
        }
        CursorPosition::Module { prefix } => prefix.clone(),
        CursorPosition::Jump { labels } => labels.join(" "),
    };
    Some((position, typed))
}

/// The document and the marks the engine reads are one contract.
#[test]
fn a_position_document_speaks_the_engines_marks() {
    let err = |q: &str| CursorPositions::compile(&ts_parser_perl::LANGUAGE.into(), q).err().unwrap_or_default();
    assert!(err("(pod) @documentation").contains("marks no part of a position"));
    assert!(err("(pod) @doc").contains("is captured nowhere"));
    assert!(err("((pod) @doc (#bogus? @doc))").contains("unknown predicate"));
}

/// An import list is found wherever its statement starts, whatever of it is
/// still open, and whatever line below a missing `;` takes in.
#[test]
fn an_import_list_is_found_however_unfinished() {
    let below = ["", ";", "\nprint 1;", "\nprint 'a', 'b';", "\nuse strict 'refs';", "\nmy $x = 1;", "\nfoo('a');", "\n$x->y;", "\nsub f { 1 }", "\npackage Foo;"];
    for (list, typed, unquoted) in [
        ("'sig|'", "sig", false),
        ("'sig|", "sig", false),
        ("\"sig|", "sig", false),
        ("'say', 'sig|", "sig", false),
        ("('say', 'sig|", "sig", false),
        ("qw(say sig|", "sig", false),
        ("qw(say |)", "", false),
        ("qw(\n  say\n  sig|\n)", "sig", false),
        ("qw[say|", "say", false),
        ("'sig|natures'", "signatures", false),
        ("':5.|36'", ":5.36", false),
        ("':|", ":", false),
        ("'Shop:|", "Shop:", false),
        ("'Shop', \"Shop:|", "Shop:", false),
        ("Shop:|", "Shop:", true),
        ("qw(:|", ":", false),
        ("sig|", "sig", true),
        ("|", "", true),
    ] {
        let in_a_sub = [";\n  g();\n}\n", "\n}\n", "\n}\nsub g { }\n", ""].map(|below| format!("sub f {{\n  use feature {list}{below}"));
        for source in below.iter().map(|below| format!("use feature {list}{below}")).chain(in_a_sub) {
            let Some((CursorPosition::Import { module, unquoted: bare, .. }, replaced)) = at_bar(&source) else {
                panic!("no import list in {source:?}: {:?}", at_bar(&source));
            };
            assert_eq!((module.as_str(), replaced.as_str(), bare), ("feature", typed, unquoted), "{source:?}");
        }
    }
}

/// A word knows the first one of its list, where that is an earlier one. A
/// flag is a word with its dash, however much of it is typed.
#[test]
fn a_word_knows_what_its_list_starts_with() {
    for (list, first, prefix) in [
        ("|", None, ""),
        ("'Sh|op'", None, "Sh"),
        ("-|", None, "-"),
        ("-nor|", None, "-nor"),
        ("-nor|, 'Shop'", None, "-nor"),
        ("-norequire, 'Sh|'", Some("-norequire"), "Sh"),
        ("-norequire,\n  'Sh|'", Some("-norequire"), "Sh"),
        ("-norequire => qw(A\n  Sh|)", Some("-norequire"), "Sh"),
        ("(-norequire, 'Sh|')", Some("-norequire"), "Sh"),
        ("qw(-norequire Sh|)", Some("-norequire"), "Sh"),
        ("Store, -nor|", Some("Store"), "-nor"),
        ("'Store', -|", Some("Store"), "-"),
    ] {
        for below in ["", ";", ";\nmy $x = 1;", "\nmy $x = 1;"] {
            let source = format!("use parent {list}{below}");
            let Some((CursorPosition::Import { first: got, prefix: typed, .. }, _)) = at_bar(&source) else {
                panic!("no import list in {source:?}: {:?}", at_bar(&source));
            };
            assert_eq!((got.as_deref(), typed.as_str()), (first, prefix), "{source:?}");
        }
    }
}

/// A quoted word is an argument of the call around it, counted over the values
/// the call passes, whatever is still open. One in a reference the call is
/// handed, or outside quotes, is not.
#[test]
fn a_quoted_word_is_an_argument_of_its_call() {
    let argument = |source: &str| match at_bar(source) {
        Some((CursorPosition::Argument { called, place, prefix, .. }, typed)) => {
            let name = match called {
                Called::Sub(name) => name,
                Called::Method { name, receiver } => format!("{}->{name}", &source[..receiver.span.end.column][receiver.span.start.column..]),
            };
            Some((name, place.from_start, place.from_end, prefix, typed))
        }
        _ => None,
    };
    for (source, name, from_start, from_end, prefix, typed) in [
        ("with 'Fo|o';", "with", Some(0), Some(0), "Fo", "Foo"),
        ("with 'A', 'Fo|';", "with", Some(1), Some(0), "Fo", "Fo"),
        ("with 'A', 'Fo|", "with", Some(1), Some(0), "Fo", "Fo"),
        ("with(qw(A Fo|o B));", "with", Some(1), Some(1), "Fo", "Foo"),
        ("with qw(A |);", "with", Some(1), Some(0), "", ""),
        ("Shop::load(1, qw(A Fo|), 2);", "Shop::load", Some(2), Some(1), "Fo", "Fo"),
        ("load(@a, 'Fo|');", "load", None, Some(0), "Fo", "Fo"),
        ("$x->isa('Fo|');", "$x->isa", Some(0), Some(0), "Fo", "Fo"),
        ("outer('A', $x->isa('Fo|'));", "$x->isa", Some(0), Some(0), "Fo", "Fo"),
    ] {
        let want = (name.to_string(), from_start, from_end, prefix.to_string(), typed.to_string());
        assert_eq!(argument(source), Some(want), "{source:?}");
    }
    for source in ["with ['Fo|'];", "with({ a => 'Fo|' });", "with Fo|;", "with 'A' . 'Fo|';", "my $x = 'Fo|';"] {
        assert_eq!(argument(source), None, "{source:?}");
    }
}

/// Code a half-typed `use` swallows is none of its list.
#[test]
fn code_below_a_half_typed_use_is_no_import_list() {
    for source in ["use Shop::\nmy $x = Fo|;", "use Shop::\nmy $x = 'Fo|';", "use Shop::\nprint 'Fo|';", "use strict;|", "use feature 'say' |;"] {
        let position = at_bar(source);
        assert!(!matches!(position, Some((CursorPosition::Import { .. }, _))), "{source:?}: {position:?}");
    }
}

/// One colon of a `::` typed is still the module's name, and one anywhere
/// else is not.
#[test]
fn a_module_name_goes_on_at_its_first_colon() {
    for (source, name) in [
        ("use TAP::Parser:|", "TAP::Parser:"),
        ("use TAP::Parser:|;", "TAP::Parser:"),
        ("use TAP:|\nmy $x = 1;", "TAP:"),
        ("use TAP:|\nuse strict;", "TAP:"),
        ("use TAP:|:Parser;", "TAP:"),
        ("sub f {\n  use TAP:|\n}\n", "TAP:"),
        ("sub f {\n  use TAP:|", "TAP:"),
        ("method f {\n  use TAP:|", "TAP:"),
        ("f(sub {\n  use TAP:|", "TAP:"),
        ("my $f = sub {\n  g();\n  require TAP::Parser:|", "TAP::Parser:"),
        ("no TAP::Parser:|;", "TAP::Parser:"),
        ("require TAP::Parser:|;", "TAP::Parser:"),
        ("require TAP:|\nfoo();", "TAP:"),
        ("use TAP:|\nif (1) { }", "TAP:"),
        ("require TAP:|\nif (1) { }", "TAP:"),
        ("if (eval { require TAP:| }) { }", "TAP:"),
        ("f(require TAP:|);", "TAP:"),
    ] {
        let want = CursorPosition::Module { prefix: name.to_string() };
        assert_eq!(at_bar(source).map(|(position, _)| position), Some(want), "{source:?}");
    }
    for source in ["sub f { $y ? TAP:|", "sub f :|", "my $x = $y ? TAP:|", "my $x = $y ? TAP:|;", "TAP:|", "TAP:|\nfoo();"] {
        assert_eq!(at_bar(source), None, "{source:?}");
    }
}

/// A jump is one by its node: not in a comment or a string, and with its
/// label on another line too.
#[test]
fn a_jump_is_read_from_the_tree() {
    let labels = |body: &str| at_bar(&format!("OUT: for (1) {{\n{body}\n}}\n")).map(|(_, labels)| labels);
    for body in ["next |;", "next\n  OU|;", "next |\nfoo();", "last OU| if $x;", "redo |"] {
        assert_eq!(labels(body).as_deref(), Some("OUT"), "{body:?}");
    }
    for body in ["# and next OU|", "my $s = \"next OU|\";", "my $s = 'next |';", "$h->next |;", "my %h = (next => |);", "=pod\n\nnext |\n\n=cut"] {
        assert_eq!(labels(body), None, "{body:?}");
    }
}

/// Versions, caret names and POD commands, finished or not.
#[test]
fn versions_carets_and_pod_commands_are_read_from_the_tree() {
    for (source, typed) in [
        ("use v5|", "v5"),
        ("use v5.|\nmy $x;", "v5."),
        ("use v5.3|6;", "v5.36"),
        ("require v5.|1;", "v5.1"),
        ("print $^|;", "$^"),
        ("print $^W|;", "$^W"),
        ("print ${^|", "${^"),
        ("print ${^MA|\nmy $y;", "${^MA"),
        ("print \"${^PRE|\";", "${^PRE"),
        ("print \"${^PRE|}\";", "${^PRE}"),
        ("=|", "="),
        ("my $x;\n\n=|\n", "="),
        ("=head1 A\n\n=it|\n\ntext", "=it"),
        ("=he|ad1 A\n", "=head1"),
        // Bytes and characters part ways before the cursor.
        ("my $x = 'é'; print $^|;", "$^"),
    ] {
        assert_eq!(at_bar(source).map(|(_, typed)| typed).as_deref(), Some(typed), "{source:?}");
    }
    for source in ["my $x =|", "my $y = $x ^|", "my $y = $x %^|", "=head1 |", "=head1 A\n\n a =|\n", "use v5.36; |", "# $^|", "my $s = '$^|';"] {
        assert_eq!(at_bar(source), None, "{source:?}");
    }
}

/// Known gap: the POD grammar reads a `=begin` region nothing closes yet as
/// an error with no command in it, so its `=end` is not found.
#[test]
fn the_end_of_an_open_pod_region_is_not_found() {
    assert_eq!(at_bar("=begin html\n\n=en|\n"), None);
}
