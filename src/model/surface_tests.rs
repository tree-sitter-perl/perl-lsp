use super::*;

fn build(source: &str) -> crate::model::file_analysis::FileAnalysis {
    use tree_sitter::Parser;
    let mut parser = Parser::new();
    parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    let tree = parser.parse(source, None).unwrap();
    crate::build::builder::build(&tree, source.as_bytes())
}

fn surface(source: &str) -> Shown {
    Shown::of(&build(source))
}

fn record(idx: &FreshnessIndex, path: &std::path::Path, shown: Shown) -> SurfaceVerdict {
    idx.record(path, &shown.surface, shown.mark)
}

/// A return that depends on another file is no answer here, whichever file it
/// reads: the question it leaves open is part of its system, so switching the
/// callee changes the surface, and an edit that keeps the callee keeps it.
#[test]
fn a_switched_callee_in_another_file_changes_the_surface() {
    let a = "package Acme::P;\nour @EXPORT_OK = qw(pick);\n\
             sub pick {\n    my $x = Other::Alpha::make();\n    return $x;\n}\n1;\n";
    let same_callee = a.replace("return $x;", "my $y = $x;\n    return $y;");
    assert_ne!(surface(a), surface(&a.replace("Other::Alpha::make", "Other::Beta::make")), "a switched callee must change the surface");
    assert_eq!(surface(a), surface(&same_callee), "the same callee keeps the surface");
}

/// R1 regression net: edits with NO cross-file-visible effect yield an
/// EQUAL Surface — this equality is the freshness firewall. Every Surface
/// field addition needs an arm here (`answers`: the same callee after a body
/// edit, in `a_switched_callee_in_another_file_changes_the_surface`).
#[test]
fn body_edits_reformat_and_comments_keep_the_surface_equal() {
    let base = "package Acme::W;\nuse List::Util qw(sum);\nour @EXPORT_OK = qw(area);\nsub area {\n    my ($self, $w) = @_;\n    return $w * 2;\n}\nsub _private_helper { my $x = 1; return $x }\n1;\n";
    let s0 = surface(base);

    // Body-only edit: the same value by way of a name.
    let body_edit = base.replace("return $w * 2;", "my $tmp = $w * 2;\n    return $tmp;");
    assert_ne!(base, body_edit);
    assert_eq!(s0, surface(&body_edit), "body edit must not change the surface");

    // Reformat: whitespace + comment padding shifts every span.
    let reformatted = "package Acme::W;\n\n# a comment banner\nuse List::Util qw(sum);\n\nour @EXPORT_OK = qw(area);\n\nsub area {\n        my ($self, $w) = @_;\n        # doubled\n        return $w * 2;\n}\n\nsub _private_helper { my $x = 1; return $x }\n1;\n";
    assert_eq!(s0, surface(reformatted), "reformat must not change the surface");

    // Renaming a body-local variable.
    let local_rename = base.replace("$x", "$y");
    assert_eq!(s0, surface(&local_rename), "local rename must not change the surface");
}

