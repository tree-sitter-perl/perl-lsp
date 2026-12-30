use super::*;

fn build(src: &str) -> (tree_sitter::Tree, FileAnalysis) {
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    let tree = parser.parse(src, None).unwrap();
    let analysis = crate::build::builder::build(&tree, src.as_bytes());
    (tree, analysis)
}

/// The `expected_type()` lock: `ArgPosition` resolves the param type at a
/// call arg through the same witness-bag path sig-help's own param-type
/// rendering uses (`docs/adr/cursor-slots.md`'s stub — consumed by
/// nothing, this test is the guard against silent drift).
#[test]
fn expected_type_resolves_local_param_type_at_call_arg() {
    let src = r#"package Foo;
sub bar {
    my ($self, $x) = @_;
    $x = 5;
    return $x;
}

Foo->bar(1);
"#;
    let (_tree, analysis) = build(src);
    let callee = CalleeCtx {
        name: "bar".to_string(),
        is_method: true,
        receiver: Some(crate::model::file_analysis::WrittenReceiver::name("Foo", Point::new(7, 0))),
        active_param: 0,
        at_key_position: false,
        used_keys: Default::default(),
        lead: None,
        first_arg_string: None,
        name_start: None,
        site: Default::default(),
    };
    let slot = Slot::ArgPosition { callee: Some(callee), index: 0, expected: None };
    let point = Point::new(0, 0);
    let ty = slot.expected_type(&analysis, point, None);
    assert_eq!(ty, Some(InferredType::Numeric), "param $x's last assignment types it Numeric: {:?}", ty);
}

/// Every other slot answers `None` — the stub has no other consumer yet.
#[test]
fn expected_type_is_none_off_arg_position() {
    let src = "package Foo;\nsub bar { 1 }\n";
    let (_tree, analysis) = build(src);
    let slot = Slot::Identifier { prefix: "fo".to_string() };
    assert_eq!(slot.expected_type(&analysis, Point::new(0, 0), None), None);

    let slot = Slot::ArgPosition { callee: None, index: 0, expected: None };
    assert_eq!(slot.expected_type(&analysis, Point::new(0, 0), None), None);
}

/// A detector that resolved the type eagerly (the pack domain-comparison
/// slot) carries it on `expected`; `expected_type` returns it verbatim
/// without touching a callee — the seam's second producer.
#[test]
fn expected_type_returns_carried_domain() {
    let src = "package Foo;\nsub bar { 1 }\n";
    let (_tree, analysis) = build(src);
    let dom = InferredType::ClassName("opcode".into());
    let slot = Slot::ArgPosition { callee: None, index: 0, expected: Some(dom.clone()) };
    assert_eq!(slot.expected_type(&analysis, Point::new(0, 0), None), Some(dom));
}

/// `detect_slot` on Perl reproduces the exact `CursorContext` verdicts:
/// method position after `->`.
#[test]
fn detect_slot_perl_method_position() {
    let src = "package Foo;\nsub greet { 1 }\npackage main;\nmy $f = bless {}, 'Foo';\n$f->\n";
    let (tree, analysis) = build(src);
    let point = Point::new(4, 4); // right after `$f->`
    let slot = detect_slot(&analysis, &tree, src, point, "perl", None, None, None).slot;
    match slot {
        Slot::Member { receiver, op, .. } => {
            assert_eq!(op, MemberOp::Arrow);
            assert_eq!(receiver.written.as_ref().and_then(|r| r.invocant.as_name()).map(|n| &**n), Some("$f"));
        }
        other => panic!("expected Member slot, got {:?}", other),
    }
}

/// H7-10(b): a cursor INSIDE a string argument to a method call
/// (`$schema->resultset('Arti|st')`) is not a member-access slot — the
/// method token is fully typed and the cursor sits past it, in the arg
/// list. Pre-fix the loose "cursor after invocant" check reported a bogus
/// `$schema->` Member slot, dumping method candidates into the string.
#[test]
fn detect_slot_string_arg_of_method_call_is_not_member() {
    let src = "package main;\nmy $x = $schema->resultset('Artist');\n";
    let (tree, analysis) = build(src);
    let line = src.lines().nth(1).unwrap();
    let col = line.find("Artist").unwrap() + 2; // inside 'Artist'
    let point = Point::new(1, col);
    let slot = detect_slot(&analysis, &tree, src, point, "perl", None, None, None).slot;
    assert!(
        !matches!(slot, Slot::Member { .. }),
        "cursor inside a string call-arg must not be a Member slot, got {:?}",
        slot
    );
}

