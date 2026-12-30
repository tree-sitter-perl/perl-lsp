//! `perl-lsp: ignore(...)` comments: what they hide, and what is said about
//! one that hides nothing. What a comment covers is
//! `build::ignore_comments`'s to test.

use super::*;

/// Every diagnostic as `row [check] message`.
fn shown(source: &str, options: DiagnosticOptions) -> Vec<String> {
    let index = ModuleIndex::new_for_test();
    collect_diagnostics(&parse_analysis(source), &index, options)
        .into_iter()
        .map(|d| {
            let Some(NumberOrString::String(check)) = d.code else { panic!("no check on {d:?}") };
            format!("{} [{check}] {}", d.range.start.line, d.message)
        })
        .collect()
}

fn by_default(source: &str) -> Vec<String> {
    shown(source, DiagnosticOptions::default())
}

const UNKNOWN_METHOD: &str = "package Plan;\nsub new { bless {}, shift }\nsub go {\n    my $p = Plan->new;\n";

#[test]
fn an_ignore_hides_the_finding_it_names() {
    assert_eq!(by_default(&format!("{UNKNOWN_METHOD}    $p->gone;\n}}\n")), ["4 [unresolved-method] 'gone' is not defined in Plan"]);
    assert_eq!(by_default(&format!("{UNKNOWN_METHOD}    $p->gone; # perl-lsp: ignore(unresolved-method) made at run time\n}}\n")), [""; 0]);
    assert_eq!(by_default(&format!("{UNKNOWN_METHOD}    # perl-lsp: ignore(unresolved-method)\n    $p->gone;\n}}\n")), [""; 0]);
}

#[test]
fn an_ignore_leaves_the_next_statement_and_other_checks_alone() {
    let src = format!("{UNKNOWN_METHOD}    # perl-lsp: ignore(unresolved-method)\n    $p->gone(nowhere());\n    $p->gone;\n}}\n");
    assert_eq!(
        by_default(&src),
        ["5 [unresolved-function] 'nowhere' is not defined in this file", "6 [unresolved-method] 'gone' is not defined in Plan"]
    );
}

#[test]
fn ignore_file_hides_a_check_everywhere() {
    assert_eq!(by_default("# perl-lsp: ignore-file(unresolved-function) built at run time\nnowhere();\nsub f {\n    nothing();\n}\n"), [""; 0]);
}

#[test]
fn ignore_file_below_the_first_statement_says_where_it_goes() {
    assert_eq!(
        by_default("my $x = 1;\n# perl-lsp: ignore-file(unresolved-function)\nnowhere();\n"),
        [
            "2 [unresolved-function] 'nowhere' is not defined in this file",
            "1 [bad-ignore] `ignore-file` hides nothing here; it goes above the first statement",
        ]
    );
}

#[test]
fn a_misspelled_check_is_named_with_the_one_meant() {
    assert_eq!(
        by_default("nowhere(); # perl-lsp: ignore(unresolvd-function)\n"),
        [
            "0 [unresolved-function] 'nowhere' is not defined in this file",
            "0 [bad-ignore] no check is called `unresolvd-function`; did you mean `unresolved-function`?",
        ]
    );
    assert_eq!(by_default("1; # perl-lsp: ignore(PL001)\n"), ["0 [bad-ignore] no check is called `PL001`"]);
}

#[test]
fn an_ignore_that_names_no_check_asks_for_one() {
    assert_eq!(
        by_default("nowhere(); # perl-lsp: ignore\n"),
        [
            "0 [unresolved-function] 'nowhere' is not defined in this file",
            "0 [bad-ignore] say which check to ignore: `perl-lsp: ignore(check-name)`",
        ]
    );
}

#[test]
fn a_leftover_ignore_is_a_hint_on_its_name() {
    let index = ModuleIndex::new_for_test();
    let src = "sub here { 1 }\nhere(); # perl-lsp: ignore(unresolved-function)\n";
    let found = collect_diagnostics(&parse_analysis(src), &index, DiagnosticOptions::default());
    let [d] = &found[..] else { panic!("{found:?}") };
    assert_eq!(d.message, "nothing to ignore here: this statement has no `unresolved-function`");
    assert_eq!(d.severity, Some(DiagnosticSeverity::HINT));
    assert_eq!(d.range, Range::new(Position::new(1, 27), Position::new(1, 46)));
}

/// `optional-deref` is off and would find `$x`: the ignore is there for the
/// run that turns it on.
#[test]
fn an_ignore_of_a_check_that_is_off_is_no_leftover() {
    let src = "package A;\nsub new { bless {}, shift }\nsub go { 1 }\nsub maybe { return $_[0] ? A->new : undef }\nmy $x = maybe(1);\n$x->go; # perl-lsp: ignore(optional-deref)\n";
    let on = DiagnosticOptions { optional_deref: true, ..Default::default() };
    assert_eq!(by_default(src), [""; 0]);
    assert_eq!(shown(src, on), [""; 0]);
    assert_eq!(
        shown(&src.replace("ignore(optional-deref)", ""), on),
        ["5 [optional-deref] '$x' may be undef here; a method call on it could die — guard with `defined`"]
    );
}

/// The finding may be missing only because the module is.
#[test]
fn an_ignore_beside_a_module_that_was_not_found_is_no_leftover() {
    assert_eq!(by_default("use Not::Installed;\nsub here { 1 }\nhere(); # perl-lsp: ignore(unresolved-function)\n"), [""; 0]);
}

#[test]
fn an_ignore_may_be_about_ignores() {
    let src = "# perl-lsp: ignore-file(unused-ignore) shared with an older perl-lsp\nsub here { 1 }\nhere(); # perl-lsp: ignore(unresolved-function)\n";
    assert_eq!(by_default(src), [""; 0]);
}

/// A plugin's check is known by the plugin listing it, not by what it found.
#[test]
fn a_plugins_check_is_known_where_it_found_nothing() {
    assert_eq!(
        by_default("1; # perl-lsp: ignore(ddp-debug-left)\n"),
        ["0 [unused-ignore] nothing to ignore here: this statement has no `ddp-debug-left`"]
    );
    assert_eq!(
        by_default("1; # perl-lsp: ignore(ddp-debug-lfet)\n"),
        ["0 [bad-ignore] no check is called `ddp-debug-lfet`; did you mean `ddp-debug-left`?"]
    );
}

/// A plugin may report under a core check's name: both show, and one ignore
/// covers both.
#[test]
fn an_ignore_covers_a_plugins_check_of_the_same_name() {
    let shown = |source: &str| -> Vec<String> {
        let mut analysis = parse_analysis(source);
        let at = Point::new(0, 0);
        analysis.plugin.diagnostics.push(crate::model::file_analysis::PluginDiagnostic {
            message: "not one of ours".into(),
            span: Span { start: at, end: at },
            severity: crate::model::file_analysis::LintSeverity::Warning,
            code: "unresolved-function".into(),
            plugin_id: "house".into(),
        });
        let found = collect_diagnostics(&analysis, &ModuleIndex::new_for_test(), DiagnosticOptions::default());
        found.into_iter().map(|d| format!("{} {}", d.source.unwrap(), d.message)).collect()
    };
    assert_eq!(
        shown("nowhere();\n"),
        ["perl-lsp/house not one of ours", "perl-lsp 'nowhere' is not defined in this file"]
    );
    assert_eq!(shown("nowhere(); # perl-lsp: ignore(unresolved-function)\n"), [""; 0]);
}