/// The inverse net: every cross-file-visible edit class must FLIP equality.
#[test]
fn surface_changing_edits_are_unequal() {
    let base = "package Acme::W;\nour @EXPORT_OK = qw(area);\nsub area { my ($self, $w) = @_; return $w * 2; }\n1;\n";
    let s0 = surface(base);

    // Return-type change (number -> hashref) — the outline-blind case.
    let ret_edit = base.replace("return $w * 2;", "return { w => $w };");
    assert_ne!(s0, surface(&ret_edit), "return-type change must change the surface");

    // New public sub.
    let add_sub = base.replace("1;\n", "sub perimeter { my ($self) = @_; return 0 }\n1;\n");
    assert_ne!(s0, surface(&add_sub), "added method must change the surface");

    // Parent change.
    let add_parent = base.replace(
        "package Acme::W;\n",
        "package Acme::W;\nuse parent 'Acme::Base';\n",
    );
    assert_ne!(s0, surface(&add_parent), "@ISA change must change the surface");

    // What a call of the sub reads as.
    let add_prototype = base.replace("sub area {", "sub area :prototype(_) {");
    assert_ne!(s0, surface(&add_prototype), "prototype change must change the surface");

    // Export-list change.
    let add_export = base.replace("qw(area)", "qw(area area2)");
    assert_ne!(s0, surface(&add_export), "export change must change the surface");

    // New import (a freshness EDGE change even with no member change).
    let add_import = base.replace(
        "package Acme::W;\n",
        "package Acme::W;\nuse Scalar::Util qw(blessed);\n",
    );
    assert_ne!(s0, surface(&add_import), "import change must change the surface");

    // Which names a class imports, and whether they are cleaned away, decide
    // what a method call on it runs; where the lines sit does not.
    let named = "package K;\nuse Txt qw(size);\nuse namespace::clean;\nsub new { bless {}, shift }\n1;\n";
    let k = surface(named);
    assert_ne!(k, surface(&named.replace("size", "size trim")), "an imported name must change the surface");
    assert_ne!(k, surface(&named.replace("use namespace::clean;", "use namespace::clean -except => 'size';")), "what is cleaned must change the surface");
    assert_eq!(k, surface(&named.replace("use Txt", "\n\nuse Txt")), "a moved line must not");
    // Two lines may bring one name, and the later one holds it.
    let two = |first: &str, second: &str| surface(&format!("package K;\nuse {first};\nuse {second};\n1;\n"));
    assert_ne!(two("E1", "E2"), two("E2", "E1"), "the order of two `use` lines must change the surface");

    // How a call ends: a sub that dies turned into one that comes back.
    let dies = "package Acme::W;\nsub fatal { die 'x' }\n1;\n";
    let uses = "package A;\nuse strict;\nsub f { my ($h) = @_; return $h->{x} }\n1;\n";
    assert_ne!(surface(uses), surface(&uses.replace("$h->{x}", "$h->[0]")), "what a sub needs of an argument must change the surface");
    assert_eq!(surface(uses), surface(&uses.replace("use strict;", "use strict;\n\n# a comment\n")), "where it uses the argument must not");

    assert_ne!(surface(dies), surface(&dies.replace("die 'x'", "warn 'x'")), "an effect change must change the surface");
    // One that still dies, differently, keeps it.
    assert_eq!(surface(dies), surface(&dies.replace("die 'x'", "my $m = 'y'; die $m")), "same ends, same surface");
}

/// A key added to a plugin's config hash changes no member anywhere, and is
/// cross-file semantics all the same: the LOADED module's `register($self,
/// $conf)` gets `$conf` typed from this value, and its consumers'
/// unknown-hash-key diagnostics key off the resulting closed shape.
///
/// Without the `loader_shapes` arm the verdict reads Unchanged, no open
/// consumer re-enriches, and every one of them keeps diagnosing against the old
/// key set for the rest of the session — the invalidation half of the same bug
/// #155 fixed the read half of.
///
/// Base-verify by projecting an empty `loader_shapes`: the precondition fails.
#[test]
fn a_config_shape_edit_flips_the_verdict() {
    let base = "package My::App;\nuse Mojolicious::Lite;\n\
                plugin 'GenericCoApp', { alpha => 1, beta => 2 };\n1;\n";
    let s0 = surface(base);
    assert!(
        !s0.loader_shapes.is_empty(),
        "precondition: the load's config shape reaches the surface; got {:?}",
        s0.loader_shapes
    );
    let widened = base.replace("beta => 2", "beta => 2, gamma => 3");
    assert_ne!(
        s0,
        surface(&widened),
        "a key added to the config hash must change the surface — it changes \
         what the loaded module's $conf closes over"
    );
}

/// `%EXPORT_TAGS` grouping is cross-file semantics on its own: moving a
/// member between tags keeps the flat `exports_ok` set identical while
/// changing what a consumer's `use Foo qw(:tag)` binds — the verdict must
/// flip to Changed on a tags-only header edit.
#[test]
fn export_tag_regrouping_flips_the_verdict() {
    use std::path::PathBuf;
    let base = "package Acme::T;\nour %EXPORT_TAGS = (math => ['area', 'perim'], io => ['slurp']);\nsub area { return 1 }\nsub perim { return 2 }\nsub slurp { return 3 }\n1;\n";
    // Move `perim` from :math to :io.
    let moved = "package Acme::T;\nour %EXPORT_TAGS = (math => ['area'], io => ['slurp', 'perim']);\nsub area { return 1 }\nsub perim { return 2 }\nsub slurp { return 3 }\n1;\n";
    let s0 = surface(base);
    let s1 = surface(moved);
    assert!(
        !s0.export_tags.is_empty(),
        "tags must project: {:?}",
        s0.export_tags
    );
    assert_eq!(
        s0.exports_ok, s1.exports_ok,
        "the flat export set is identical — only the grouping moved"
    );
    assert_ne!(s0, s1, "tag regrouping must change the surface");

    let idx = FreshnessIndex::default();
    let lib = PathBuf::from("/w/Tags.pm");
    assert_eq!(record(&idx, &lib, s0), SurfaceVerdict::FirstSeen);
    assert_eq!(record(&idx, &lib, s1), SurfaceVerdict::Changed);

    // Tag RENAME with unchanged membership flips too — the selector is
    // what consumers spell.
    let renamed = base.replace("math =>", "geometry =>");
    assert_ne!(surface(base), surface(&renamed), "tag rename must change the surface");
}