/// A bare word typed at statement start (`flo|`) is an `Identifier` slot
/// that carries what was typed: the over-cap cut narrows by it, so a long
/// import list (`use POSIX;`, ~590 names) still reaches `floor` instead of
/// shipping the first 200 labels by sort order.
#[test]
fn detect_slot_perl_bare_word_keeps_typed_prefix() {
    let src = "use POSIX;\nflo";
    let (tree, analysis) = build(src);
    let point = Point::new(1, 3);
    let detected = detect_slot(&analysis, &tree, src, point, "perl", None, None, None);
    match detected.slot {
        Slot::Identifier { prefix } => assert_eq!(prefix, "flo"),
        other => panic!("expected Identifier slot, got {:?}", other),
    }
}

/// A word typed after a sigil is a variable slot carrying the sigil and
/// the name typed so far (`$va|`), as a lone sigil is with an empty name:
/// the variable arm answers both, and `values` (which the bare word `va`
/// would keep) is not a candidate. A bare word stays an identifier.
#[test]
fn detect_slot_perl_word_after_a_sigil_is_a_variable_slot() {
    for (src, col, sigil, want) in [
        ("my $value;\n$va", 3, '$', "va"),
        ("my @values;\n@va", 3, '@', "va"),
        ("my %vals;\n%va", 3, '%', "va"),
        ("my $value;\n$", 1, '$', ""),
    ] {
        let (tree, analysis) = build(src);
        let detected = detect_slot(&analysis, &tree, src, Point::new(1, col), "perl", None, None, None);
        match detected.slot {
            Slot::Variable { sigil: s, prefix, .. } => assert_eq!((s, prefix.as_str()), (sigil, want), "{src:?}"),
            other => panic!("expected a Variable slot for {src:?}, got {:?}", other),
        }
        assert_eq!(detected.arm, DetectorArm::Variable);
    }
    let (tree, analysis) = build("vals");
    let detected = detect_slot(&analysis, &tree, "vals", Point::new(0, 2), "perl", None, None, None);
    assert!(matches!(detected.slot, Slot::Identifier { ref prefix } if prefix == "va"), "{:?}", detected.slot);
}

/// `use |` (typing the module name) is a `ModulePath` slot on the
/// `UseModule` detector arm — the arm, not a local bool, distinguishes it
/// from the qualified-path drill (`docs/forks-resolved.md`).
#[test]
fn detect_slot_perl_use_module_name_is_module_path() {
    use crate::lsp::cursor_slot::DetectorArm;
    let src = "use Sc\n";
    let (tree, analysis) = build(src);
    let point = Point::new(0, 6);
    let detected = detect_slot(&analysis, &tree, src, point, "perl", None, None, None);
    assert_eq!(detected.arm, DetectorArm::UseModule);
    match detected.slot {
        Slot::ModulePath { prefix, .. } => assert_eq!(prefix, "Sc"),
        other => panic!("expected ModulePath slot, got {:?}", other),
    }
}

/// A pack-language `::`-qualified cursor (`fmtx::f|`) is a `ModulePath`
/// slot naming the qualifier as owner — the completion consumer gathers
/// that owner's members instead of the global pool. Detection is
/// `resolve::qualifier_at_point`, the same anchor goto-def resolves
/// through.
#[cfg(feature = "cpp")]
#[test]
fn detect_slot_cpp_qualified_path_is_module_path() {
    let src = "namespace fmtx { void format_to(int); }\nvoid caller() {\n    fmtx::f\n}\n";
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&tree_sitter_cpp::LANGUAGE.into()).unwrap();
    let tree = parser.parse(src, None).unwrap();
    let reg = crate::build::language_driver::LanguageRegistry::compiled();
    let analysis = reg.for_id("cpp").unwrap().analyze_with_path(src, None);

    use crate::lsp::cursor_slot::DetectorArm;
    // Mid-token: `fmtx::f|`.
    let detected = detect_slot(&analysis, &tree, src, Point::new(2, 11), "cpp", None, None, None);
    assert_eq!(detected.arm, DetectorArm::QualifiedPath);
    match detected.slot {
        Slot::ModulePath { prefix, .. } => assert_eq!(prefix, "fmtx"),
        other => panic!("expected ModulePath slot, got {:?}", other),
    }

    // Bare qualifier: `fmtx::|` (nothing typed after the colons yet).
    let src2 = "namespace fmtx { void format_to(int); }\nvoid caller() {\n    fmtx::\n}\n";
    let tree2 = parser.parse(src2, None).unwrap();
    let analysis2 = reg.for_id("cpp").unwrap().analyze_with_path(src2, None);
    let detected = detect_slot(&analysis2, &tree2, src2, Point::new(2, 10), "cpp", None, None, None);
    assert_eq!(detected.arm, DetectorArm::QualifiedPath);
    match detected.slot {
        Slot::ModulePath { prefix, .. } => assert_eq!(prefix, "fmtx"),
        other => panic!("expected ModulePath slot, got {:?}", other),
    }
}

/// The slot at `|` in a pack document, detected as the editor asks.
#[cfg(any(feature = "php", feature = "python"))]
fn pack_slot(lang: &str, src: &str) -> crate::lsp::cursor_slot::DetectedSlot {
    let at = src.find('|').expect("a cursor");
    let src = format!("{}{}", &src[..at], &src[at + 1..]);
    let row = src[..at].matches('\n').count();
    let point = Point::new(row, at - src[..at].rfind('\n').map_or(0, |n| n + 1));
    let driver = crate::build::language_driver::LanguageRegistry::compiled().for_id(lang).unwrap();
    let tree = driver.make_parser().parse(&src, None).unwrap();
    let analysis = driver.analyze_with_path(&src, None);
    detect_slot(&analysis, &tree, &src, point, lang, None, None, None)
}

#[cfg(any(feature = "php", feature = "python"))]
fn module_prefix(lang: &str, src: &str) -> Option<String> {
    let detected = pack_slot(lang, src);
    match (detected.arm, detected.slot) {
        (crate::lsp::cursor_slot::DetectorArm::UseModule, Slot::ModulePath { prefix, .. }) => Some(prefix),
        _ => None,
    }
}

/// A pack identity spelled whole is the module-path slot, read from the
/// pack's own captures: an import, or a class reference written absolute.
/// A relative reference resolves against the file first, so it stays a
/// bare identifier.
#[cfg(feature = "php")]
#[test]
fn a_php_identity_spelled_whole_is_a_module_path() {
    assert_eq!(
        module_prefix("php", "<?php\nuse Vendor\\Pa|\nuse Other\\Thing;\n"),
        Some("Vendor\\Pa".into()),
        "an unterminated use the next statement closes"
    );
    assert_eq!(module_prefix("php", "<?php\nuse Vendor\\Pa|;\n"), Some("Vendor\\Pa".into()));
    assert_eq!(
        module_prefix("php", "<?php\nuse Vendor\\Pa|"),
        Some("Vendor\\Pa".into()),
        "a use the buffer ends in before its `;`"
    );
    assert_eq!(
        module_prefix("php", "<?php\nnamespace App;\nuse Vendor\\Pa|\n\nclass X {}\n"),
        Some("Vendor\\Pa".into()),
        "an unterminated use the next declaration runs into"
    );
    assert_eq!(
        module_prefix("php", "<?php\nnamespace App;\n$x = new \\Vend|;\n"),
        Some("Vend".into()),
        "an absolute reference drops its leading separator"
    );
    assert_eq!(module_prefix("php", "<?php\nnamespace App;\n$x = new Vend|;\n"), None, "a relative one is the file's");
}

/// Python's imports name modules; a relative import names the file's own
/// package, and an imported member is no module of its own.
#[cfg(feature = "python")]
#[test]
fn a_python_import_path_is_a_module_path() {
    assert_eq!(module_prefix("python", "import os.pa|\n"), Some("os.pa".into()));
    assert_eq!(module_prefix("python", "from a.b| import C\n"), Some("a.b".into()));
    assert_eq!(module_prefix("python", "from a.b import C|\n"), None, "the member of a named module");
    assert_eq!(module_prefix("python", "from .m| import x\n"), None, "a relative import is the package's");
}

/// `${|` opens a braced variable name (`${name}`), so it is the bare-sigil
/// trigger, with or without the closing brace and inside a string; a hash
/// subscript (`$h{|`) is not.
#[test]
fn detect_slot_perl_braced_sigil_is_the_sigil_trigger() {
    for (src, col, sigil) in [
        ("my $x;\n${", 2, '$'),
        ("my $x;\n${};", 2, '$'),
        ("my $x;\n@{};", 2, '@'),
        ("my $x;\nprint \"${}\";", 9, '$'),
    ] {
        let (tree, analysis) = build(src);
        let detected = detect_slot(&analysis, &tree, src, Point::new(1, col), "perl", None, None, None);
        match detected.slot {
            Slot::Variable { sigil: s, prefix, .. } => assert_eq!((s, prefix.as_str()), (sigil, ""), "{src:?}"),
            other => panic!("expected a Variable slot for {src:?}, got {:?}", other),
        }
    }
    let src = "my %h;\n$h{";
    let (tree, analysis) = build(src);
    let detected = detect_slot(&analysis, &tree, src, Point::new(1, 3), "perl", None, None, None);
    assert!(!matches!(detected.slot, Slot::Variable { .. }), "a hash subscript: {:?}", detected.slot);
}