/// DBIC `source_name` is cross-file semantics: consumers' `resultset('X')`
/// find the class by it, so the verdict must flip to Changed on the
/// header-only edit.
#[test]
fn dbic_source_name_edit_flips_the_verdict() {
    use std::path::PathBuf;
    let base = "package Acme::Schema::Result::Widget;\nuse base 'DBIx::Class::Core';\n__PACKAGE__->source_name('Widget');\nsub table { return 'widgets' }\n1;\n";
    let edited = base.replace("source_name('Widget')", "source_name('Gadget')");
    let s0 = surface(base);
    let s1 = surface(&edited);
    let idx = FreshnessIndex::default();
    let f = PathBuf::from("/w/Widget.pm");
    assert_eq!(record(&idx, &f, s0), SurfaceVerdict::FirstSeen);
    assert_eq!(record(&idx, &f, s1), SurfaceVerdict::Changed);
}

/// Surfaces ride bincode (the cache blob) — the projection must round-trip.
#[test]
fn surface_serde_roundtrip() {
    let s0 = surface(
        "package Acme::W;\nuse parent 'Acme::Base';\nsub area { my ($s,$w)=@_; return $w*2 }\n1;\n",
    );
    let bin = bincode::serialize(&s0.surface).unwrap();
    let back: Surface = bincode::deserialize(&bin).unwrap();
    assert_eq!(s0.surface, back);
}

/// The freshness engine: verdicts, the reverse-dep walk, transitivity
/// through a parent chain, and edge maintenance on re-record.
#[test]
fn freshness_dirty_closure_walks_imports_and_parent_chains() {
    use std::path::PathBuf;
    let idx = FreshnessIndex::default();
    let base = PathBuf::from("/w/Base.pm");
    let mid = PathBuf::from("/w/Mid.pm");
    let app = PathBuf::from("/w/App.pm");

    // Base::Level0 <- Mid extends it <- App imports Mid.
    let s_base = surface("package Base;\nsub greet { my ($s)=@_; return 'hi' }\n1;\n");
    let s_mid = surface("package Mid;\nuse parent 'Base';\nsub own { my ($s)=@_; return 1 }\n1;\n");
    let s_app = surface("package App;\nuse Mid;\nsub run { my ($s)=@_; return 2 }\n1;\n");

    assert_eq!(record(&idx, &base, s_base.clone()), SurfaceVerdict::FirstSeen);
    assert_eq!(record(&idx, &mid, s_mid), SurfaceVerdict::FirstSeen);
    assert_eq!(record(&idx, &app, s_app), SurfaceVerdict::FirstSeen);

    // Re-recording an identical surface is the firewall.
    assert_eq!(record(&idx, &base, s_base), SurfaceVerdict::Unchanged);

    // A surface CHANGE to Base dirties Mid (extends Base) and App
    // (imports Mid, whose enrichment reads through to Base) — transitive.
    let s_base2 = surface(
        "package Base;\nsub greet { my ($s)=@_; return 'hi' }\nsub extra { my ($s)=@_; return 3 }\n1;\n",
    );
    assert_eq!(record(&idx, &base, s_base2), SurfaceVerdict::Changed);
    let dirty = idx.dirty_consumers(&base);
    assert!(dirty.contains(&mid), "direct extender is dirty");
    assert!(dirty.contains(&app), "transitive importer is dirty");
    assert!(!dirty.contains(&base), "the changed file itself is not in the closure");

    // Mid drops its parent edge — re-record maintains edges; Base's
    // closure loses the chain.
    let s_mid2 = surface("package Mid;\nsub own { my ($s)=@_; return 1 }\n1;\n");
    assert_eq!(record(&idx, &mid, s_mid2), SurfaceVerdict::Changed);
    let dirty = idx.dirty_consumers(&base);
    assert!(!dirty.contains(&mid), "edge removed with the parent");
    assert!(!dirty.contains(&app), "chain broken");

    // Base lost a subclass its own calls could run, until Mid's next record.
    assert_eq!(idx.dirty_consumers(&mid), [base.clone(), app.clone()].into_iter().collect());

    // Removal drops records + edges.
    idx.remove(&app);
    assert_eq!(idx.dirty_consumers(&mid), [base].into_iter().collect());
}

/// cpp surfaces: file-scope values, class fields, and enum constants are
/// cross-file-visible (C linkage exports everything) — adding one must
/// flip equality, while a function-body edit must not.
#[cfg(feature = "cpp")]
#[test]
fn cpp_values_are_on_the_surface_and_bodies_are_not() {
    let build_cpp = |src: &str| {
        let reg = crate::build::language_driver::LanguageRegistry::compiled();
        let driver = reg
            .for_path(std::path::Path::new("/fake/surface_test.cpp"))
            .expect("cpp driver");
        driver.analyze_with_path(src, None)
    };
    let base = "int counter = 0;\nenum Color { RED, GREEN };\nclass Box {\npublic:\n    int width;\n    int area() { return width * 2; }\n};\n";
    let s0 = Shown::of(&build_cpp(base));

    // Body edit inside a method: surface-equal.
    let body = base.replace("return width * 2;", "int w = width;\n        return w + w;");
    assert_eq!(s0, Shown::of(&build_cpp(&body)), "cpp body edit must not change the surface");

    // New file-scope global: unequal.
    let global = base.replace("int counter = 0;", "int counter = 0;\nint other = 1;");
    assert_ne!(s0, Shown::of(&build_cpp(&global)), "new global must change the surface");

    // New enum constant: unequal.
    let variant = base.replace("RED, GREEN", "RED, GREEN, BLUE");
    assert_ne!(s0, Shown::of(&build_cpp(&variant)), "new enum constant must change the surface");

    // New class field: unequal.
    let field = base.replace("int width;", "int width;\n    int height;");
    assert_ne!(s0, Shown::of(&build_cpp(&field)), "new field must change the surface");

    // Macro BODY change (same name): unequal — textual inclusion makes
    // the body cross-file semantics.
    let with_macro = format!("#define LIMIT 10\n{base}");
    let sm = Shown::of(&build_cpp(&with_macro));
    let macro_edit = with_macro.replace("#define LIMIT 10", "#define LIMIT 20");
    assert_ne!(
        sm,
        Shown::of(&build_cpp(&macro_edit)),
        "macro body change must change the surface"
    );
}

/// Free (package-less) callables — C's dominant export shape — are on the
/// surface: adding one, or changing one's signature, must flip equality;
/// a body edit must not. Perl duplicate definitions (last wins at runtime)
/// each surface, so editing the SECOND definition's contract flips too.
#[cfg(feature = "cpp")]
#[test]
fn cpp_free_functions_are_on_the_surface() {
    let build_cpp = |src: &str| {
        let reg = crate::build::language_driver::LanguageRegistry::compiled();
        let driver = reg
            .for_path(std::path::Path::new("/fake/surface_free.c"))
            .expect("c driver");
        driver.analyze_with_path(src, None)
    };
    let base = "int helper(int x) { return x + 1; }\nint get(void) { return 0; }\n";
    let s0 = Shown::of(&build_cpp(base));

    // Body edit: equal.
    let body = base.replace("return x + 1;", "int y = x;\n    return y + 1;");
    assert_eq!(
        s0,
        Shown::of(&build_cpp(&body)),
        "free-function body edit must not change the surface"
    );

    // New free function: unequal.
    let added = format!("{base}int helper2(int a, int b) {{ return a + b; }}\n");
    assert_ne!(
        s0,
        Shown::of(&build_cpp(&added)),
        "new free function must change the surface"
    );

    // Arity change on an existing free function: unequal.
    let arity = base.replace("int helper(int x)", "int helper(int x, int y)");
    assert_ne!(
        s0,
        Shown::of(&build_cpp(&arity)),
        "free-function arity change must change the surface"
    );
}