/// The cursor tier names the core POD section that documents Perl's own
/// syntax under the cursor, from `queries/perl/syntax-docs.scm`: a keyword
/// by the construct it opens (a compound statement or a modifier), a
/// special literal, the I/O operator, `isa`, the class keywords, the phase
/// blocks and the subs Perl calls itself.
#[test]
fn syntax_doc_at_names_the_section_of_the_construct_under_the_cursor() {
    const COMPOUND: (&str, &str) = ("perlsyn", "Compound Statements");
    const MODIFIER: (&str, &str) = ("perlsyn", "Statement Modifiers");
    const LITERAL: (&str, &str) = ("perldata", "Special Literals");
    let cases: &[(&str, (usize, usize), Option<(&str, &str)>)] = &[
        ("if ($a) { } elsif ($b) { } else { }\n", (0, 1), Some(COMPOUND)),
        ("if ($a) { } elsif ($b) { } else { }\n", (0, 13), Some(COMPOUND)),
        ("if ($a) { } elsif ($b) { } else { }\n", (0, 28), Some(COMPOUND)),
        ("unless ($a) { }\n", (0, 2), Some(COMPOUND)),
        ("until ($a) { }\n", (0, 2), Some(COMPOUND)),
        ("while (1) { }\n", (0, 0), Some(COMPOUND)),
        ("foreach my $v (@a) { }\n", (0, 2), Some(COMPOUND)),
        ("for ($i = 0; $i < 1; $i++) { }\n", (0, 1), Some(COMPOUND)),
        ("say 1 if $a;\n", (0, 7), Some(MODIFIER)),
        ("say 1 unless $a;\n", (0, 7), Some(MODIFIER)),
        ("say 1 while $a;\n", (0, 8), Some(MODIFIER)),
        ("say 1 foreach @a;\n", (0, 8), Some(MODIFIER)),
        ("say __FILE__;\n", (0, 5), Some(LITERAL)),
        ("say __PACKAGE__;\n", (0, 5), Some(LITERAL)),
        ("say 1;\n__DATA__\nx\n", (1, 3), Some(LITERAL)),
        ("say 1;\n__END__\nx\n", (1, 3), Some(LITERAL)),
        ("@l = <>;\n", (0, 6), Some(("perlop", "I/O Operators"))),
        ("$l = <STDIN>;\n", (0, 7), Some(("perlop", "I/O Operators"))),
        ("$a isa Foo;\n", (0, 4), Some(("perlop", "Class Instance Operator"))),
        ("class Foo { field $x; ADJUST { } method m { } }\n", (0, 1), Some(("perlclass", "class"))),
        ("class Foo { field $x; ADJUST { } method m { } }\n", (0, 13), Some(("perlclass", "field"))),
        ("class Foo { field $x; ADJUST { } method m { } }\n", (0, 23), Some(("perlclass", "Adjustment"))),
        ("class Foo { field $x; ADJUST { } method m { } }\n", (0, 34), Some(("perlclass", "method"))),
        ("BEGIN { }\n", (0, 2), Some(("perlmod", "BEGIN, UNITCHECK, CHECK, INIT and END"))),
        ("END { }\n", (0, 1), Some(("perlmod", "BEGIN, UNITCHECK, CHECK, INIT and END"))),
        ("sub DESTROY { }\n", (0, 6), Some(("perlobj", "Destructors"))),
        ("AUTOLOAD {\n}\n", (0, 2), Some(("perlsub", "Autoloading"))),
        // Not Perl's syntax, or not a keyword of it.
        ("if ($a) { }\n", (0, 3), None),
        ("if ($a) { }\n", (0, 5), None),
        ("my $x;\n", (0, 1), None),
        ("sub foo { }\n", (0, 5), None),
        ("say time;\n", (0, 5), None),
        ("use Future::AsyncAwait;\nasync method x { }\n", (1, 2), None),
    ];
    for (src, (row, col), want) in cases {
        let (tree, _) = build(src);
        let got = syntax_doc_at(&tree, src, Point::new(*row, *col), "perl").map(|d| (d.page, d.heading));
        assert_eq!(got, *want, "{src:?} at {row}:{col}");
    }
}