/// An anonymous class has no spelling another file could write, and the
/// name the pack mints for it carries where it stands: neither it nor its
/// members are on the surface, so an edit above it keeps the surface equal.
#[cfg(feature = "php")]
#[test]
fn an_anonymous_class_is_off_the_surface() {
    let build_php = |src: &str| {
        crate::build::language_driver::LanguageRegistry::compiled()
            .for_path(std::path::Path::new("/fake/anon.php"))
            .expect("php driver")
            .analyze_with_path(src, None)
    };
    let base = "<?php\nclass Base { public function m() {} }\nfunction f() {\n    return new class extends Base { public function hi() {} };\n}\n";
    let s0 = Shown::of(&build_php(base));
    assert!(s0.packages.iter().all(|p| !p.name.contains("anonymous")), "{:?}", s0.packages);
    let shifted = base.replace("function f() {\n", "function f() {\n    $x = 1;\n");
    assert_eq!(s0, Shown::of(&build_php(&shifted)), "a line above the class keeps the surface");
}

/// A RENAMED (or deleted) package's consumers are exactly the files its
/// departure breaks — the dirty walk must seed from the names the
/// re-record DROPPED, not just the new surface's names.
#[test]
fn freshness_dirty_walk_covers_renamed_away_providers() {
    use std::path::PathBuf;
    let idx = FreshnessIndex::default();
    let lib = PathBuf::from("/w/Lib.pm");
    let user = PathBuf::from("/w/User.pm");

    let s_lib = surface("package Foo;\nsub make { my ($s)=@_; return 1 }\n1;\n");
    let s_user = surface("package User;\nuse Foo;\nsub go { my ($s)=@_; return 2 }\n1;\n");
    record(&idx, &lib, s_lib);
    record(&idx, &user, s_user);

    // Rename Foo -> Bar: User (consumer of the DEPARTED name) must dirty.
    let s_renamed = surface("package Bar;\nsub make { my ($s)=@_; return 1 }\n1;\n");
    assert_eq!(record(&idx, &lib, s_renamed), SurfaceVerdict::Changed);
    let dirty = idx.dirty_consumers(&lib);
    assert!(
        dirty.contains(&user),
        "consumer of the renamed-away package must be in the dirty set"
    );

    // The NEXT re-record replaces the stale set: an unrelated change to
    // the renamed file no longer drags Foo's old consumers around forever
    // once they stopped depending on it... but User still imports Foo, so
    // its edge keeps it dirty through the consumers map regardless.
    let s_renamed2 =
        surface("package Bar;\nsub make { my ($s)=@_; return 1 }\nsub extra { my ($s)=@_; return 2 }\n1;\n");
    assert_eq!(record(&idx, &lib, s_renamed2), SurfaceVerdict::Changed);
    let dirty2 = idx.dirty_consumers(&lib);
    assert!(
        !dirty2.contains(&user),
        "stale-provided names last exactly one re-record: Bar has no consumers"
    );
}

/// `Surface::project` reads the witness bag, so a stripped copy would project
/// a smaller surface that still claims to describe the file: a warm run would
/// record another fingerprint than the cold one for the same bytes. The warm
/// lane takes the stored projection instead
/// (`module_cache::workspace_surface`, `docs/adr/storage-engine.md`), and
/// projecting a stripped copy is refused.
#[test]
#[should_panic(expected = "a surface solved from a bag-evicted analysis")]
fn a_bag_evicted_analysis_projects_no_surface() {
    let src = "package Alpha;\nsub name { my $s = shift; return 'alpha' }\n1;\n";
    let mut parser = crate::build::builder::create_parser();
    let tree = parser.parse(src, None).expect("parse");
    let mut fa = crate::build::builder::build(&tree, src.as_bytes());
    fa.evict_to(crate::model::file_analysis::Residency::RowsOnly);
    let _ = Surface::project(&fa);
}

/// A body edit that changes how a callee ends dirties the files that call
/// it, so a narrowing past its call in an open consumer is redone; one that
/// keeps how it ends dirties nobody.
#[test]
fn an_effect_edit_dirties_its_consumers_and_no_other_edit_does() {
    use std::path::PathBuf;
    let idx = FreshnessIndex::default();
    let util = PathBuf::from("/w/Util.pm");
    let app = PathBuf::from("/w/App.pm");
    let provider = |body: &str| surface(&format!("package Util;\nuse Exporter 'import';\nour @EXPORT = ('fatal');\nsub fatal {{ {body} }}\n1;\n"));
    record(&idx, &util, provider("die 'a'"));
    record(&idx, &app, surface("package App;\nuse Util;\nsub run { fatal('x') }\n1;\n"));
    assert_eq!(record(&idx, &util, provider("my $m = 'b'; die $m")), SurfaceVerdict::Unchanged, "still dies");
    assert_eq!(record(&idx, &util, provider("warn 'a'")), SurfaceVerdict::Changed, "now comes back");
    assert!(idx.dirty_consumers(&util).contains(&app));
}

/// A new key a callable takes is cross-file-visible: callers complete it.
#[test]
fn a_new_named_argument_changes_the_surface() {
    let base = "package Acme::W;\nsub cfg { my ($self, %o) = @_; return $o{verbose} }\n1;\n";
    assert_ne!(surface(base), surface(&base.replace("return $o{verbose}", "return $o{verbose} + $o{debug}")));
}

/// What a callable answers can turn on what its caller passes, which no
/// closed answer shows: the surface keeps the return as a system open in
/// its receiver and arguments, so an edit to what it does with them is a
/// change, and an edit that leaves the system as it was is none.
#[test]
fn an_edit_to_what_a_return_does_with_an_argument_changes_the_surface() {
    let a = "package Acme::Fit;\n\
             sub side { my ($class, $shape) = @_; return $shape->width }\n\
             sub pick { my ($class, $conf) = @_; return $conf->{left} }\n1;\n";
    for (from, to) in [("$shape->width", "$shape->height"), ("$conf->{left}", "$conf->{right}"), ("return $conf->{left}", "return $class")] {
        assert_ne!(surface(a), surface(&a.replace(from, to)), "`{from}` -> `{to}` must change the surface");
    }
    let named = a.replace("return $conf->{left}", "my $l = $conf->{left};\n    return $l");
    assert_eq!(surface(a), surface(&named), "a name for the same value changes nothing");
    // `return $shape->width` makes the call in the caller's context, `my $w =` in scalar.
    let scalar = a.replace("return $shape->width", "my $w = $shape->width;\n    return $w");
    assert_ne!(surface(a), surface(&scalar), "a call no longer made in the caller's context is a change");
    assert_eq!(surface(a), surface(&format!("# moved down a line\n{a}")), "moving the file down a line changes nothing");
}

/// How many arguments a call passes, and in what context it is made, are
/// the caller's to say too: an arm only some calls take is in the surface.
#[test]
fn an_edit_to_an_arm_some_calls_take_changes_the_surface() {
    let a = "package Acme::Arm;\n\
             sub size { my $s = shift; return [1] if @_ == 3; return 'x' }\n\
             sub list { return wantarray ? (1, 2) : 'x' }\n\
             sub far { return $_[5] }\n1;\n";
    for (from, to) in [("[1]", "{}"), ("(1, 2)", "('a', 2)"), ("$_[5]", "$_[6]")] {
        assert_ne!(surface(a), surface(&a.replace(from, to)), "`{from}` -> `{to}` must change the surface");
    }
}

/// The count an arm asks for is the caller's to meet, and a callable called
/// as a plain function has no receiver.
#[test]
fn an_edit_to_a_count_or_to_the_first_argument_changes_the_surface() {
    let a = "package Acme::N;\n\
             sub most { return 1 if @_ > 3; return 'a' }\n\
             sub just { return 1 if @_ == 2; return 'a' }\n\
             sub first { my $s = shift; return $s }\n1;\n";
    for (from, to) in [("> 3", "> 4"), ("== 2", "== 3"), ("my $s = shift; return $s", "return $_[0]")] {
        assert_ne!(surface(a), surface(&a.replace(from, to)), "`{from}` -> `{to}` must change the surface");
    }
}

/// A file reads every class it calls, `use`d or not: a change in one reaches
/// it, and the files that read it in turn. Which classes those are is no
/// part of what it offers.
#[test]
fn a_class_called_without_a_use_dirties_its_callers() {
    use std::path::PathBuf;
    let idx = FreshnessIndex::default();
    let [pg, a, r] = ["/w/Pg.pm", "/w/A.pm", "/w/R.pm"].map(PathBuf::from);
    record(&idx, &pg, surface("package Pg;\nsub new { bless {}, shift }\nsub m { return 1 }\n1;\n"));
    record(&idx, &a, surface("package A;\nsub db { return 1 }\n1;\n"));
    record(&idx, &r, surface("package R;\nuse A;\nsub r { return A->db->m }\n1;\n"));
    let noted = "package A;\nsub db { Pg->new; return 1 }\n1;\n";
    assert_eq!(record(&idx, &a, surface(noted)), SurfaceVerdict::Unchanged, "what A offers stands");
    assert!(idx.dirty_consumers(&pg).contains(&a), "and it reads Pg now");
    record(&idx, &a, surface("package A;\nsub db { return Pg->new }\n1;\n"));
    assert_eq!(idx.dirty_consumers(&pg), [a, r].into_iter().collect());
}