/// A language that debounces its rebuild has the new text before the
/// analysis of it. The receiver typed in the last edit is not in that
/// analysis, and types all the same; an answer for one text is not given
/// for another, and the rebuild of an older text does not count as caught up.
/// A test per language: loading a language's query document is most of the
/// time here, and a process loads one.
#[cfg(feature = "php")]
#[test]
fn a_php_receiver_typed_since_the_last_rebuild_has_its_type() {
    receivers_typed_since_the_last_rebuild("php", &[
        ("<?php\nclass A { function m() {\n|\n$this->m();\n} }\n", "$this->", Some("A")),
        ("<?php\nclass A {}\nclass B {}\nfunction f(A $a, B $b) {\n|\n}\n", "$b->", Some("B")),
        ("<?php\nclass A {}\nfunction f($a) {\n|\n}\n", "$nope->", None),
    ]);
}

#[cfg(feature = "cpp")]
#[test]
fn a_cpp_receiver_typed_since_the_last_rebuild_has_its_type() {
    receivers_typed_since_the_last_rebuild("cpp", &[
        ("struct A { int x; };\nvoid f(A *a) {\n|\n}\n", "a->", Some("A")),
    ]);
}

#[cfg(feature = "python")]
#[test]
fn a_python_receiver_typed_since_the_last_rebuild_has_its_type() {
    receivers_typed_since_the_last_rebuild("python", &[
        ("class A:\n    def m(self):\n        |\n        pass\n", "self.", Some("A")),
    ]);
}

/// Each case: the file, the line typed at `|`, the receiver's class.
#[cfg(any(feature = "cpp", feature = "php", feature = "python"))]
fn receivers_typed_since_the_last_rebuild(lang: &str, cases: &[(&str, &str, Option<&str>)]) {
    let driver = crate::build::language_driver::LanguageRegistry::compiled().for_id(lang).unwrap();
    for &(file, typed, want) in cases {
        let mut doc = crate::index::document::Document::new_routed(file.replace('|', ""), driver, None).unwrap();
        let class_at_cursor = |doc: &crate::index::document::Document, typed: &str| {
            let before = file.split('|').next().unwrap().to_string() + typed;
            let at = Point::new(before.matches('\n').count(), before.len() - before.rfind('\n').unwrap() - 1);
            match detect_slot(&doc.analysis, &doc.tree, &doc.text, at, lang, None, None, Some(&doc.cursor)).slot {
                Slot::Member { receiver, .. } => receiver.receiver_type.and_then(|t| t.class_name().map(str::to_string)),
                other => panic!("{lang} {typed}: {other:?}"),
            }
        };
        let text = file.replace('|', typed);
        doc.update_text_only(text.clone());
        // Twice: the second is the held answer.
        for _ in 0..2 {
            assert_eq!(class_at_cursor(&doc, typed).as_deref(), want, "{lang} {typed}");
        }
        doc.apply_rebuilt(&file.replace('|', ""), driver.analyze(&file.replace('|', "")));
        assert_eq!(class_at_cursor(&doc, typed).as_deref(), want, "{lang} {typed}, an older text rebuilt");
        doc.apply_rebuilt(&text, driver.analyze(&text));
        assert!(!doc.cursor.analysis_behind);
        assert_eq!(class_at_cursor(&doc, typed).as_deref(), want, "{lang} {typed}, rebuilt");
    }
}

/// Typing a member costs one analysis of the finished text, not one per
/// keystroke, also where the receiver has no type.
#[cfg(feature = "php")]
#[test]
fn a_member_being_typed_analyzes_the_finished_text_once() {
    let driver = crate::build::language_driver::LanguageRegistry::compiled().for_id("php").unwrap();
    for receiver in ["$this", "$nope"] {
        let file = |typed: &str| format!("<?php\nclass A {{ function m() {{\n{typed}\n}} }}\n");
        let mut doc = crate::index::document::Document::new_routed(file(""), driver, None).unwrap();
        let analyzed = std::cell::Cell::new(0);
        for typed in ["->", "->g", "->ge", "->get"].map(|m| format!("{receiver}{m}")) {
            doc.update_text_only(file(&typed));
            let cursor = doc.text.find(&typed).unwrap() + typed.len();
            let pack = driver.lang_pack().unwrap();
            let sp = crate::build::cursor_sentinel::sentinel_parse(
                &mut driver.make_parser(), &pack, &doc.text, &doc.tree, cursor).unwrap();
            let completed = |patched: &str| {
                analyzed.set(analyzed.get() + 1);
                driver.analyze(patched)
            };
            let ctx = crate::build::cursor_sentinel::member_completion_ctx(
                &sp, &pack, &doc.analysis, None, &completed, Some(&doc.cursor)).unwrap();
            assert_eq!(ctx.receiver_type.is_some(), receiver == "$this", "{typed}");
        }
        assert_eq!(analyzed.get(), 1, "{receiver}");
    }
}