/// A slot another file reads (`$obj->{db}`) is as visible as a return.
#[test]
fn an_edit_to_what_a_slot_holds_changes_the_surface() {
    let a = "package Acme::Job;\nsub new { my $self = bless {}, shift; $self->{db} = Acme::Pg->new; return $self }\n1;\n";
    assert_ne!(surface(a), surface(&a.replace("Acme::Pg", "Acme::Lite")), "the slot's class changed");
}

/// What a constructor nobody wrote does with an argument is what the class
/// declares: the name it is passed under, and what stands in for it.
#[test]
fn an_edit_to_what_a_declared_constructor_fills_changes_the_surface() {
    let core = "use v5.38;\nuse experimental 'class';\nclass Box {\n  field $x :param(cart) //= 'none';\n  method open { return $x }\n}\n1;\n";
    for (from, to) in [(":param(cart)", ":param(hat)"), ("//=", "||="), ("'none'", "[]")] {
        assert_ne!(surface(core), surface(&core.replace(from, to)), "`{from}` -> `{to}` must change the surface");
    }
    let moo = "package Box;\nuse Moo;\nhas x => (is => 'ro', init_arg => 'cart', default => sub { 'none' });\n1;\n";
    for (from, to) in [("'cart'", "'hat'"), ("'none'", "[]"), ("'ro'", "'rw'"), ("1;", "around BUILDARGS => sub { my ($o, $c) = @_; return $c->$o() };\n1;")] {
        assert_ne!(surface(moo), surface(&moo.replace(from, to)), "`{from}` -> `{to}` must change the surface");
    }
}

/// A recursive type is named after the variable it was built in, and the name
/// remembers where that variable is declared: presentation, no part of the
/// type, so moving it is no change.
#[test]
fn moving_a_recursive_type_keeps_the_surface() {
    let a = "package Acme::List;\nsub list { my $n = {}; $n->{next} = $n; return $n }\n1;\n";
    let moved = format!("\n\n{a}");
    assert_eq!(surface(a), surface(&moved));
}

/// An answer reads what a file declares, not only its equations: whether a
/// class is declared here decides where a call lands, so a stored answer
/// does not outlive the declaration.
#[test]
fn a_renamed_package_moves_the_stamp_its_stored_answers_carry() {
    let build = |src: &str| {
        let mut p = crate::build::builder::create_parser();
        crate::build::builder::build(&p.parse(src, None).unwrap(), src.as_bytes()).equations_stamp()
    };
    let a = "package P;\nour @ISA = ('B', 'C');\nsub f { my $s = shift; $s->SUPER::gone(); return 1 }\npackage C;\nsub gone { die 'x' }\npackage B;\n";
    assert!(build(a).is_some());
    assert_eq!(build(a), build(a));
    assert_ne!(build(a), build(&a.replace("package B;", "package D;")));
}

/// A slot one method reads and another writes is answered by the write,
/// though the read holds it as another key's answer.
#[test]
fn an_edit_to_a_slot_only_written_changes_the_surface() {
    let a = "package Acme::Slot;\nuse Moo;\n\
             sub get { my $s = shift; return $s->{z} }\n\
             sub set { my $s = shift; $s->{z} = 1; return 1 }\n1;\n";
    assert_ne!(surface(a), surface(&a.replace("= 1;", "= 'a';")), "what the slot holds changed");
    assert_ne!(surface(a), surface(&a.replace("$s->{z} = 1; ", "")), "nothing writes the slot now");
}

/// A write behind a call that may not come back counts only if it does,
/// which another file says: which call it stands behind is in the surface.
#[test]
fn an_edit_to_the_call_a_write_stands_behind_changes_the_surface() {
    let a = "package Acme::Gate;\n\
             sub new { return bless {}, shift }\n\
             sub leaf { return 1 }\n\
             sub h { my $x = 'a'; if ($_[1]) { Ext->stop; $x = 1 } return $x }\n\
             sub f { my $x = 'a'; if ($_[1]) { Ext::stop(1); $x = 1 } return $x }\n\
             sub own { my $s = shift; my $x = 'a'; if ($_[0]) { $s->leaf; $x = 1 } return $x }\n\
             sub held { my $x = 'a'; my $o = Ext->new; if ($_[1]) { $o->stop; $x = 1 } return $x }\n1;\n";
    for (from, to) in [("Ext->stop", "Ext->go"), ("Ext::stop(1)", "Ext::go(1)"), ("$s->leaf", "$s->twig"), ("$o->stop", "$o->go"), ("Ext->new", "Alt->new"), ("{ Ext->stop; $x = 1 }", "{ $x = 1 } Ext->stop if $_[2];")] {
        assert_ne!(surface(a), surface(&a.replace(from, to)), "`{from}` -> `{to}` must change the surface");
    }
    assert_eq!(surface(a), surface(&format!("# moved down a line\n{a}")), "moving the file down a line changes nothing");
}

/// A call on a method's own receiver runs a subclass's override, so an edit
/// to a subclass, a new one and a removed one reach the class it extends,
/// and whoever reads that.
#[test]
fn a_changed_subclass_dirties_the_classes_it_extends_and_their_readers() {
    use std::path::PathBuf;
    let idx = FreshnessIndex::default();
    let [top, p, kid, r, other] = ["/w/Top.pm", "/w/P.pm", "/w/Kid.pm", "/w/R.pm", "/w/Other.pm"].map(PathBuf::from);
    let kid_src = "package Kid;\nuse parent 'P';\nsub f { return 1 }\n1;\n";
    record(&idx, &top, surface("package Top;\nsub t { my $s = shift; return $s->f }\n1;\n"));
    record(&idx, &p, surface("package P;\nuse parent 'Top';\nsub f { return 1 }\nsub g { my $s = shift; return $s->f }\n1;\n"));
    record(&idx, &r, surface("package R;\nsub r { return P->g }\n1;\n"));
    record(&idx, &other, surface("package Other;\nsub o { return 1 }\n1;\n"));
    let readers: std::collections::HashSet<PathBuf> = [top, p, r].into_iter().collect();
    record(&idx, &kid, surface(kid_src));
    assert_eq!(idx.dirty_consumers(&kid), readers, "a new subclass");
    assert_eq!(record(&idx, &kid, surface(&kid_src.replace("return 1", "return []"))), SurfaceVerdict::Changed);
    assert_eq!(idx.dirty_consumers(&kid), readers, "a changed one");
    record(&idx, &kid, surface(&kid_src.replace("use parent 'P';", "")));
    assert_eq!(idx.dirty_consumers(&kid), readers, "one that extends it no more");
}

/// A `use` line reads a module and declares nothing under its name: two files
/// that both `use strict` are no readers of each other.
#[test]
fn files_that_use_one_module_do_not_read_each_other() {
    use std::path::PathBuf;
    let idx = FreshnessIndex::default();
    let [a, b] = ["/w/A.pm", "/w/B.pm"].map(PathBuf::from);
    let src = |n: &str, r: &str| surface(&format!("package {n};\nuse strict;\nuse Shared;\nsub f {{ return {r} }}\n1;\n"));
    assert_eq!(src("A", "1").packages.iter().map(|p| p.name.as_str()).filter(|n| *n != "main").collect::<Vec<_>>(), ["A"]);
    record(&idx, &a, src("A", "1"));
    record(&idx, &b, src("B", "1"));
    assert_eq!(record(&idx, &a, src("A", "[]")), SurfaceVerdict::Changed);
    assert!(idx.dirty_consumers(&a).is_empty());
}

/// No other file reaches a sub a later one replaced: only the last one's
/// edits are seen from outside.
#[test]
fn an_edit_to_a_replaced_sub_keeps_the_surface() {
    let of = |first: &str, last: &str| surface(&format!("package P;\nsub x {{ {first} }}\nsub x {{ {last} }}\n1;\n"));
    assert_eq!(of("1", "2"), of("[]", "2"));
    assert_ne!(of("1", "2"), of("1", "[]"));
}

/// A wrapper changes what a call of the method runs in every file that reaches
/// it, so adding one is a change they are told of.
#[test]
fn a_wrapper_added_to_a_role_changes_its_surface() {
    let role = "package Role;\nuse Moo::Role;\nrequires 'make';\n1;\n";
    let wrapping = role.replace("1;\n", "around make => sub { return 5 };\n1;\n");
    assert_ne!(surface(role), surface(&wrapping));
}
